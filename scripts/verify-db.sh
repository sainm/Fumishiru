#!/usr/bin/env bash
# scripts/verify-db.sh
# P1-DB-01 の完了条件（detail/05 §5.1）を機械で確かめる。
#
# 使い方:
#   PGHOST=127.0.0.1 ./scripts/verify-db.sh
#   PGHOST=/tmp/pg PGPORT=5432 PGUSER=postgres ./scripts/verify-db.sh
#
# 接続は libpq の標準環境変数（PGHOST / PGPORT / PGUSER / PGPASSWORD）に従う。
# 一時 DB（systivra_verify_<ランダム値>）を作り、最後に必ず消す。
# 前提: psql が PATH にあり、管理者権限のロールで接続できること。
#
# **Azure Database for PostgreSQL では実行しないこと。** 管理インスタンス上で
# CREATE / DROP DATABASE を繰り返すことになり、追加課金とゴミが残る。
# 空 DDL の検証はローカル（またはコンテナ）の PostgreSQL で行う。
# Azure 向けの接続情報は `deployment/azure/README.md` を参照。

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$ROOT/scripts/disposable-db.sh"
FAIL=0
trap dispose_test_db EXIT

say() { printf '%s\n' "$*"; }
ok()  { printf '  \033[32mok\033[0m   %s\n' "$*"; }
no()  { printf '  \033[31mFAIL\033[0m %s\n' "$*"; FAIL=1; }

create_test_db verify
say "== 初回起動と同じ経路で適用 =="
MIGRATIONS_DIR="$ROOT/migrations" "$ROOT/deployment/postgres/init/10-apply-migrations.sh"
psql -X -v ON_ERROR_STOP=1 -q -f "$ROOT/deployment/postgres/roles.sql"
ok "roles.sql（migrations の後）"
recorded="$(psql -X -tAc "SELECT count(*) FROM core.schema_migration WHERE filename <> '000_baseline'")"
expected="$(find "$ROOT/migrations" -maxdepth 1 -type f -name '*.sql' | wc -l | tr -d ' ')"
[ "$recorded" = "$expected" ] && ok "schema_migration に $expected 件を記録" || no "マイグレーション記録数が一致しない"

