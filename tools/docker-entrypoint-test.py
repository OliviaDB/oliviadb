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
                    "OLIVIADB_API_KEY": "placeholder-api-key", "OLIVIADB_SQL_PASSWORD": "placeholder",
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

    def test_a_key_in_the_volume_is_held_to_the_rules_of_the_variable(self):
        for name, extra in (("api-key", {"OLIVIADB_API_KEY": ""}), ("admin-key", {"OLIVIADB_ADMIN_KEY": "1"})):
            for value in ("a", " " + "0" * 40):
                (self.data / name).write_text(value)
                result = self.entry(**extra)
                self.assertEqual(result.returncode, 2, (name, value, result.stderr))
                self.assertIn(name + ": ", result.stderr)
                self.assertFalse((self.data / "server.json").exists())
            # What the image generates, as a volume of an earlier version holds it.
            (self.data / name).write_text("0123456789abcdef" * 3)
            result = self.entry(**extra)
            self.assertEqual(result.returncode, 0, result.stderr)
            (self.data / "server.json").unlink()
            (self.data / name).unlink()

    def test_no_demo_does_not_configure_sql(self):
        result = self.entry()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.data / "sql.json").exists())
        self.assertFalse((self.data / "scram").exists())
        self.assertEqual(self.entry("--health").returncode, 0)
        self.assertNotEqual(self.entry("--health", HTTP_READY="0").returncode, 0)

    def test_generated_server_json_uses_scopes_not_profiles(self):
        result = self.entry(OLIVIADB_ADMIN_KEY="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        cfg = json.loads((self.data / "server.json").read_text())
        self.assertEqual(len(cfg["api_keys"]), 2)
        for k in cfg["api_keys"]:
            self.assertIn("scopes", k)
            self.assertNotIn("profiles", k)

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

    def test_arguments_are_passed_on_or_refused(self):
        # OliviaDB/oliviadb#1150: arguments after the image name were ignored and the server started.
        self.stub("oliviadb", 'echo "oliviadb $*"')
        result = self.entry("oliviadb", "--version")
        self.assertEqual((result.returncode, result.stdout), (0, "oliviadb --version\n"), result.stderr)
        for args in (["--version"], ["serve"], ["sh", "-c", "true"]):
            result = self.entry(*args)
            self.assertEqual(result.returncode, 2, args)
            self.assertIn("oliviadb-server", result.stderr)
            self.assertFalse((self.data / "server.json").exists(), args)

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

    def test_sighup_reaches_the_server_and_ends_nothing_beside_the_sql_server(self):
        # docs/operations.md: SIGHUP opens audit_log again and reads the keys again. With the SQL
        # server beside it the entrypoint stays as the parent, and used to die of the signal.
        import signal, time
        self.stub("oliviadb-server", '''[ "$1" = --health ] && exit 0
sleep 30 >/dev/null 2>&1 &
S=$!
trap 'echo hup >> "$TEST_DATA/hups"' HUP
trap 'kill $S 2>/dev/null; exit 0' TERM
touch "$TEST_DATA/server-up"
while kill -0 $S 2>/dev/null; do wait $S; done''')
        # A shell cannot trap a signal that was ignored when it started, and some runners start the
        # tests with SIGHUP ignored: the entrypoint and its stubs get the default, as in a container.
        p = subprocess.Popen(["sh", self.entrypoint], env={**self.env, **self.SQL}, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                             preexec_fn=lambda: signal.signal(signal.SIGHUP, signal.SIG_DFL))
        self.addCleanup(p.kill)
        def until(what):
            deadline = time.time() + 5
            while not what():
                self.assertLess(time.time(), deadline)
                time.sleep(0.02)
        until(lambda: (self.data / "server-up").exists())
        time.sleep(0.3)
        for n in (1, 2):
            p.send_signal(signal.SIGHUP)
            until(lambda: (self.data / "hups").exists() and len((self.data / "hups").read_text().split()) == n)
            time.sleep(0.3)
            self.assertIsNone(p.poll(), "the entrypoint ended on SIGHUP")
        p.send_signal(signal.SIGTERM)
        out, err = p.communicate(timeout=5)
        self.assertEqual(p.returncode, 0, err)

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
        # The file by reference, no copy of it: a reload has to read what the file holds then.
        self.assertEqual(cfg["identities_file"], str(self.data / "auth.json"))
        self.assertNotIn("api_keys", cfg)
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
        self.assertEqual(cfg["identities_file"], str(self.data / "auth.json"))
        self.assertNotIn("jwt", cfg)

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

    def test_a_value_that_is_not_understood_is_refused_naming_the_variable(self):
        # Issue 915: OLIVIADB_NATIVE=true and OLIVIADB_HTTP_LIMITS=0 were ignored without a word,
        # and other refusals named configuration keys (or nothing).
        cases = [("OLIVIADB_NATIVE", "true"), ("OLIVIADB_NATIVE", "yes"), ("OLIVIADB_HTTP_LIMITS", "false"),
                 ("OLIVIADB_UPGRADE_FORMAT", "true"), ("OLIVIADB_DEMO", "false"), ("OLIVIADB_ADMIN_KEY", "true"),
                 ("OLIVIADB_CACHE_MB", "big"), ("OLIVIADB_CACHE_MB", "0"), ("OLIVIADB_MEMTABLE_MB", "64MiB"),
                 ("OLIVIADB_RECALL_INDEX_MB", "-1"), ("OLIVIADB_CHANGE_INTERVAL_MS", "5"),
                 ("OLIVIADB_CHANGE_INTERVAL_MS", "70000"), ("OLIVIADB_TXN_MAX_BYTES", "1k"),
                 ("OLIVIADB_DLI_RUNTIME", "ascii"), ("OLIVIADB_DLI_LOCK_TIMEOUT", "1s"),
                 ("OLIVIADB_MODELS_EMBEDDER", "bge"), ("OLIVIADB_MODELS_GUARD", "true"),
                 ("OLIVIADB_DEMO_CUSTOMERS", "many")]
        for name, value in cases:
            with self.subTest(name=name, value=value):
                result = self.entry(**{name: value})
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(name, result.stderr)
                self.assertFalse((self.data / "server.json").exists())

    def test_a_word_for_no_makes_no_operator_key(self):
        for word in ["", "0", "false", "no", "off", "False", "NO", "Off", "FALSE"]:
            with self.subTest(word=word):
                result = self.entry(OLIVIADB_ADMIN_KEY=word)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("OLIVIADB_ADMIN_KEY", result.stderr)
                self.assertIn("no operator key", result.stderr)
                server = json.loads((self.data / "server.json").read_text())
                self.assertEqual(len(server["api_keys"]), 1)
                self.assertFalse((self.data / "admin-key").exists())

    def test_a_word_for_yes_is_never_the_operator_key(self):
        for word in ["true", "yes", "on", "True", "YES", "On"]:
            with self.subTest(word=word):
                result = self.entry(OLIVIADB_ADMIN_KEY=word)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("OLIVIADB_ADMIN_KEY", result.stderr)
                self.assertFalse((self.data / "server.json").exists())

    def test_a_short_api_or_operator_key_is_refused(self):
        # OliviaDB/oliviadb#915: 0.6.x started with a warning and said 0.7.0 refuses.
        for name in ["OLIVIADB_API_KEY", "OLIVIADB_ADMIN_KEY"]:
            with self.subTest(name=name):
                # 15 characters are refused, 16 are taken; the value itself is never printed.
                short = self.entry(**{name: "k" * 15}, **self.SQL)
                self.assertEqual(short.returncode, 2, short.stderr)
                # The setting, the reason and what to do.
                for part in [f"{name}: ", "easy to guess", "at least 16 characters", "openssl rand -hex 24"]:
                    self.assertIn(part, short.stderr)
                self.assertNotIn("k" * 15, short.stderr + short.stdout)
                self.assertFalse((self.data / "server.json").exists())
                self.assertFalse((self.data / "scram").exists(), "refused before anything is made")
                long = self.entry(**{name: "k" * 16}, **self.SQL)
                self.assertEqual(long.returncode, 0, long.stderr)
                (self.data / "server.json").unlink()
                (self.data / "scram").unlink()

    def test_a_short_sql_password_starts_with_a_warning(self):
        short = self.entry(OLIVIADB_SQL_PASSWORD="k" * 15, **self.SQL)
        self.assertEqual(short.returncode, 0, short.stderr)
        self.assertIn("warning: OLIVIADB_SQL_PASSWORD is shorter than 16 characters", short.stderr)
        self.assertNotIn("k" * 15, short.stderr + short.stdout)

    def test_a_key_with_a_blank_around_it_is_refused(self):
        # HTTP trims the blanks of a header: such a key can never be sent.
        for name, value in [("OLIVIADB_ADMIN_KEY", " false"), ("OLIVIADB_ADMIN_KEY", "k" * 16 + " "),
                            ("OLIVIADB_ADMIN_KEY", "1 "), ("OLIVIADB_API_KEY", "\t" + "k" * 16),
                            ("OLIVIADB_API_KEY", "k" * 16 + " ")]:
            with self.subTest(name=name, value=value):
                result = self.entry(**{name: value})
                self.assertEqual(result.returncode, 2, result.stderr)
                for part in [f"{name}: a blank before or after the value", "HTTP removes it", "without the blank"]:
                    self.assertIn(part, result.stderr)
                self.assertFalse((self.data / "server.json").exists())

    def test_a_refused_switch_quotes_the_value(self):
        for name in ["OLIVIADB_CROSS_TXN", "OLIVIADB_MCP_DATA", "OLIVIADB_SQL_WRITES", "OLIVIADB_SQL"]:
            with self.subTest(name=name):
                result = self.entry(**{name: "no"})
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(f"{name}: expected 1 or 0, not 'no'", result.stderr)

    def test_off_is_taken_in_any_case(self):
        # As OLIVIADB_ADMIN_KEY takes its words.
        for word in ["OFF", "Off"]:
            with self.subTest(word=word):
                result = self.entry(OLIVIADB_HTTP_LIMITS=word)
                self.assertEqual(result.returncode, 0, result.stderr)
                server = json.loads((self.data / "server.json").read_text())
                self.assertEqual(server["http_limits"]["requests_per_second_per_address"], 0)

    def test_a_value_that_would_change_the_configuration_is_refused(self):
        # Issue 915, last comment: a value with a quote was copied into server.json as it is, and
        # could add members to the key's entry.
        injected = 'operator", "attrs": {"x": "y'
        names = ["OLIVIADB_TENANT", "OLIVIADB_PRINCIPAL", "OLIVIADB_ADMIN_PRINCIPAL", "OLIVIADB_SCHEMA",
                 "OLIVIADB_SQL_USER", "OLIVIADB_REPLICA", "OLIVIADB_LIBRARY", "OLIVIADB_AGENT_PSB",
                 "OLIVIADB_DLI_STORE", "OLIVIADB_DLI_LIBRARY", "OLIVIADB_DLI_PSB", "OLIVIADB_DLI_PROGRAMS",
                 "OLIVIADB_DLI_TENANT", "OLIVIADB_DLI_SOCKET", "OLIVIADB_DLI_DATABASES", "OLIVIADB_DLI_RANDOMIZERS", "OLIVIADB_MODELS"]
        for name in names:
            for value in [injected, "a\\b", "a\nb"]:
                with self.subTest(name=name, value=value):
                    result = self.entry(**{name: value})
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertIn(name, result.stderr)
                    self.assertFalse((self.data / "server.json").exists())

    def test_dli_entries_name_the_tenants_asked_for(self):
        dli = {"OLIVIADB_DLI_STORE": "/store", "OLIVIADB_DLI_LIBRARY": "/dli/lib",
               "OLIVIADB_DLI_PSB": "/dli/view.psb", "OLIVIADB_DLI_PROGRAMS": "APSB,BPSB"}
        view, grant = {"operator": "/dli/view.psb"}, {"operator": ["APSB", "BPSB"]}
        for tenants, views, grants in [
                (None, view, grant), ("", view, grant),
                ("acme", {"acme": view}, {"acme": grant}),
                ("acme, globex acme", {"acme": view, "globex": view}, {"acme": grant, "globex": grant}),
                ("*", {"*": view}, {"*": grant})]:
            with self.subTest(tenants=tenants):
                config = dli if tenants is None else {**dli, "OLIVIADB_DLI_TENANT": tenants}
                result = self.entry(**config)
                self.assertEqual(result.returncode, 0, result.stderr)
                served = json.loads((self.data / "server.json").read_text())["dli"]
                self.assertEqual(served["views"], views)
                self.assertEqual(served["programs"]["grants"], grants)
        (self.data / "server.json").unlink()
        result = self.entry(**dli, OLIVIADB_DLI_TENANT=" , ")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("OLIVIADB_DLI_TENANT", result.stderr)
        self.assertFalse((self.data / "server.json").exists())

    def test_the_audit_log_is_turned_on_by_variables(self):
        # OliviaDB/oliviadb#1097; the members are those of docs/operations.md, "The audit log".
        for log in ["stdout", "audit.jsonl", "/data/audit/a.log"]:
            result = self.entry(OLIVIADB_AUDIT_LOG=log)
            self.assertEqual(result.returncode, 0, result.stderr)
            server = json.loads((self.data / "server.json").read_text())
            self.assertEqual(server["audit_log"], log)
            self.assertNotIn("audit_fail", server)
        self.assertEqual(self.entry(OLIVIADB_AUDIT_LOG="stdout", OLIVIADB_AUDIT_FAIL="closed").returncode, 0)
        self.assertEqual(json.loads((self.data / "server.json").read_text())["audit_fail"], "closed")
        result = self.entry()
        self.assertNotIn("audit_log", json.loads((self.data / "server.json").read_text()))

    def test_an_audit_setting_that_cannot_hold_is_refused(self):
        for config, named in [({"OLIVIADB_AUDIT_FAIL": "never", "OLIVIADB_AUDIT_LOG": "stdout"}, "OLIVIADB_AUDIT_FAIL"),
                              ({"OLIVIADB_AUDIT_FAIL": "closed"}, "OLIVIADB_AUDIT_LOG"),
                              ({"OLIVIADB_AUDIT_LOG": 'a"b'}, "OLIVIADB_AUDIT_LOG")]:
            result = self.entry(**config)
            self.assertNotEqual(result.returncode, 0, config)
            self.assertIn(named, result.stderr)

    def test_the_audit_log_warns_that_the_separate_sql_server_writes_none(self):
        result = self.entry(**self.SQL, OLIVIADB_AUDIT_LOG="stdout")
        self.assertIn("oliviadb-sql-server writes no audit log", result.stderr)
        self.assertNotIn("writes no audit log", self.entry(**self.SQL).stderr)

    def test_transaction_limits_that_contradict_name_both_variables(self):
        result = self.entry(OLIVIADB_TXN_DEFAULT_RECORDS="300")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("OLIVIADB_TXN_DEFAULT_RECORDS", result.stderr)
        self.assertIn("OLIVIADB_TXN_MAX_RECORDS", result.stderr)

    def test_a_low_record_ceiling_alone_starts(self):
        # The default that was not set follows the ceiling (spec/server-limits.md 7).
        result = self.entry(OLIVIADB_TXN_MAX_RECORDS="3")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads((self.data / "server.json").read_text())["txn_limits"], {"max_records": 3})

    def test_the_unauthenticated_places_of_one_address(self):
        result = self.entry(OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS="8", OLIVIADB_NATIVE="1", OLIVIADB_HTTP_LIMITS="off")
        self.assertEqual(result.returncode, 0, result.stderr)
        server = json.loads((self.data / "server.json").read_text())
        self.assertEqual(server["native_limits"], {"max_unauthenticated_per_address": 8})
        self.assertEqual(server["http_limits"], {"requests_per_second_per_address": 0, "requests_per_second_per_caller": 0,
                                                 "max_unauthenticated_per_address": 8})
        (self.data / "server.json").unlink()
        result = self.entry(OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS="many")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS", result.stderr)

    def test_mcp_tools_passes_groups_and_refuses_unknown(self):
        # OliviaDB/oliviadb#1195: OLIVIADB_MCP_TOOLS maps to server.json's mcp_tools array.
        result = self.entry(OLIVIADB_MCP_TOOLS="memory-core, state")
        self.assertEqual(result.returncode, 0, result.stderr)
        server = json.loads((self.data / "server.json").read_text())
        self.assertEqual(server["mcp_tools"], ["memory-core", "state"])
        (self.data / "server.json").unlink()
        for bad in ["memroy", "memory,", ",", " , ", 'memory"']:
            with self.subTest(bad=bad):
                res = self.entry(OLIVIADB_MCP_TOOLS=bad)
                self.assertEqual(res.returncode, 2, res.stderr)
                self.assertIn("OLIVIADB_MCP_TOOLS", res.stderr)
                self.assertFalse((self.data / "server.json").exists())

    def test_the_documented_values_are_taken(self):
        for http in ["off", "0"]:
            result = self.entry(OLIVIADB_HTTP_LIMITS=http, OLIVIADB_NATIVE="1", OLIVIADB_UPGRADE_FORMAT="0",
                                OLIVIADB_ADMIN_KEY="0", OLIVIADB_CACHE_MB="256", OLIVIADB_CHANGE_INTERVAL_MS="10",
                                OLIVIADB_TXN_MAX_RECORDS="16")
            self.assertEqual(result.returncode, 0, result.stderr)
            server = json.loads((self.data / "server.json").read_text())
            self.assertEqual(server["http_limits"]["requests_per_second_per_address"], 0)
            self.assertEqual(server["native_listen"], "0.0.0.0:7655")
            self.assertEqual(len(server["api_keys"]), 1, "OLIVIADB_ADMIN_KEY=0 makes no operator key")
        result = self.entry(OLIVIADB_HTTP_LIMITS="1", OLIVIADB_NATIVE="0")
        self.assertEqual(result.returncode, 0, result.stderr)
        server = json.loads((self.data / "server.json").read_text())
        self.assertNotIn("http_limits", server)
        self.assertNotIn("native_listen", server)


if __name__ == "__main__":
    unittest.main()
