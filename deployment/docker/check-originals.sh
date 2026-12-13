#!/bin/sh
# Read-only. A writable mount and a capacity margin are admission requirements,
# not grounds for turning off search or removing a running API from service.
set -eu
fail() { echo "原本領域: $1" >&2; exit 1; }
root="${FUMISHIRU_DATA_DIR:?}"
reserve="${FUMISHIRU_MIN_FREE_MIB:-128}"
case "$reserve" in 0*|*[!0-9]*|'') fail '空き容量の指定を確認してください' ;; esac
[ "$reserve" -gt 0 ] && [ "$reserve" -le 2147483647 ] || fail '空き容量の指定を確認してください'
[ -d "$root" ] && [ -r "$root" ] && [ -x "$root" ] && [ ! -L "$root" ] ||
  fail 'マウントまたは参照権限を確認してください'
if [ -n "${FUMISHIRU_VOLUME_ID:-}" ]; then
  marker="$root/.fumishiru-volume-id"
  [ -f "$marker" ] && [ ! -L "$marker" ] && [ -r "$marker" ] &&
    [ "$(cat "$marker")" = "$FUMISHIRU_VOLUME_ID" ] || fail '原本ボリューム識別子が一致しません'
fi
if [ -e "$root/raw" ] || [ -L "$root/raw" ]; then
  [ -d "$root/raw" ] && [ -r "$root/raw" ] && [ -x "$root/raw" ] &&
    [ ! -L "$root/raw" ] || fail 'raw の参照権限を確認してください'
fi
# Liveness and retrieval do not require write permission. Admission/doctor does.
if [ "${1:-}" = "--readable" ]; then exit 0; fi
[ -w "$root" ] && { [ ! -e "$root/raw" ] || [ -w "$root/raw" ]; } || fail '書き込み権限を確認してください'
free=$(df -Pk "$root" 2>/dev/null | awk 'NR==2 {print $4}')
[ "${free:-0}" -ge "$((reserve * 1024))" ] || fail '空き容量が不足しています'
case "${1:-}" in
  "") exit 0 ;;
  --samples) ;;
  *) exit 2 ;;
esac
# Receive keys by stdin, not argv/logs. Hash at each runtime UID; never follow a link.
while IFS='|' read -r size sha encoded; do
  key=$(printf '%s' "$encoded" | base64 -d) || fail '原本キーの形式が不正です'
  case "$key" in raw/?*) ;; *) fail '原本キーの形式が不正です' ;; esac
  path="$root/$key"
  [ -f "$path" ] && [ -r "$path" ] && [ "$(realpath -e "$path" 2>/dev/null)" = "$path" ] ||
    fail '対象版の原本が見つかりません'
  [ "$(stat -c %s "$path" 2>/dev/null)" = "$size" ] || fail '対象版のサイズが一致しません'
  actual=$(sha256sum < "$path")
  [ "${actual%% *}" = "$sha" ] || fail '対象版のハッシュが一致しません'
done
