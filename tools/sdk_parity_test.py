#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of tools/sdk_parity.py. Expected: docs/sdk-parity.md names the source file in which a
probe finds a behaviour, so a commit of a client that only moves the line does not make the page
stale (it was stale after every client change, OliviaDB/oliviadb#262), and `-` stays a gap."""
import os
import subprocess
import tempfile
import unittest

import sdk_parity


def repo(d, path, text):
    def git(*a):
        subprocess.run(["git", "-C", d, "-c", "user.name=t", "-c", "user.email=t@example.com", *a], check=True, capture_output=True)

    os.makedirs(os.path.dirname(os.path.join(d, path)), exist_ok=True)
    with open(os.path.join(d, path), "w") as f:
        f.write(text)
    if not os.path.isdir(os.path.join(d, ".git")):
        git("init", "-q")
    git("add", "-A")
    git("commit", "-q", "-m", "c")


class Cells(unittest.TestCase):
    def test_a_moved_line_does_not_change_the_table(self):
        with tempfile.TemporaryDirectory() as tmp:
            dirs = {suffix: os.path.join(tmp, suffix) for _, suffix, _ in sdk_parity.LANGS}
            sources = {suffix: f"{paths[0]}/a.src" for _, suffix, paths in sdk_parity.LANGS}
            for suffix, d in dirs.items():
                os.makedirs(d)
                repo(d, sources[suffix], "fn on_reconnect\n" if suffix == "rust" else "nothing\n")
            before = sdk_parity.table(dirs, "HEAD")
            repo(dirs["rust"], sources["rust"], "// one more line\nfn on_reconnect\n")
            self.assertEqual(sdk_parity.table(dirs, "HEAD"), before)
            row = next(line for line in before.splitlines() if line.startswith("| Reconnect hook "))
            self.assertEqual(row, "| Reconnect hook | `oliviadb/src/a.src` | - | - | - |")


if __name__ == "__main__":
    unittest.main()
