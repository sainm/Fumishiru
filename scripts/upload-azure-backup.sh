#!/usr/bin/env bash
# BACKUP_UPLOAD_CMD 用。世代の中身を先に転送し、照合後に manifest を最後に公開する。
set -euo pipefail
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
for name in db.pgdump originals.tar.gz counts.tsv manifest.json; do
  args=(--account-name "$BACKUP_AZURE_ACCOUNT" --container-name "$BACKUP_AZURE_CONTAINER"
        --auth-mode login --name "$generation/$name" --only-show-errors --output none)
  az storage blob upload "${args[@]}" --file "$dir/$name" --overwrite false
  az storage blob download "${args[@]}" --file "$tmp/$name"
  cmp "$dir/$name" "$tmp/$name"
done
