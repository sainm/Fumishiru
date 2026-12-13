#!/usr/bin/env bash
# 初回起動時にマイグレーションを**ファイル名順に全部**当てる。
#
# 以前は docker-compose.yml に 1 ファイルずつ列挙していたため、
# 031〜033 の追加時に漏れ、`docker compose up` した DB だけ
# 列が足りない状態になっていた（列挙は必ず漏れる）。
# ここではディレクトリを丸ごと見るので、追加しても編集不要。
set -euo pipefail

# 既定はコンテナ内のパス。ローカル検証のときだけ差し替える。
MIGRATIONS_DIR="${MIGRATIONS_DIR:-/migrations}"
# 公式イメージの初期化対象を指定する。ローカル検証で指定済みの
# libpq 設定はそのまま優先する（既定 DB に誤って適用しない）。
if [ -z "${PGDATABASE:-}" ] && [ -n "${POSTGRES_DB:-}" ]; then
  export PGDATABASE="$POSTGRES_DB"
fi
if [ -z "${PGUSER:-}" ] && [ -n "${POSTGRES_USER:-}" ]; then
  export PGUSER="$POSTGRES_USER"
fi

if [ ! -d "$MIGRATIONS_DIR" ]; then
  echo "[init] $MIGRATIONS_DIR がマウントされていません" >&2
  exit 1
fi

# PG16 と拡張を検査してから書き込む。初回は全 DDL と台帳をまとめて確定する。
if [ -f /docker-entrypoint-initdb.d/10-apply-migrations.sh ] && [ -x /verify-pg16.sh ]; then
  preflight=/verify-pg16.sh
else
  preflight="$(dirname "$0")/../../../scripts/verify-pg16.sh"
fi
"$preflight" "${PGDATABASE:-postgres}"
args=()
records=()
for migration in "$MIGRATIONS_DIR"/*.sql; do
  [ -f "$migration" ] || continue
  name="$(basename "$migration")"
  [[ "$name" =~ ^[0-9]{3}_[[:alnum:]_]+[.]sql$ ]] || { echo "不正な移行ファイル名" >&2; exit 1; }
  args+=(-f "$migration")
  records+=(-c "INSERT INTO core.schema_migration(filename) VALUES ('$name') ON CONFLICT DO NOTHING")
done
[ "${#args[@]}" -gt 0 ] || { echo "移行ファイルがありません" >&2; exit 1; }
# 031 以前の旧版検証用フィクスチャにはまだ台帳がない。
if [ -f "$MIGRATIONS_DIR/032_schema_migration.sql" ]; then
  args+=("${records[@]}")
fi
psql -X -v ON_ERROR_STOP=1 -1 -q "${args[@]}"
echo "[init] applied $(("${#records[@]}" / 2)) migrations"
