#!/usr/bin/env python3
"""Local disposable PostgreSQL + API + worker: import, update, replay and parse identity."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import runpy
import secrets
import subprocess
import tempfile
import time
import urllib.parse
import uuid

helpers = runpy.run_path(str(Path(__file__).with_name("knowledge-release-smoke.py")))


def scalar(command, sql):
    return subprocess.check_output(
        [*command, "-X", "-At", "-v", "ON_ERROR_STOP=1", "-c", sql], text=True
    ).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True)
    parser.add_argument("--compose", action="store_true", help="run against CI disposable Compose only")
    parser.add_argument("--graph-disabled", action="store_true", help="verify PG-only or paused projections under the selected API/worker mode")
    args = parser.parse_args()
    local = {"127.0.0.1", "localhost", "::1"}
    origin = urllib.parse.urlsplit(args.base)
    if origin.scheme != "http" or origin.hostname not in local:
        parser.error("Requires a loopback API")
    if args.compose:
        if os.environ.get("FUMISHIRU_DISPOSABLE_COMPOSE") != "1":
            parser.error("--compose requires FUMISHIRU_DISPOSABLE_COMPOSE=1 on an isolated project")
        db = ["docker", "compose", "exec", "-T", "db", "psql", "-U", "postgres", "-d", "systivra"]
        root = Path("/data")
    else:
        if os.environ.get("PGHOST") not in local or not os.environ.get("PGDATABASE", "").startswith("fumi_smoke"):
            parser.error("Requires loopback PGHOST and disposable fumi_smoke* PGDATABASE")
        db = ["psql"]
        root = Path(os.environ["FUMISHIRU_DATA_DIR"]).resolve(strict=True)
    password = secrets.token_urlsafe(36)
    login = helpers["seed"](db, password)
    c = helpers["Client"](args.base)
    account = c.call("POST", "/api/v1/auth/login", {"login_id": login, "password": password})
    assert len(account["memberships"]) == 1
    pid = uuid.UUID(account["memberships"][0]["project_id"])
    docs = f"/api/v1/projects/{pid}/documents"
    folder = root / "imports" / str(pid) / "smoke"
    if args.compose:
        subprocess.run(["docker", "compose", "exec", "-T", "worker", "mkdir", "-p", str(folder)], check=True)
    else:
        folder.mkdir(parents=True)

    def write_fixture(destination, contents):
        if args.compose:
            with tempfile.TemporaryDirectory(prefix="fumi-bulk-ci-") as tmp:
                fixture = Path(tmp) / destination.name
                fixture.write_bytes(contents)
                subprocess.run(["docker", "compose", "cp", str(fixture), f"worker:{destination}"], check=True)
        else:
            destination.write_bytes(contents)
    manifest = folder / "manifest.jsonl"
    manual = folder / "manual.pdf"
    request = {"manifest_url": manifest.relative_to(root).as_posix(), "mode": "INCREMENTAL"}

    def wait(jid, expected="SUCCEEDED"):
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            job = c.call("GET", f"/api/v1/jobs/{jid}")
            if job["status"] == expected:
                return job
            assert job["status"] in {"QUEUED", "PENDING", "RUNNING"}, job
            time.sleep(0.2)
        raise RuntimeError(f"Job timed out: {jid}")

    def batch(version):
        content = helpers["pdf"]("Fumishiru manual edition " + version)
        write_fixture(manual, content)
        row = json.dumps({"source_id": "MANUAL-01", "source_revision": version,
                          "path": manual.name, "doc_type": "BASIC_DESIGN", "title": "Manual"})
        write_fixture(manifest, ("{invalid\n" + row + "\n" + row + "\n").encode())
        result = c.call("POST", docs + ":bulk-import", request, status=202)
        jid = uuid.UUID(result["job_id"])
        assert result["estimated_files"] == 3
        assert c.call("POST", docs + ":bulk-import", request, status=202)["job_id"] == str(jid)
        write_fixture(manual, helpers["pdf"]("Fumishiru manual edition zz"))
        write_fixture(manifest, b"{}\n")
        job = wait(jid, "SUCCEEDED_WITH_ERRORS")
        progress = job["progress"]
        assert (progress["files_done"], progress["files_failed"], progress["skipped_duplicate"]) == (3, 1, 1), job
        assert len(job["errors"]) == 1, job
        events = f"/api/v1/jobs/{jid}/events"
        stream = c.call("GET", events, headers={"Last-Event-ID": "0"}, raw=True)
        assert b"event: done" in stream, stream
        last = [s[3:].strip().decode() for s in stream.splitlines() if s.startswith(b"id:")][-1]
        assert not c.call("GET", events, headers={"Last-Event-ID": last}, raw=True)
        did, rid, child = map(uuid.UUID, scalar(db,
            f"SELECT document_id,revision_id,child_job_id FROM corpus.import_line WHERE job_id='{jid}' AND status='QUEUED'"
        ).split("|"))
        wait(child)
        page = c.call("GET", f"/api/v1/jobs/{jid}/lines?limit=2")
        assert [line["status"] for line in page["items"]] == ["FAILED", "QUEUED"], page
        accepted = page["items"][1]
        assert accepted["child_job_id"] == str(child) and accepted["child_status"] == "SUCCEEDED", page
        assert accepted["effective_job_id"] == str(child) and accepted["attempt_count"] == 1
        assert accepted["effective_status"] == "SUCCEEDED" and not accepted["coverage"]["needs_review"]
        tail = c.call("GET", f"/api/v1/jobs/{jid}/lines?after={page['next_after']}")
        assert [line["status"] for line in tail["items"]] == ["SKIPPED"] and not tail.get("next_after")
        actual = c.call("GET", f"/api/v1/documents/{did}")
        assert actual["current_revision"]["id"] == str(rid), actual
        assert c.call("GET", f"/api/v1/documents/{did}/revisions/{rid}/content", raw=True) == content
        return jid, did, rid

    # Check every row before any registration, for both inline and pinned input.
    for pinned in (False, True):
        rows = []
        for version in ("a", "b"):
            payload = helpers["pdf"]("Conflicting edition " + version)
            name = f"{version}.pdf"
            write_fixture(folder / name, payload)
            row = {"source_id": "COLLIDING", "source_revision": version,
                   "path": name, "doc_type": "BASIC_DESIGN"}
            if pinned:
                row["sha256"] = hashlib.sha256(payload).hexdigest()
            rows.append(json.dumps(row))
        write_fixture(manifest, ("\n" + "\n\n".join(rows) + "\n").encode())
        try:
            c.call("POST", docs + ":bulk-import", request, status=202)
        except RuntimeError as error:
            assert ": 400:" in str(error) and "2 行目と 4 行目" in str(error), error
        else:
            raise AssertionError("two different editions for the same source were accepted")
        assert scalar(db, f"SELECT COUNT(*) FROM core.job WHERE project_id='{pid}'") == "0"
        assert scalar(db, f"SELECT COUNT(*) FROM corpus.document WHERE project_id='{pid}'") == "0"

    j1, d1, r1 = batch("v1")
    j2, did, rid = batch("v2")
    assert j1 != j2 and d1 == did and r1 != rid
    assert scalar(db, f"SELECT COUNT(*) FROM corpus.document_revision WHERE document_id='{did}'") == "2"
    parse = f"/api/v1/documents/{did}/revisions/{rid}:parse"
    headers = {"Idempotency-Key": str(uuid.uuid4())}
    count = f"SELECT COUNT(*) FROM corpus.parse_run WHERE revision_id='{rid}'"
    before = int(scalar(db, count))
    with ThreadPoolExecutor(max_workers=2) as pool:
        jobs = list(pool.map(lambda _: c.call("POST", parse, b"", headers=headers, status=202)["job_id"], range(2)))
    jid = uuid.UUID(jobs[0])
    assert jobs[0] == jobs[1] and int(scalar(db, count)) == before + 1
    assert scalar(db, f"SELECT count(*) FROM core.audit_log WHERE action='document.parse' AND detail->>'job_id'='{jid}'") == "1"
    wait(jid)
    body = helpers["pdf"]("Another distinct manual")
    grant = c.call("POST", docs + ":upload-url", {"filename": "other.pdf", "mime_type": "application/pdf", "size_bytes": len(body)})
    c.call("PUT", grant["upload_url"], body, headers={"Content-Type": "application/octet-stream"}, raw=True)
    other = c.call("POST", docs, {"object_key": grant["object_key"], "doc_type": "BASIC_DESIGN",
                                 "title": "Other", "source_revision": "1", "mime_type": "application/pdf"})
    c.call("POST", other["next"]["parse"], b"", headers=headers, status=409)
    # An interrupted response must not leave the UI responsible for enqueuing parsing.
    def register(version, document=None):
        payload = helpers["pdf"]("Receipt recovery " + version)
        grant = c.call("POST", docs + ":upload-url", {
            "filename": "receipt.pdf", "mime_type": "application/pdf", "size_bytes": len(payload)})
        c.call("PUT", grant["upload_url"], payload, headers={"Content-Type": "application/octet-stream"}, raw=True)
        request = {"object_key": grant["object_key"], "doc_type": "BASIC_DESIGN",
                   "title": "Receipt", "source_revision": version, "mime_type": "application/pdf"}
        if document:
            request["expected_current_revision_id"] = c.call("GET", f"/api/v1/documents/{document}")["current_revision"]["id"]
        path = (f"{docs}/{document}/revisions" if document else docs) + "?parse=true"
        first = c.call("POST", path, request, status=201)
        second = c.call("POST", path, request, status=201)
        assert first == second and first["job_id"]
        wait(first["job_id"])
        return first

    first = register("v1")
    receipt_doc = uuid.UUID(first["document"]["id"])
    second = register("v2", receipt_doc)
    receipt_job = uuid.UUID(second["job_id"])
    assert scalar(db, f"SELECT count(*) FROM corpus.ingest_receipt WHERE document_id='{receipt_doc}'") == "2"
    history = f"/api/v1/projects/{pid}/jobs"
    fresh = c.call("GET", history + "?limit=1")
    row = fresh["items"][0]
    assert row["document_id"] == str(receipt_doc) and row["job_id"] == str(receipt_job), row
    assert row["revision_id"] == second["revision"]["id"] and row["document_title"] == "Receipt"
    assert not row["can_retry"] and not row["can_cancel"] and row["status"] == "SUCCEEDED"
    assert fresh["unresolved_count"] == 2 and not row["unresolved"], fresh
    parent_page = c.call("GET", history + "?unresolved=true&limit=1")
    assert parent_page["unresolved_count"] == 2 and parent_page["items"][0]["job_id"] == str(j2)
    assert parent_page["items"][0]["bulk_counts"] == {
        "parsed": 1, "failed": 1, "skipped": 1, "processing": 0, "unprocessed": 0,
    }, parent_page
    another = c.call("GET", history + "?unresolved=true&limit=1&cursor=" + parent_page["next_cursor"])
    assert another["items"][0]["job_id"] == str(j1) and another["unresolved_count"] == 2
    previous = c.call("GET", history + "?limit=1&cursor=" + fresh["next_cursor"])
    assert previous["items"][0]["job_id"] == first["job_id"], previous

    # Insert a distinct, terminal synthetic queue failure, not a mutation of the real job.
    failed = uuid.uuid4()
    scalar(db, f"""WITH prior AS (
        INSERT INTO corpus.parse_run (revision_id, parser, parser_version, status, parse_epoch, finished_at)
        SELECT revision_id, parser, parser_version, 'FAILED', parse_epoch, now()
        FROM corpus.parse_run WHERE id=(SELECT (input->>'parse_run_id')::uuid FROM core.job WHERE id='{receipt_job}')
        RETURNING id)
        INSERT INTO core.job(id,project_id,kind,status,idempotency_key,input,finished_at)
        SELECT '{failed}',project_id,kind,'FAILED','fixture:{failed}',
               input||jsonb_build_object('parse_run_id',prior.id),now()
        FROM core.job CROSS JOIN prior WHERE core.job.id='{receipt_job}'""")
    row = c.call("GET", history + "?limit=1")["items"][0]
    assert row["job_id"] == str(failed) and row["can_retry"], row
    exact = history + "?unresolved=true&revision_id=" + second["revision"]["id"]
    scoped = c.call("GET", exact)
    assert scoped["unresolved_count"] == 1 and scoped["items"][0]["job_id"] == str(failed), scoped
    retry = f"/api/v1/jobs/{failed}:retry"
    retried = c.call("POST", retry, {}, status=202)
    assert c.call("POST", retry, {}, status=202)["job_id"] == retried["job_id"]
    wait(retried["job_id"])
    owner = next(x for x in c.call("GET", history)["items"] if x["job_id"] == str(failed))
    assert not owner["can_retry"] and owner["retry_job_id"] == retried["job_id"]
    resolved = c.call("GET", exact)
    assert resolved["unresolved_count"] == 0 and not resolved["items"], resolved

    # A synthetic failed import and one failed retry. Only the last retry is
    # performed by the real API and worker, leaving the original failure visible.
    parent, original, again = uuid.uuid4(), uuid.uuid4(), uuid.uuid4()
    scalar(db, f"""
        INSERT INTO core.job(id,project_id,kind,status,idempotency_key,input,finished_at)
        VALUES ('{parent}','{pid}','BULK_IMPORT','SUCCEEDED','fixture:{parent}','{{}}',now());
        INSERT INTO core.job(id,project_id,kind,status,idempotency_key,input,error,finished_at)
        SELECT '{original}',project_id,kind,'FAILED','fixture:{original}',input,
               jsonb_build_object('code','WORKER_HEARTBEAT_LOST'),now()
          FROM core.job WHERE id='{failed}';
        INSERT INTO core.job(id,project_id,kind,status,idempotency_key,input,error,finished_at)
        SELECT '{again}',project_id,kind,'FAILED','retry:{original}',input,
               jsonb_build_object('code','WORKER_HEARTBEAT_LOST'),now()
          FROM core.job WHERE id='{failed}';
        INSERT INTO corpus.import_line(project_id,job_id,line,status,document_id,revision_id,child_job_id)
        VALUES ('{pid}','{parent}',1,'QUEUED','{receipt_doc}','{second["revision"]["id"]}','{original}');""")
    line_url = f"/api/v1/jobs/{parent}/lines"
    row = c.call("GET", line_url)["items"][0]
    assert row["child_job_id"] == str(original) and row["effective_job_id"] == str(again), row
    assert row["attempt_count"] == 2 and row["can_retry"] and row["next_action"] == "RETRY", row
    def parent_totals():
        return next(job for job in c.call("GET", history)["items"] if job["job_id"] == str(parent))["bulk_counts"]

    assert parent_totals()["failed"] == 1
    final_job = c.call("POST", f"/api/v1/jobs/{again}:retry", {}, status=202)["job_id"]
    wait(final_job)
    row = c.call("GET", line_url)["items"][0]
    assert row["child_status"] == "FAILED" and row["retry_job_id"] == str(again), row
    assert row["effective_job_id"] == final_job and row["effective_status"] == "SUCCEEDED", row
    assert row["attempt_count"] == 3 and not row["can_retry"] and not row["effective_error"], row

    assert parent_totals()["parsed"] == 1 and parent_totals()["failed"] == 0

    # Rebinding never revives an old document, drops history, or changes past labels.
    def one(version, text, **guards):
        payload = helpers["pdf"](text)
        write_fixture(folder / "recovery.pdf", payload)
        entry = {"source_id": "RECOVERY", "source_revision": version,
                 "path": "recovery.pdf", "doc_type": "BASIC_DESIGN", **guards}
        write_fixture(manifest, (json.dumps(entry) + "\n").encode())
        return c.call("POST", docs + ":bulk-import", request, status=202)["job_id"]

    initial = one("v1", "Prior source document")
    wait(initial)
    old_line = c.call("GET", f"/api/v1/jobs/{initial}/lines")["items"][0]
    wait(old_line["child_job_id"])
    old_doc = uuid.UUID(old_line["document_id"])
    destination = register("restored")
    replacement = destination["document"]["id"]
    current = destination["document"]["current_revision"]["id"]
    rebind = {"source_id": "RECOVERY", "expected_deleted_document_id": str(old_doc),
              "replacement_document_id": replacement, "expected_current_revision_id": current}
    change = docs + ":rebind-import-source"
    c.call("POST", change, rebind, status=409)  # a live source cannot be reassigned
    c.call("DELETE", f"/api/v1/documents/{old_doc}", status=204)
    dead = wait(one("v2", "Input after deletion"), "FAILED")
    assert "再紐付け" in dead["errors"][0]["message"], dead
    c.call("POST", change, dict(rebind, expected_current_revision_id=str(uuid.uuid4())), status=409)
    c.call("POST", change, dict(rebind, replacement_document_id=str(receipt_doc),
                               expected_current_revision_id=second["revision"]["id"]), status=409)
    c.call("POST", change, rebind, status=204)
    c.call("POST", change, rebind, status=409)
    assert scalar(db, f"SELECT COUNT(*) FROM core.audit_log WHERE project_id='{pid}' "
                      f"AND action='document.import_source.rebind' AND detail->>'deleted_document_id'='{old_doc}'") == "1"
    assert scalar(db, f"SELECT count(*) FROM corpus.document WHERE id='{old_doc}' AND deleted_at IS NOT NULL") == "1"
    wait(one("v1", "Conflicts with prior label"), "FAILED")
    # Unobserved pending content must not be silently superseded by an import.
    payload = helpers["pdf"](" ")
    grant = c.call("POST", docs + ":upload-url", {"filename": "pending.pdf",
        "mime_type": "application/pdf", "size_bytes": len(payload)})
    c.call("PUT", grant["upload_url"], payload, headers={"Content-Type": "application/octet-stream"}, raw=True)
    candidate = c.call("POST", f"{docs}/{replacement}/revisions?parse=true", {
        "object_key": grant["object_key"], "doc_type": "BASIC_DESIGN", "title": "Receipt",
        "expected_current_revision_id": current, "source_revision": "waiting", "mime_type": "application/pdf"})
    wait(candidate["job_id"], "FAILED")
    pending = candidate["revision"]["id"]
    failed_update = next(item for item in c.call("GET", docs + "?status=FAILED")["items"] if item["id"] == replacement)
    assert failed_update["parse_status"] == "SUCCEEDED" and failed_update["pending_parse_status"] == "FAILED"
    assert failed_update["pending_revision_id"] == pending
    wait(one("v3", "Safer update"), "FAILED")
    wait(one("v3", "Safer update", expected_current_revision_id=current), "FAILED")
    next_job = one("v3", "Safer update", expected_current_revision_id=current, expected_pending_revision_id=pending)
    wait(next_job)
    accepted_line = c.call("GET", f"/api/v1/jobs/{next_job}/lines")["items"][0]
    assert accepted_line["document_id"] == replacement
    wait(accepted_line["child_job_id"])
    assert not c.call("GET", history + "?unresolved=true&revision_id=" + pending)["items"]
    assert c.call("GET", f"/api/v1/documents/{replacement}")["current_revision"]["id"] == accepted_line["revision_id"]

    # Both inputs are declared before admission. A mismatch on row 2 must not publish row 1.
    row1 = helpers["pdf"]("Fumishiru manual edition v3")
    row2 = helpers["pdf"]("Project manual appendix")
    write_fixture(manual, row1)
    write_fixture(folder / "appendix.pdf", helpers["pdf"]("Old appendix pending replacement"))
    entries = [{"source_id": name, "source_revision": "v3", "path": path, "doc_type": "BASIC_DESIGN",
                "sha256": hashlib.sha256(content).hexdigest()} for name, path, content in
               [("MANUAL-01", manual.name, row1), ("APPENDIX", "appendix.pdf", row2)]]
    write_fixture(manifest, ("\n".join(map(json.dumps, entries)) + "\n").encode())
    wrong = c.call("POST", docs + ":bulk-import", request, status=202)
    assert wait(wrong["job_id"], "FAILED")["errors"]
    assert not c.call("GET", f"/api/v1/jobs/{wrong['job_id']}/lines")["items"]
    assert c.call("GET", f"/api/v1/documents/{did}")["current_revision"]["id"] == str(rid)
    write_fixture(folder / "appendix.pdf", row2)
    accepted = c.call("POST", docs + ":bulk-import", dict(request, retry_id=str(uuid.uuid4())), status=202)
    wait(accepted["job_id"])
    lines = c.call("GET", f"/api/v1/jobs/{accepted['job_id']}/lines")["items"]
    assert len(lines) == 2 and lines[0]["document_id"] == str(did)
    for line in lines:
        wait(line["child_job_id"])
    assert c.call("GET", f"/api/v1/documents/{did}")["current_revision"]["id"] == lines[0]["revision_id"]
    frozen = uuid.UUID(accepted["job_id"])
    assert scalar(db, f"SELECT (input ? 'batch') AND NOT (input ? 'preflight_key') FROM core.job WHERE id='{frozen}'") == "t"
    if args.graph_disabled:
        graph = c.call("GET", f"/api/v1/projects/{pid}/graph/stats")
        assert graph["projection_mode"] in {"off", "paused"} and graph["pg_nodes"] > 0, graph
        if graph["projection_mode"] == "off":
            assert graph["rebuild_required"] and graph["pending_events"] == 0, graph
        else:
            assert graph["pending_events"] > 0, graph
        c.call("POST", f"/api/v1/projects/{pid}/graph/rebuild-jobs", {}, status=409)
        assert scalar(db, f"SELECT count(*) FROM core.job WHERE project_id='{pid}' AND kind='GRAPH_REBUILD'") == "0"
    print("PASS: atomic receipts, history, retry, verified preflight, batch outcomes, SSE, editions and parse keys")


if __name__ == "__main__":
    main()
