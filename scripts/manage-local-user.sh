#!/usr/bin/env bash
# ローカル専用利用者を管理する。管理者だけが実行できる DB 関数へ 1 件ずつ渡す。
set -euo pipefail
set +x
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
usage() {
  echo "usage: $0 (--compose|--database) (create|add|remove|reset|deactivate) <login> <workspace-code> <project-code> [VIEWER|TESTER|DEVELOPER|ARCHITECT]" >&2
  exit 2
}
[ "$#" -eq 5 ] || [ "$#" -eq 6 ] || usage
for code in "$3" "$4" "$5"; do
  [[ "$code" =~ ^[a-zA-Z0-9][a-zA-Z0-9._@+-]{0,95}$ ]] || usage
done
op="$2"
role=""
case "$op" in
  create|add)
    role="${6-VIEWER}"
    [[ "$role" =~ ^(VIEWER|TESTER|DEVELOPER|ARCHITECT)$ ]] || usage ;;
  reset|deactivate|remove) [ "$#" -eq 5 ] || usage ;;
  *) usage ;;
esac
case "$1" in
  --compose)
    db=(docker compose exec -T db psql -U postgres -d systivra)
    hasher=(docker compose exec -T api /usr/local/bin/fumishiru-hash-password)
    ;;
  --database)
    : "${PGHOST:?Set PGHOST}" "${PGPORT:?Set PGPORT}" "${PGUSER:?Set PGUSER}" "${PGDATABASE:?Set PGDATABASE}"
    db=(psql)
    if command -v fumishiru-hash-password >/dev/null; then
      hasher=(fumishiru-hash-password)
    else
      hasher=(cargo run --locked --quiet -p app --example hash_password)
    fi
    ;;
  *) usage ;;
esac

hash=""
if [ "$op" = create ] || [ "$op" = reset ]; then
  if [ -t 0 ]; then
    IFS= read -rs -p '新しいパスワード（12 文字以上）: ' password; echo >&2
    IFS= read -rs -p '再入力: ' confirmation; echo >&2
    [ "$password" = "$confirmation" ] || { echo "パスワードが一致しません" >&2; exit 1; }
    unset confirmation
  else
    IFS= read -r password || [ -n "$password" ]
  fi
  hash="$(printf '%s\n' "$password" | "${hasher[@]}")"
  unset password
  [[ "$hash" =~ ^\$argon2id\$[A-Za-z0-9=,/$+]+$ ]] || { echo "Argon2id ハッシュ取得失敗" >&2; exit 1; }
fi

# ハッシュをコマンド引数にも SQL 文にも埋め込まない。完了時に監査の trace_id だけ返す。
{
  cat <<'SQL'
BEGIN;
SET LOCAL lock_timeout = '5s';
SET LOCAL statement_timeout = '30s';
CREATE TEMP TABLE local_input (digest text) ON COMMIT DROP;
COPY pg_temp.local_input FROM STDIN;
SQL
  printf '%s\n' "$hash"
  cat <<'SQL'
\.
SELECT core.manage_local_user(:'op',:'ws',:'project',:'login',NULLIF(:'role',''),NULLIF(digest,''))
  AS event_id FROM pg_temp.local_input \gset
COMMIT;
\echo 完了 trace_id=:event_id
SQL
} | "${db[@]}" -Xq -v ON_ERROR_STOP=1 -v VERBOSITY=terse \
    -v op="$op" -v login="$3" -v ws="$4" -v project="$5" -v role="$role"
