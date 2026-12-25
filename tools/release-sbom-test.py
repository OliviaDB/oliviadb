#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of tools/release-sbom.py: python3 -I tools/release-sbom-test.py"""
import importlib.util, pathlib, unittest

spec = importlib.util.spec_from_file_location("sbom", pathlib.Path(__file__).with_name("release-sbom.py"))
sbom = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sbom)


class Lines(unittest.TestCase):
    def test_dedupe_marker_is_not_part_of_the_licence(self):
        for line, want in [
            ("2serde v1.0.219|MIT OR Apache-2.0 (*)", (2, "serde", "1.0.219", "MIT OR Apache-2.0")),
            ("1serde_derive v1.0.219 (proc-macro)|MIT OR Apache-2.0 (*)", (1, "serde_derive", "1.0.219", "MIT OR Apache-2.0")),
            ("0oliviadb-ops v0.7.0 (/src/ops)|Apache-2.0", (0, "oliviadb-ops", "0.7.0", "Apache-2.0")),
            ("3x v1.0.0|(MIT OR Apache-2.0) AND Unicode-3.0", (3, "x", "1.0.0", "(MIT OR Apache-2.0) AND Unicode-3.0")),
        ]:
            self.assertEqual(sbom.parse_line(line), want, line)


class Expressions(unittest.TestCase):
    def test_spdx(self):
        for good in ["MIT", "MIT OR Apache-2.0", "(MIT OR Apache-2.0) AND Unicode-3.0", "Apache-2.0 WITH LLVM-exception OR MIT"]:
            self.assertTrue(sbom.is_spdx(good), good)
        for bad in ["", "MIT (*)", "MIT/Apache-2.0", "MIT or Apache-2.0", "MIT OR", "(MIT", "Apache 2.0", "MIT WITH MIT"]:
            self.assertFalse(sbom.is_spdx(bad), bad)

    def test_check_refuses_another_licence_text(self):
        doc = {"packages": [{"name": "oliviadb-server", "versionInfo": "1", "downloadLocation": "NOASSERTION", "licenseDeclared": "MIT (*)"}]}
        self.assertEqual(len(sbom.check(doc)), 1)


class Creator(unittest.TestCase):
    def test_the_tool_is_named_with_its_version(self):
        # SPDX 2.3, 6.8 Creator: "Tool: toolidentifier-version".
        self.assertRegex(sbom.creator(), r"^Tool: oliviadb-release-sbom-\d+\.\d+\.\d+")


if __name__ == "__main__":
    unittest.main()
