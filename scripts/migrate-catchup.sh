#!/usr/bin/env bash
# 管理者で既存 DB に未適用の DDL を適用し、権限を更新する。起動中の API/worker
# と別の移行を止め、バックアップ取得後に実行すること。
set -euo pipefail

DB="${1:-}"
ADOPT="${2:-}"
if [ -z "$DB" ] || [ "$#" -gt 2 ] ||
   [[ -n "$ADOPT" && ! "$ADOPT" =~ ^--adopt-legacy-through=(031|033|035|036)$ ]]; then
  echo "usage: $0 <database> [--adopt-legacy-through=031|033|035|036]" >&2
  exit 2
fi

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MIGRATIONS="${MIGRATIONS_DIR:-$ROOT/migrations}"
export PGDATABASE="$DB"
"$ROOT/scripts/verify-pg16.sh" "$DB"

psql_strict() { psql -X -v ON_ERROR_STOP=1 "$@"; }
query() { psql_strict -tAc "$1"; }
has_table() { [ "$(query "SELECT to_regclass('$1') IS NOT NULL;")" = t ]; }
applied() {
  psql_strict -tA -v migration_name="$1" <<'SQL'
SELECT EXISTS (SELECT 1 FROM core.schema_migration WHERE filename = :'migration_name');
SQL
}
reject_legacy() {
  echo "移行記録のない既存 DDL を検出しました。自動で再実行・適用済み扱いにはしません。" >&2
  echo "バックアップと実際の適用履歴を確認し、最後まで適用済みの版を --adopt-legacy-through で指定してください。" >&2
  exit 1
}

if ! has_table 'core.project'; then
  [ -z "$ADOPT" ] || { echo "空 DB に既存版を採用できません。" >&2; exit 1; }
  MIGRATIONS_DIR="$MIGRATIONS" "$ROOT/deployment/postgres/init/10-apply-migrations.sh"
  psql_strict -q -1 -f "$ROOT/deployment/postgres/roles.sql"
  exit 0
fi

# 従来の Compose init にはファイルの台帳記録がなかった。既存オブジェクトから
# 完全な履歴を推測せず、運用者の明示確認と代表的な DDL の一致を要求する。
has_033="$(query "SELECT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'graph_meta' AND table_name = 'ontology_version' AND column_name = 'based_on');")"
has_035="$(query "SELECT to_regclass('corpus.retrieval_run') IS NOT NULL AND to_regclass('corpus.retrieval_stage') IS NOT NULL;")"
any_035="$(query "SELECT to_regclass('corpus.retrieval_run') IS NOT NULL OR to_regclass('corpus.retrieval_stage') IS NOT NULL;")"
has_036="$(query "SELECT to_regclass('corpus.chunk_relation') IS NOT NULL;")"
if [ -n "$ADOPT" ]; then
  cutoff="${ADOPT#*=}"
  has_031="$(query "SELECT to_regprocedure('core.request_job_cancel(uuid)') IS NOT NULL;")"
  if [ "$has_031" != t ] ||
     { [[ "$cutoff" < 033 ]] && [ "$has_033" = t ]; } ||
     { [[ "$cutoff" > 031 ]] && [ "$has_033" != t ]; } ||
     { [[ "$cutoff" < 035 ]] && [ "$any_035" = t ]; } ||
     { [[ "$cutoff" > 033 ]] && [ "$has_035" != t ]; } ||
     { [[ "$cutoff" < 036 ]] && [ "$has_036" = t ]; } ||
     { [[ "$cutoff" = 036 ]] && [ "$has_036" != t ]; }; then
    echo "指定した既存版 $cutoff と DB の DDL が一致しません。変更せず停止します。" >&2
    exit 1
  fi
  # Adopt the verified legacy baseline in one transaction, never a partial ledger.
  adoption=(-f "$MIGRATIONS/032_schema_migration.sql")
  for migration in "$MIGRATIONS"/*.sql; do
    name="$(basename "$migration")"
    [[ "$name" =~ ^[0-9]{3}_[[:alnum:]_]+[.]sql$ ]] || exit 1
    [[ "${name%%_*}" > "$cutoff" ]] || adoption+=(-c "INSERT INTO core.schema_migration(filename) VALUES ('$name') ON CONFLICT DO NOTHING")
  done
  psql_strict -q -1 "${adoption[@]}"
  echo "運用者が確認した $cutoff までを記録しました。"
else
  has_table 'core.schema_migration' || reject_legacy
  if { [ "$has_033" = t ] && [ "$(applied '033_ontology_based_on.sql')" != t ]; } ||
     { [ "$any_035" = t ] && { [ "$has_035" != t ] || [ "$(applied '035_retrieval_run.sql')" != t ]; }; } ||
     { [ "$has_036" = t ] && [ "$(applied '036_chunk_relation.sql')" != t ]; }; then
    reject_legacy
  fi
fi

baseline="$(applied '000_baseline')"
for migration in "$MIGRATIONS"/*.sql; do
  name="$(basename "$migration")"
  number="${name%%_*}"
  if [ "$(applied "$name")" = t ] || { [ "$baseline" = t ] && [[ ! "$number" > 031 ]]; }; then
    continue
  fi
  echo "適用: $name"
  # DDL と台帳更新を同じトランザクションに置く。失敗時は両方ロールバックする。
  psql_strict -q -1 -f "$migration" -v migration_name="$name" -f - <<'SQL'
INSERT INTO core.schema_migration (filename) VALUES (:'migration_name');
SQL
done
psql_strict -q -1 -f "$ROOT/deployment/postgres/roles.sql"
echo "未適用のマイグレーションと権限設定を適用しました。"
