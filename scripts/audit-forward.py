#!/usr/bin/env python3
"""監査ログを SIEM / Webhook へ転送する（送信先別の配信確認付き NDJSON）。

使い方:
  AUDIT_WEBHOOK_URL=https://siem.example/ingest \\
  AUDIT_WEBHOOK_SECRET=... \\
  PGHOST=localhost PGUSER=systivra_scheduler PGDATABASE=systivra \\
  python3 scripts/audit-forward.py --once

転送成功後に PostgreSQL に配信確認を記録する。カーソルファイルは運用表示専用。
旧形式からの初回移行は受信側の重複排除を確認して --replay-existing を指定する。
"""

import argparse
import hashlib
import hmac
import json
import os
import subprocess
import sys
import urllib.parse
import urllib.request
from pathlib import Path
from datetime import datetime

ROOT = Path(__file__).resolve().parent.parent
CURSOR = Path(os.environ.get("AUDIT_CURSOR_FILE", ROOT / "data/phase8/audit-cursor"))
DATABASE = os.environ.get("PGDATABASE", "systivra")
BATCH = int(os.environ.get("AUDIT_BATCH_SIZE", "100"))


def read_cursor() -> int:
    try:
        return int(CURSOR.read_text().strip() or "0")
    except FileNotFoundError:
        return 0


def write_cursor(value: int) -> None:
    CURSOR.parent.mkdir(parents=True, exist_ok=True)
    temporary = CURSOR.with_suffix(".tmp")
    temporary.write_text(f"{value}\n")
    os.replace(temporary, CURSOR)


def destination(url: str) -> str:
    # Do not persist webhook URLs (they can contain credentials).
    return hashlib.sha256(url.encode()).hexdigest()


def psql(sql: str, sink: str) -> list[str]:
    proc = subprocess.run(
        ["psql", "-X", "-d", DATABASE, "-qAt", "-v", "ON_ERROR_STOP=1",
         "-v", f"sink={sink}", "-v", f"batch={BATCH}"],
        input=sql, capture_output=True, text=True, check=True,
    )
    return [line for line in proc.stdout.split("\n") if line]


def replay_required(sink: str, cursor: int) -> bool:
    # A new destination must not silently inherit another sink's history, even
    # if the local display cursor disappeared during a host replacement.
    state = psql("""
        SELECT CASE
          WHEN EXISTS (SELECT 1 FROM core.audit_delivery_receipt WHERE sink_key = :'sink') THEN 'known'
          WHEN EXISTS (SELECT 1 FROM core.audit_delivery_receipt) THEN 'new'
          ELSE 'fresh'
        END;
    """, sink)
    return state != ["known"] and (bool(cursor) or state != ["fresh"])


PENDING = """
    FROM core.audit_log a
    WHERE NOT EXISTS (
        SELECT 1 FROM core.audit_delivery_receipt r
         WHERE r.sink_key = :'sink'
           AND (r.audit_id, r.occurred_at) = (a.id, a.occurred_at)
    )
"""


def backlog(sink: str) -> dict:
    # Include only queue metrics, never payloads, credentials or webhook URLs.
    sql = """
        SELECT json_build_object(
            'pending', count(*),
            'oldest_pending_at', min(a.occurred_at),
            'oldest_pending_seconds', extract(epoch FROM now() - min(a.occurred_at))::bigint
        )::text
    """ + PENDING + ";"
    return json.loads(psql(sql, sink)[0])


def fetch(sink: str) -> list[dict]:
    # Sequence numbers are NOT commit order. A later commit with a smaller
    # id must still be picked up even after newer IDs have been delivered.
    sql = """
        SELECT row_to_json(event)::text
          FROM (
            SELECT a.id, a.occurred_at, a.actor_type, a.actor_id, a.action,
                   a.target_type, a.target_id, a.result, a.trace_id, a.detail, a.project_id
          """ + PENDING + """
             ORDER BY a.id, a.occurred_at LIMIT :batch
          ) AS event;
    """
    return [json.loads(line) for line in psql(sql, sink)]


def acknowledge(sink: str, rows: list[dict]) -> None:
    # COPY only the database-issued event keys via stdin, never the payload.
    keys = "".join(
        f"{int(row['id'])}\t{datetime.fromisoformat(row['occurred_at']).isoformat()}\n"
        for row in rows
    )
    psql(
        """
        BEGIN;
        CREATE TEMP TABLE sent (id bigint, ts timestamptz) ON COMMIT DROP;
        COPY sent FROM STDIN;
""" + keys + "\\.\n" + """
        INSERT INTO core.audit_delivery_receipt (sink_key, audit_id, occurred_at)
            SELECT :'sink', id, ts FROM sent ON CONFLICT DO NOTHING;
        COMMIT;
        """,
        sink,
    )


class DirectOnly(urllib.request.HTTPRedirectHandler):
    """Only the URL for which we store delivery receipts may receive the batch."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def send(url: str, secret: str, rows: list[dict]) -> None:
    body = ("\n".join(json.dumps(row, ensure_ascii=False) for row in rows) + "\n").encode()
    request = urllib.request.Request(url, data=body, method="POST")
    request.add_header("Content-Type", "application/x-ndjson")
    signature = hmac.new(secret.encode(), body, hashlib.sha256).hexdigest()
    request.add_header("X-Systivra-Signature", f"sha256={signature}")
    with urllib.request.build_opener(DirectOnly).open(request, timeout=15) as response:
        if response.status >= 300:
            raise RuntimeError(f"webhook returned {response.status}")


def main() -> int:
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--once", dest="max_batches", action="store_const", const=1,
                      help="1 バッチだけ転送する")
    mode.add_argument("--max-batches", type=int, help="1 回で送信するバッチ数の上限")
    mode.add_argument("--status", action="store_true", help="転送せずに未確認件数と最古時刻を表示する")
    parser.add_argument("--replay-existing", action="store_true",
                        help="旧カーソルからの移行時に未確認の保有ログを再送する")
    args = parser.parse_args()
    if args.max_batches is not None and args.max_batches < 1:
        parser.error("--max-batches must be positive")
    if BATCH < 1:
        parser.error("AUDIT_BATCH_SIZE must be positive")
    url = os.environ.get("AUDIT_WEBHOOK_URL", "").strip()
    if not url:
        print("AUDIT_WEBHOOK_URL が未設定です", file=sys.stderr)
        return 2
    sink = destination(url)
    if args.status:
        print(json.dumps(backlog(sink)))
        return 0
    target = urllib.parse.urlsplit(url)
    local_http = target.scheme == "http" and target.hostname in ("127.0.0.1", "::1")
    if not target.hostname or not (target.scheme == "https" or local_http):
        parser.error("送信には HTTPS が必要です（ローカル試験はループバック IP に限定）。")
    secret = os.environ.get("AUDIT_WEBHOOK_SECRET", "")
    if not secret.strip():
        parser.error("送信には AUDIT_WEBHOOK_SECRET が必要です。")
    cursor = read_cursor()
    if not args.replay_existing and replay_required(sink, cursor):
        parser.error("未移行のカーソルか新しい送信先です。重複排除と送信先を確認し、"
                     "初回のみ --replay-existing を指定してください。")
    total = 0
    batches = 0
    while args.max_batches is None or batches < args.max_batches:
        rows = fetch(sink)
        if not rows:
            break
        send(url, secret, rows)
        acknowledge(sink, rows)
        cursor = max(cursor, int(rows[-1]["id"]))
        write_cursor(cursor)
        total += len(rows)
        batches += 1
    print(json.dumps({"forwarded": total, "cursor": cursor, "batches": batches, **backlog(sink)}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
