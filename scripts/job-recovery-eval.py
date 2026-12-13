#!/usr/bin/env python3
"""ジョブ回収（worker が落ちたときの復旧）を実測する。

前提: worker が **起動済み**（`WORKER_TICK_SEC=1`）。API は不要。
DB に直接 job 行を作り、worker の回収と再実行を観察する。

  PGDATABASE=systivra_final_verify python3 scripts/job-recovery-eval.py

確かめること:
  1. 心拍が途切れ、試行回数が残っている job → QUEUED に戻り、**再実行される**
  2. 心拍が途切れ、試行回数を使い切った job → FAILED（無限に再キューしない）
  3. 心拍が新しい RUNNING の job → **触らない**（生きている job を奪わない）
  4. 対象外の旧ジョブは再取得も再キューもしない
"""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys
import time
import uuid

ROOT = pathlib.Path(__file__).resolve().parents[1]
DB = os.environ["PGDATABASE"]  # 明示した検証専用 DB のみで実施する
PROJECT_ID = "22222222-2222-4222-8222-222222222222"
REPORT: dict = {}


def psql(sql: str) -> str:
    result = subprocess.run(
        ["psql", "-d", DB, "-v", "ON_ERROR_STOP=1", "-tA", "-c", sql],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(f"psql failed: {result.stderr.strip()}")
    return result.stdout.strip()


def job_row(job_id: str) -> tuple[str, int, str]:
    row = psql(
        "SELECT status || '|' || attempt || '|' || "
        "COALESCE(error->>'code', '') FROM core.job WHERE id = '%s';" % job_id
    )
    status, attempt, code = row.split("|")
    return status, int(attempt), code


def insert_job(kind: str, attempt: int, max_attempts: int, stale_seconds: int) -> str:
    job_id = str(uuid.uuid4())
    psql(
        "INSERT INTO core.job "
        "(id, project_id, kind, status, priority, idempotency_key, input, attempt,"
        " max_attempts, locked_by, heartbeat_at, started_at) VALUES "
        f"('{job_id}', '{PROJECT_ID}', '{kind}', 'RUNNING', 0, 'recovery-{job_id}', "
        f"'{{}}'::jsonb, {attempt}, {max_attempts}, 'gone-worker', "
        f"now() - interval '{stale_seconds} seconds', now() - interval '600 seconds');"
    )
    return job_id


def wait_status(job_id: str, wanted: set[str], seconds: float) -> tuple[str, int, str]:
    deadline = time.time() + seconds
    last = ("", 0, "")
    while time.time() < deadline:
        last = job_row(job_id)
        if last[0] in wanted:
            return last
        time.sleep(0.3)
    return last


def main() -> int:
    # 1. 心拍断 + 試行残り → 再実行される
    recoverable = insert_job("DOCUMENT_PARSE", attempt=1, max_attempts=3, stale_seconds=600)
    status, attempt, code = wait_status(recoverable, {"FAILED", "SUCCEEDED"}, 30)
    assert status == "FAILED", (status, attempt, code)
    # テスト用の空入力なので処理自体は失敗する。大事なのは**再クレームされた**ことで、
    # それは attempt が 1 → 2 に増えたことで分かる（回収されなければ 1 のまま）。
    assert attempt == 2, (status, attempt, code)
    REPORT["recoverable"] = {"status": status, "attempt": attempt}

    # 回収は job_event にも残る（静かな状態書換えにしない）。
    recover_events = psql(
        "SELECT event || '|' || (data->>'reason') FROM core.job_event "
        f"WHERE job_id = '{recoverable}' ORDER BY id;"
    )
    assert "progress|stalled_heartbeat" in recover_events, recover_events
    REPORT["recoverable"]["events"] = recover_events.splitlines()

    # 2. 心拍断 + 試行を使い切り → FAILED で止まる（再クレームしない）
    poison = insert_job("DOCUMENT_PARSE", attempt=3, max_attempts=3, stale_seconds=600)
    status, attempt, code = wait_status(poison, {"FAILED"}, 30)
    assert status == "FAILED", (status, attempt, code)
    assert attempt == 3, (status, attempt, code)
    assert code == "WORKER_HEARTBEAT_LOST", (status, attempt, code)
    time.sleep(3)  # 再キューされないことを少し待って確かめる
    status2, attempt2, _ = job_row(poison)
    assert (status2, attempt2) == ("FAILED", 3), (status2, attempt2)
    poison_events = psql(
        "SELECT event || '|' || (data->>'code') FROM core.job_event "
        f"WHERE job_id = '{poison}' ORDER BY id;"
    )
    assert "error|WORKER_HEARTBEAT_LOST" in poison_events, poison_events
    REPORT["poison"] = {
        "status": status2,
        "attempt": attempt2,
        "code": code,
        "events": poison_events.splitlines(),
    }

    # 3. 心拍が新しい RUNNING → 奪わない
    alive = insert_job("DOCUMENT_PARSE", attempt=1, max_attempts=3, stale_seconds=0)
    time.sleep(4)
    status, attempt, code = job_row(alive)
    assert status == "RUNNING", (status, attempt, code)
    assert attempt == 1, (status, attempt, code)
    REPORT["alive"] = {"status": status, "attempt": attempt}

    # 4. 対象外の旧ジョブはキュー内に残しても取り出さず、心拍断でも書き換えない。
    legacy_running = insert_job("RETIRED", attempt=1, max_attempts=3, stale_seconds=600)
    legacy_queued = str(uuid.uuid4())
    psql(
        "INSERT INTO core.job (id, project_id, kind, status, priority, idempotency_key, input) "
        f"VALUES ('{legacy_queued}', '{PROJECT_ID}', 'RETIRED', 'QUEUED', 100, "
        f"'recovery-{legacy_queued}', '{{}}'::jsonb);"
    )
    # 同時に実行対象も投入し、worker が実際に回収と claim を行ったことを確認。
    sentinel = insert_job("DOCUMENT_PARSE", attempt=1, max_attempts=3, stale_seconds=600)
    assert wait_status(sentinel, {"FAILED"}, 30)[:2] == ("FAILED", 2)
    assert job_row(legacy_running)[:2] == ("RUNNING", 1)
    assert job_row(legacy_queued)[:2] == ("QUEUED", 0)
    REPORT["out_of_scope"] = {"stale_unchanged": True, "queued_unchanged": True}

    # この実行が作成した検証用の行だけを片付ける。
    ids = ",".join(f"'{value}'" for value in (
        recoverable, poison, alive, legacy_running, legacy_queued, sentinel
    ))
    psql(f"DELETE FROM core.job_event WHERE job_id IN ({ids});"
         f"DELETE FROM core.job WHERE id IN ({ids});")

    out = ROOT / "data" / "phase8" / "job-recovery.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(REPORT, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps(REPORT, ensure_ascii=False, indent=2))
    print(f"\nwritten: {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
