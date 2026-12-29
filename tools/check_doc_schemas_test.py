#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of tools/check_doc_schemas.py: python3 tools/check_doc_schemas_test.py"""
import importlib.util
import pathlib
import unittest

spec = importlib.util.spec_from_file_location("s", pathlib.Path(__file__).with_name("check_doc_schemas.py"))
s = importlib.util.module_from_spec(spec)
spec.loader.exec_module(s)

WHOLE = "schema shop version 1\naggregate Cart key id {\n}\n"


class Blocks(unittest.TestCase):
    def found(self, text):
        return [body for _, body in s.schemas(text)]

    def test_a_whole_schema_is_found_also_indented_and_in_a_here_document(self):
        self.assertEqual(self.found(f"```\n{WHOLE}```\n"), [WHOLE])
        indented = "".join(f"    {line}\n" for line in WHOLE.splitlines())
        self.assertEqual(self.found(f"    ```text\n{indented}    ```\n"), [WHOLE])
        self.assertEqual(self.found(f"```sh\ncat > a.olv <<'EOF'\n{WHOLE}EOF\n```\n"), [WHOLE])

    def test_a_fragment_an_elision_and_a_refused_example_are_not(self):
        self.assertEqual(self.found("```\naggregate Cart key id {\n}\n```\n"), [])
        self.assertEqual(self.found("```\nschema shop version 1\n...\n```\n"), [])
        self.assertEqual(self.found(f"<!-- shop.bad.olv -->\n```\n{WHOLE}```\n"), [])


if __name__ == "__main__":
    unittest.main()
