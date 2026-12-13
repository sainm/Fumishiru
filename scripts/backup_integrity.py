"""Shared streaming backup and restore checks. Requires Python >=3.12 and PostgreSQL 16."""
import argparse
import base64
import hashlib
import json
import re
import subprocess
import sys
import tarfile
import time
from pathlib import Path, PurePosixPath

TABLES = Path(__file__).with_name("backup-tables.txt").read_text().split()
HASH_TABLES = (
    "core.project", "core.app_user", "corpus.document", "corpus.document_revision",
    "corpus.chunk", "corpus.evidence", "graph_meta.entity",
    "graph_meta.relationship", "core.external_identity",
)
ARCHIVES = {"dump": "db.pgdump", "originals": "originals.tar.gz"}


class PendingBulk(ValueError):
    """The only retryable acquisition failure: a worker is still pinning files."""


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def digest(stream):
    result = hashlib.sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b""):
        result.update(block)
    return result.hexdigest()


def archive_metadata(directory):
    result = {}
    for key, filename in ARCHIVES.items():
        path = directory / filename
        require(path.is_file() and not path.is_symlink() and path.stat().st_size > 0,
                f"missing backup: {filename}")
        with path.open("rb") as stream:
            result.update({key: filename, key + "_bytes": path.stat().st_size,
                           key + "_sha256": digest(stream)})
    return result


def preflight(directory):
    manifest = json.loads((directory / "manifest.json").read_text())
    require(manifest.get("format_version") == 2, "manifest v2 required; keep legacy backup for manual recovery")
    for field, expected in archive_metadata(directory).items():
        require(manifest.get(field) == expected, f"archive mismatch: {field}")
    require(isinstance(manifest.get("encrypted"), bool), "invalid encryption flag")
    if "resume" in manifest:
        counts = directory / "counts.tsv"
        require(counts.is_file() and not counts.is_symlink() and counts.read_bytes() ==
                "".join(f"{k}\t{v}\n" for k, v in manifest["table_counts"].items()).encode(),
                "archive mismatch: counts.tsv")
    return manifest


def blob_hash(token):
    require(isinstance(token, str) and re.fullmatch(r"[A-Za-z0-9_-]{43}", token),
            "invalid frozen hash")
    binary = base64.urlsafe_b64decode(token + "=")
    require(base64.urlsafe_b64encode(binary).decode().rstrip("=") == token, "invalid frozen digest")
    return binary.hex()


def batch_objects(content, project, token):
    require(hashlib.sha256(content).hexdigest() == blob_hash(token), "frozen manifest mismatch")
    batch = json.loads(content)
    require(batch.get("project_id") == project and isinstance(batch.get("rows"), list)
            and 0 < len(batch["rows"]) <= 100000, "invalid frozen project or rows")
    require(batch.get("mode") in ("FULL", "INCREMENTAL", "REINDEX")
            and batch.get("on_duplicate") in ("SKIP", "FAIL"), "invalid frozen import options")
    previous = 0
    for row in batch["rows"]:
        line = row.get("line")
        require(type(line) is int and previous < line <= 2147483647, "invalid frozen line")
        previous = line
        if isinstance(row.get("error"), str):
            continue
        entry = row.get("entry")
        require(isinstance(entry, dict) and entry.get("path") and entry.get("path") == row.get("path")
                and entry.get("source_id") and entry.get("doc_type"), "invalid frozen entry")
        token = row.get("hash")
        yield f"raw/{project}/bulk/{token}", blob_hash(token)


def archive_originals(archive, data, references):
    """Archive only the immutable bytes required by this database snapshot."""
    root = Path(data).resolve(strict=True)
    names = set(references)

    def original(name):
        key = PurePosixPath(name)
        require(not key.is_absolute() and ".." not in key.parts and name == str(key),
                "invalid object key")
        path = root / key
        require(path.is_file() and path.resolve() == path, "missing originals or invalid path")
        return path

    for name, (project, token) in references.batches.items():
        names.add(name)
        path = original(name)
        require(0 < path.stat().st_size <= 256 * 1024 * 1024, "invalid frozen manifest")
        for key, _ in batch_objects(path.read_bytes(), project, token):
            names.add(key)
    with tarfile.open(str(archive), "w|gz") as output:
        for name in sorted(names):
            path = original(name)
            entry = tarfile.TarInfo(name)
            entry.size = path.stat().st_size
            entry.mode = 0o600
            with path.open("rb") as source:
                output.addfile(entry, source)


