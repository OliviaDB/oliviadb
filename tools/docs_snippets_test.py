#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of docs-snippets.py's port handling (OliviaDB/oliviadb#290): run with `python3 tools/docs_snippets_test.py`."""
import importlib.util
import pathlib
import os
import socket
import subprocess
import sys
import tempfile
import unittest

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


class WorkDir(unittest.TestCase):
    def test_a_run_leaves_no_work_directory(self):
        # Each run used to leave docs-snippets-* (about 270 MB) in the temporary directory.
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(os.environ, TMPDIR=tmp)
            env.pop("DOCS_SNIPPETS_KEEP", None)
            script = pathlib.Path(__file__).with_name("docs-snippets.py")
            subprocess.run([sys.executable, str(script), "--only", "no-such-group"], env=env, check=True,
                           stdout=subprocess.DEVNULL, timeout=120)
            self.assertEqual([p.name for p in pathlib.Path(tmp).iterdir()], [])


if __name__ == "__main__":
    unittest.main()
