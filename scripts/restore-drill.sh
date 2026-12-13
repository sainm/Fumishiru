#!/usr/bin/env bash
# KB 復旧訓練。既存の PostgreSQL / Neo4j / API には接続しない。
set -euo pipefail
umask 077
# 従来の無指定では Graph の照合を維持する。障害時の暗黙の縮退は禁止。
MODE="${RESTORE_MODE:-graph}"
case "$MODE" in graph|pg-only) ;; *) echo "RESTORE_MODE: graph または pg-only" >&2; exit 2 ;; esac
TOTAL_START="$(python3 -c 'import time; print(time.monotonic())')"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CHECK="$ROOT/scripts/backup_integrity.py"
BACKUP_ROOT="${BACKUP_ROOT:-$ROOT/backups}"
BACKUP_DIR="${1:-}"
if [ -z "$BACKUP_DIR" ]; then
  for candidate in "$BACKUP_ROOT"/????????T??????Z; do
    [ ! -f "$candidate/manifest.json" ] || BACKUP_DIR="$candidate"
  done
fi
[ -n "$BACKUP_DIR" ] || { echo "完了済みバックアップがありません" >&2; exit 1; }
# ハッシュ不一致や欠落は、復号・DB 起動より前に停止する。
ENCRYPTED="$(python3 "$CHECK" preflight "$BACKUP_DIR")"
# 訓練専用 DB にだけ一時利用者を作成する。既存の利用者情報や SSO は使わない。
DRILL_USER="restore-$(openssl rand -hex 12)"
DRILL_PASSWORD="$(openssl rand -hex 32)"
KEEP="${KEEP:-0}"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/fumishiru-drill.XXXXXXXX")"
PG=""
GRAPH=""
API=""
WORKER=""
NET=""
cleanup() {
  if [ -n "$WORKER" ]; then docker rm -fv "$WORKER" >/dev/null || true; fi
  if [ -n "$API" ]; then docker rm -fv "$API" >/dev/null || true; fi
  if [ "$KEEP" = 1 ] && [ -n "$PG" ]; then
    sql -c "UPDATE core.app_user SET is_active=false,password_hash=NULL WHERE login_id='$DRILL_USER'; UPDATE core.session SET revoked_at=now() WHERE revoked_at IS NULL" >/dev/null 2>&1 || true
    echo "KEEP=1: PG=$PG Neo4j=$GRAPH network=$NET data=$TMP"
    return
  fi
  if [ -n "$GRAPH" ]; then docker rm -fv "$GRAPH" >/dev/null || true; fi
  if [ -n "$PG" ]; then docker rm -fv "$PG" >/dev/null || true; fi
  if [ -n "$NET" ]; then docker network rm "$NET" >/dev/null || true; fi
  rm -rf -- "$TMP"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
DUMP="$BACKUP_DIR/db.pgdump"
ORIGINALS="$BACKUP_DIR/originals.tar.gz"
if [ "$ENCRYPTED" = 1 ]; then
  : "${BACKUP_ENCRYPTION_KEY:?BACKUP_ENCRYPTION_KEY が必要です}"
  for name in db.pgdump originals.tar.gz; do
    openssl enc -d -aes-256-cbc -pbkdf2 -pass env:BACKUP_ENCRYPTION_KEY \
      -in "$BACKUP_DIR/$name" -out "$TMP/$name"
  done
  DUMP="$TMP/db.pgdump"
  ORIGINALS="$TMP/originals.tar.gz"
fi

# 旧 CLEAN_ROOM 方式の既存グラフ消去は廃止。使い捨て DB に限る。
SECRET="$(openssl rand -hex 32)"
NET="$(docker network create "fumishiru-drill-${SECRET:0:16}")"
API_IMAGE="${RESTORE_API_IMAGE:-}"
if [ -z "$API_IMAGE" ]; then
  docker build --iidfile "$TMP/api-image" -f "$ROOT/deployment/docker/Dockerfile" "$ROOT"
  API_IMAGE="$(cat "$TMP/api-image")"
fi
START="$(python3 -c 'import time; print(time.monotonic())')"
PG="$(docker run -d --network "$NET" --network-alias db \
  -e POSTGRES_DB=drill -e POSTGRES_PASSWORD="$SECRET" pgvector/pgvector:pg16)"
sql() { docker exec -i "$PG" psql -U postgres -XqAt -v ON_ERROR_STOP=1 -d drill "$@"; }
for _ in $(seq 1 90); do
  if docker exec "$PG" pg_isready -h 127.0.0.1 -U postgres -d drill >/dev/null; then break; fi
  sleep 1
done
docker exec "$PG" pg_isready -h 127.0.0.1 -U postgres -d drill
# 初期の schema 構成に含まれるロールを取り込み前に用意する。
sql < "$ROOT/deployment/postgres/roles.sql"
docker exec -i "$PG" pg_restore -U postgres --exit-on-error --no-owner --no-privileges -d drill < "$DUMP"
sql < "$ROOT/deployment/postgres/roles.sql"
python3 "$CHECK" compare "$BACKUP_DIR" --database drill --container "$PG" --originals "$ORIGINALS"
# まず旧版そのものを検証する。その後に限り隔離した復元先を現行版に更新する。
# 未記録の履歴は推測しない。指定できる既存版は実際の DDL でも検証される。
adoption=()
case "${RESTORE_ADOPT_LEGACY_THROUGH:-}" in
  "") ;;
  031|033|035|036) adoption+=("--adopt-legacy-through=$RESTORE_ADOPT_LEGACY_THROUGH") ;;
  *) echo "既存版の指定が不正です" >&2; exit 1 ;;