def frozen_objects(archive, batches):
    """Read immutable batch manifests first; tar entries may precede their manifest."""
    pending = dict(batches)
    objects = {}
    if not pending:
        return objects
    with tarfile.open(archive, "r|gz") as stream:
        for entry in stream:
            name = str(PurePosixPath(entry.name))
            if name not in batches:
                continue
            require(name in pending and entry.isfile() and 0 < entry.size <= 256 * 1024 * 1024,
                    "invalid frozen manifest")
            project, token = pending.pop(name)
            with stream.extractfile(entry) as source:
                content = source.read()
            objects.update(batch_objects(content, project, token))
    require(not pending, f"missing frozen manifests: {len(pending)}")
    return objects


class References(dict):
    def __init__(self):
        super().__init__()
        self.batches = {}


def verify_originals(archive, references):
    """Check bytes actually archived, not the source directory, against all revisions."""
    remaining = dict(references)
    for name, sha in frozen_objects(archive, getattr(references, "batches", {})).items():
        require(remaining.setdefault(name, (None, sha))[1] == sha, "conflicting frozen bytes")
    seen = set()
    with tarfile.open(archive, "r|gz") as source:
        for entry in source:
            path = PurePosixPath(entry.name)
            require(not path.is_absolute() and ".." not in path.parts, "invalid archive path")
            name = str(path)
            if name not in remaining and name not in seen:
                continue
            require(name not in seen and entry.isfile(), f"invalid original: {name}")
            seen.add(name)
            size, expected = remaining.pop(name)
            require(size is None or entry.size == size, f"size mismatch: {name}")
            with source.extractfile(entry) as stream:
                require(digest(stream) == expected, f"content mismatch: {name}")
    require(not remaining, f"missing originals: {len(remaining)}")


