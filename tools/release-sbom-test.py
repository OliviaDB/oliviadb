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


class Archives(unittest.TestCase):
    def test_no_package_that_is_not_analyzed_contains_a_file(self):
        # SPDX 2.3, 7.8: what an archive ships is listed as packages, so that the document validates.
        name = f"oliviadb-v9.9.9-{sbom.host_target()}.tar.gz"
        doc = sbom.build({name: {"__bytes__": b"archive", "oliviadb-server": b"binary", "LICENSE": b"text"}})
        ids = {p["SPDXID"] for p in doc["packages"]}
        self.assertNotIn("files", doc)
        contained = [r["relatedSpdxElement"] for r in doc["relationships"] if r["relationshipType"] == "CONTAINS"]
        self.assertEqual(len(contained), 1)
        self.assertTrue(set(contained) <= ids)

    def test_image_sbom_includes_models_crates(self):
        # OliviaDB/oliviadb#1098: the container images are built with --features models
        # (candle, tokenizers, safetensors), which the archive SBOM does not include.
        doc = sbom.build_image()
        self.assertEqual(sbom.check(doc), [])
        names = {p["name"] for p in doc["packages"]}
        for crate in ("oliviadb-server", "oliviadb-ops", "oliviadb-sql", "oliviadb-mcp", "candle-core", "tokenizers", "safetensors"):
            self.assertIn(crate, names, crate)
        self.assertTrue(doc["documentDescribes"])
        self.assertEqual(set(sbom.IMAGE_TARGETS), {"x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"})


if __name__ == "__main__":
    unittest.main()
