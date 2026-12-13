#!/usr/bin/env python3
"""Create a sibling SHA-256 JSONL for an operator-controlled, read-only intake folder."""
import argparse
import hashlib
import json
from pathlib import Path


def prepare(manifest):
    if manifest.is_symlink() or not manifest.is_file() or manifest.stat().st_size > 16 * 1024**2:
        raise ValueError("Use a regular UTF-8 manifest of at most 16 MiB")
    result = bytearray()
    count = 0
    for line, text in enumerate(manifest.read_text(encoding="utf-8").splitlines(), 1):
        if not text.strip():
            result.extend(b"\n")
            continue
        entry = json.loads(text)
        if not isinstance(entry, dict) or not isinstance(entry.get("path"), str) or not entry.get("doc_type"):
            raise ValueError(f"line {line}: path and doc_type are required")
        path = manifest.parent
        for part in entry["path"].split("/"):
            if part in ("", ".", "..") or ":" in part or "\\" in part:
                raise ValueError(f"line {line}: expected a relative path")
            path = path / part
            if path.is_symlink():
                raise ValueError(f"line {line}: symlink not accepted")
        if not path.is_file() or not 0 < path.stat().st_size <= 100 * 1024**2:
            raise ValueError(f"line {line}: expected nonempty file <= 100 MiB")
        digest = hashlib.sha256()
        with path.open("rb") as f:
            for chunk in iter(lambda: f.read(1024**2), b""):
                digest.update(chunk)
        checksum = digest.hexdigest()
        if "sha256" in entry and str(entry["sha256"]).removeprefix("sha256:").lower() != checksum:
            raise ValueError(f"line {line}: existing SHA-256 does not match; verify the version")
        entry["sha256"] = checksum
        result.extend((json.dumps(entry, separators=(",", ":"), ensure_ascii=False) + "\n").encode())
        count += 1
        if count > 100_000 or len(result) > 16 * 1024**2:
            raise ValueError("Split the manifest: max 100,000 rows and 16 MiB after pinning")
    if not count or len(result) > 16 * 1024**2:
        raise ValueError("Manifest must contain data and be <= 16 MiB after pinning")
    return result, count


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    source = parser.parse_args().manifest
    target = source.with_suffix(".pinned.jsonl")
    try:
        result, count = prepare(source)
        with target.open("xb") as out:
            out.write(result)
        print(f"{count} files: {target}")
    except (ValueError, OSError) as error:
        parser.error(str(error))