class Snapshot:
    """Keep the exporting transaction alive until both pg_dump and inspection finish."""

    def __init__(self, database, container=None):
        cmd = ["docker", "exec", "-i", "-e", "PGUSER=postgres", container] if container else []
        self.process = subprocess.Popen(
            [*cmd, "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-d", database],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8",
        )

    def __enter__(self):
        self.process.stdin.write("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;\n"
                                 "SET LOCAL TIME ZONE 'UTC'; SET LOCAL DateStyle='ISO, YMD';\n"
                                 "SET LOCAL bytea_output='hex'; SET LOCAL row_security=off;\n")
        return self

    def __exit__(self, *_):
        self.process.stdin.close()
        self.process.stdout.close()
        if self.process.wait() != 0 and _[0] is None:
            raise RuntimeError("psql failed")

    def rows(self, sql):
        self.process.stdin.write(sql + ";\n\\echo __end__\n")
        self.process.stdin.flush()
        for line in self.process.stdout:
            if line == "__end__\n":
                return
            yield line.rstrip("\n")
        raise RuntimeError("incomplete PostgreSQL result")

    def scalar(self, sql):
        value, = self.rows(sql)
        return value

    def schema(self):
        # Compare actual capabilities and ledger. Never turn observations into
        # adoption decisions: only migrate-catchup with an operator can do that.
        def columns(relation, *names):
            return " AND ".join(
                f"EXISTS (SELECT FROM pg_attribute WHERE attrelid=to_regclass('{relation}') "
                f"AND attname='{name}' AND NOT attisdropped)" for name in names
            )
        markers = [
            ("031", "to_regprocedure('core.request_job_cancel(uuid)') IS NOT NULL", ()),
            ("033", columns("graph_meta.ontology_version", "based_on"), ()),
            ("035", "true", ("corpus.retrieval_run", "corpus.retrieval_stage")),
            ("036", "true", ("corpus.chunk_relation",)),
            ("037", "true", ("core.audit_delivery_receipt",)),
            ("039", columns("corpus.document_revision", "active_parse_id"), ("corpus.parse_stage",)),
            ("040", "to_regprocedure('graph_meta.is_kb_event(text,jsonb)') IS NOT NULL",
             ("graph_meta.kb_entity", "graph_meta.kb_relationship")),
            ("041", columns("corpus.index_build", "target_chunks"), ("corpus.import_source", "corpus.import_line")),
            ("042", columns("corpus.document_revision", "parse_epoch") + " AND " +
             columns("corpus.parse_run", "parse_epoch"), ()),
            ("043", columns("graph_meta.ontology_version", "project_id", "is_kb_template"), ()),
            ("044", columns("core.app_user", "scim_version") + " AND " +
             columns("core.external_group", "scim_version"), ()),
            ("045", "true", ("corpus.import_revision_alias",)),
            ("048", "true", ("corpus.ingest_receipt",)),
            ("050", columns("core.app_user", "scim_deleted_at"), ()),
            ("051", columns("corpus.document", "updated_at"), ()),
            ("052", columns("core.oidc_logout_receipt", "event_digest", "valid_until", "accepted_at"),
             ("core.oidc_logout_receipt",)),
            ("053", columns("graph_meta.projection_state", "unprojected_generation", "rebuilt_generation"),
             ("corpus.eligible_embedding_model",)),
        ]
        ledger = []
        if self.scalar("SELECT to_regclass('core.schema_migration') IS NOT NULL") == "t":
            ledger = list(self.rows("SELECT filename FROM core.schema_migration ORDER BY filename COLLATE \"C\""))
        latest = max((name[:3] for name in ledger), default="000")
        tables = TABLES.copy()
        baseline = None
        gap = False
        for number, flag, names in markers:
            present = [self.scalar(f"SELECT to_regclass('{t}') IS NOT NULL") == "t" for t in names]
            if flag != "true":
                present.append(self.scalar(f"SELECT {flag}") == "t")
            if not any(present):
                require(latest < number, f"schema differs from ledger at {number}")
                gap = True
            else:
                require(not gap and all(present), f"incomplete schema at {number}")
                baseline = number
                if number not in ("040", "053"):  # derived views, not stored rows
                    tables.extend(names)
        require(baseline is not None, "unsupported schema before 031")
        return tables, {"verified_through": baseline, "migrations": ledger}

    def collect(self):
        tables, schema = self.schema()
        refs = References()
        # If a preflight is still reading its unsealed inbox, there is no
        # recoverable snapshot yet. Do not advertise this generation as usable.
        for row in self.rows("SELECT json_build_array(project_id, input->>'batch', input ? 'preflight_key') "
                             "FROM core.job WHERE kind='BULK_IMPORT' "
                             "AND status IN ('PENDING','QUEUED','RUNNING','WAITING_APPROVAL')"):
            project, batch, preflight = json.loads(row)
            if batch is None and not preflight:
                # Legacy, non-resumable manifest-only jobs are retired at migration.
                continue
            if batch is None:
                raise PendingBulk("bulk input not frozen: wait for preflight, then retry backup")
            require(not preflight, "ambiguous frozen input")
            blob_hash(batch)
            refs.batches[f"raw/{project}/bulk/{batch}.json"] = (project, batch)
        counts = {table: int(self.scalar(f"SELECT count(*) FROM {table}")) for table in tables}
        hashes = {}
        # Keep the original v2 checks intact; older manifests have no resume metadata.
        resume = {}
        resume_order = {"core.job": "id", "core.job_checkpoint": "job_id,seq",
                        "corpus.index_build": "id"}
        if "corpus.import_line" in tables:
            resume_order["corpus.import_line"] = "project_id,job_id,line"
        for table in (*HASH_TABLES, *resume_order):
            # One fixed-size digest per row. Never build an unbounded string_agg.
            order = resume_order.get(table, "id, project_id" if table == "corpus.chunk" else "id")
            checksum = hashlib.sha256()
            for value in self.rows(
                f"SELECT encode(sha256(convert_to(to_jsonb(t)::text,'UTF8')),'hex') "
                f"FROM {table} t ORDER BY {order}"
            ):
                checksum.update(bytes.fromhex(value))
            if table in resume_order:
                resume[table] = {"count": int(self.scalar(f"SELECT count(*) FROM {table}")),
                                 "sha256": checksum.hexdigest()}
            else:
                hashes[table] = checksum.hexdigest()
        for row in self.rows("SELECT json_build_array(object_key,file_size,encode(content_hash,'hex')) "
                             "FROM corpus.document_revision"):
            name, size, sha = json.loads(row)
            require(refs.setdefault(name, (size, sha)) == (size, sha), f"conflicting revisions: {name}")
        return {
            "schema": schema, "table_counts": counts, "content_hashes": hashes, "resume": resume,
            "last_audit_at": self.scalar("SELECT max(occurred_at) FROM core.audit_log"),
            "last_job_at": self.scalar("SELECT max(COALESCE(finished_at,started_at,created_at)) FROM core.job"),
        }, refs


