"""使い捨てのナレッジ評価環境用。認証情報は環境変数で指定する。"""
import http.cookiejar
import json
import os
import subprocess
import time
import urllib.request
import urllib.error

BASE_URL = os.environ.get("FUMISHIRU_BASE_URL", "http://127.0.0.1:18088")
DB = os.environ["PGDATABASE"]
if not DB.endswith(("_verify", "_eval", "_test")):
    raise RuntimeError("使い捨ての評価 DB（_verify / _eval / _test）を指定してください")
LOGIN_ID = os.environ.get("FUMISHIRU_LOGIN_ID", "alice")
PASSWORD = os.environ["FUMISHIRU_PASSWORD"]
NEO4J = ["cypher-shell", "-a", os.getenv("NEO4J_URI", "bolt://localhost:7687"),
         "-u", os.getenv("NEO4J_USER", "neo4j"), "-d", os.getenv("NEO4J_DATABASE", "neo4j"),
         "--format", "plain"]
if not os.environ.get("NEO4J_PASSWORD"):
    raise RuntimeError("NEO4J_PASSWORD が必要です")

cookies = http.cookiejar.CookieJar()
opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cookies))


def call(method: str, route: str, body: dict | None = None) -> dict:
    data = None
    headers = {}
    if body is not None:
        data = json.dumps(body, ensure_ascii=False).encode("utf-8")
        headers["content-type"] = "application/json"
    request = urllib.request.Request(
        f"{BASE_URL}/api/v1{route}", data=data, headers=headers, method=method
    )
    try:
        with opener.open(request, timeout=60) as response:
            raw = response.read()
            return json.loads(raw) if raw else {}
    except urllib.error.HTTPError as error:
        raise RuntimeError(
            f"{method} {route}: HTTP {error.code}: {error.read().decode('utf-8', 'replace')}"
        ) from error


def psql(sql: str) -> str:
    result = subprocess.run(
        ["psql", "-d", DB, "-v", "ON_ERROR_STOP=1", "-tA", "-c", sql],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(f"psql failed: {result.stderr.strip()}")
    return result.stdout.strip()


def upload(pid: str, data: bytes, filename: str, mime: str) -> str:
    created = call(
        "POST",
        f"/projects/{pid}/documents:upload-url",
        {"filename": filename, "size_bytes": len(data), "mime_type": mime},
    )
    url = created["upload_url"]
    if url.startswith("/"):
        url = BASE_URL + url
    request = urllib.request.Request(
        url,
        data=data,
        method="PUT",
        headers={"Content-Type": "application/octet-stream"},
    )
    opener.open(request, timeout=120).read()
    return created["object_key"]


def parse(did: str, rid: str) -> dict:
    request = urllib.request.Request(
        f"{BASE_URL}/api/v1/documents/{did}/revisions/{rid}:parse",
        data=b"",
        method="POST",
        headers={"idempotency-key": f"rev-eval-{rid}"},
    )
    with opener.open(request, timeout=60) as response:
        raw = response.read()
        return json.loads(raw) if raw else {}


def wait_parse(rid: str, timeout: float = 240) -> str:
    deadline = time.time() + timeout
    while time.time() < deadline:
        status = psql(
            "SELECT status FROM corpus.parse_run "
            f"WHERE revision_id='{rid}' ORDER BY started_at DESC LIMIT 1;"
        )
        if status in ("SUCCEEDED", "FAILED", "CANCELLED", "TIMEOUT"):
            return status
        time.sleep(0.5)
    raise RuntimeError("parse timeout")
