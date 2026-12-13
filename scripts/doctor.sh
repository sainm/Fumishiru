#!/usr/bin/env bash
# 読み取り専用の開発 Compose 診断。秘密値・DB 接続文字列・原本パスは表示しない。
set -euo pipefail
cd "$(dirname "$0")/.."
compose=(docker compose -f docker-compose.yml)
case "${1:-}" in
  --graph) compose+=(-f docker-compose.graph.yml) ;;
  "") ;;
  *) echo "usage: scripts/doctor.sh [--graph]" >&2; exit 2 ;;
esac
if ! "${compose[@]}" config --quiet >/dev/null 2>&1; then
  echo "設定を確認: Docker Compose、.env の SESSION_SECRET、投影時の NEO4J_PASSWORD を確認してください" >&2
  exit 1
fi
fail=0
check() {
  local id state
  id="$("${compose[@]}" ps -q "$1" 2>/dev/null)" || id=
  state=stopped
  if [ -n "$id" ]; then
    state="$(docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{else}}{{.State.Status}}{{end}}' "$id")" || state=unknown
  fi
  if [ "$state" = healthy ]; then
    echo "$1: OK"
  else
    echo "$1: $state — $2"
    if [ "$1" != neo4j ]; then fail=1; fi
  fi
}
check db 'PG16・拡張・移行・権限を確認。ボリュームは削除しないでください'
check api 'DB と API の接続、署名鍵、/readyz を確認してください'
check worker '取り込み停止の可能性。scheduler の権限と worker のログを確認してください'
check web 'API 起動後に Web を再確認してください'
if [ "${1:-}" = --graph ]; then
  check neo4j '投影の状態を確認。PG の文書構造は引き続き使用できます'
fi
if [ "$fail" = 0 ]; then
  if ! curl --noproxy '*' -fsS --max-time 4 http://127.0.0.1:3000/ >/dev/null ||
     ! curl --noproxy '*' -fsS --max-time 4 http://127.0.0.1:8080/readyz >/dev/null; then
    echo 'ホストから接続できません。公開ポート 3000・8080 を確認してください' >&2
    exit 1
  fi
  ./scripts/doctor-storage.sh dev "${compose[@]:2}"
  echo '準備完了: http://localhost:3000 — 新規環境のみ初回 OWNER を登録してください'
fi
exit "$fail"
