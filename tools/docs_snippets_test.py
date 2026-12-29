#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of docs-snippets.py (port handling, OliviaDB/oliviadb#290; examples that do not run): run with `python3 tools/docs_snippets_test.py`."""
import importlib.util
import pathlib
import os
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location("ds", pathlib.Path(__file__).with_name("docs-snippets.py"))
ds = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ds)


class Ports(unittest.TestCase):
    def test_pages_ports_are_kept_when_free(self):
        self.assertEqual(ds.retarget("curl https://localhost:8443 --port 7655", ds.DOC_PORTS), "curl https://localhost:8443 --port 7655")

    def test_other_ports_replace_the_pages_ports(self):
        self.assertEqual(ds.retarget("https://localhost:8443 native 7655", (41000, 41001)), "https://localhost:41000 native 41001")

    def test_busy_port_makes_a_free_pair(self):
        # Hold the page's first port; if something else on the host holds it already (another
        # docs run, a server), it is busy all the same.
        s = socket.socket()
        try:
            try:
                s.bind(("127.0.0.1", ds.DOC_PORTS[0]))
            except OSError:
                pass
            self.assertNotEqual(ds.pick_ports(), ds.DOC_PORTS)
        finally:
            s.close()

    def test_scripted_groups(self):
        self.assertTrue(all(ds.scripted_group(g) for g in ["start", "guide-bank", "app-x", "typed-java"]))
        self.assertFalse(ds.scripted_group("http"))


class WithoutDocker(unittest.TestCase):
    CALLS = {"01-start.sh": "docker run -d --name x image\n"}
    CONTAINER = {"01-test.sh": "mvn -q test\n", "ShopTest.java": "static final X DB = new OliviaDbContainer(IMAGE);\n"}

    def test_what_needs_docker(self):
        self.assertTrue(ds.needs_docker(self.CALLS))
        self.assertTrue(ds.needs_docker(self.CONTAINER))
        self.assertTrue(ds.needs_docker({"a.sh": "id=$(docker ps -q)\n"}))
        self.assertFalse(ds.needs_docker({"a.sh": "# docker is not used\ncurl https://docs.docker.com/\n", "a.md": "docker run"}))

    def test_a_group_is_skipped_or_fails(self):
        with tempfile.TemporaryDirectory() as t, mock.patch.object(ds.shutil, "which", return_value=None):
            d = pathlib.Path(t)
            with mock.patch.dict(os.environ, {"OLIVIADB_REQUIRE_DOCKER": ""}):
                self.assertFalse(ds.group_script("guide-x", self.CALLS, d, d))
            with mock.patch.dict(os.environ, {"OLIVIADB_REQUIRE_DOCKER": "1"}), self.assertRaises(SystemExit) as e:
                ds.group_script("guide-x", self.CALLS, d, d)
            self.assertIn("needs docker", str(e.exception))


class PrimaryJar(unittest.TestCase):
    def jar_of(self, *names):
        with tempfile.TemporaryDirectory() as d:
            for n in names:
                (pathlib.Path(d) / n).touch()
            return ds.primary_jar(pathlib.Path(d), "oliviadb-client").name

    def test_the_one_jar_is_taken_and_classifier_jars_are_not(self):
        names = ["oliviadb-client-0.6.12.jar", "oliviadb-client-0.6.12-sources.jar", "oliviadb-client-0.6.12-linux-x86_64.jar"]
        self.assertEqual(self.jar_of(*names), "oliviadb-client-0.6.12.jar")

    def test_two_versions_are_refused_with_their_names(self):
        with self.assertRaises(SystemExit) as e:
            self.jar_of("oliviadb-client-0.6.10.jar", "oliviadb-client-0.6.12.jar")
        for name in ["oliviadb-client-0.6.10.jar", "oliviadb-client-0.6.12.jar", "mvn clean"]:
            self.assertIn(name, str(e.exception))

    def test_no_jar_is_refused(self):
        with self.assertRaises(SystemExit) as e:
            self.jar_of("oliviadb-client-0.6.12-sources.jar")
        self.assertIn("no oliviadb-client jar", str(e.exception))


class WorkDir(unittest.TestCase):
    def test_a_run_leaves_no_work_directory(self):
        # Each run used to leave docs-snippets-* (about 270 MB) in the temporary directory.
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(os.environ, TMPDIR=tmp)
            env.pop("DOCS_SNIPPETS_KEEP", None)
            script = pathlib.Path(__file__).with_name("docs-snippets.py")
            subprocess.run([sys.executable, str(script), "--only", "no-such-group"], env=env, check=False,
                           capture_output=True, timeout=120)
            self.assertEqual([p.name for p in pathlib.Path(tmp).iterdir()], [])

def page(group, **blocks):
    return "".join(f"<!-- test: {group}/{n} -->\n```text\n{body}\n```\n" for n, body in blocks.items())


class NothingRunsUnnoticed(unittest.TestCase):
    """A run that executes no example of what it was asked for is a failure (OliviaDB/oliviadb#975:
    pages in a directory that was not scanned were reported as passed)."""

    def docs_run(self, pages, *args):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp) / "repo"
            (root / "tools").mkdir(parents=True)
            script = root / "tools/docs-snippets.py"
            (root / "README.md").write_text("")
            script.write_text(pathlib.Path(__file__).with_name("docs-snippets.py").read_text())
            for name, text in pages.items():
                (root / "docs" / name).parent.mkdir(parents=True, exist_ok=True)
                (root / "docs" / name).write_text(text)
            env = dict(os.environ, TMPDIR=tmp)
            for v in ["OLIVIADB_SDK_PYTHON", "DOCS_SNIPPETS_KEEP"]:
                env.pop(v, None)
            r = subprocess.run([sys.executable, str(script), *args], env=env, capture_output=True, text=True, timeout=120)
            return r.returncode, r.stdout + r.stderr

    def test_a_page_in_any_directory_runs_and_is_counted(self):
        pages = {"new/deeper/page.md": page("guide-x", **{"01.sh": "echo hi", "01.out": "hi"})}
        code, out = self.docs_run(pages, "--only", "guide-x")
        self.assertEqual(code, 0, out)
        self.assertIn("guide-x/01.sh passed", out)
        self.assertIn("docs/new/deeper/page.md: 2 of 2 examples run", out)

    def assert_refused(self, pages, group, words):
        code, out = self.docs_run(pages, "--only", group)
        self.assertNotEqual(code, 0, out)
        self.assertIn(words, out)
        self.assertNotIn("all examples passed", out)

    def test_a_named_group_that_no_page_has(self):
        self.assert_refused({"a.md": page("guide-x", **{"01.sh": "true"})}, "guide-y", "no examples of group guide-y")

    def test_a_named_group_that_no_runner_takes(self):
        self.assert_refused({"a.md": page("orphan", **{"01.sh": "true"})}, "orphan", "ran no example")

    def test_a_group_with_nothing_to_execute(self):
        self.assert_refused({"a.md": page("guide-x", **{"notes.txt": "x"})}, "guide-x", "no script")

    def test_a_named_group_that_is_skipped(self):
        pages = {"a.md": page("guide-x", **{"a.py": "pass", "01.sh": "python3 a.py"})}
        self.assert_refused(pages, "guide-x", "ran no example")

    def test_a_full_run_names_every_group_that_did_not_run(self):
        groups = {"guide-a": {}, "guide-b": {}, "orphan": {}}
        self.assertEqual(ds.unrun(None, groups, ran={"guide-a"}, skipped=["guide-b"]), ["orphan"])


if __name__ == "__main__":
    unittest.main()
