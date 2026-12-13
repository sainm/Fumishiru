#!/usr/bin/env bash
# v2: PG 全体とアプリデータを照合してから、完了した世代だけを公開する。
set -euo pipefail
umask 077
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DB="${PGDATABASE:-systivra}"
DATA_DIR="${FUMISHIRU_DATA_DIR:-${SYSTIVRA_DATA_DIR:-$ROOT/data}}"
BACKUP_ROOT="${BACKUP_ROOT:-$ROOT/backups}"
CHECK="$ROOT/scripts/backup_integrity.py"
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
GIT_REV="$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || true)"

[ -d "$DATA_DIR" ] || { echo "原本ディレクトリがありません: $DATA_DIR" >&2; exit 1; }
mkdir -p "$BACKUP_ROOT"
python3 - "$DATA_DIR" "$BACKUP_ROOT" <<'PY'
import sys
from pathlib import Path
data, root = [Path(x).resolve() for x in sys.argv[1:]]
if root.is_relative_to(data) or data.is_relative_to(root):
    sys.exit("原本とバックアップには重複しないディレクトリを指定してください")
PY
DIR="$(mktemp -d "$BACKUP_ROOT/.pending.XXXXXXXX")"
trap 'if [ -n "$DIR" ]; then rm -rf -- "$DIR"; fi' EXIT
# 受付中だけは新しい DB スナップショットから再試行する。原本は確定した参照一覧で収集する。
python3 "$CHECK" capture "$DIR" --database "$DB" --data "$DATA_DIR" \
  --retries "${BACKUP_PREFLIGHT_RETRIES:-3}" --delay "${BACKUP_PREFLIGHT_DELAY_SEC:-30}"
flags=()
if [ -n "${BACKUP_ENCRYPTION_KEY:-}" ]; then
  for file in "$DIR/db.pgdump" "$DIR/originals.tar.gz"; do
    openssl enc -aes-256-cbc -salt -pbkdf2 -pass env:BACKUP_ENCRYPTION_KEY -in "$file" -out "$file.enc"
    mv "$file.enc" "$file"
  done
  flags+=(--encrypted)
fi
python3 "$CHECK" seal "$DIR" --database "$DB" --data "$DATA_DIR" --git-rev "$GIT_REV" ${flags[@]+"${flags[@]}"}
FINAL="$BACKUP_ROOT/$STAMP"
python3 - "$DIR" "$FINAL" <<'PY'
import os, sys
if os.path.exists(sys.argv[2]):
    sys.exit("同時刻のバックアップが既にあります")
os.rename(sys.argv[1], sys.argv[2])
PY
DIR=""
echo "manifest: $FINAL/manifest.json"
if [ -n "${BACKUP_UPLOAD_CMD:-}" ]; then
  # 1 世代 = 1 ディレクトリ。コマンド文字列を評価せず引数を 1 個だけ渡す。
  "$BACKUP_UPLOAD_CMD" "$FINAL"
fi
if [ "${BACKUP_RETENTION_DAYS:-0}" -gt 0 ]; then
  python3 - "$BACKUP_ROOT" "$BACKUP_RETENTION_DAYS" "$FINAL" <<'PY'
import json, re, shutil, sys, time
from pathlib import Path
root, days, current = sys.argv[1:]
for path in Path(root).iterdir():
    if not re.fullmatch(r"[0-9]{8}T[0-9]{6}Z", path.name) or path.is_symlink() or path == Path(current):
        continue
    try:
        info = json.loads((path / "manifest.json").read_text())
    except (OSError, ValueError):
        continue
    if info.get("format_version") == 2 and path.stat().st_mtime < time.time() - int(days)*86400:
        shutil.rmtree(path)
PY
fi