# scheduler は BYPASSRLS を使わず、方針で横断閲覧する（Azure でも動かすため）。
n=$(psql -tAc "SELECT rolbypassrls FROM pg_roles WHERE rolname='systivra_scheduler';")
[ "$n" = "f" ] && ok "scheduler は BYPASSRLS を持たない" || no "scheduler が BYPASSRLS を持っている（${n:-空}）"
n=$(psql -tAc "SELECT count(*) FROM pg_policies
  WHERE policyname='scheduler_scope'
    AND (schemaname||'.'||tablename) IN
        ('core.job','core.project');")
[ "$n" = "2" ] && ok "横断閲覧の方針が 2 表にある" || no "scheduler_scope が足りない（${n:-0}）"
# app は方針の対象外。横断閲覧できないことを確認する。
n=$(psql -tAc "SELECT count(*) FROM pg_policies
  WHERE policyname='scheduler_scope' AND 'systivra_app' = ANY(roles);")
[ "$n" = "0" ] && ok "方針は app に適用されない" || no "app に横断方針が付いている（${n}）"

# 028: 投影運用（claim リース / 日次漂流）
n=$(psql -tAc "SELECT count(*) FROM information_schema.columns
  WHERE table_schema='core' AND table_name='outbox_event'
    AND column_name IN ('locked_by','locked_until');")
[ "$n" = "2" ] && ok "outbox_event に claim リース列がある" || no "claim リース列が足りない（${n:-0}）"
n=$(psql -tAc "SELECT count(*) FROM pg_indexes
  WHERE schemaname='core' AND indexname='outbox_claim_idx';")
[ "$n" = "1" ] && ok "未投影イベントの claim 索引がある" || no "outbox_claim_idx が無い"
n=$(psql -tAc "SELECT relrowsecurity FROM pg_class WHERE oid='graph_meta.projection_drift'::regclass;")
[ "$n" = "t" ] && ok "projection_drift は RLS 有効" || no "projection_drift の RLS が無効"
n=$(psql -tAc "SELECT has_table_privilege('systivra_worker','graph_meta.projection_drift','INSERT');")
[ "$n" = "t" ] && ok "worker は漂流を記録できる（INSERT）" || no "worker が projection_drift に INSERT できない"

# 029: Enterprise 残件（共有レート制限 / SCIM ロールの由来）
n=$(psql -tAc "SELECT has_table_privilege('systivra_app','core.rate_limit_bucket','UPDATE');")
[ "$n" = "t" ] && ok "app は共有レート制限を更新できる（UPDATE）" || no "app が rate_limit_bucket を更新できない"
n=$(psql -tAc "SELECT column_default FROM information_schema.columns
  WHERE table_schema='core' AND table_name='project_member' AND column_name='role_source';")
[ "$n" = "'MANUAL'::text" ] && ok "role_source の既定は MANUAL" || no "role_source の既定が違う（${n:-空}）"
n=$(psql -tAc "SELECT count(*) FROM pg_constraint
  WHERE conrelid='core.project_member'::regclass AND contype='c'
    AND pg_get_constraintdef(oid) LIKE '%role_source%';")
[ "$n" = "1" ] && ok "role_source は MANUAL / SCIM に制約される" || no "role_source の CHECK が無い"

say "== RLS =="
for tbl in retrieval_run retrieval_stage chunk_relation; do
  n=$(psql -tAc "SELECT count(*) FROM pg_class c JOIN pg_policy p ON p.polrelid = c.oid
      WHERE c.oid = 'corpus.$tbl'::regclass AND c.relrowsecurity
        AND p.polname = '${tbl}_scope' AND p.polcmd = '*'
        AND p.polqual IS NOT NULL AND p.polwithcheck IS NOT NULL;")
  [ "$n" = "1" ] && ok "corpus.$tbl の参照・変更はプロジェクト内" || no "corpus.$tbl の RLS が不足"
done
n=$(psql -tAc "SELECT has_table_privilege('systivra_app','core.oidc_logout_receipt','INSERT')
                 AND NOT has_table_privilege('systivra_app','core.oidc_logout_receipt','DELETE,UPDATE,TRUNCATE')
                 AND has_table_privilege('systivra_scheduler','core.oidc_logout_receipt','DELETE');")
[ "$n" = t ] && ok "ログアウト受付の登録・掃除権限を分離" || no "ログアウト受付の権限不整合"
n=$(psql -tAc "SELECT bool_and(NOT has_function_privilege(rolname,
    'core.manage_local_user(text,text,text,text,text,text)','EXECUTE'))
    FROM pg_roles WHERE rolname IN ('systivra_app','systivra_worker','systivra_scheduler');")
[ "$n" = t ] && ok "実行ロールと管理用 CLI を分離" || no "利用者管理用の関数が公開されています"
psql -q >/dev/null <<'SQL'
INSERT INTO core.workspace (code,name) VALUES ('ws','WS');
INSERT INTO core.project (workspace_id,code,name,source_kind)
  SELECT id,'P1','P1','DIR' FROM core.workspace;
INSERT INTO core.project (workspace_id,code,name,source_kind)
  SELECT id,'P2','P2','DIR' FROM core.workspace;
INSERT INTO corpus.retrieval_run(id,project_id,query,strategy,request,response_stats,latency_ms)
  SELECT gen_random_uuid(),id,code,'auto','{}','{}',1 FROM core.project;
INSERT INTO corpus.retrieval_stage(id,run_id,seq,stage,input_summary,output_summary,candidates,kept,latency_ms)
  SELECT gen_random_uuid(),id,1,'local','{}','{}',0,0,1 FROM corpus.retrieval_run;
SQL
PID=$(psql -tAc "SELECT id FROM core.project WHERE code='P1';" | tr -d ' ')

n=$(psql -U systivra_app -tA -c "SET app.project_id='$PID'; SELECT count(*) FROM core.project;" | tail -1)
[ "$n" = "1" ] && ok "project_id 設定時は自プロジェクトのみ（1 件）" || no "自プロジェクトが見えない（${n:-空} 件）"

n=$(psql -U systivra_app -tA -c "SELECT count(*) FROM core.project;" | tail -1)
[ "$n" = "0" ] && ok "未設定時は 0 件・エラーなし" || no "未設定時の挙動が違う（${n:-空} 件）"

n=$(psql -U systivra_app -tA -c "SET app.project_id='$PID';
  SELECT (SELECT string_agg(query,',') FROM corpus.retrieval_run),
         (SELECT count(*) FROM corpus.retrieval_stage);" | tail -1)
[ "$n" = 'P1|1' ] && ok "実行・処理段階は同一プロジェクトの 1 件" || no "検索履歴の所属境界が不正"
say "== 権限分離 =="
if psql -U systivra_app -q -c "UPDATE core.job SET status='RUNNING';" >/dev/null 2>&1; then
  no "app が core.job を UPDATE できてしまう"
else
  ok "app は core.job を UPDATE できない"
fi

if psql -U systivra_app -q -c "UPDATE core.audit_log SET result='x';" >/dev/null 2>&1; then
  no "app が audit_log を UPDATE できてしまう"
else
  ok "audit_log は追記専用"
fi

say "== ジョブ取り出し =="
psql -q >/dev/null <<SQL
INSERT INTO core.job (project_id,kind,priority,status,idempotency_key,input)
VALUES ('$PID','PDF_PARSE',5,'QUEUED','k1','{}'),
       ('$PID','PDF_PARSE',9,'QUEUED','k3','{}'),
       ('$PID','PDF_PARSE',1,'QUEUED','k2','{}');
SQL
# FOR UPDATE は集約と併用できないので、副問い合わせで先に固定する。
got=$(psql -U systivra_scheduler -tA -c \
  "SELECT string_agg(priority::text, ',') FROM (SELECT priority FROM core.job WHERE status='QUEUED' ORDER BY priority DESC, created_at FOR UPDATE SKIP LOCKED) t;" | tail -1)
[ "$got" = "9,5,1" ] && ok "priority DESC で取り出せる（9,5,1）" || no "取り出し順が違う（${got:-空}）"

say "== ジョブ取消 =="
JID=$(psql -tAc "SELECT id FROM core.job WHERE idempotency_key='k1';" | tr -d ' ')
n=$(psql -U systivra_app -tA -c "SET app.project_id='$PID'; SELECT core.request_job_cancel('$JID');" | tail -1)
[ "$n" = "IMMEDIATE" ] && ok "app は関数経由で QUEUED を即時取消できる" || no "取消関数の結果が違う（${n:-空}）"
n=$(psql -U systivra_app -tA -c "SET app.project_id='00000000-0000-4000-8000-000000000000'; SELECT core.request_job_cancel('$JID');" | tail -1)
[ "$n" = "NOT_FOUND" ] && ok "取消関数は他プロジェクトの job を触らない" || no "取消関数が越境した（${n:-空}）"
n=$(psql -U systivra_app -tA -c "SET app.project_id='$PID'; SELECT core.request_job_cancel('$JID');" | tail -1)
[ "$n" = "ALREADY_CANCELLED" ] && ok "取消済みへの再取消は冪等" || no "再取消の結果が違う（${n:-空}）"
n=$(psql -U systivra_worker -tA -c "SELECT has_function_privilege('systivra_worker','core.request_job_cancel(uuid)','EXECUTE');" | tail -1)
[ "$n" = "f" ] && ok "取消関数は app だけが実行できる" || no "worker が取消関数を実行できてしまう"

say "== corpus 分区・索引 =="
n=$(psql -tAc "SELECT count(*) FROM pg_inherits WHERE inhparent='corpus.chunk'::regclass;")
[ "$n" = "32" ] && ok "chunk は 32 分区" || no "chunk 分区数が違う（${n:-空}）"

n=$(psql -tAc "SELECT count(*) FROM pg_inherits WHERE inhparent='corpus.embedding_1024'::regclass;")
[ "$n" = "32" ] && ok "embedding_1024 は 32 分区" || no "embedding 分区数が違う（${n:-空}）"

n=$(psql -tAc "SELECT count(*) FROM pg_indexes WHERE schemaname='corpus' AND indexdef ILIKE '%hnsw%';")
[ "$n" = "32" ] && ok "分区ごとに HNSW が $n 個ある" || no "HNSW が足りない（${n:-0} 個）"

n=$(psql -tAc "SELECT count(*) FROM pg_class WHERE relnamespace='corpus'::regnamespace AND relrowsecurity;")
[ "${n:-0}" -ge 9 ] && ok "corpus の $n 表で RLS 有効" || no "RLS 有効表が足りない（${n:-0}）"

n=$(psql -tAc "SELECT count(*) FROM information_schema.columns WHERE table_schema='corpus' AND table_name='index_build' AND column_name='is_active';")
[ "$n" = "1" ] && ok "index_build.is_active がある" || no "index_build.is_active が無い"

n=$(psql -tAc "SELECT count(*) FROM pg_indexes WHERE schemaname='corpus' AND indexname='index_build_active_idx';")
[ "$n" = "1" ] && ok "有効索引の一意制約がある" || no "index_build_active_idx が無い"

n=$(psql -tAc "SELECT count(*) FROM corpus.embedding_model;")
[ "$n" = "2" ] && ok "埋め込みモデルが 2 版ある" || no "埋め込みモデル数が違う（${n:-0}）"

psql -X -q -v ON_ERROR_STOP=1 -f "$ROOT/tests/embedding-model.sql"
ok "利用可能なローカルモデルだけが索引・検索対象"

n=$(psql -tAc "SELECT has_table_privilege('systivra_scheduler','core.job','INSERT');")
[ "$n" = "t" ] && ok "scheduler は子ジョブを投入できる" || no "scheduler が core.job に INSERT できない"

n=$(psql -tAc "SELECT has_table_privilege('systivra_scheduler','core.session','DELETE');")
[ "$n" = "t" ] && ok "scheduler は期限切れセッションを掃除できる（DELETE）" || no "scheduler が core.session を DELETE できない"

n=$(psql -tAc "SELECT count(*) FROM pg_policies WHERE schemaname='corpus';")
[ "${n:-0}" -ge 9 ] && ok "corpus の RLS ポリシーが $n 個ある" || no "ポリシーが足りない（${n:-0}）"

say "== corpus 越境 =="
psql -q >/dev/null <<SQL
INSERT INTO corpus.document (id, project_id, doc_type, title)
VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', '$PID', 'MANUAL', 'scope-test');
SQL
n=$(psql -U systivra_app -tA -c "SET app.project_id='$PID'; SELECT count(*) FROM corpus.document;" | tail -1)
[ "$n" = "1" ] && ok "自プロジェクトの corpus.document が見える" || no "corpus の RLS が効いていない（${n:-空} 件）"
n=$(psql -U systivra_app -tA -c "SELECT count(*) FROM corpus.document;" | tail -1)
[ "$n" = "0" ] && ok "未設定時は corpus も 0 件" || no "未設定時に corpus が見える（${n:-空} 件）"

resolved=$(psql -tAc "SELECT core.project_of('document', 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa');" | tr -d ' ')
[ "$resolved" = "$PID" ] && ok "core.project_of が corpus を解決する" || no "project_of の解決先が違う（${resolved:-空}）"

say "== 監査ログ分区 =="
n=$(psql -tAc "SELECT count(*) FROM pg_inherits WHERE inhparent='core.audit_log'::regclass;")
[ "${n:-0}" -ge 12 ] && ok "月次分区が $n 個ある" || no "分区が足りない（${n:-0} 個）"

# 保持期間は**分区 DROP** で実現する（追記専用を崩さない）。
psql -q -c "CREATE TABLE core.audit_log_202001 PARTITION OF core.audit_log
  FOR VALUES FROM ('2020-01-01') TO ('2020-02-01');" 2>/dev/null
dropped=$(psql -tAc "SELECT (core.maintain_audit_partitions(12, 0)->'dropped') ? 'audit_log_202001';")
[ "$dropped" = "t" ] && ok "期限切れ分区を落とせる" || no "期限切れ分区が落ちない（${dropped:-空}）"
n=$(psql -tAc "SELECT count(*) FROM pg_class c JOIN pg_namespace ns ON ns.oid=c.relnamespace
  WHERE ns.nspname='core' AND c.relname='audit_log_202001';")
[ "$n" = "0" ] && ok "分区が実際に消えている" || no "分区が残っている（$n）"
# retention=0 は「消さない」。既定で過去を消し始めないことの検査。
psql -q -c "CREATE TABLE core.audit_log_202001 PARTITION OF core.audit_log
  FOR VALUES FROM ('2020-01-01') TO ('2020-02-01');" 2>/dev/null
kept=$(psql -tAc "SELECT core.maintain_audit_partitions(0, 0)->'dropped' = '[]'::jsonb;")
[ "$kept" = "t" ] && ok "retention=0 なら何も消さない" || no "retention=0 でも消している"
psql -q -c "DROP TABLE core.audit_log_202001;" 2>/dev/null

# 破壊的な関数は app から呼べない。
if psql -U systivra_app -q -c "SELECT core.maintain_audit_partitions(1,0);" >/dev/null 2>&1; then
  no "app が監査分区を操作できてしまう"
else
  ok "監査分区の操作は app から呼べない"
fi

say "== SET LOCAL 残留（接続再利用）=="
# 同じ接続で「スコープ付き → コミット → スコープ無し」を続けて実行する。
# SET LOCAL はコミット時に「未設定」ではなく空文字へ戻るため、NULLIF が無いと
# ''::uuid で落ちる。接続プールでは必ず起きる。
out=$(psql -U systivra_app -tA \
  -c "BEGIN; SELECT set_config('app.project_id', '$PID', true); COMMIT;" \
  -c "SELECT count(*) FROM core.project;" 2>&1)
last=$(printf '%s\n' "$out" | tail -1)
[ "$last" = "0" ] && ok "コミット後の未スコープ参照が落ちない（0 件）" || no "SET LOCAL 残留で失敗（$last）"

say "== 冪等キー =="
if psql -q -c "INSERT INTO core.job (project_id,kind,status,idempotency_key,input) VALUES ('$PID','PDF_PARSE','QUEUED','k1','{}');" >/dev/null 2>&1; then
  no "同じ idempotency_key で二重登録できてしまう"
else
  ok "同じ idempotency_key は拒否される"
fi

say "== graph_meta =="
n=$(psql -tAc "SELECT count(*) FROM graph_meta.entity_type t JOIN graph_meta.ontology_version v ON v.id=t.ontology_version_id WHERE v.version='v1';")
[ "$n" = "56" ] && ok "ontology v1 の実体型は 56" || no "実体型が違う（${n:-0}）"

n=$(psql -tAc "SELECT count(*) FROM graph_meta.relation_type t JOIN graph_meta.ontology_version v ON v.id=t.ontology_version_id WHERE v.version='v1';")
[ "$n" = "27" ] && ok "ontology v1 の関係型は 27" || no "関係型が違う（${n:-0}）"

n=$(psql -tAc "SELECT count(*) FROM information_schema.columns WHERE table_schema='graph_meta' AND table_name='relationship' AND column_name='projection_seq';")
[ "$n" = "1" ] && ok "relationship.projection_seq がある" || no "relationship.projection_seq が無い"

n=$(psql -tAc "SELECT count(*) FROM pg_class WHERE relnamespace='graph_meta'::regnamespace AND relrowsecurity;")
[ "${n:-0}" -ge 4 ] && ok "graph_meta の $n 表で RLS 有効" || no "graph_meta の RLS が足りない（${n:-0}）"

if psql -U systivra_app -q -c "SELECT 1 FROM graph_meta.entity LIMIT 1;" >/dev/null 2>&1; then
  ok "app は graph_meta を読める（未スコープは 0 件）"
else
  no "app が graph_meta を読めない"
fi

say "== 監査ログのパーティション権限 =="
n=$(psql -tAc "SELECT count(*) FROM pg_partition_tree('core.audit_log'::regclass) p
                WHERE EXISTS (
                  SELECT 1 FROM (VALUES ('systivra_app'), ('systivra_worker'), ('systivra_scheduler')) AS roles(role)
                   WHERE has_table_privilege(roles.role, p.relid, 'UPDATE,DELETE,TRUNCATE'));")
[ "$n" = 0 ] && ok "監査ログと子パーティションは追記専用" || no "監査の変更権限が残存"
say "== 保全した旧スキーマへの稼働ロール権限 =="
for schema in code impact test ai; do
  [ "$(psql -tAc "SELECT to_regnamespace('$schema') IS NOT NULL;")" = t ] \
    && ok "$schema を保全" || no "$schema が見つからない"
  for role in systivra_app systivra_worker systivra_scheduler; do
    [ "$(psql -tAc "SELECT has_schema_privilege('$role', '$schema', 'USAGE');")" = f ] \
      && ok "$role は $schema を利用しない" || no "$role に $schema の権限がある"
  done
done
if [ "$(psql -tAc "SELECT to_regclass('core.audit_delivery_receipt') IS NOT NULL;")" = t ]; then
  n=$(psql -tAc "SELECT has_table_privilege('systivra_scheduler','core.audit_delivery_receipt','INSERT')
         AND has_table_privilege('systivra_scheduler','core.audit_log','SELECT')
         AND NOT has_table_privilege('systivra_scheduler','core.audit_delivery_receipt','DELETE')
         AND NOT has_table_privilege('systivra_app','core.audit_delivery_receipt','SELECT');")
  [ "$n" = t ] && ok "監査転送の権限を分離" || no "監査転送の権限が不正"
fi

say "== sso =="
n=$(psql -tAc "SELECT count(*) FROM pg_constraint
  WHERE conrelid='core.external_identity'::regclass AND contype='u';")
[ "$n" = "2" ] && ok "external_identity の一意制約が 2 個ある" || no "external_identity の一意制約が足りない（${n:-0}）"

uid=$(psql -tAc "WITH ins AS (
  INSERT INTO core.app_user (login_id, display_name)
  VALUES ('sso-user','SSO User') RETURNING id
) SELECT id FROM ins;" | tr -d ' ')
psql -q >/dev/null <<SQL
INSERT INTO core.external_identity (user_id, provider, subject)
VALUES ('$uid', 'https://idp.example.test', 'subject-1');
SQL
n=$(psql -U systivra_app -tAc "SELECT count(*) FROM core.external_identity WHERE subject='subject-1';" | tail -1)
[ "$n" = "1" ] && ok "app は external_identity を読める" || no "app が external_identity を読めない（${n:-0}）"

n=$(psql -tAc "SELECT count(*) FROM pg_class
  WHERE relname='external_identity' AND relrowsecurity;")
[ "$n" = "0" ] && ok "external_identity は RLS 対象外（認証前参照）" || no "external_identity に RLS が付いている"

say "== session =="
n=$(psql -tAc "SELECT has_table_privilege('systivra_app','core.session','INSERT');")
[ "$n" = "t" ] && ok "app は session を発行できる" || no "app が session を発行できない"
n=$(psql -tAc "SELECT count(*) FROM pg_constraint
  WHERE conrelid='core.session'::regclass AND contype='f';")
[ "$n" = "1" ] && ok "session は app_user を参照する" || no "session の FK が無い"
n=$(psql -tAc "SELECT count(*) FROM pg_class
  WHERE relname='session' AND relrowsecurity;")
[ "$n" = "0" ] && ok "session は RLS 対象外（認証中参照）" || no "session に RLS が付いている"
n=$(psql -tAc "SELECT count(*) FROM information_schema.columns
  WHERE table_schema='core' AND table_name='session'
    AND column_name IN ('provider','subject','idp_sid');")
[ "$n" = "3" ] && ok "session に IdP 紐付け列がある" || no "session の IdP 紐付け列が足りない（$n）"

if [ "$(psql -tAc "SELECT to_regclass('graph_meta.kb_entity') IS NOT NULL;")" = t ]; then
  psql -X -q -f "$ROOT/tests/kb-graph.sql"
  if [ "$(psql -tAc "SELECT EXISTS (SELECT 1 FROM information_schema.columns
    WHERE table_schema='graph_meta' AND table_name='ontology_version' AND column_name='project_id');")" = t ]; then
    psql -X -q -f "$ROOT/tests/graph-scope.sql"
    ok "オントロジーをプロジェクト別に隔離"
  fi
  ok "知識庫の Graph と旧データを分離"
fi

say "== extensions =="
n=$(psql -tAc "SELECT count(*) FROM pg_extension
  WHERE extname NOT IN ('plpgsql','vector','pg_trgm');")
[ "$n" = "0" ] && ok "拡張は plpgsql / vector / pg_trgm だけ" || no "許可外の拡張がある（$n）"
n=$(psql -tAc "SELECT count(*) FROM pg_indexes
  WHERE schemaname='graph_meta' AND indexname='entity_name_trgm';")
[ "$n" = "1" ] && ok "graph_meta.entity に trigram 索引がある" || no "entity_name_trgm が無い"

echo
if [ "$FAIL" -eq 0 ]; then
  printf '\033[32m全て通過\033[0m\n'
else
  printf '\033[31m失敗あり\033[0m\n'
  exit 1
fi
