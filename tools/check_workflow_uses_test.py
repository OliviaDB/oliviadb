#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Unit tests for tools/check_workflow_uses.py."""

import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_workflow_uses as cwu


class CheckWorkflowUsesTest(unittest.TestCase):
    def test_allows_existing_owners_and_local_actions(self):
        yml = """
jobs:
  a:
    uses: slsa-framework/slsa-github-generator/.github/workflows/generator_generic_slsa3.yml@v2.1.0
  b:
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0
      - uses: ./local/action
      # uses: evil/commented-out@v1
"""
        self.assertEqual(cwu.findings("ok.yml", yml), [])

    def test_rejects_unapproved_owner(self):
        yml = """
jobs:
  title:
    steps:
      - uses: amannn/action-semantic-pull-request@66e72920af32222769c386d81f89656ebcb6d6d5
"""
        got = cwu.findings("pr.yml", yml)
        self.assertEqual(len(got), 1)
        self.assertIn("amannn", got[0])

    def test_rejects_docker_protocol_uses(self):
        yml = "      - uses: docker://alpine:3.21\n"
        got = cwu.findings("bad.yml", yml)
        self.assertEqual(len(got), 1)
        self.assertIn("docker://alpine:3.21", got[0])


if __name__ == "__main__":
    unittest.main()
