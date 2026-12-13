#!/usr/bin/env python3
"""Phase 2 改版管理の E2E（改版登録 / 切替 / 版指定検索 / graph tombstone）。

前提: 全 migration 適用済みの使い捨て DB（例 fumishiru_verify）、API（既定 18088）、
Neo4j（bolt://localhost:7687）。worker は本スクリプトが起動する。

  PGHOST=localhost PGUSER=<admin> PGDATABASE=fumishiru_verify \
  FUMISHIRU_BASE_URL=http://127.0.0.1:18088 python3 scripts/phase2-revision-eval.py
"""

from __future__ import annotations

import kb_eval as kb
import json
import pathlib
import re
import subprocess
import sys
import time
import os

ROOT = pathlib.Path(__file__).resolve().parents[1]


BASE = kb.BASE_URL
DB = kb.DB
FIXTURE = ROOT / "tests" / "fixtures" / "walking_skeleton_100p.pdf"
REPORT_DIR = ROOT / "data" / "phase2-revision"
NEO4J = kb.NEO4J


def cypher(query: str) -> list[str]:
    result = subprocess.run([*NEO4J, query], capture_output=True, text=True, timeout=60)
    if result.returncode != 0:
        raise RuntimeError(f"cypher failed: {result.stderr.strip()}")
    return [line for line in result.stdout.strip().splitlines() if line.strip()]


def neo_revision_count(pid: str, revision: str) -> int:
    rows = cypher(
        "MATCH (e:Entity {project_id: '" + pid + "', revision: '" + revision + "'}) "
        "RETURN count(e)"
    )
    return int(rows[-1])


def search(pid: str, query: str, revision: str | None = None) -> list[dict]:
    body = {
        "query": query,
        "mode": "hybrid",
        "top_k": 20,
        "filters": {"revision_id": revision} if revision else {},
    }
    return kb.call("POST", f"/projects/{pid}/knowledge/search", body)["results"]


def pending(pid: str) -> int:
    return int(kb.psql(
        "SELECT count(*) FROM core.outbox_event WHERE published_at IS NULL "
        f"AND NOT dead_letter AND graph_meta.is_kb_event(event_type, payload) AND payload->>'project_id' = '{pid}';"
    ))


def start_worker() -> subprocess.Popen:
    env = dict(os.environ)
    env.update({
        "DATABASE_URL": f"postgres://systivra_scheduler@localhost:5432/{DB}",
        "WORKER_TICK_SEC": "1",
        "FUMISHIRU_DATA_DIR": str(ROOT / "data"),
        "WORKER_ID": "revision-eval",
    })
    env.pop("NEO4J_DISABLED", None)
    return subprocess.Popen(
        [str(ROOT / "target" / "debug" / "fumishiru-worker")],
        cwd=str(ROOT), env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )


def wait_for(condition, timeout: float, what: str):
    deadline = time.time() + timeout
    while time.time() < deadline:
        value = condition()
        if value:
            return value
        time.sleep(0.3)
    raise RuntimeError(f"timeout: {what}")


