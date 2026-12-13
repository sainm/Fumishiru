#!/usr/bin/env python3
"""Disposable KB acceptance against the real API, worker and PostgreSQL."""
from __future__ import annotations

import argparse
import ctypes
import ctypes.util
import http.cookiejar
import json
import os
import secrets
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid


def a2_hash(clear: str) -> str:
    try:
        lib = ctypes.CDLL(ctypes.util.find_library("argon2") or "libargon2.so.1")
    except OSError as error:
        raise RuntimeError("Install libargon2 for disposable seeding") from error
    fun = lib.argon2id_hash_encoded
    fun.argtypes = [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_char_p,
                    ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_size_t,
                    ctypes.c_void_p, ctypes.c_size_t]
    fun.restype = ctypes.c_int
    salt, value, result = secrets.token_bytes(16), clear.encode(), ctypes.create_string_buffer(256)
    if fun(2, 19456, 1, value, len(value), salt, len(salt), 32, result, len(result)):
        raise RuntimeError("Argon2id hash generation failed")
    return result.value.decode()


def seed(command: list[str], password: str) -> str:
    login = "kbcheck-" + uuid.uuid4().hex[:12]
    workspace, project, user = (str(uuid.uuid4()) for _ in range(3))
    sql = f"""BEGIN;
INSERT INTO core.workspace (id, code, name) VALUES ('{workspace}', '{login}', 'KB CI');
INSERT INTO core.project (id, workspace_id, code, name, source_kind)
VALUES ('{project}', '{workspace}', '{login}', 'KB CI', 'DIR');
INSERT INTO core.app_user (id, login_id, display_name, password_hash)
VALUES ('{user}', '{login}', 'KB CI', '{a2_hash(password)}');
INSERT INTO core.project_member (project_id, user_id, role) VALUES ('{project}', '{user}', 'OWNER');
COMMIT;
"""
    subprocess.run([*command, "-X", "-v", "ON_ERROR_STOP=1", "-q"], input=sql, text=True, check=True)
    return login


def pdf(text: str) -> bytes:
    payload = f"BT /F1 14 Tf 20 80 Td ({text}) Tj ET".encode()
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 100] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        f"<< /Length {len(payload)} >>\nstream\n".encode() + payload + b"\nendstream",
    ]
    data, offsets = b"%PDF-1.4\n", []
    for i, obj in enumerate(objects, 1):
        offsets.append(len(data))
        data += f"{i} 0 obj\n".encode() + obj + b"\nendobj\n"
    start = len(data)
    data += b"xref\n0 6\n0000000000 65535 f \n"
    data += b"".join(f"{o:010d} 00000 n \n".encode() for o in offsets)
    return data + f"trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n".encode()


