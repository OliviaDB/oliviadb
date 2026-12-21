#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Exercise the image's entrypoint without a container or real services."""

import json
from pathlib import Path
import subprocess
import tempfile
import unittest


class EntrypointTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.data = Path(temp.name)
        self.entrypoint = self.data / "entrypoint.sh"
        source = Path(__file__).resolve().parents[1] / "docker" / "entrypoint.sh"
        self.entrypoint.write_text(source.read_text().replace("D=/data\n", 'D="$TEST_DATA"\n', 1))
        bindir = self.data / "bin"
        bindir.mkdir()
        self.env = {"PATH": f"{bindir}:/usr/bin:/bin", "TEST_DATA": str(self.data),
                    "OLIVIADB_API_KEY": "placeholder", "OLIVIADB_SQL_PASSWORD": "placeholder",
                    "OLIVIADB_DEMO": "0"}
        self.stub("sha256sum", "echo test-digest")
        self.stub("openssl", "exit 0")
        # --health: ready when HTTP_READY is 1; with --tcp (the SQL port) also SQL_LISTENING.
        self.stub("oliviadb-server", '''if [ "$1" = --health ]; then
  test "${HTTP_READY:-1}" = 1 || exit 1
  case "$*" in *--tcp*) test "${SQL_LISTENING:-}" = 1 ;; esac
  exit
fi
exit 0''')
        # --scram prints a verifier; otherwise it is the SQL server, which runs until it is told to stop.
        self.stub("oliviadb-sql-server", '''if [ "$1" = --scram ]; then touch "$TEST_DATA/scram"; echo verifier; exit 0; fi
sleep 30 >/dev/null 2>&1 &
S=$!
trap 'kill $S 2>/dev/null; touch "$TEST_DATA/sql-stopped"; exit 0' TERM
wait $S''')
        # The health check needs no curl and no bash: neither is on the PATH of the test.

    def stub(self, name, script):
        path = self.data / "bin" / name
        path.write_text(f"#!/bin/sh\n{script}\n")
        path.chmod(0o700)

    def entry(self, *args, **config):
        return subprocess.run(["sh", self.entrypoint, *args], env={**self.env, **config},
                              capture_output=True, text=True, timeout=5)

    def test_no_demo_does_not_configure_sql(self):
        result = self.entry()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.data / "sql.json").exists())
        self.assertFalse((self.data / "scram").exists())
        self.assertEqual(self.entry("--health").returncode, 0)
        self.assertNotEqual(self.entry("--health", HTTP_READY="0").returncode, 0)

    def test_explicit_sql_requires_its_own_paths_without_the_demo(self):
        result = self.entry(OLIVIADB_SQL="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("OLIVIADB_AGENT_PSB", result.stderr)
        self.assertFalse((self.data / "server.json").exists())

    def test_configured_sql_is_required_for_health(self):
        config = {"OLIVIADB_REPLICA": "app/store", "OLIVIADB_LIBRARY": "app/library",
                  "OLIVIADB_AGENT_PSB": "app/view.psb"}
        result = self.entry(**config)
        self.assertEqual(result.returncode, 0, result.stderr)
        sql = json.loads((self.data / "sql.json").read_text())
        self.assertEqual(sql["users"][0]["psb"], "app/view.psb")
        self.assertNotEqual(self.entry("--health", **config).returncode, 0)
        self.assertEqual(self.entry("--health", **config, SQL_LISTENING="1").returncode, 0)
        self.assertEqual(self.entry("--health", **config, OLIVIADB_SQL="0").returncode, 0)

    SQL = {"OLIVIADB_REPLICA": "app/store", "OLIVIADB_LIBRARY": "app/library", "OLIVIADB_AGENT_PSB": "app/view.psb"}

    def test_the_container_ends_with_the_reason_when_the_sql_server_dies(self):
        # Issue 289: the SQL server was started and forgotten; its death was not logged and nothing
        # ended the container, which only turned unhealthy.
        self.stub("oliviadb-sql-server", '''if [ "$1" = --scram ]; then echo verifier; exit 0; fi
sleep 1; exit 3''')
        self.stub("oliviadb-server", '''sleep 30 >/dev/null 2>&1 &
S=$!
trap 'kill $S 2>/dev/null; touch "$TEST_DATA/server-stopped"; exit 143' TERM
wait $S''')
        result = self.entry(**self.SQL)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("oliviadb-sql-server exited (status 3)", result.stderr)
        self.assertTrue((self.data / "server-stopped").exists(), "the server was stopped with it")

    def test_the_sql_server_is_stopped_with_the_server_and_the_status_is_the_servers(self):
        self.stub("oliviadb-server", "sleep 1; exit 7")
        result = self.entry(**self.SQL)
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertTrue((self.data / "sql-stopped").exists(), "the SQL server was told to stop")

    def test_a_signal_reaches_both_and_the_exit_is_clean(self):
        import os, signal, time
        self.stub("oliviadb-server", '''sleep 30 >/dev/null 2>&1 &
S=$!
trap 'kill $S 2>/dev/null; touch "$TEST_DATA/server-stopped"; exit 0' TERM
touch "$TEST_DATA/server-up"
wait $S''')
        p = subprocess.Popen(["sh", self.entrypoint], env={**self.env, **self.SQL}, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        deadline = time.time() + 5
        while not (self.data / "server-up").exists():
            self.assertLess(time.time(), deadline, "the server did not start")
            time.sleep(0.02)
        time.sleep(0.2)
        p.send_signal(signal.SIGTERM)
        out, err = p.communicate(timeout=5)
        self.assertEqual(p.returncode, 0, err)
        self.assertTrue((self.data / "server-stopped").exists() and (self.data / "sql-stopped").exists())
        self.assertNotIn("sql-server exited", err, "a stop is not a failure")

    # OLIVIADB_AUTH=external (issue 700): no generated secret, no default credential; identities
    # from a mounted file. Expected behaviour is the requirement of the AWS Marketplace container
    # product policies (no password-based authentication, no hard-coded or generated secrets):
    # https://docs.aws.amazon.com/marketplace/latest/userguide/container-product-policies.html
    def external(self, *args, timeout=5, **config):
        env = {k: v for k, v in self.env.items() if k not in ("OLIVIADB_API_KEY", "OLIVIADB_SQL_PASSWORD", "OLIVIADB_DEMO")}
        env.update({"OLIVIADB_AUTH": "external", "OLIVIADB_AUTH_FILE": str(self.data / "auth.json"), "OLIVIADB_SQL": "0"})
        env.update(config)
        return subprocess.run(["sh", self.entrypoint, *args], env=env, capture_output=True, text=True, timeout=timeout)

    def put_tls(self):
        (self.data / "tls").mkdir(exist_ok=True)
        (self.data / "tls" / "server.pem").write_text("pem")
        (self.data / "tls" / "server.key").write_text("key")

    AUTH = '{"api_keys": [{"sha256": "%s", "tenant": "acme", "principal": "app", "profiles": ["read", "write"]}]}' % ("ab" * 32)

    def test_external_generates_nothing_and_takes_the_identities_from_the_file(self):
        self.put_tls()
        (self.data / "auth.json").write_text(self.AUTH.replace(", ", ",\n "))
        result = self.external()
        self.assertEqual(result.returncode, 0, result.stderr)
        cfg = json.loads((self.data / "server.json").read_text())
        self.assertEqual(cfg["api_keys"][0]["sha256"], "ab" * 32)
        for name in ("api-key", "admin-key", "sql-password"):
            self.assertFalse((self.data / name).exists(), name)
        self.assertEqual(sorted(p.name for p in (self.data / "tls").iterdir()), ["server.key", "server.pem"])
        self.assertEqual((self.data / "tls" / "server.key").read_text(), "key", "the mounted key is not replaced")

    def test_external_with_an_oidc_issuer(self):
        self.put_tls()
        (self.data / "auth.json").write_text('{"jwt": {"issuer": "https://login.example", "audience": "oliviadb", "jwks_url": "https://login.example/jwks"}}')
        result = self.external()
        self.assertEqual(result.returncode, 0, result.stderr)
        cfg = json.loads((self.data / "server.json").read_text())
        self.assertEqual(cfg["jwt"]["issuer"], "https://login.example")
        self.assertNotIn("api_keys", cfg)

    def test_external_without_the_secret_waits_and_says_so(self):
        self.put_tls()
        with self.assertRaises(subprocess.TimeoutExpired) as t:
            self.external(timeout=2)
        self.assertIn("no credential configured", (t.exception.stderr or b"").decode())
        self.assertFalse((self.data / "server.json").exists())
        self.assertFalse((self.data / "api-key").exists())

    def test_external_without_tls_waits_and_makes_no_certificate(self):
        (self.data / "auth.json").write_text(self.AUTH)
        with self.assertRaises(subprocess.TimeoutExpired) as t:
            self.external(timeout=2)
        self.assertIn("server.pem", (t.exception.stderr or b"").decode())
        self.assertFalse((self.data / "tls" / "server.key").exists())

    def test_external_refuses_credentials_in_the_environment(self):
        self.put_tls()
        (self.data / "auth.json").write_text(self.AUTH)
        for var in ("OLIVIADB_API_KEY", "OLIVIADB_ADMIN_KEY", "OLIVIADB_SQL_PASSWORD"):
            result = self.external(**{var: "x"})
            self.assertEqual(result.returncode, 2, var)
            self.assertIn(var, result.stderr)
        self.assertEqual(self.external(OLIVIADB_DEMO="1").returncode, 2)
        self.assertEqual(self.external(OLIVIADB_AUTH="shared").returncode, 2)

    def test_external_file_without_identities_is_refused(self):
        self.put_tls()
        (self.data / "auth.json").write_text('{"listen": "0.0.0.0:1"}')
        result = self.external()
        self.assertEqual(result.returncode, 2)
        self.assertIn("api_keys", result.stderr)

    def test_external_sql_takes_the_verifier_from_a_file(self):
        self.put_tls()
        (self.data / "auth.json").write_text(self.AUTH)
        (self.data / "verifier").write_text("SCRAM-SHA-256$4096:salt$stored:server\n")
        result = self.external(OLIVIADB_SQL="1", OLIVIADB_REPLICA="a", OLIVIADB_LIBRARY="b", OLIVIADB_AGENT_PSB="c",
                               OLIVIADB_SQL_VERIFIER_FILE=str(self.data / "verifier"))
        self.assertEqual(result.returncode, 0, result.stderr)
        sql = json.loads((self.data / "sql.json").read_text())
        self.assertEqual(sql["users"][0]["password"], "SCRAM-SHA-256$4096:salt$stored:server")
        self.assertFalse((self.data / "scram").exists(), "no password hashed, none generated")
        self.assertFalse((self.data / "sql-password").exists())
        result = self.external(OLIVIADB_SQL="1", OLIVIADB_REPLICA="a", OLIVIADB_LIBRARY="b", OLIVIADB_AGENT_PSB="c")
        self.assertEqual(result.returncode, 2)
        self.assertIn("OLIVIADB_SQL_VERIFIER_FILE", result.stderr)


if __name__ == "__main__":
    unittest.main()
