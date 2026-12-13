"""Release startup/argument contract, without Docker, network or real credentials."""
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
RUNTIME = ROOT / "deployment/production/runtime"


class ReleaseProfile(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.secret_dir = self.dir / "secrets"
        self.secret_dir.mkdir()
        self.password = "?#@:%/" + secrets.token_hex(20)
        self.session = secrets.token_hex(32)
        self.secret("pg_ca", "placeholder")
        self.secret("api_password", self.password)
        self.secret("worker_password", self.password)
        self.secret("session_key", self.session)
        self.script = self.dir / "start.sh"
        self.script.write_text((RUNTIME / "start.sh").read_text()
                               .replace("/opt/fumi", str(RUNTIME))
                               .replace("/run/secrets", str(self.secret_dir)))
        for name in ("api", "worker"):
            stub = self.dir / ("fumishiru-" + name)
            stub.write_text("""#!/bin/sh
set -eu
test "$DATABASE_URL" = "$EXPECTED_URL"
test "${SESSION_SECRET:-}" = "$EXPECTED_SESSION"
test "${OIDC_CLIENT_SECRET:-}" = "$EXPECTED_OIDC"
test "${SCIM_BEARER_TOKEN:-}" = "$EXPECTED_SCIM"
echo started
""")
            stub.chmod(0o700)
        (self.dir / "fumishiru-check-originals").symlink_to(ROOT / "deployment/docker/check-originals.sh")
        (self.dir / ".fumishiru-volume-id").write_text("test")
        self.env = dict(PATH=f"{self.dir}:{os.defpath}", FUMISHIRU_DATA_DIR=str(self.dir),
                        FUMISHIRU_MIN_FREE_MIB="1", FUMISHIRU_VOLUME_ID="test",
                        FUMISHIRU_PG_HOST="postgres.example.test", FUMISHIRU_FQDN="kb.example.test",
                        PUBLIC_BASE_URL="https://kb.example.test", SESSION_COOKIE_SECURE="true",
                        SESSION_IDLE_MINUTES="60", EXPECTED_OIDC="", EXPECTED_SCIM="")

    def secret(self, name, value):
        (self.secret_dir / name).write_text(value + "\n")

    def start(self, name="api", ok=True, **overrides):
        role = "systivra_app" if name == "api" else "systivra_scheduler"
        encoded = "".join(f"%{b:02x}" for b in self.password.encode())
        url = (f"postgres://{role}:{encoded}@postgres.example.test:5432/systivra"
               f"?sslmode=verify-full&sslrootcert={self.secret_dir}/pg_ca")
        env = dict(self.env, EXPECTED_SESSION=self.session if name == "api" else "",
                   EXPECTED_URL=url, **overrides)
        proc = subprocess.run(["sh", self.script, name], env=env, capture_output=True, text=True)
        self.assertEqual(proc.returncode == 0, ok, proc.stderr)
        self.assertEqual(proc.stdout, "started\n" if ok else "")
        for value in (self.session, self.password, encoded):
            self.assertNotIn(value, proc.stderr)

    def test_private_ingress_and_dns_guard(self):
        for fn, allow, reject in [
            ("private_ipv4", ["127.0.0.1", "10.1.1.1", "172.16.1.5", "172.31.0.1", "192.168.1.2"],
             ["0.0.0.0", "172.15.1.1", "172.32.1.1", "10.8.300.1", "010.0.0.2", "192.0.2.1", ""]),
            ("hostname_ok", ["kb.example.test", "pg-16.example.test"],
             ["", "127.0.0.1", "host", "example..test", "kb.test:443", "kb.test\nother.test"]),
        ]:
            for val in allow + reject:
                with self.subTest(fn=fn, val=val):
                    rc = subprocess.run(["sh", "-c", '. "$1"; "$2" "$3"', "guard",
                                         RUNTIME / "guard.sh", fn, val]).returncode
                    self.assertEqual(rc == 0, val in allow)

    def test_ssl_password_encoding_and_role_isolation(self):
        self.start()
        (self.secret_dir / "session_key").unlink()
        self.start("worker")
        self.start(ok=False)

    def test_https_idle_ca_and_volume_required(self):
        for key, value in [("PUBLIC_BASE_URL", "http://kb.example.test"),
                           ("SESSION_COOKIE_SECURE", "false"), ("SESSION_IDLE_MINUTES", "0"),
                           ("SESSION_IDLE_MINUTES", "721"), ("FUMISHIRU_VOLUME_ID", "stale")]:
            self.start(ok=False, **{key: value})
        (self.secret_dir / "pg_ca").unlink()
        self.start("worker", ok=False)

    def test_secret_file_is_not_executable_configuration(self):
        for value in ("", secrets.token_hex(8), " " * 32, self.session + "\n" + self.session):
            self.secret("session_key", value)
            self.start(ok=False)

    def test_explicit_identity_overlays_fail_closed(self):
        self.env.update(FUMISHIRU_OIDC="1", OIDC_ROLE_MODE="manual",
                        OIDC_CLIENT_ID="test", OIDC_ISSUER="https://id.example.test")
        self.start(ok=False)
        client = secrets.token_hex(32)
        self.secret("oidc_client_secret", client)
        self.env.update(EXPECTED_OIDC=client)
        self.start()
        self.start(ok=False, OIDC_ISSUER="http://id.example.test")
        self.env.update(FUMISHIRU_SCIM="1")
        self.start(ok=False)
        token = secrets.token_hex(32)
        self.secret("scim_token", token)
        self.env.update(EXPECTED_SCIM=token)
        self.start()


if __name__ == "__main__":
    unittest.main()
