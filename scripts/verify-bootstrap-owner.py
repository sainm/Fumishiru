#!/usr/bin/env python3
"""First-run check. Only use on an empty, disposable local CI deployment."""
import argparse
import json
import os
import secrets
import subprocess
import urllib.parse
import urllib.request
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--base", required=True)
parser.add_argument("--compose", action="store_true")
args = parser.parse_args()
url = urllib.parse.urlsplit(args.base)
if url.scheme != "http" or url.hostname not in {"127.0.0.1", "localhost", "::1"}:
    parser.error("requires local test API")
if not args.compose and (os.environ.get("PGHOST") != "127.0.0.1" or
                         not os.environ.get("PGDATABASE", "").startswith("fumi_smoke")):
    parser.error("requires a disposable fumi_smoke database")
login = "bootstrap-" + secrets.token_hex(6)
password = secrets.token_urlsafe(36)
command = [Path(__file__).with_name("bootstrap-owner.sh"), "--compose" if args.compose else "--database",
           login, "FIRST", "KB01"]
subprocess.run(command, input=password + "\n", text=True, check=True)
duplicate = subprocess.run(command, input=secrets.token_urlsafe(36) + "\n", text=True, capture_output=True)
if not duplicate.returncode or "登録済み" not in duplicate.stderr:
    raise RuntimeError("expected a non-empty database to reject bootstrap")
request = urllib.request.Request(
    args.base.rstrip("/") + "/api/v1/auth/login",
    data=json.dumps({"login_id": login, "password": password}).encode(),
    headers={"Content-Type": "application/json"},
)
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
with opener.open(request, timeout=30) as response:
    memberships = json.load(response)["memberships"]
if len(memberships) != 1 or memberships[0]["role"] != "OWNER":
    raise RuntimeError("initial OWNER membership missing")
print("First login and repeat bootstrap refusal passed.")
