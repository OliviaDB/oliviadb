#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of tools/status.py: generation from a CHANGELOG and milestones, and the release check."""
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import status  # noqa: E402

CHANGELOG = """# Changelog

## [Unreleased]

## [1.2.0] - 2027-01-05

### Added

## [1.1.1] - 2027-01-02

## [1.1.0] - 2027-01-01
<!-- status: **Patch**: what users got | first -->

Release 1.1.0 adds trees. More text.

### Added
"""

MILESTONES = [
    {"title": "1.2.0", "state": "closed", "description": "Search: vectors and text.",
     "html_url": "https://x/m/1", "open_issues": 0, "closed_issues": 4},
    {"title": "1.1.1", "state": "closed", "description": "Merged into 1.2.0.",
     "html_url": "https://x/m/2", "open_issues": 0, "closed_issues": 0},
    {"title": "1.3.0", "state": "open", "description": "Clients: Go and .NET",
     "html_url": "https://x/m/3", "open_issues": 3, "closed_issues": 1},
    {"title": "Backlog", "state": "open", "description": "later",
     "html_url": "https://x/m/4", "open_issues": 9, "closed_issues": 0},
]

PAGE = """<!-- status-release: 1.1.0 -->
<!-- status:now -->
old
<!-- /status:now -->
<!-- status:releases -->
<!-- /status:releases -->
<!-- status:roadmap -->
<!-- /status:roadmap -->
"""


def test_update():
    out = status.update(PAGE, CHANGELOG, MILESTONES)
    assert "<!-- status-release: 1.2.0 -->" in out
    assert "old" not in out
    assert "* **Latest release:** [1.2.0](" in out and "5 Jan 2027" in out
    assert "* **Next release:** [1.3.0](https://x/m/3), **Clients**: Go and .NET\n" in out
    # a release merged into another is not listed; one without a milestone takes the CHANGELOG's sentence
    assert "[1.1.1]" not in out
    # a section's own `<!-- status: ... -->` line says what users got, before everything else
    assert "| 1 Jan 2027 | **Patch**: what users got \\| first |" in out
    assert "| 1 Jan 2027 | Release 1.1.0 adds trees. |" in status.update(
        PAGE, CHANGELOG.replace("<!-- status: **Patch**: what users got | first -->\n", ""), MILESTONES)
    assert "**Search**: vectors and text." in out
    # the roadmap: open numbered milestones in version order, without progress counts
    assert "| Release | What it brings |\n| --- | --- |\n" in out and "1 of 4" not in out
    assert "Backlog" not in out
    assert status.problem(out, "1.2.0") is None
    assert status.update(out, CHANGELOG, MILESTONES) == out


def test_check():
    assert "has no" in status.problem("text", "1.0.0")
    stale = status.update(PAGE, CHANGELOG, MILESTONES)
    assert "generated for 1.2.0, release is 1.3.0" in status.problem(stale, "1.3.0")
    edited = stale.replace("release:** [1.2.0]", "release:** [1.1.0]")
    assert "does not name 1.2.0" in status.problem(edited, "1.2.0")


if __name__ == "__main__":
    test_update()
    test_check()
    print("status_test: ok")
