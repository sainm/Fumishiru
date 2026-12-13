"""Disposable fixtures only; never connect to the caller's PostgreSQL or Neo4j."""
import base64
import hashlib
import io
import json
import tarfile
import os
import secrets
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import backup_integrity as integrity

ROOT = Path(__file__).resolve().parents[1]


class BackupChecks(unittest.TestCase):
    def test_pending_frozen_manifest_and_originals(self):
        def token(value):
            return base64.urlsafe_b64encode(hashlib.sha256(value).digest()).decode().rstrip("=")
        body = "保留中".encode()
        manifest = json.dumps({"project_id": "KB", "rows": [
            {"hash": token(body)}, {"hash": token(body)}, {"error": "入力エラー"}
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
            for key in ("FUMISHIRU_DOCKER_DRILL", "RESTORE_API_IMAGE", "HOME"):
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
        body = "原本A".encode()
        (raw / "doc").write_bytes(body)
        (raw / "old").write_bytes(b"old")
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
        if version == "033":
            subprocess.run([*psql, "-c", "DELETE FROM core.schema_migration WHERE filename <> '000_baseline'"],
                           check=True)
        with integrity.Snapshot(source) as db:
            self.assertEqual(db.scalar("SELECT count(*) FROM core.project"), "2")
            subprocess.run([*psql, "-c", "UPDATE core.project SET name='modified' WHERE code='P1'"], check=True)
            self.assertEqual(db.scalar("SELECT count(*) FROM core.project WHERE name='modified'"), "0")
        if version == "current":
            # A new job can exist in the database before any revision is registered.
            def digest(value):
                return base64.urlsafe_b64encode(hashlib.sha256(value).digest()).decode().rstrip("=")
            project = subprocess.check_output([*psql, "-c", "SELECT id FROM core.project WHERE code='P2'"], text=True).strip()
            bulk = raw / project / "bulk"
            bulk.mkdir(parents=True)
            content = b"pending"
            batch = json.dumps({"project_id": project, "rows": [{"hash": digest(content)}]}).encode()
            subprocess.run(psql, input=f"""
                INSERT INTO core.job(project_id,kind,status,idempotency_key,input)
                VALUES ('{project}','BULK_IMPORT','QUEUED','pending',jsonb_build_object('preflight_key','pending'));
            """, text=True, check=True)
            failed = subprocess.run([ROOT / "scripts/backup.sh"], capture_output=True, text=True)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("bulk input not frozen", failed.stderr)
            subprocess.run(psql, input=f"""
                UPDATE core.job SET input=jsonb_build_object('batch','{digest(batch)}')
                WHERE idempotency_key='pending';
            """, text=True, check=True)
            (bulk / (digest(batch) + ".json")).write_bytes(batch)
            failed = subprocess.run([ROOT / "scripts/backup.sh"], capture_output=True, text=True)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("missing originals", failed.stderr)
            (bulk / digest(content)).write_bytes(content)
        subprocess.run([ROOT / "scripts/backup.sh"], check=True)
        directory, = (tmp / "backup").iterdir()
        offsite = tmp / "offsite"
        manifest = integrity.preflight(offsite)
        self.assertEqual(manifest, integrity.preflight(directory))
        self.assertEqual(manifest["table_counts"]["corpus.document_revision"], 2)
        if version != "current":
            self.assertEqual(manifest["schema"]["verified_through"], version)
        self.assertEqual("corpus.chunk_relation" in manifest["table_counts"], version != "033")
        self.assertTrue(manifest["encrypted"])
        self.assertEqual(manifest["table_counts"]["core.project"], 2)
        for archive in integrity.ARCHIVES.values():
            subprocess.run(["openssl", "enc", "-d", "-aes-256-cbc", "-pbkdf2",
                            "-pass", "env:BACKUP_ENCRYPTION_KEY", "-in", offsite / archive,
                            "-out", tmp / archive], check=True)
        subprocess.run(["createdb", restored], check=True)
        subprocess.run([*psql, "-d", restored, "-f", ROOT / "deployment/postgres/roles.sql"], check=True)
        subprocess.run(["pg_restore", "--exit-on-error", "--no-owner", "--no-privileges",
                        "-d", restored, tmp / "db.pgdump"], check=True)
        subprocess.run([*psql, "-d", restored, "-f", ROOT / "deployment/postgres/roles.sql"], check=True)
        integrity.compare(restored, None, manifest, tmp / "originals.tar.gz")
        if version == "current":
            subprocess.run([*psql, "-d", restored, "-c", "UPDATE corpus.document SET title='changed'"], check=True)
            with self.assertRaisesRegex(ValueError, "content_hashes"):
                integrity.compare(restored, None, manifest, tmp / "originals.tar.gz")
            subprocess.run([*psql, "-d", restored, "-c", "UPDATE corpus.document SET title='Doc'"], check=True)
        if version != "current":
            old = subprocess.run([*psql, "-d", restored, "-c", "SET ROLE systivra_app",
                                  "-f", ROOT / "crates/store/src/readiness.sql"], capture_output=True, text=True)
            self.assertNotEqual(old.stdout.strip(), "systivra_app|t")
        adopt = ["--adopt-legacy-through=033"] if version == "033" else []
        subprocess.run([ROOT / "scripts/migrate-catchup.sh", restored, *adopt], check=True,
                       stdout=subprocess.DEVNULL)
        for role in ("systivra_app", "systivra_scheduler"):
            result = subprocess.check_output([*psql, "-d", restored, "-c", "SET ROLE " + role,
                                              "-f", ROOT / "crates/store/src/readiness.sql"], text=True)
            self.assertEqual(result.strip(), role + "|t")
        with integrity.Snapshot(restored) as db:
            self.assertEqual(db.scalar("SELECT count(*) FROM graph_meta.kb_entity"), "1")
            self.assertEqual(db.scalar("SELECT count(*) FROM code.repository WHERE url='legacy-fixture'"), "1")
            metadata, refs = db.collect()
            self.assertEqual(metadata["table_counts"]["corpus.document_revision"], 2)
            integrity.verify_originals(tmp / "originals.tar.gz", refs)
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
        (raw / "doc").write_bytes("原本B".encode())
        failed = subprocess.run([ROOT / "scripts/backup.sh"], capture_output=True, text=True)
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("content mismatch", failed.stderr)
        self.assertEqual(list((tmp / "backup").iterdir()), [directory])

    def azure_transfer_fixture(self, tmp, directory):
        # No Azure account: assert wrapper argument order and compare downloaded bytes.
        fake = tmp / "az"
        fake.write_text("""#!/usr/bin/env python3
import os, shutil, sys
from pathlib import Path
assert sys.argv[1:3] == ["storage", "blob"]
key = sys.argv[sys.argv.index("--name")+1]
source = Path(sys.argv[sys.argv.index("--file")+1])
remote = Path(os.environ["TEST_BLOB_ROOT"]) / key
if sys.argv[3] == "upload":
    assert not remote.exists()
    if remote.name == "manifest.json":
        assert len(list(remote.parent.iterdir())) == 3
    remote.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, remote)
else:
    assert sys.argv[3] == "download"
    shutil.copyfile(remote, source)
    if os.environ.get("TEST_CORRUPT"):
        source.write_bytes(b"mismatch")
""")
        fake.chmod(0o700)
        env = dict(os.environ, TEST_BLOB_ROOT=str(tmp / "blob"), PATH=str(tmp) + ":" + os.environ["PATH"],
                   BACKUP_AZURE_ACCOUNT="stub", BACKUP_AZURE_CONTAINER="backups")
        command = [ROOT / "scripts/upload-azure-backup.sh", directory]
        subprocess.run(command, check=True, env=env)
        self.assertEqual(integrity.preflight(tmp / "blob" / directory.name), integrity.preflight(directory))
        env.update(TEST_BLOB_ROOT=str(tmp / "bad"), TEST_CORRUPT="1")
        self.assertNotEqual(subprocess.run(command, env=env, capture_output=True).returncode, 0)
        self.assertFalse((tmp / "bad" / directory.name / "manifest.json").exists())


if __name__ == "__main__":
    unittest.main()
