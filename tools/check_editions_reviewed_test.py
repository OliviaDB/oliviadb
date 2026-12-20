#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Unit tests of tools/check_editions_reviewed.py."""
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_editions_reviewed as c


class Editions(unittest.TestCase):
    def test_current_marker_passes(self):
        self.assertIsNone(c.problem("x\n<!-- editions-reviewed: 0.6.0 -->\n", "0.6.0"))

    def test_stale_marker_fails(self):
        self.assertIn("0.6.0", c.problem("<!-- editions-reviewed: 0.6.0 -->", "0.7.0"))

    def test_missing_marker_fails(self):
        self.assertIn("no", c.problem("# Enterprise", "0.6.0"))

    def test_repo_marker_matches_workspace(self):
        text = (c.ROOT / "docs" / "enterprise.md").read_text()
        self.assertIsNone(c.problem(text, c.workspace_version()))


if __name__ == "__main__":
    unittest.main()