esac
docker exec "$PG" mkdir -p /tmp/rehearsal/scripts /tmp/rehearsal/deployment
docker cp "$ROOT/scripts/verify-pg16.sh" "$PG:/tmp/rehearsal/scripts/"
docker cp "$ROOT/scripts/migrate-catchup.sh" "$PG:/tmp/rehearsal/scripts/"
docker cp "$ROOT/migrations" "$PG:/tmp/rehearsal/"
docker cp "$ROOT/deployment/postgres" "$PG:/tmp/rehearsal/deployment/"
docker exec -e PGUSER=postgres "$PG" bash /tmp/rehearsal/scripts/migrate-catchup.sh drill "${adoption[@]}"
# 古い世代の監査分区は当月を含まない場合がある。worker 稼働前のログインに必要。
sql < "$ROOT/deployment/postgres/prepare-audit.sql"
for role in systivra_app systivra_scheduler; do
  result="$(sql -c "SET ROLE $role" -f - < "$ROOT/crates/store/src/readiness.sql")"
  [ "$result" = "$role|t" ] || { echo "更新後の権限・スキーマ不一致: $role" >&2; exit 1; }
done
sql <<SQL
ALTER ROLE systivra_app PASSWORD '$SECRET';
ALTER ROLE systivra_scheduler PASSWORD '$SECRET';
UPDATE core.session SET revoked_at = now() WHERE revoked_at IS NULL;
SQL
[ "$(sql -c 'SELECT count(*) FROM core.session WHERE revoked_at IS NULL')" = 0 ]
[ "$(sql -c 'SET ROLE systivra_app; SELECT count(*) FROM corpus.chunk')" = 0 ]
sql -F $'\t' -c "SELECT p.id, (SELECT count(*) FROM corpus.chunk c WHERE c.project_id=p.id)
                  FROM core.project p WHERE p.deleted_at IS NULL ORDER BY p.id" > "$TMP/projects"
[ -s "$TMP/projects" ] || { echo "検証対象のプロジェクトがありません" >&2; exit 1; }
while IFS=$'\t' read -r pid expected; do
  actual="$(sql -c "SET ROLE systivra_app; SET app.project_id='$pid'; SELECT count(*) FROM corpus.chunk" </dev/null)"
  [ "$actual" = "$expected" ] || { echo "RLS 件数不一致: $pid" >&2; exit 1; }
