#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of check_changelog.problems with the three defects of the 0.7.0 notes (OliviaDB/oliviadb#1185)."""
from check_changelog import problems

GOOD = "## [Unreleased]\n\n## [1.0.0] - 2026-01-01\n\n### Fixed\n\n#### `f(` (a) b\n\n- x\n\n```\n# not a heading (\n```\n"
assert problems(GOOD) == [], problems(GOOD)
for text, want in [
    ("### Stored answers, and writes with models\n### A key\n\n- x\n", "empty section"),
    ("### Fixed (- Helm chart: a `helm upgrade` (before, the old\n\ntext\n", "open parenthesis"),
    ("### Fixed (- Helm chart)\n\n- x\n", "list mark"),
    ("### - x\n\ntext\n", "list mark"),
    ("## [1.0.0]\n\n### Added\n", "empty section"),
]:
    got = problems(text)
    assert any(want in p for p in got), (text, got)
print("check_changelog_test: ok")