def main() -> int:
    REPORT_DIR.mkdir(parents=True, exist_ok=True)
    login = kb.call("POST", "/auth/login", {"login_id": kb.LOGIN_ID, "password": kb.PASSWORD})
    pid = login["memberships"][0]["project_id"]
    if kb.psql(f"SELECT count(*) FROM corpus.document WHERE project_id='{pid}';") != "0":
        raise RuntimeError("文書のない評価プロジェクトを指定してください")
    title = f"REV-EVAL-{int(time.time())}"
    data1 = FIXTURE.read_bytes()
    data2 = data1 + b"\n%REV-EVAL-2\n"

    worker = start_worker()
    results: dict = {}
    try:
        object1 = kb.upload(pid, data1, "rev-eval-v1.pdf", "application/pdf")
        registered = kb.call(
            "POST",
            f"/projects/{pid}/documents",
            {
                "object_key": object1,
                "doc_type": "BASIC_DESIGN",
                "title": title,
                "mime_type": "application/pdf",
                "source_revision": "v1",
            },
        )
        did = registered["document"]["id"]
        rid1 = registered["document"]["current_revision"]["id"]
        kb.parse(did, rid1)
        status = kb.wait_parse(rid1)
        assert status == "SUCCEEDED", status

        object2 = kb.upload(pid, data2, "rev-eval-v2.pdf", "application/pdf")
        second = kb.call(
            "POST",
            f"/projects/{pid}/documents/{did}/revisions",
            {
                "object_key": object2,
                "expected_current_revision_id": rid1,
                "doc_type": "BASIC_DESIGN",
                "title": title,
                "mime_type": "application/pdf",
                "source_revision": "v2",
            },
        )
        rid2 = second["revision"]["id"]
        kb.parse(did, rid2)
        status = kb.wait_parse(rid2)
        assert status == "SUCCEEDED", status

        history = kb.call("GET", f"/documents/{did}/revisions")["items"]
        statuses = {item["id"]: item["status"] for item in history}
        assert statuses == {rid1: "SUPERSEDED", rid2: "CURRENT"}, statuses
        current_flags = kb.psql(
            "SELECT revision_id::text || ':' || is_current FROM corpus.chunk "
            f"WHERE document_id='{did}' ORDER BY revision_id, ordinal;"
        ).splitlines()
        assert all(
            (rid2 + ":true") in line or (rid1 + ":false") in line
            for line in current_flags
        ), current_flags[:5]

        texts = kb.psql(
            "SELECT replace(text, E'\\n', ' ') FROM corpus.chunk "
            f"WHERE revision_id='{rid1}' ORDER BY char_length(text) DESC LIMIT 5;"
        ).splitlines()
        query = ""
        for line in texts:
            candidate = re.sub(r"[^\wぁ-んァ-ヶ一-龠々ー]", "", line)[:10]
            if candidate:
                query = candidate
                break
        assert query, texts[:1]
        default_hits = search(pid, query)
        assert default_hits and all(hit["revision"]["id"] == rid2 for hit in default_hits), [
            hit["revision"]["id"] for hit in default_hits
        ]
        old_hits = search(pid, query, rid1)
        assert old_hits and all(hit["revision"]["id"] == rid1 for hit in old_hits), [
            hit["revision"]["id"] for hit in old_hits
        ]
        results["before_switch"] = {
            "statuses": statuses,
            "default_revision": rid2,
            "default_hits": len(default_hits),
            "revision_filter_hits": len(old_hits),
        }

        wait_for(lambda: pending(pid) == 0, 60, "projection drain (v2)")
        assert neo_revision_count(pid, rid2) > 0

        activated = kb.call(
            "POST", f"/projects/{pid}/documents/{did}/revisions/{rid1}:activate"
        )["items"]
        flipped = {item["id"]: item["status"] for item in activated}
        assert flipped == {rid1: "CURRENT", rid2: "SUPERSEDED"}, flipped
        default_hits = search(pid, query)
        assert default_hits and all(hit["revision"]["id"] == rid1 for hit in default_hits)
        flags = kb.psql(
            "SELECT revision_id::text || ':' || is_current FROM corpus.chunk "
            f"WHERE document_id='{did}';"
        ).splitlines()
        assert all(
            (rid1 + ":true") in line or (rid2 + ":false") in line for line in flags
        ), flags[:5]

        wait_for(lambda: pending(pid) == 0, 60, "projection drain (activate)")
        neo_old = neo_revision_count(pid, rid2)
        neo_new = neo_revision_count(pid, rid1)
        tombstoned = int(kb.psql(
            "SELECT count(*) FROM graph_meta.entity "
            f"WHERE revision='{rid2}' AND deleted_at IS NOT NULL;"
        ))
        superseded_events = int(kb.psql(
            "SELECT count(*) FROM core.outbox_event "
            "WHERE event_type='DocumentRevisionSuperseded' AND published_at IS NOT NULL;"
        ))
        audit = int(kb.psql(
            "SELECT count(*) FROM core.audit_log "
            f"WHERE action='document.revision.activate' AND target_id='{did}';"
        ))
        assert neo_old == 0, neo_old
        assert neo_new > 0, neo_new
        assert tombstoned > 0, tombstoned
        assert superseded_events >= 1, superseded_events
        assert audit == 1, audit

        content = kb.opener.open(
            f"{BASE}/api/v1/documents/{did}/revisions/{rid1}/content", timeout=60
        ).read()
        assert content == data1

        results["after_switch"] = {
            "statuses": flipped,
            "default_revision": rid1,
            "neo4j_old_revision_nodes": neo_old,
            "neo4j_new_revision_nodes": neo_new,
            "pg_tombstoned_entities": tombstoned,
            "superseded_events_published": superseded_events,
            "audit_rows": audit,
            "old_content_bytes": len(content),
        }
        results["document"] = {"id": did, "title": title, "revision_current": rid1}
    finally:
        worker.terminate()
        try:
            worker.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            worker.kill()
            worker.communicate()

    out = REPORT_DIR / "report.json"
    out.write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps(results, ensure_ascii=False, indent=2))
    print(f"\nwritten: {out}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:  # noqa: BLE001
        print(f"FAILED: {error}", file=sys.stderr)
        raise