done < "$TMP/projects"
[ "$(sql -c "SELECT count(*) FROM corpus.document WHERE core.project_of('document', id) IS DISTINCT FROM project_id")" = 0 ]
[ "$(sql -c 'SELECT count(*) FROM corpus.chunk WHERE fts IS NULL')" = 0 ]
[ "$(sql -c 'SELECT count(*) FROM corpus.evidence e WHERE e.chunk_id IS NOT NULL AND NOT EXISTS
  (SELECT 1 FROM corpus.chunk c WHERE c.id=e.chunk_id AND c.project_id=e.project_id)')" = 0 ]
# 展開に失敗した場合も復旧成功と扱わない。原本は別ディレクトリにのみ展開する。
mkdir -p "$TMP/data"
python3 - "$ORIGINALS" "$TMP/data" <<'PY'
import sys, tarfile
with tarfile.open(sys.argv[1], 'r:gz') as archive:
    archive.extractall(sys.argv[2], filter='data')
PY

worker_mode=off
graph_env=(-e GRAPH_PROJECTION_MODE=off -e NEO4J_DISABLED=1)
if [ "$MODE" = graph ]; then
  GRAPH="$(docker run -d --network "$NET" --network-alias graph \
    -e NEO4J_AUTH="neo4j/$SECRET" neo4j:5.26-community)"
  ready() { docker exec -e NEO4J_USERNAME=neo4j -e NEO4J_PASSWORD="$SECRET" "$GRAPH" cypher-shell 'RETURN 1' >/dev/null 2>&1; }
  for _ in $(seq 1 60); do
    if ready; then break; fi
    sleep 1
  done
  ready || { echo "訓練用 Neo4j の起動失敗" >&2; exit 1; }
  worker_mode=paused
  graph_env=(-e GRAPH_PROJECTION_MODE=live -e NEO4J_DISABLED=0 -e NEO4J_URI=bolt://graph:7687 -e NEO4J_USER=neo4j -e NEO4J_PASSWORD="$SECRET")
fi
# ホスト側ポートは Docker が決める。署名付き PUT には同一オリジンの相対 URL を返す。
API="$(docker run -d --network "$NET" -p 127.0.0.1::8080 \
  -e DATABASE_URL="postgres://systivra_app:$SECRET@db:5432/drill" \
  -e SESSION_SECRET="$(openssl rand -hex 32)" -e SESSION_COOKIE_SECURE=false \
  -e PUBLIC_BASE_URL="" -e PORT=8080 -e FUMISHIRU_DATA_DIR=/data \
  "${graph_env[@]}" "$API_IMAGE")"
docker cp "$TMP/data/." "$API:/data/"
docker exec -u 0 "$API" chown -R 10001:10001 /data
endpoint="$(docker port "$API" 8080/tcp)"
[[ "$endpoint" =~ ^127\.0\.0\.1:[0-9]+$ ]] || { echo "API 接続先異常" >&2; exit 1; }
BASE="http://$endpoint"
call() { curl --noproxy '*' --fail --silent --show-error --max-time 600 "$@"; }
call --retry 20 --retry-all-errors --retry-delay 1 "$BASE/readyz" >/dev/null
drill_hash="$(printf '%s\n' "$DRILL_PASSWORD" | docker exec -i "$API" /usr/local/bin/fumishiru-hash-password)"
sql -v drill_user="$DRILL_USER" -v drill_hash="$drill_hash" <<'SQL'
WITH created AS (
  INSERT INTO core.app_user(login_id, display_name, password_hash)
  VALUES (:'drill_user', '復旧確認専用', :'drill_hash') RETURNING id
)
INSERT INTO core.project_member(project_id,user_id,role)
SELECT p.id,created.id,'OWNER' FROM core.project p CROSS JOIN created WHERE p.deleted_at IS NULL;
SQL
printf '{"login_id":"%s","password":"%s"}' "$DRILL_USER" "$DRILL_PASSWORD" | \
  call -c "$TMP/cookie" -H 'Content-Type: application/json' --data-binary @- "$BASE/api/v1/auth/login" >/dev/null
while IFS=$'\t' read -r pid expected; do
  if [ "$MODE" = pg-only ]; then
    # PG 正本の文書構造は必ず確認する。未実施の投影を drift=0 と報告しない。
    sql -v project="$pid" <<'SQL' >> "$TMP/projects.jsonl"
SELECT json_build_object('project', :'project',
  'nodes', (SELECT count(*) FROM graph_meta.kb_entity WHERE project_id=:'project'::uuid),
  'relationships', (SELECT count(*) FROM graph_meta.kb_relationship WHERE project_id=:'project'::uuid),
  'drift_rate', NULL);
SQL
    continue
  fi
  url="$BASE/api/v1/projects/$pid/graph"
  call -b "$TMP/cookie" -X POST "$url/rebuild" > "$TMP/rebuild.json"
  call -b "$TMP/cookie" "$url/stats" > "$TMP/stats.json"
  python3 - "$TMP" "$pid" <<'PY'
import json, sys
from pathlib import Path
root, project = Path(sys.argv[1]), sys.argv[2]
build = json.loads((root / "rebuild.json").read_text())
stats = json.loads((root / "stats.json").read_text())
if build["status"] != "SWITCHED" or stats["drift_rate"] != 0 or any(
    stats["pg_" + key] != stats["neo4j_" + key] for key in ("nodes", "relationships")
):
    sys.exit(f"グラフ検証失敗: {project}")
with (root / "projects.jsonl").open("a") as out:
    print(json.dumps({"project": project, "nodes": stats["pg_nodes"],
                      "relationships": stats["pg_relationships"], "drift_rate": 0}), file=out)
PY
done < "$TMP/projects"
# Only on this disposable copy: hold original jobs and create a separate smoke project.
sql -F $'\t' -c "SELECT DISTINCT ON (r.status) d.id, r.id, encode(r.content_hash,'hex')
  FROM corpus.document_revision r JOIN corpus.document d ON d.id=r.document_id
  JOIN core.project p ON p.id=d.project_id WHERE d.deleted_at IS NULL AND p.deleted_at IS NULL
  AND r.status IN ('CURRENT','SUPERSEDED') ORDER BY r.status, r.acquired_at DESC" > "$TMP/originals"
smoke_project="$(sql -v drill_user="$DRILL_USER" <<'SQL'
UPDATE core.job SET status='WAITING_APPROVAL' WHERE status IN ('PENDING','QUEUED','RUNNING');
WITH workspace AS (
  INSERT INTO core.workspace(code,name) VALUES (:'drill_user','復旧訓練') RETURNING id
), project AS (
  INSERT INTO core.project(workspace_id,code,name,source_kind)
    SELECT id,:'drill_user','復旧確認用','DIR' FROM workspace RETURNING id
)
INSERT INTO core.project_member(project_id,user_id,role)
SELECT project.id,u.id,'OWNER' FROM project CROSS JOIN core.app_user u WHERE u.login_id=:'drill_user'
RETURNING project_id;
SQL
)"
WORKER="$(docker run -d --network "$NET" --volumes-from "$API" --entrypoint fumishiru-worker \
  -e DATABASE_URL="postgres://systivra_scheduler:$SECRET@db:5432/drill" \
  -e GRAPH_PROJECTION_MODE="$worker_mode" -e NEO4J_DISABLED=1 -e FUMISHIRU_DATA_DIR=/data "$API_IMAGE")"
