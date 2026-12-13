#!/usr/bin/env bash
# 初回専用。既存利用者や所属を変更しない。パスワードは引数・環境変数で渡さない。
set -euo pipefail
set +x
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
usage() {
  echo "usage: $0 (--compose|--database) <login> <workspace-code> <project-code>" >&2
  exit 2
}
[ "$#" = 4 ] || usage
for code in "$2" "$3" "$4"; do
  [[ "$code" =~ ^[a-zA-Z0-9][a-zA-Z0-9._@+-]{0,95}$ ]] || usage
done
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
if [ -t 0 ]; then
  IFS= read -rs -p '初回 OWNER パスワード（12 文字以上）: ' password; echo >&2
  IFS= read -rs -p '再入力: ' confirmation; echo >&2
  [ "$password" = "$confirmation" ] || { echo "パスワードが一致しません" >&2; exit 1; }
  unset confirmation
else
  IFS= read -r password || [ -n "$password" ]
fi
hash="$(printf '%s\n' "$password" | "${hasher[@]}")"
unset password
[[ "$hash" =~ ^\$argon2id\$[A-Za-z0-9=,/$+]+$ ]] || { echo "Argon2id ハッシュ取得失敗" >&2; exit 1; }
# ハッシュも psql の引数に含めない。空の DB にだけ一括で作成する。
{
  printf '\\set owner_hash %s\n' "$hash"
  cat <<'SQL'
BEGIN;
SET LOCAL lock_timeout = '5s';
SET LOCAL row_security = off;
LOCK TABLE core.workspace, core.app_user, core.project, core.project_member IN SHARE ROW EXCLUSIVE MODE;
DO $$
BEGIN
  IF current_setting('server_version_num')::int / 10000 <> 16
     OR to_regclass('graph_meta.kb_entity') IS NULL OR to_regclass('corpus.parse_stage') IS NULL THEN
    RAISE EXCEPTION '初期化済みの PG16 知識庫が必要です';
  END IF;
  IF EXISTS (SELECT FROM core.workspace) OR EXISTS (SELECT FROM core.app_user)
     OR EXISTS (SELECT FROM core.project) OR EXISTS (SELECT FROM core.project_member) THEN
    RAISE EXCEPTION '登録済みの環境です。変更しません';
  END IF;
END $$;
INSERT INTO core.workspace(code,name) VALUES (:'workspace',:'workspace') RETURNING id AS ws_id \gset
INSERT INTO core.project(workspace_id,code,name,source_kind)
  VALUES (:'ws_id',:'project',:'project','DIR') RETURNING id AS project_id \gset
INSERT INTO core.app_user(login_id,display_name,password_hash)
  VALUES (:'login',:'login',:'owner_hash') RETURNING id AS user_id \gset
INSERT INTO core.project_member(project_id,user_id,role) VALUES (:'project_id',:'user_id','OWNER');
COMMIT;
SQL
} | "${db[@]}" -Xq -v ON_ERROR_STOP=1 -v login="$2" -v workspace="$3" -v project="$4"
printf '初回 OWNER 登録完了: %s / %s / %s\n' "$2" "$3" "$4"
