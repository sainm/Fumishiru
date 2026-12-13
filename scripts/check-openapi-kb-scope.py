#!/usr/bin/env python3
"""Check the reduced API; normalize approved removals and a legacy metadata typo."""
import argparse
import json
from pathlib import Path
import re

# These former endpoints were deliberately retired, not accidentally changed.
RETIRED_PROJECT = re.compile(
    r"^/api/v1/projects/\{pid\}/(?:code|impacts|change-inquiries|test|ai|agents|agent-runs|"
    r"approvals|mcp|workflows|workflow-runs)(?:/|:|$)"
)
RETIRED_GLOBAL = re.compile(r"^/api/v1/(?:code|impacts|mcp)(?:/|:|$)")


def retired(path):
    return RETIRED_PROJECT.search(path) or RETIRED_GLOBAL.search(path)


p = argparse.ArgumentParser(description=__doc__)
p.add_argument("current", type=Path)
p.add_argument("--base", type=Path)
p.add_argument("--normalized-base", type=Path)
a = p.parse_args()
current = json.loads(a.current.read_text())
found = [path for path in current["paths"] if retired(path)]
if found:
    p.error(f"retired endpoints present: {found}")
if (a.base is None) != (a.normalized_base is None):
    p.error("--base and --normalized-base must be used together")
if a.base:
    base = json.loads(a.base.read_text())
    approved = [path for path in base["paths"] if retired(path)]
    for path in approved:
        del base["paths"][path]
    # Earlier OpenAPI labeled raw octet-stream bytes as a JSON-like array of
    # integers. Wire behavior has always been raw bytes. Normalize only that
    # exact historical declaration, not future changes to the upload contract.
    upload = "/api/v1/uploads/{token}"
    legacy = (base["paths"].get(upload, {}).get("put", {}).get("requestBody", {})
              .get("content", {}).get("application/octet-stream", {}))
    if legacy.get("schema") == {
        "type": "array", "items": {"type": "integer", "format": "int32", "minimum": 0}
    }:
        legacy["schema"] = {"type": "string", "format": "binary"}
        print("Normalized the historical raw-upload schema annotation")
    a.normalized_base.write_text(json.dumps(base, indent=2) + "\n")
    print(f"Removed {len(approved)} retired paths from the compatibility baseline; retained changes remain checked")
else:
    print(f"KB API scope verified ({len(current['paths'])} paths)")
