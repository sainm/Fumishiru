"""Read-only container probe contract. No Docker or system database required."""
import base64
from hashlib import sha256
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
PROBE = ROOT / "deployment/docker/check-originals.sh"


class StorageCheck(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.vol = Path(tmp.name).resolve()
        self.env = dict(os.environ, FUMISHIRU_DATA_DIR=str(self.vol),
                        FUMISHIRU_VOLUME_ID="test-volume", FUMISHIRU_MIN_FREE_MIB="1")
        self.marker = self.vol / ".fumishiru-volume-id"
        self.marker.write_text("test-volume\n")
        self.key = "raw/日本語/設計 書.xlsx"
        self.original = self.vol / self.key
        self.original.parent.mkdir(parents=True)
        self.original.write_bytes(b"Original")

    def check_probe(self, *args, expect=True, sample=""):
        result = subprocess.run([PROBE, *args], input=sample, text=True, capture_output=True, env=self.env)
        self.assertEqual(result.returncode == 0, expect, result.stderr)
        self.assertNotIn(self.key, result.stderr)
        self.assertNotIn(self.env["FUMISHIRU_VOLUME_ID"], result.stderr)

    def row(self):
        content = self.original.read_bytes()
        key = base64.b64encode(self.key.encode()).decode()
        return f"{len(content)}|{sha256(content).hexdigest()}|{key}\n"

    def test_samples_and_permission_checks_are_read_only(self):
        def snapshot():
            return {p: p.stat().st_mtime_ns for p in self.vol.rglob("*")}
        before = snapshot()
        self.check_probe("--samples", sample=self.row())
        self.assertEqual(snapshot(), before)

    def test_wrong_mount_or_missing_marker(self):
        self.marker.write_text("other-volume\n")
        self.check_probe("--readable", expect=False)
        self.marker.unlink()
        self.check_probe(expect=False)

    def test_capacity_shortage_does_not_disable_reading(self):
        self.env["FUMISHIRU_MIN_FREE_MIB"] = "2147483647"
        self.check_probe(expect=False)
        self.check_probe("--readable")

    def test_same_length_mismatch_missing_and_symlink(self):
        sample = self.row()
        self.original.write_bytes(b"original")
        self.check_probe("--samples", sample=sample, expect=False)
        self.original.unlink()
        self.check_probe("--samples", sample=sample, expect=False)
        self.original.symlink_to(self.marker)
        self.check_probe("--samples", sample=self.row(), expect=False)

    def test_isolated_roundtrip_requires_explicit_opt_in(self):
        res = subprocess.run([ROOT / "scripts/verify-shared-storage.sh"],
                             env=dict(self.env, FUMISHIRU_DISPOSABLE_COMPOSE=""),
                             text=True, capture_output=True)
        self.assertEqual(res.returncode, 2)


if __name__ == "__main__":
    unittest.main()