class Client:
    def __init__(self, base: str):
        self.base = base.rstrip("/")
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

    def call(self, method, path, body=None, *, headers=None, raw=False, status=None):
        headers = dict(headers or {})
        if body is not None and not isinstance(body, (bytes, bytearray)):
            headers["Content-Type"] = "application/json"
            body = json.dumps(body).encode()
        url = urllib.parse.urljoin(self.base + "/", path)
        target, origin = urllib.parse.urlsplit(url), urllib.parse.urlsplit(self.base)
        if (target.scheme, target.netloc) != (origin.scheme, origin.netloc):
            raise RuntimeError("Unexpected origin in API link")
        req = urllib.request.Request(url, data=body, headers=headers, method=method)
        try:
            with self.opener.open(req, timeout=20) as response:
                assert status is None or response.status == status, (method, path, response.status)
                data = response.read()
                return data if raw else (json.loads(data) if data else None)
        except urllib.error.HTTPError as error:
            if status == error.code:
                return None
            request_path = urllib.parse.urlsplit(path).path
            if request_path.startswith("/api/v1/uploads/"):
                raise RuntimeError(f"{method} /api/v1/uploads/[redacted]: {error.code}") from None
            raise RuntimeError(f"{method} {request_path}: {error.code}: {error.read().decode(errors='replace')[:600]}") from None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True)
    parser.add_argument("--seed-compose", action="store_true", help="only on a disposable launched compose project")
    parser.add_argument("--seed-local", action="store_true", help="only on a disposable PGHOST/PGPORT/PGDATABASE")
    a = parser.parse_args()
    u = urllib.parse.urlsplit(a.base)
    if u.scheme != "http" or u.hostname not in {"127.0.0.1", "localhost", "::1"}:
        parser.error("Use a local disposable deployment")
    if a.seed_compose and a.seed_local:
        parser.error("Choose only one seed path")
    password = secrets.token_urlsafe(36) if a.seed_compose or a.seed_local else os.environ["KB_SMOKE_PASSWORD"]
    seed_cmd = None
    if a.seed_compose:
        seed_cmd = ["docker", "compose", "exec", "-T", "db", "psql", "-U", "postgres", "-d", "systivra"]
        login = seed(seed_cmd, password)
    elif a.seed_local:
        if os.environ.get("PGHOST") not in {"127.0.0.1", "localhost", "::1"} or not os.environ.get("PGDATABASE", "").startswith("fumi_smoke"):
            parser.error("Local seed is restricted to loopback and a disposable fumi_smoke database")
        seed_cmd = ["psql"]
        login = seed(seed_cmd, password)
    else:
        login = os.environ["KB_SMOKE_LOGIN"]
    c = Client(a.base)
    memberships = c.call("POST", "/api/v1/auth/login", {"login_id": login, "password": password})["memberships"]
    assert len(memberships) == 1, "Smoke account must be dedicated to a single disposable project"
    project = memberships[0]["project_id"]
    prefix = f"/api/v1/projects/{project}"
    mime = "application/pdf"
    title = f"KB release {uuid.uuid4()}"
    docs = prefix + "/documents"
    words = ["coppermonarch", "silverharbor", "goldenfrontier"]

    def ingest(number, did=None):
        contents = pdf("Fumishiru knowledge release proof " + words[number - 1])
        grant = c.call("POST", docs + ":upload-url", {"filename": f"release-v{number}.pdf", "mime_type": mime, "size_bytes": len(contents)})
        c.call("PUT", grant["upload_url"], contents, headers={"Content-Type": "application/octet-stream"}, raw=True)
        registration = docs if not did else f"{docs}/{did}/revisions"
        metadata = {
            "object_key": grant["object_key"], "doc_type": "BASIC_DESIGN", "title": title,
            "source_revision": f"v{number}", "mime_type": mime,
        }
        if did:
            observed = c.call("GET", f"/api/v1/documents/{did}/revisions")["items"]
            metadata["expected_current_revision_id"] = next(x["id"] for x in observed if x["status"] == "CURRENT")
            metadata["expected_pending_revision_id"] = next((x["id"] for x in observed if x["status"] == "PENDING"), None)
        if number == 1:
            registration += "?parse=true"
        created = c.call("POST", registration, metadata)
        if number == 1:
            replay = c.call("POST", registration, metadata)
            assert created["job_id"] and replay["job_id"] == created["job_id"], "Registration replay changed its parse receipt"
            assert replay["document"]["id"] == created["document"]["id"]
            history = c.call("GET", prefix + "/jobs?limit=10")["items"]
            assert [row["job_id"] for row in history].count(created["job_id"]) == 1, "Accepted job is not recoverable in history"
        return contents, created

    def parse(created):
        job = {"job_id": created["job_id"]} if created.get("job_id") else c.call(
            "POST", created["next"]["parse"], b"", headers={"idempotency-key": str(uuid.uuid4())}
        )
        wait_for(job, "parse")

    def wait_for(job, operation):
        start = time.monotonic()
        while time.monotonic() - start < 75:
            response = c.call("GET", f"/api/v1/jobs/{job['job_id']}")
            if response["status"] == "SUCCEEDED":
                return
            if response["status"] not in {"QUEUED", "PENDING", "RUNNING"}:
                raise RuntimeError(f"{operation} did not succeed: {response}")
            time.sleep(0.25)
        raise RuntimeError(f"worker {operation} timed out")

    v1, first = ingest(1)
    document = first["document"]["id"]
    parse(first)
    rid1 = c.call("GET", f"/api/v1/documents/{document}")["current_revision"]["id"]
    v2, second = ingest(2, document)
    rid2 = second["revision"]["id"]
    assert rid1 != rid2
    assert c.call("GET", f"/api/v1/documents/{document}")["current_revision"]["id"] == rid1, "Unparsed revision became current"

    _, third = ingest(3, document)
    rid3 = third["revision"]["id"]
    assert rid3 not in {rid1, rid2}
    _, reopened = ingest(2, document)
    assert reopened["revision"]["id"] == rid2, "Restaging identical bytes made a duplicate revision"
    history = c.call("GET", f"/api/v1/documents/{document}/revisions")["items"]
    assert {row["id"]: row["status"] for row in history} == {
        rid1: "CURRENT", rid2: "PENDING", rid3: "SUPERSEDED"
    }
    parse(reopened)
    assert c.call("GET", f"/api/v1/documents/{document}")["current_revision"]["id"] == rid2
    selected = []
    for body, rid, word in [(v1, rid1, words[0]), (v2, rid2, words[1])]:
        retrieved = c.call("GET", f"/api/v1/documents/{document}/revisions/{rid}/content", raw=True)
        assert retrieved == body, "Original bytes differ"
        tree = c.call("GET", f"/api/v1/documents/{document}/tree?" + urllib.parse.urlencode({"revision_id": rid}))
        page = next((node for node in tree["nodes"] if node["locator"].get("page") == 1), None)
        assert page is not None, "Fixed-version page is absent from the document tree"
        chunks = c.call("GET", f"/api/v1/documents/{document}/chunks?" + urllib.parse.urlencode({
            "revision_id": rid, "node_id": page["id"], "limit": 1,
        }))["items"]
        assert chunks and word in chunks[0]["text"], "Fixed-version chapter does not match its original"
        hits = c.call("POST", prefix + "/knowledge/search", {
            "query": word, "mode": "lexical", "filters": {"revision_id": rid},
        })["results"]
        assert hits and all(x["revision"]["id"] == rid for x in hits), (rid, hits)
        chunk_path = f"/api/v1/chunks/{hits[0]['chunk_id']}"
        pin = urllib.parse.urlencode({"document_id": document, "revision_id": rid})
        detail = c.call("GET", f"{chunk_path}?{pin}")
        assert (detail["document_id"], detail["revision_id"]) == (document, rid)
        assert detail["chunk_id"] == hits[0]["chunk_id"] and word in detail["text"]
        for neighbor in detail["neighbors"]["prev"] + detail["neighbors"]["next"]:
            adjacent = c.call("GET", f"/api/v1/chunks/{neighbor}?{pin}")
            assert (adjacent["document_id"], adjacent["revision_id"]) == (document, rid)
        if rid == rid1:
            c.call("GET", chunk_path, status=404)
            c.call("GET", f"{chunk_path}?revision_id={rid}", status=400)
            c.call("GET", f"{chunk_path}?document_id={document}&revision_id={rid2}", status=404)
        else:
            assert c.call("GET", chunk_path)["revision_id"] == rid2
        selected.append((uuid.UUID(hits[0]["chunk_id"]), uuid.UUID(hits[0]["evidence_id"])))
        evidence = c.call("GET", f"/api/v1/evidence/{hits[0]['evidence_id']}")
        assert evidence["revision_id"] == rid and evidence["document_id"] == document
        assert evidence["locator"]["page"] == 1 and word in evidence["quote"], evidence
    hits = c.call("POST", prefix + "/knowledge/search", {"query": words[0], "mode": "lexical"})["results"]
    assert all(h["revision"]["id"] != rid1 for h in hits), "Default search returned retired revision"

    if seed_cmd:
        relation = uuid.uuid4()
        project_id = uuid.UUID(project)
        source, evidence_id = selected[1]
        target, _ = selected[0]
        sql = f"""INSERT INTO corpus.chunk_relation
          (id, project_id, src_chunk_id, dst_chunk_id, relation, method, evidence_id)
          VALUES ('{relation}', '{project_id}', '{source}', '{target}', 'RELATED', 'MANUAL', '{evidence_id}');"""
        subprocess.run([*seed_cmd, "-X", "-v", "ON_ERROR_STOP=1", "-q"], input=sql, text=True, check=True)
        parse(reopened)
        preserved = subprocess.check_output(
            [*seed_cmd, "-X", "-Atc", f"SELECT count(*) FROM corpus.chunk_relation WHERE id='{relation}' AND evidence_id='{evidence_id}';"],
            text=True,
        ).strip()
        assert preserved == "1", "Reparse removed a curated evidence relation"
        print("Curated relation and evidence persisted after reparse")

        # Change the active index only in a project just seeded by this test.
        indexes = prefix + "/index-builds"
        created = c.call("POST", indexes, {"model": "local-hash-1024-v2"}, status=202)
        wait_for(created, "index build")
        bid = created["build"]["id"]
        activation = f"{indexes}/{bid}:activate"
        c.call("POST", activation, {}, status=400)
        initial = {"expected_active_build_id": None}
        switched = c.call("POST", activation, initial)
        assert switched["is_active"] and switched["id"] == bid
        c.call("POST", activation, initial, status=409)
        current = [item["id"] for item in c.call("GET", indexes)["items"] if item["is_active"]]
        assert current == [bid], "Stale index confirmation changed the active build"
        print("Fixed revision details and index cutover preconditions verified")

    for path in ("/code/repositories", "/impacts", "/change-inquiries", "/test/overview", "/agents", "/workflows"):
        c.call("GET", prefix + path, status=404)
    print("PG16 KB smoke: real import, two revisions, worker, search, exact PDF evidence and retired routes")


if __name__ == "__main__":
    main()
