#!/usr/bin/env bash
# BACKUP_UPLOAD_CMD 用。世代の中身を先に転送し、照合後に manifest を最後に公開する。
set -euo pipefail
umask 077
[ "$#" = 1 ] || exit 2
: "${BACKUP_AZURE_ACCOUNT:?Set BACKUP_AZURE_ACCOUNT}" "${BACKUP_AZURE_CONTAINER:?Set BACKUP_AZURE_CONTAINER}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dir="$1"
generation="$(basename "$dir")"
[[ "$generation" =~ ^[0-9]{8}T[0-9]{6}Z$ ]] || exit 2
[ "$(python3 "$ROOT/scripts/backup_integrity.py" preflight "$dir")" = 1 ] || {
  echo "オフサイト転送には暗号化が必要です" >&2; exit 1;
}
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
retries="${BACKUP_AZURE_RETRIES:-2}"
[[ "$retries" =~ ^[0-5]$ ]] || { echo "BACKUP_AZURE_RETRIES: 0～5" >&2; exit 2; }
common=(--account-name "$BACKUP_AZURE_ACCOUNT" --container-name "$BACKUP_AZURE_CONTAINER"
        --auth-mode login --only-show-errors)
# 送信後に応答を受け取れなくても、実在確認と再取得からやり直す。
# 既存の同名 Blob を成功扱いにできるのは、全バイトが一致する場合だけ。
for name in db.pgdump originals.tar.gz counts.tsv manifest.json; do
  [ -f "$dir/$name" ] && [ ! -L "$dir/$name" ] || exit 1
  args=("${common[@]}" --name "$generation/$name")
  verified=0
  for ((attempt=0; attempt<=retries; attempt++)); do
    if ((attempt > 0)); then
      echo "転送再確認: $generation/$name ($attempt/$retries)" >&2
      sleep $((2 ** attempt))
    fi
    exists="$(az storage blob exists "${args[@]}" --query exists --output tsv)" || continue
    case "$exists" in
      true|True) ;;
      false|False)
        az storage blob upload "${args[@]}" --file "$dir/$name" --output none \
          --overwrite false --if-none-match '*' || continue ;;
      *) echo "Blob の存在確認に失敗しました" >&2; exit 1 ;;
    esac
    # 次の試行は別ファイルとし、部分ダウンロードで容量を使い切らない。
    copy="$tmp/$name.$attempt"
    if ! az storage blob download "${args[@]}" --file "$copy" --output none; then
      rm -f -- "$copy"
      continue
    fi
    cmp -s "$dir/$name" "$copy" || {
      echo "同一世代の内容が不一致です。上書きせず中止: $generation/$name" >&2
      exit 1
    }
    verified=1
    break
  done
  [ "$verified" = 1 ] || { echo "転送未確認: $generation/$name" >&2; exit 1; }
done
echo "Azure verified generation=$generation verified_at=$(date -u +%FT%TZ)"
