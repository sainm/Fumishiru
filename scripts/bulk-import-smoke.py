#!/usr/bin/env python3
"""Local disposable PostgreSQL + API + worker: import, update, replay and parse identity."""
import argparse
from concurrent.futures import ThreadPoolExecutor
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
        actual = c.call("GET", f"/api/v1/documents/{did}")
        assert actual["current_revision"]["id"] == str(rid), actual
        assert c.call("GET", f"/api/v1/documents/{did}/revisions/{rid}/content", raw=True) == content
        return jid, did, rid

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
    print("PASS: immutable intake, ledger, child parse, SSE replay, incremental revisions, concurrent idempotency and 409")


if __name__ == "__main__":
    main()
