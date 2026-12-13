"""Check the database safety gates without creating a cluster or executing SQL."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class DatabaseSafety(unittest.TestCase):
    def run_script(self, script, *args, **options):
        with tempfile.TemporaryDirectory() as work:
            log = Path(work, "calls")
            fake = Path(work, "psql")
            fake.write_text("""#!/bin/sh
printf '%s\\n' "$*" >> "$LOG"
case "$*" in
  *server_version_num*) echo "${VERSION:-160016}";;
  *pg_available_extensions*) echo "${EXT:-2}";;
  *'CREATE DATABASE'*) exit 1;;
  *) exit 90;;
esac
""")
            fake.chmod(0o700)
            result = subprocess.run([ROOT / script, *args], capture_output=True,
                                    env={"PATH": work + ":" + os.environ["PATH"], "LOG": str(log),
                                         "PGHOST": "127.0.0.1", **options})
            self.assertNotEqual(result.returncode, 0)
            return log.read_text() if log.exists() else ""

    def test_no_cleanup_on_collision(self):
        for script in ("scripts/verify-db.sh", "scripts/verify-db-upgrade.sh"):
            calls = self.run_script(script)
            self.assertIn("CREATE DATABASE", calls)
            self.assertNotIn("DROP DATABASE", calls)
            self.assertFalse(self.run_script(script, PGHOST="test.invalid"))

    def test_wrong_cluster_rejected_before_ddl(self):
        for args in [("scripts/migrate-catchup.sh", "scratch"),
                     ("deployment/postgres/init/10-apply-migrations.sh",)]:
            for options, expected in [({"VERSION": "180000"}, 1), ({"EXT": "1"}, 2)]:
                calls = self.run_script(*args, MIGRATIONS_DIR=str(ROOT / "migrations"), **options)
                self.assertEqual(len(calls.splitlines()), expected)
                self.assertIn("server_version_num", calls)
                self.assertNotIn("-f ", calls)


if __name__ == "__main__":
    unittest.main()
