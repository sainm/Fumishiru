"""Disposable fixtures only; never connect to the caller's PostgreSQL or Neo4j."""
import base64
import hashlib
import io
import json
import tarfile
import os
import runpy
import secrets
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import backup_integrity as integrity

ROOT = Path(__file__).resolve().parents[1]


class BackupChecks(unittest.TestCase):
    def test_restore_upload_origin(self):
        client = runpy.run_path(str(ROOT / "scripts/knowledge-release-smoke.py"))["Client"](
            "http://127.0.0.1:41451")
        with patch.object(client.opener, "open") as opened:
            opened.return_value.__enter__.return_value.read.return_value = b""
            client.call("PUT", "/api/v1/uploads/fixture", b"sample", raw=True)
            self.assertEqual(opened.call_args.args[0].full_url, "http://127.0.0.1:41451/api/v1/uploads/fixture")
            for origin in ("http://127.0.0.1:8080", "https://127.0.0.1:41451"):
                with self.assertRaisesRegex(RuntimeError, "Unexpected origin"):
                    client.call("PUT", origin + "/api/v1/uploads/fixture", b"sample", raw=True)
            self.assertEqual(opened.call_count, 1)

    def test_pending_frozen_manifest_and_originals(self):
        def token(value):
            return base64.urlsafe_b64encode(hashlib.sha256(value).digest()).decode().rstrip("=")
        body = "保留中".encode()
        entry = {"path": "a.pdf", "source_id": "manual", "doc_type": "OTHER"}
        row = {"path": entry["path"], "entry": entry, "hash": token(body)}
        manifest = json.dumps({"project_id": "KB", "mode": "FULL", "on_duplicate": "SKIP", "rows": [
            {**row, "line": 1}, {**row, "line": 2}, {"line": 3, "error": "入力エラー"}
        ]}).encode()
        refs = integrity.References()
        path = f"raw/KB/bulk/{token(manifest)}.json"
        refs.batches[path] = ("KB", token(manifest))
        key = f"raw/KB/bulk/{token(body)}"
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp, "originals.tar.gz")
            def pack(files):
                with tarfile.open(archive, "w:gz") as out:
                    for name, data in files:
                        entry = tarfile.TarInfo("./" + name)
                        entry.size = len(data)
                        out.addfile(entry, io.BytesIO(data))
            pack([(key, body), (path, manifest)])
            integrity.verify_originals(archive, refs)
            for files, reason in [([(path, manifest)], "missing originals"),
                                  ([(key, body)], "missing frozen manifests"),
                                  ([(path, manifest + b" ")], "frozen manifest mismatch"),
                                  ([(key, b"changed"), (path, manifest)], "content mismatch")]:
                pack(files)
                with self.assertRaisesRegex(ValueError, reason):
                    integrity.verify_originals(archive, refs)

    def test_only_unfrozen_import_retries(self):
        with patch.object(integrity, "capture_once", side_effect=[
                integrity.PendingBulk(), integrity.PendingBulk(), None]) as capture, patch("time.sleep") as sleep:
            integrity.capture("dir", "database", retries=3, delay=10)
            self.assertEqual(capture.call_count, 3)
            self.assertEqual([call.args[0] for call in sleep.call_args_list], [10, 20])
        with patch.object(integrity, "capture_once", side_effect=ValueError("missing")) as capture:
            with self.assertRaisesRegex(ValueError, "missing"):
                integrity.capture("dir", "database", retries=3)
            self.assertEqual(capture.call_count, 1)

    def test_incomplete_generation_rejected_before_docker(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            (root / "db.pgdump").write_bytes(b"dump")
            (root / "originals.tar.gz").write_bytes(b"original")
            (root / "metadata.json").write_text("{}")
            integrity.seal(root, "test", "data", "fixture", False)
            integrity.preflight(root)
            (root / "db.pgdump").write_bytes(b"duMp")
            with self.assertRaisesRegex(ValueError, "mismatch"):
                integrity.preflight(root)
            (root / "db.pgdump").write_bytes(b"dump")
            (root / "originals.tar.gz").unlink()
            env = {"PATH": os.environ["PATH"], "NEO4J_URI": "bolt://unused.invalid"}
            attempt = subprocess.run([ROOT / "scripts/restore-drill.sh", root],
                                     capture_output=True, env=env, text=True)
            self.assertNotEqual(attempt.returncode, 0)
            self.assertIn("missing backup: originals.tar.gz", attempt.stderr)

    def test_missing_source_fails_before_dump(self):
        with tempfile.TemporaryDirectory() as name:
            env = {"PATH": os.environ["PATH"], "FUMISHIRU_DATA_DIR": name + "/missing",
                   "BACKUP_ROOT": name + "/backup"}
            result = subprocess.run([ROOT / "scripts/backup.sh"], capture_output=True, env=env)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(Path(name, "backup").exists())

    def test_pg16_streaming_snapshot_and_restore(self):
        for tool in ("pg_ctl", "initdb", "pg_dump", "pg_restore", "psql"):
            self.assertIsNotNone(shutil.which(tool), f"PG16 tool required: {tool}")
        self.assertIn(" 16.", subprocess.check_output(["initdb", "--version"], text=True))
        with tempfile.TemporaryDirectory(prefix="fumi-backup-", dir="/tmp") as tmp:
            env = {"PATH": os.environ["PATH"], "LD_LIBRARY_PATH": os.environ.get("LD_LIBRARY_PATH", ""),
                   "PGPASSWORD": secrets.token_hex(32), "PGHOST": "127.0.0.1", "PGPORT": str(20000 + secrets.randbelow(35000)), "PGUSER": "postgres", "PGDATABASE": "postgres",
                   "FUMISHIRU_DATA_DIR": tmp + "/data", "BACKUP_ROOT": tmp + "/backup",
                   "BACKUP_ENCRYPTION_KEY": secrets.token_hex(32), "LC_ALL": "C.UTF-8"}
            for key in ("FUMISHIRU_DRILL_WORKER", "FUMISHIRU_DOCKER_DRILL", "RESTORE_API_IMAGE", "HOME"):
                if key in os.environ:
                    env[key] = os.environ[key]
            if "FUMISHIRU_DRILL_DIR" in os.environ:
                env["FUMISHIRU_DRILL_DIR"] = os.environ["FUMISHIRU_DRILL_DIR"]
                env["BACKUP_ENCRYPTION_KEY"] = os.environ["FUMISHIRU_DRILL_KEY"]
            with patch.dict(os.environ, env, clear=True):
                data = Path(tmp, "cluster")
                pw = Path(tmp, "secret")
                pw.write_text(os.environ["PGPASSWORD"] + "\n")
                port = os.environ["PGPORT"]
                subprocess.run(["initdb", "-D", data, "--pwfile", pw, "-A", "scram-sha-256", "-U", "postgres",
                                "--no-locale", "-E", "UTF8"], check=True, stdout=subprocess.DEVNULL)
                # runuser in CI cannot necessarily reopen Docker's root-owned stderr.
                subprocess.run(["pg_ctl", "-D", data, "-l", Path(tmp) / "postgres.log", "-o",
                                f"-h 127.0.0.1 -c unix_socket_directories= -p {port} -c jit=off", "-w", "start"], check=True)
                try:
                    for version in ("033", "036", "current"):
                        with self.subTest(version=version):
                            self.exercise_database(Path(tmp) / version, version)
                finally:
                    subprocess.run(["pg_ctl", "-D", data, "-m", "immediate", "-w", "stop"], check=True)

    def exercise_database(self, tmp, version):
        tmp.mkdir()
        source, restored = "source_" + version, "restored_" + version
        subprocess.run(["createdb", source], check=True)
        os.environ.update(PGDATABASE=source, FUMISHIRU_DATA_DIR=str(tmp / "data"),
                          BACKUP_ROOT=str(tmp / "backup"))
        migrations = tmp / "migrations"
        migrations.mkdir()
        for path in (ROOT / "migrations").glob("*.sql"):
            if version == "current" or path.name[:3] <= version:
                (migrations / path.name).symlink_to(path)
        hook = tmp / "upload fixture"
        hook.write_text('#!/bin/sh\nset -eu\n[ "$#" -eq 1 ] && [ -d "$1" ] || exit 1\n'
                        'cp -R "$1" "$BACKUP_ROOT/../offsite"\n')
        hook.chmod(0o700)
        os.environ["BACKUP_UPLOAD_CMD"] = str(hook)
        raw = tmp / "data/raw"
        raw.mkdir(parents=True)
        body = runpy.run_path(str(ROOT / "scripts/knowledge-release-smoke.py"))["pdf"]("Manual intake")
        (raw / "doc").write_bytes(body)
        (raw / "old").write_bytes(b"old")
        # A staging area and abandoned upload have no place in an immutable recovery point.
        (raw.parent / "imports").mkdir()
        (raw.parent / "imports/in-progress").write_bytes(b"mutable")
        (raw / "unregistered").write_bytes(b"unused")
        os.environ["MIGRATIONS_DIR"] = str(migrations)
        subprocess.run([ROOT / "deployment/postgres/init/10-apply-migrations.sh"],
                       check=True, stdout=subprocess.DEVNULL)
        del os.environ["MIGRATIONS_DIR"]
        psql = ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"]
        subprocess.run([*psql, "-f", ROOT / "deployment/postgres/roles.sql"], check=True)
        sql = f"""
        INSERT INTO core.workspace (code,name) VALUES ('W','W');
        INSERT INTO core.project (workspace_id,code,name,source_kind)
          SELECT id, v, v, 'DIR' FROM core.workspace CROSS JOIN (VALUES ('P1'),('P2')) t(v);
        INSERT INTO corpus.document (project_id,doc_type,title)
          SELECT id,'OTHER','Doc' FROM core.project WHERE code='P2';
        INSERT INTO corpus.document_revision
          (document_id,content_hash,object_key,file_size,mime_type,status,acquired_at)
          SELECT id,decode('{hashlib.sha256(body).hexdigest()}','hex'),'raw/doc',
              {len(body)},'application/pdf','CURRENT',now() FROM corpus.document;
        """
        subprocess.run(psql, input=sql, text=True, check=True)
        subprocess.run(psql, input="""
            INSERT INTO corpus.document_revision
              (document_id,content_hash,object_key,file_size,mime_type,status,acquired_at)
              SELECT id,sha256('old'::bytea),'raw/old',3,'application/pdf','SUPERSEDED',now()
              FROM corpus.document;
            UPDATE corpus.document SET current_revision_id=(
              SELECT id FROM corpus.document_revision WHERE status='CURRENT');
            INSERT INTO graph_meta.entity
              (project_id,entity_type,natural_key,name,ontology_version,revision,resolution,first_seen_rev,last_seen_rev)
              SELECT project_id,'Document',id::text,title,'v1','v1','EXACT','v1','v1' FROM corpus.document;
            INSERT INTO code.repository(project_id,kind,url)
              SELECT id,'DIR','legacy-fixture' FROM core.project WHERE code='P1';
        """, text=True, check=True)
        if version == "036":
            # Simulate an archive made before today's audit partition was provisioned.
            # Use only the empty monthly partition of this test's disposable database.
            month = subprocess.check_output([*psql, "-c", "SELECT to_char(now(),'YYYYMM')"], text=True).strip()
            self.assertRegex(month, r"^[0-9]{6}$")
            partition = "core.audit_log_" + month
            self.assertEqual(subprocess.check_output([*psql, "-c", f"SELECT count(*) FROM {partition}"],
                                                     text=True).strip(), "0")
            subprocess.run([*psql, "-c", f"DROP TABLE {partition}"], check=True)
        if version == "033":
            subprocess.run([*psql, "-c", "DELETE FROM core.schema_migration WHERE filename <> '000_baseline'"],
                           check=True)
        with integrity.Snapshot(source) as db:
            self.assertEqual(db.scalar("SELECT count(*) FROM core.project"), "2")
            subprocess.run([*psql, "-c", "UPDATE core.project SET name='modified' WHERE code='P1'"], check=True)
            self.assertEqual(db.scalar("SELECT count(*) FROM core.project WHERE name='modified'"), "0")
        interrupted = version == "current" and bool(os.environ.get("FUMISHIRU_DRILL_WORKER"))
        if version == "current":
            # A new job can exist in the database before any revision is registered.
            def digest(value):
                return base64.urlsafe_b64encode(hashlib.sha256(value).digest()).decode().rstrip("=")
            project = subprocess.check_output([*psql, "-c", "SELECT id FROM core.project WHERE code='P2'"], text=True).strip()
            bulk = raw / project / "bulk"
            bulk.mkdir(parents=True)
            from restore_workflow import docx
            rows = []
            for line, title in enumerate(("受領確認", "承認期限"), 1):
                content = docx(title)
                path = f"restore-{line}.docx"
                entry = {"path": path, "source_id": f"restore-{line}", "doc_type": "BASIC_DESIGN",
                         "title": title, "source_revision": "v1"}
                rows.append({"line": line, "path": path, "entry": entry, "hash": digest(content)})
                if line == 1:
                    (bulk / digest(content)).write_bytes(content)
            rows.append({"line": 3, "error": "マニフェストの書式が不正です"})
            batch = json.dumps({"project_id": project, "manifest": f"imports/{project}/manifest.jsonl",
                                "mode": "INCREMENTAL", "on_duplicate": "SKIP", "rows": rows}).encode()
            subprocess.run(psql, input=f"""
                INSERT INTO core.job(project_id,kind,status,idempotency_key,input)
                VALUES ('{project}','BULK_IMPORT','QUEUED','pending',jsonb_build_object('preflight_key','pending'));
            """, text=True, check=True)
            failed = subprocess.run([ROOT / "scripts/backup.sh"], capture_output=True, text=True,
                                    env=dict(os.environ, BACKUP_PREFLIGHT_RETRIES="1", BACKUP_PREFLIGHT_DELAY_SEC="1"))
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("bulk input not frozen: retry 1/1", failed.stderr)
            self.assertFalse(list((tmp / "backup").iterdir()))
            subprocess.run(psql, input=f"""
                UPDATE core.job SET input=jsonb_build_object('project_id','{project}',
                    'batch','{digest(batch)}','estimated_files',3)
                WHERE idempotency_key='pending';
            """, text=True, check=True)
            (bulk / (digest(batch) + ".json")).write_bytes(batch)
            failed = subprocess.run([ROOT / "scripts/backup.sh"], capture_output=True, text=True)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("missing originals", failed.stderr)
            (bulk / digest(content)).write_bytes(content)
            if interrupted:
                first = self.run_fixture_worker(source, tmp / "data", interrupt=True)
        subprocess.run([ROOT / "scripts/backup.sh"], check=True)
        directory, = (tmp / "backup").iterdir()
        offsite = tmp / "offsite"
        manifest = integrity.preflight(offsite)
        self.assertEqual(manifest, integrity.preflight(directory))
        self.assertEqual(manifest["table_counts"]["corpus.document_revision"], 3 if interrupted else 2)
        expected = max(path.name[:3] for path in migrations.glob("*.sql")) if version == "current" else version
        self.assertEqual(manifest["schema"]["verified_through"], expected)
        self.assertEqual("corpus.chunk_relation" in manifest["table_counts"], version != "033")
        self.assertTrue(manifest["encrypted"])
        self.assertEqual(manifest["table_counts"]["core.project"], 2)
        for archive in integrity.ARCHIVES.values():
            subprocess.run(["openssl", "enc", "-d", "-aes-256-cbc", "-pbkdf2",
                            "-pass", "env:BACKUP_ENCRYPTION_KEY", "-in", offsite / archive,
                            "-out", tmp / archive], check=True)
        with tarfile.open(tmp / "originals.tar.gz") as archive:
            self.assertNotIn("raw/unregistered", archive.getnames())
            self.assertNotIn("imports/in-progress", archive.getnames())
        subprocess.run(["createdb", restored], check=True)
        subprocess.run([*psql, "-d", restored, "-f", ROOT / "deployment/postgres/roles.sql"], check=True)
        subprocess.run(["pg_restore", "--exit-on-error", "--no-owner", "--no-privileges",
                        "-d", restored, tmp / "db.pgdump"], check=True)
        subprocess.run([*psql, "-d", restored, "-f", ROOT / "deployment/postgres/roles.sql"], check=True)
        integrity.compare(restored, None, manifest, tmp / "originals.tar.gz")
        if version == "current":
            subprocess.run([*psql, "-d", restored, "-c", "UPDATE corpus.document SET title='changed' WHERE title='Doc'"], check=True)
            with self.assertRaisesRegex(ValueError, "content_hashes"):
                integrity.compare(restored, None, manifest, tmp / "originals.tar.gz")
            subprocess.run([*psql, "-d", restored, "-c", "UPDATE corpus.document SET title='Doc' WHERE title='changed'"], check=True)
        if version != "current":
            old = subprocess.run([*psql, "-d", restored, "-c", "SET ROLE systivra_app",
                                  "-f", ROOT / "crates/store/src/readiness.sql"], capture_output=True, text=True)
            self.assertNotEqual(old.stdout.strip(), "systivra_app|t")
        adopt = ["--adopt-legacy-through=033"] if version == "033" else []
        subprocess.run([ROOT / "scripts/migrate-catchup.sh", restored, *adopt], check=True,
                       stdout=subprocess.DEVNULL)
        for _ in range(2):  # post-restore setup must be idempotent, and must not remove old logs
            subprocess.run([*psql, "-d", restored, "-f", ROOT / "deployment/postgres/prepare-audit.sql"], check=True)
        subprocess.run([*psql, "-d", restored, "-c",
                        "BEGIN; INSERT INTO core.audit_log(actor_type,actor_id,action,result) "
                        "VALUES ('SYSTEM','drill','restore.test','SUCCESS'); ROLLBACK;"], check=True)
        for role in ("systivra_app", "systivra_scheduler"):
            result = subprocess.check_output([*psql, "-d", restored, "-c", "SET ROLE " + role,
                                              "-f", ROOT / "crates/store/src/readiness.sql"], text=True)
            self.assertEqual(result.strip(), role + "|t")
        with integrity.Snapshot(restored) as db:
            self.assertEqual(db.scalar("SELECT count(*) FROM graph_meta.kb_entity WHERE revision='v1'"), "1")
            self.assertEqual(db.scalar("SELECT count(*) FROM code.repository WHERE url='legacy-fixture'"), "1")
            metadata, refs = db.collect()
            self.assertEqual(metadata["table_counts"]["corpus.document_revision"], 3 if interrupted else 2)
            integrity.verify_originals(tmp / "originals.tar.gz", refs)
        if interrupted:
            self.assertEqual(manifest["resume"]["corpus.import_line"]["count"], 1)
            self.assertGreaterEqual(manifest["resume"]["core.job_checkpoint"]["count"], 1)
            with tarfile.open(tmp / "originals.tar.gz", "r:gz") as archive:
                archive.extractall(tmp / "restored-data", filter="data")
            self.assertFalse((tmp / "restored-data/imports").exists())
            self.assertEqual(self.run_fixture_worker(restored, tmp / "restored-data", interrupt=False), first)
        if version == "current":
            self.azure_transfer_fixture(tmp, directory)
        if version in ("036", "current") and os.environ.get("FUMISHIRU_DRILL_DIR"):
            shutil.copytree(offsite, Path(os.environ["FUMISHIRU_DRILL_DIR"]) / version)
        if version in ("036", "current") and os.environ.get("FUMISHIRU_DOCKER_DRILL") == "1":
            subprocess.run([ROOT / "scripts/restore-drill.sh", offsite], check=True)
        if version == "036":
            subprocess.run([*psql, "-c", "DROP TABLE corpus.retrieval_stage"], check=True)
            with integrity.Snapshot(source) as db, self.assertRaisesRegex(ValueError, "incomplete schema"):
                db.schema()
            return
        (raw / "doc").write_bytes(body[:-1] + b"!")
        failed = subprocess.run([ROOT / "scripts/backup.sh"], capture_output=True, text=True)
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("content mismatch", failed.stderr)
        self.assertEqual(list((tmp / "backup").iterdir()), [directory])

    def run_fixture_worker(self, database, root, *, interrupt):
        """Kill a real worker at the first committed row; only ever restart on a fixture copy."""
        self.assertEqual(database, "source_current" if interrupt else "restored_current")
        self.assertEqual(os.environ["PGHOST"], "127.0.0.1")
        cmd = ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-d", database]

        def query(sql):
            return subprocess.check_output(cmd, input=sql, text=True).strip()

        password = secrets.token_hex(32)
        query(f"ALTER ROLE systivra_scheduler PASSWORD '{password}'")
        env = dict(os.environ, NEO4J_DISABLED="1", WORKER_TICK_SEC="1", WORKER_STALE_SEC="3",
                   FUMISHIRU_DATA_DIR=str(root), BULK_LINE_DELAY_MS="90000" if interrupt else "0",
                   DATABASE_URL=f"postgres://systivra_scheduler:{password}@127.0.0.1:{os.environ['PGPORT']}/{database}")
        first = """SELECT l.document_id,l.revision_id,l.child_job_id FROM corpus.import_line l
                   JOIN core.job j ON j.id=l.job_id WHERE l.line=1 AND l.status='QUEUED'
                   AND j.idempotency_key='pending'"""
        if not interrupt:
            self.assertTrue(query(first))
        worker = subprocess.Popen([os.environ["FUMISHIRU_DRILL_WORKER"]], env=env)
        try:
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                self.assertIsNone(worker.poll(), "fixture worker terminated")
                if interrupt and query(first):
                    # A direct, low-priority request must finish while line 1's bulk child
                    # is still queued behind the sleeping parent in the background lane.
                    query("""WITH seed AS (
                         INSERT INTO corpus.parse_run(revision_id,parser,parser_version,status,parse_epoch)
                         SELECT id,'in-process-pdf','0.1.0','PENDING',parse_epoch
                           FROM corpus.document_revision WHERE object_key='raw/doc' RETURNING id,revision_id)
                         INSERT INTO core.job(project_id,kind,status,idempotency_key,priority,input)
                         SELECT d.project_id,'DOCUMENT_PARSE','QUEUED','interactive',1,
                            jsonb_build_object('project_id',d.project_id,'document_id',d.id,
                                'revision_id',r.id,'parse_run_id',s.id,'object_key',r.object_key,
                                'mime_type',r.mime_type,'file_size',r.file_size)
                         FROM seed s JOIN corpus.document_revision r ON r.id=s.revision_id
                         JOIN corpus.document d ON d.id=r.document_id""")
                    started = time.monotonic()
                    while time.monotonic() - started < 20:
                        state = query("SELECT status FROM core.job WHERE idempotency_key='interactive'")
                        if state == "SUCCEEDED":
                            break
                        self.assertIn(state, ("QUEUED", "RUNNING"))
                        time.sleep(0.2)
                    else:
                        self.fail("interactive parse blocked by bulk import")
                    self.assertEqual(query("SELECT status FROM core.job WHERE input ? 'parent_job'"), "QUEUED")
                    print(f"一括取込中の単票解析: {time.monotonic() - started:.2f} 秒")
                    break
                if not interrupt and query("""SELECT count(*) FROM core.job
                       WHERE status IN ('PENDING','QUEUED','RUNNING')""") == "0":
                    break
                time.sleep(0.2)
            else:
                self.fail("fixture worker timed out")
        finally:
            worker.kill()
            worker.wait()
        status = query("""SELECT status,attempt,progress->>'files_done' FROM core.job
                          WHERE idempotency_key='pending'""")
        if interrupt:
            self.assertEqual(status, "RUNNING|1|1")
            self.assertEqual(query("""SELECT c.seq,c.cursor->>'files_done' FROM core.job_checkpoint c
                                      JOIN core.job j ON j.id=c.job_id WHERE j.idempotency_key='pending'"""), "1|1")
        else:
            self.assertEqual(status, "SUCCEEDED_WITH_ERRORS|2|3")
            self.assertEqual(query("SELECT count(*) FROM corpus.document_revision"), "4")
            self.assertEqual(query("SELECT count(*) FROM corpus.import_source"), "2")
            self.assertEqual(query("SELECT count(*) FROM core.job WHERE kind='DOCUMENT_PARSE' AND input ? 'parent_job'"), "2")
            self.assertEqual(query("""SELECT l.line,l.status,c.status FROM corpus.import_line l
                                      LEFT JOIN core.job c ON c.id=l.child_job_id ORDER BY l.line"""),
                             "1|QUEUED|SUCCEEDED\n2|QUEUED|SUCCEEDED\n3|FAILED|")
            self.assertEqual(query("""SELECT count(DISTINCT r.id) FROM corpus.import_line l
                         JOIN corpus.document_revision r ON r.id=l.revision_id AND r.document_id=l.document_id
                         JOIN corpus.chunk c ON c.revision_id=r.id WHERE r.status='CURRENT'"""), "2")
            self.assertEqual(query("""SELECT count(*) FROM core.job_event WHERE data->>'phase'='RECOVERED'
                                      AND job_id=(SELECT id FROM core.job WHERE idempotency_key='pending')"""), "1")
            print("中断した一括取込の復元・再開、先頭行の同一性、後続の解析・不正行確認: OK")
        return query(first)

    def azure_transfer_fixture(self, tmp, directory):
        # No Azure account: assert wrapper argument order and compare downloaded bytes.
        fake = tmp / "az"
        fake.write_text("""#!/usr/bin/env python3
import os, shutil, sys
from pathlib import Path
assert sys.argv[1:3] == ["storage", "blob"]
key = sys.argv[sys.argv.index("--name")+1]
remote = Path(os.environ["TEST_BLOB_ROOT"]) / key
if sys.argv[3] == "exists":
    value = str(remote.exists())
    print(value if remote.name == "db.pgdump" else value.lower())
    sys.exit(0)
source = Path(sys.argv[sys.argv.index("--file")+1])
if sys.argv[3] == "upload":
    assert not remote.exists() and sys.argv[sys.argv.index("--overwrite")+1] == "false"
    assert sys.argv[sys.argv.index("--if-none-match")+1] == "*"
    if remote.name == "manifest.json":
        assert len(list(remote.parent.iterdir())) == 3
    remote.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, remote)
    if os.environ.get("TEST_INTERRUPT_AFTER") == remote.name:
        sys.exit(1)
else:
    assert sys.argv[3] == "download"
    shutil.copyfile(remote, source)
    if os.environ.get("TEST_CORRUPT"):
        source.write_bytes(b"mismatch")
""")
        fake.chmod(0o700)
        env = dict(os.environ, TEST_BLOB_ROOT=str(tmp / "blob"), PATH=str(tmp) + ":" + os.environ["PATH"],
                   BACKUP_AZURE_ACCOUNT="stub", BACKUP_AZURE_CONTAINER="backups", BACKUP_AZURE_RETRIES="0")
        command = [ROOT / "scripts/upload-azure-backup.sh", directory]
        remote = tmp / "blob" / directory.name
        lost = dict(env, TEST_INTERRUPT_AFTER="originals.tar.gz")
        self.assertNotEqual(subprocess.run(command, env=lost, capture_output=True).returncode, 0)
        self.assertEqual(sorted(p.name for p in remote.iterdir()), ["db.pgdump", "originals.tar.gz"])
        # Same generation resumes without writing either existing blob; a lost acknowledgement
        # during counts upload is recovered by checking existence and comparing the download.
        subprocess.run(command, check=True, env=dict(env, TEST_INTERRUPT_AFTER="counts.tsv", BACKUP_AZURE_RETRIES="1"))
        subprocess.run(command, check=True, env=env)
        mismatch = tmp / "other" / directory.name
        mismatch.mkdir(parents=True)
        different = bytearray((directory / "db.pgdump").read_bytes())
        different[0] ^= 1
        (mismatch / "db.pgdump").write_bytes(different)
        attempt = subprocess.run(command, env=dict(env, TEST_BLOB_ROOT=str(tmp / "other")), capture_output=True)
        self.assertNotEqual(attempt.returncode, 0)
        self.assertEqual((mismatch / "db.pgdump").read_bytes(), different)
        self.assertEqual(len(list(mismatch.iterdir())), 1)
        self.assertEqual(integrity.preflight(tmp / "blob" / directory.name), integrity.preflight(directory))
        env.update(TEST_BLOB_ROOT=str(tmp / "bad"), TEST_CORRUPT="1")
        self.assertNotEqual(subprocess.run(command, env=env, capture_output=True).returncode, 0)
        self.assertFalse((tmp / "bad" / directory.name / "manifest.json").exists())


if __name__ == "__main__":
    unittest.main()