def capture(directory, database, data=None, *, retries=0, delay=30):
    require(0 <= retries <= 10 and 1 <= delay <= 300, "invalid preflight retry settings")
    for attempt in range(retries + 1):
        try:
            return capture_once(directory, database, data)
        except PendingBulk:
            if attempt == retries:
                raise
            seconds = min(300, delay * (2 ** attempt))
            print(f"bulk input not frozen: retry {attempt + 1}/{retries} in {seconds}s",
                  file=sys.stderr, flush=True)
            time.sleep(seconds)


def capture_once(directory, database, data):
    version = subprocess.check_output(["pg_dump", "--version"], text=True)
    require(re.search(r"\b16\.", version), "pg_dump 16 required for PostgreSQL 16 restore")
    with Snapshot(database) as db:
        require(db.scalar("SELECT current_setting('server_version_num')::int / 10000") == "16",
                "PostgreSQL 16 source required; do not downgrade an existing volume")
        snapshot = db.scalar("SELECT pg_export_snapshot()")
        require(re.fullmatch(r"[0-9A-Fa-f-]+", snapshot), "snapshot unavailable")
        stamp = db.scalar("SELECT transaction_timestamp()")
        metadata, references = db.collect()
        subprocess.run(["pg_dump", "--format=custom", "--no-owner", "--no-privileges",
                        "--snapshot", snapshot, "--file", directory / "db.pgdump", database], check=True)
    if data is not None:
        archive_originals(directory / "originals.tar.gz", data, references)
    verify_originals(directory / "originals.tar.gz", references)
    (directory / "metadata.json").write_text(json.dumps({**metadata, "captured_at": stamp}))
    (directory / "counts.tsv").write_text("".join(f"{k}\t{v}\n" for k, v in metadata["table_counts"].items()))


def seal(directory, database, data, git_rev, encrypted):
    pending = directory / "metadata.json"
    metadata = json.loads(pending.read_text())
    manifest = {**metadata, **archive_metadata(directory), "format_version": 2,
                "database": database, "git_rev": git_rev, "data_dir": data, "encrypted": encrypted}
    (directory / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    pending.unlink()


def compare(database, container, manifest, originals):
    with Snapshot(database, container) as db:
        metadata, references = db.collect()
    if "resume" not in manifest:
        metadata.pop("resume")
    if "schema" not in manifest:  # original v2 had no schema field
        metadata.pop("schema")
    for key, value in metadata.items():
        require(value == manifest.get(key), f"restored database mismatch: {key}")
    verify_originals(originals, references)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["capture", "seal", "preflight", "compare"])
    parser.add_argument("directory", type=Path)
    parser.add_argument("--database")
    parser.add_argument("--data")
    parser.add_argument("--retries", type=int, default=0)
    parser.add_argument("--delay", type=int, default=30)
    parser.add_argument("--git-rev")
    parser.add_argument("--encrypted", action="store_true")
    parser.add_argument("--container")
    parser.add_argument("--originals", type=Path)
    args = parser.parse_args()
    if args.action == "capture":
        capture(args.directory, args.database, args.data, retries=args.retries, delay=args.delay)
    elif args.action == "seal":
        seal(args.directory, args.database, args.data, args.git_rev, args.encrypted)
    elif args.action == "preflight":
        print(int(preflight(args.directory)["encrypted"]))
    else:
        compare(args.database, args.container,
                json.loads((args.directory / "manifest.json").read_text()), args.originals)