printf '%s\n' "$DRILL_PASSWORD" | python3 "$ROOT/scripts/restore_workflow.py" "$BASE" "$DRILL_USER" "$smoke_project" "$TMP/originals"
sql -c "UPDATE core.session SET revoked_at=now() WHERE revoked_at IS NULL"
python3 - "$START" "$BACKUP_DIR" "$TMP" "$ROOT/data/phase8/restore-drill.json" "$MODE" "$TOTAL_START" <<'PY'
import json, sys, time
from pathlib import Path
start, backup, tmp, report, mode, total_start = sys.argv[1:]
path = Path(report)
path.parent.mkdir(parents=True, exist_ok=True)
result = {"mode": mode, "projection": "verified" if mode == "graph" else "disabled",
          "drill_elapsed_sec": round(time.monotonic()-float(total_start), 2),
          "backup_dir": backup, "japanese_revision_workflow": "passed",
          "restored_original_samples": len((Path(tmp)/"originals").read_text().splitlines()), "checks_failed": 0, "rto_sec": round(time.monotonic()-float(start), 2),
          "projects": [json.loads(row) for row in (Path(tmp)/"projects.jsonl").read_text().splitlines()]}
path.write_text(json.dumps(result, indent=2)+"\n")
print(json.dumps(result))
PY
