# Source from isolated verification scripts only. Never adopt or clean up an existing DB.
TEST_DB_OID=""
dispose_test_db() {
  [ -n "$TEST_DB_OID" ] || return 0
  local current
  current="$(psql -XqAt -v ON_ERROR_STOP=1 -d postgres -c "SELECT oid FROM pg_database WHERE datname='$DB'")" || return 0
  if [ "$current" = "$TEST_DB_OID" ]; then
    psql -Xq -v ON_ERROR_STOP=1 -d postgres -c "DROP DATABASE $DB" || echo "テスト DB の削除に失敗: $DB" >&2
  else
    echo "作成時と異なる DB は削除しません: $DB" >&2
  fi
}
create_test_db() {
  case "${PGHOST:-}" in localhost|127.0.0.1|::1|/*) ;; *) echo "隔離したローカル PGHOST を明示してください" >&2; return 1 ;; esac
  [ -z "${PGSERVICE:-}${PGHOSTADDR:-}" ] || { echo "接続先の上書きを解除してください" >&2; return 1; }
  "$ROOT/scripts/verify-pg16.sh" postgres
  DB="systivra_${1}_$(openssl rand -hex 12)"
  [[ "$DB" =~ ^systivra_(verify|upgrade)_[a-f0-9]{24}$ ]] || return 1
  psql -Xq -v ON_ERROR_STOP=1 -d postgres -c "CREATE DATABASE $DB" || return 1
  local oid
  oid="$(psql -XqAt -v ON_ERROR_STOP=1 -d postgres -c "SELECT oid FROM pg_database WHERE datname='$DB'")" || return 1
  [[ "$oid" =~ ^[0-9]+$ ]] || return 1
  TEST_DB_OID="$oid"
  export PGDATABASE="$DB"
}
