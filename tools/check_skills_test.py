#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Unit tests of tools/check_skills.py: each rule fails on a bad skill, and the real skills pass."""
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_skills as c

CTX = c.context()
HEAD = "---\nname: oliviadb-operate\ndescription: x\n---\n"


def bad(body, name="oliviadb-operate"):
    return c.problems(name, f"---\nname: {name}\ndescription: x\n---\n{body}\n", CTX)


class Skills(unittest.TestCase):
    def test_real_skills_pass(self):
        for name in c.BUDGET:
            text = (c.ROOT / "skills" / name / "SKILL.md").read_text()
            self.assertEqual(c.problems(name, text, CTX), [], name)

    def test_budget(self):
        self.assertTrue(any("budget" in p for p in bad("x\n" * 250)))

    def test_frontmatter(self):
        self.assertTrue(c.check_frontmatter("a", "no frontmatter"))
        self.assertTrue(c.check_frontmatter("a", "---\nname: b\ndescription: x\n---\n"))
        self.assertEqual(c.check_frontmatter("a", "---\nname: a\ndescription: x\n---\n"), [])

    def test_cli_command_subcommand_and_flag(self):
        self.assertEqual(bad("`oliviadb backup --server-dir D --out O`"), [])
        self.assertEqual(bad("`oliviadb bulk export|load|convert`"), [])
        self.assertTrue(bad("`oliviadb frobnicate --x`"))
        self.assertTrue(bad("`oliviadb pitr rewind --backup B`"))
        self.assertTrue(bad("`oliviadb backup --no-such-flag`"))
        self.assertTrue(bad("```sh\noliviadb restore --nope X\n```"))

    def test_program_names(self):
        self.assertEqual(bad("`oliviadb-server`, `oliviadb-cobc`, `oliviadb-dlirun`, `oliviadb-ha-node`"), [])
        self.assertTrue(bad("`oliviadb-frobnicator`"))

    def test_mcp_tools(self):
        self.assertEqual(bad("`memory_recall`, `admin_reorg_start`, `memory_audit`"), [])
        self.assertTrue(bad("`memory_recollect`"))
        self.assertTrue(bad("`watch_create` and `state_pull`"))

    def test_config_keys(self):
        self.assertEqual(bad("Config keys: `listen`, `http_limits`, `dli`.\n\nx"), [])
        self.assertTrue(bad("Config keys: `listen`, `http_limitz`.\n\nx"))
        self.assertEqual(bad("`dli.mapping`, `jwt.jwks_file`, `sql.json`"), [])
        self.assertTrue(bad("`dli.mappings`"))

    def test_env_and_pages(self):
        self.assertEqual(bad("`OLIVIADB_NATIVE`, OLIVIADB_DLI_* and `sql/#writes-as-dli-calls`"), [])
        self.assertTrue(bad("`OLIVIADB_NO_SUCH_THING`"))
        self.assertTrue(bad("see `no-such-page/`"))

    def test_schema_blocks_except_field_must_exist(self):
        broken = (
            "```text\n"
            "schema bank version 1\n"
            "aggregate Customer {\n"
            "  key id: string(12)\n"
            "  child Entry [seq: int32] unique { amount: decimal(18,2) }\n"
            "}\n"
            "profile support for agent \"support\" {\n"
            "  get Customer/{id}/** except Customer/Entry.memo\n"
            "}\n"
            "```\n"
        )
        self.assertTrue(any("memo" in p for p in bad(broken)))


if __name__ == "__main__":
    unittest.main()
