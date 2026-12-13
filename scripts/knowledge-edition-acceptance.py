#!/usr/bin/env python3
"""Browser intake and compare-before-switch in a dedicated PG16 API/Worker fixture."""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import runpy
import secrets
import time
import urllib.parse
import uuid

helpers = runpy.run_path(str(Path(__file__).with_name("knowledge-release-smoke.py")))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True)
    parser.add_argument("--compose", action="store_true", help="only in an isolated CI Compose project")
    args = parser.parse_args()
    url = urllib.parse.urlsplit(args.base)
    if url.scheme != "http" or url.hostname not in {"127.0.0.1", "localhost"} or not __debug__:
        parser.error("requires a disposable loopback API with Python assertions enabled")
    if args.compose:
        if os.environ.get("FUMISHIRU_DISPOSABLE_COMPOSE") != "1":
            parser.error("set FUMISHIRU_DISPOSABLE_COMPOSE=1 only for an isolated fixture")
        seed = ["docker", "compose", "exec", "-T", "db", "psql", "-U", "postgres", "-d", "systivra"]
    else:
        if (os.environ.get("PGHOST") not in {"127.0.0.1", "localhost"}
                or not os.environ.get("PGDATABASE", "").startswith("fumi_smoke")):
            parser.error("requires a disposable fumi_smoke PostgreSQL fixture")
        seed = ["psql"]
    password = secrets.token_urlsafe(36)
    login = helpers["seed"](seed, password)
    client = helpers["Client"](args.base)
    projects = client.call("POST", "/api/v1/auth/login", {"login_id": login, "password": password})
    project = projects["memberships"][0]["project_id"]
    documents = f"/api/v1/projects/{project}/documents"

    def prepare(word, source):
        blob = helpers["pdf"](f"source {word}")
        grant = client.call("POST", documents + ":upload-url", {
            "filename": f"{word}.pdf", "mime_type": "application/pdf", "size_bytes": len(blob),
        })
        client.call("PUT", grant["upload_url"], blob,
                    headers={"Content-Type": "application/octet-stream"}, raw=True)
        return {
            "client_id": str(uuid.uuid4()), "object_key": grant["object_key"],
            "title": f"Evidence {word}", "doc_type": "BASIC_DESIGN",
            "source_revision": source, "mime_type": "application/pdf",
        }

    def wait(job):
        until = time.monotonic() + 30
        while time.monotonic() < until:
            view = client.call("GET", f"/api/v1/jobs/{job}")
            if view["status"] == "SUCCEEDED":
                return
            assert view["status"] in {"QUEUED", "RUNNING", "PENDING"}, view
            time.sleep(0.25)
        raise RuntimeError("parse did not finish")

    first, bad = prepare("original", "v1"), prepare("other", "bad")
    bad["title"] = ""
    packet = {"items": [first, bad]}
    accepted, rejected = client.call("POST", documents + ":browser-import", packet)["items"]
    assert accepted["client_id"] == first["client_id"] and accepted["error"] is None
    assert rejected["client_id"] == bad["client_id"] and rejected["error"] and rejected["job_id"] is None
    replay = client.call("POST", documents + ":browser-import", packet)["items"][0]
    assert replay["job_id"] == accepted["job_id"] and replay["revision_id"] == accepted["revision_id"]
    wait(accepted["job_id"])
    doc, a = accepted["document_id"], accepted["revision_id"]
    regular = f"/api/v1/documents/{doc}"
    old_time = client.call("GET", regular)["updated_at"]

    second = prepare("updated", "v2")
    second["target_document_id"] = doc
    second["expected_current_revision_id"] = a
    two_updates = dict(second, client_id=str(uuid.uuid4()))
    client.call("POST", documents + ":browser-import", {"items": [second, two_updates]}, status=400)
    assert len(client.call("GET", regular + "/revisions")["items"]) == 1
    receipt = client.call("POST", documents + ":browser-import", {"items": [second]})["items"][0]
    wait(receipt["job_id"])
    b = receipt["revision_id"]

    # Exact receipts still replay after publication. A stale browser packet cannot supersede it.
    assert client.call("POST", documents + ":browser-import", {"items": [second]})["items"][0] == receipt
    stale = dict(prepare("outdated", "old"), target_document_id=doc, expected_current_revision_id=a)
    failure = client.call("POST", documents + ":browser-import", {"items": [stale]})["items"][0]
    assert failure["error"]["status"] == 409 and failure["job_id"] is None, failure
    third = dict(prepare("waiting", "v3"), expected_current_revision_id=b)
    c = client.call("POST", documents + f"/{doc}/revisions", {
        key: value for key, value in third.items() if key != "client_id"
    })["revision"]["id"]

    append_url = documents + f"/{doc}/revisions"
    contender = prepare("newer", "contender")
    client.call("POST", append_url, contender, status=409)
    client.call("POST", append_url, dict(contender, expected_current_revision_id=b), status=409)
    assert {row["id"]: row["status"] for row in client.call("GET", regular + "/revisions")["items"]} == {
        a: "SUPERSEDED", b: "CURRENT", c: "PENDING",
    }
    listing = client.call("GET", documents + "?status=NOT_PARSED")["items"]
    assert len(listing) == 1 and listing[0]["pending_revision_id"] == c
    assert listing[0]["pending_source_revision"] == "v3" and listing[0]["parse_status"] == "SUCCEEDED"
    latest = client.call("GET", regular)
    assert latest["current_revision"]["id"] == b and latest["updated_at"] > old_time
    switch = documents + f"/{doc}/revisions/{a}:activate"
    client.call("POST", switch, {
        "expected_current_revision_id": b, "expected_pending_revision_id": None,
        "pending_policy": "preserve",
    }, status=409)
    result = client.call("POST", switch, {
        "expected_current_revision_id": b, "expected_pending_revision_id": c,
        "pending_policy": "preserve",
    })
    assert {row["id"]: row["status"] for row in result["items"]} == {
        a: "CURRENT", b: "SUPERSEDED", c: "PENDING",
    }
    final = client.call("GET", regular)
    assert final["updated_at"] > latest["updated_at"]
    third_job = client.call("POST", regular + f"/revisions/{c}:parse", b"",
                            headers={"idempotency-key": str(uuid.uuid4())})
    wait(third_job["job_id"])
    assert client.call("GET", regular)["current_revision"]["id"] == c

    # Discard only when the requester has explicitly observed that pending version.
    fourth = dict(prepare("discardcandidate", "v4"), expected_current_revision_id=c)
    d = client.call("POST", documents + f"/{doc}/revisions", {
        key: value for key, value in fourth.items() if key != "client_id"
    })["revision"]["id"]
    discard = client.call("POST", switch, {
        "expected_current_revision_id": c, "expected_pending_revision_id": d,
        "pending_policy": "discard",
    })
    assert {row["id"]: row["status"] for row in discard["items"]}[d] == "SUPERSEDED"
    assert client.call("GET", regular)["current_revision"]["id"] == a
    def compete(body):
        try:
            return client.call("POST", append_url, body, status=201)["revision"]["id"]
        except RuntimeError as error:
            if ": 409:" not in str(error):
                raise
            return None

    uploads = [dict(prepare(label, label), expected_current_revision_id=a) for label in ("one", "two")]
    with ThreadPoolExecutor(max_workers=2) as pool:
        winners = [rid for rid in pool.map(compete, uploads) if rid]
    assert len(winners) == 1, winners
    editions = client.call("GET", regular + "/revisions")["items"]
    assert [r["id"] for r in editions if r["status"] == "CURRENT"] == [a]
    assert [r["id"] for r in editions if r["status"] == "PENDING"] == winners
    print("PASS: mixed intake, durable replay, stale and competing editions, pending preservation")


if __name__ == "__main__":
    main()
