#!/usr/bin/env bash
# 照合対象は直近の現行版 3 件まで。全件検証はバックアップ/復旧訓練で別途行う。
set -euo pipefail
mode="${1:-dev}"
shift || exit 2
compose=(docker compose "$@")
fail() { echo "原本領域: $1" >&2; exit 1; }
source_path() {
  local id
  id="$("${compose[@]}" ps -q "$1")" || return 1
  [ -n "$id" ] || return 1
  docker inspect --format '{{range .Mounts}}{{if and (eq .Destination "/data") .RW}}{{.Source}}{{end}}{{end}}' "$id"
}
api="$(source_path api)" || fail 'API が未起動です'
worker="$(source_path worker)" || fail 'worker が未起動です'
[ -n "$api" ] && [ "$api" = "$worker" ] || fail 'API と worker の共有マウントを確認してください'
case "$mode" in
  dev) db=("${compose[@]}" exec -T db psql -U postgres -d systivra) ;;
  production)
    : "${PGHOST:?}" "${PGPORT:?}" "${PGUSER:?}" "${PGDATABASE:?}" "${FUMISHIRU_PG_HOST:?}"
    [ "$PGHOST" = "$FUMISHIRU_PG_HOST" ] && [ "$PGPORT" = 5432 ] &&
      [ "$PGDATABASE" = systivra ] && [ "${PGSSLMODE:-}" = verify-full ] ||
      fail '本番用 PG 接続先と TLS 設定を確認してください'
    unset PGHOSTADDR PGSERVICE PGSERVICEFILE PGOPTIONS
    db=(psql -w)
    ;;
  *) exit 2 ;;
esac
samples="$("${db[@]}" -XqAt -v ON_ERROR_STOP=1 <<'SQL'
BEGIN READ ONLY;
SET LOCAL row_security = off;
SET LOCAL statement_timeout = '15s';
SELECT r.file_size, encode(r.content_hash,'hex'),
       replace(encode(convert_to(r.object_key,'UTF8'),'base64'), E'\n', '')
  FROM corpus.document d
  JOIN corpus.document_revision r ON r.id=d.current_revision_id AND r.document_id=d.id
  JOIN core.project p ON d.project_id=p.id
 WHERE d.deleted_at IS NULL AND p.deleted_at IS NULL
 ORDER BY r.acquired_at DESC, r.id LIMIT 3;
COMMIT;
SQL
)" || fail 'PG の全プロジェクト参照権限と原本一覧を確認してください'
for service in api worker; do
  if [ -n "$samples" ]; then
    printf '%s\n' "$samples" | "${compose[@]}" exec -T "$service" fumishiru-check-originals --samples ||
      fail "$service で原本照合に失敗しました"
  else
    "${compose[@]}" exec -T "$service" fumishiru-check-originals || fail "$service の準備が未完了です"
  fi
done
if [ -z "$samples" ]; then
  echo "原本領域: 共有・権限・容量 OK、現行版なし（原本未照合）"
else
  echo "原本領域: 共有・権限・容量と現行版 $(printf '%s\n' "$samples" | wc -l | tr -d ' ') 件の照合 OK"
fi
