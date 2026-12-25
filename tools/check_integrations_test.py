#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of tools/check_integrations.py (no network)."""

from __future__ import annotations

import contextlib
import io

import check_integrations as c

TILE = """<div class="olv-tile" markdown>

[LangGraph](framework-adapters.md#langgraph){ .olv-tile__link }

Keeps every step of a graph run.

%s
{ .olv-tile__links }

</div>
"""
GOOD = "[Guide](framework-adapters.md#langgraph) [PyPI](https://pypi.org/project/oliviadb-langgraph/)"


def main() -> None:
    assert c.tile_errors(TILE % GOOD) == []
    assert c.tile_errors(TILE % "[PyPI](https://example.org/)"), "no Guide link"
    assert c.tile_errors(TILE % "[Guide](other.md)"), "Guide leads elsewhere than the title"
    assert c.tile_errors(TILE % (GOOD + " [npm](https://example.org/)")), "three links"
    assert c.tile_errors((TILE % GOOD).replace("graph run.", "graph run, since 0.6.0.")), "a version"
    names = {"python:oliviadb-embedded": "oliviadb-embedded"}
    page = "## :material-memory: Embedded database { #embedded-database }\n%s\n## Next\n"
    assert c.embedded_errors(names, page % "pip install oliviadb-embedded") == []
    assert c.embedded_errors(names, page % "nothing"), "embedded package elsewhere"
    assert c.embedded_errors(names, "## Clients\noliviadb-embedded\n"), "no group"
    real = c.status
    try:
        for code, dead in ((404, True), (403, False), (429, False)):
            c.status = lambda url, code=code: code
            with contextlib.redirect_stdout(io.StringIO()) as out:
                errors = c.dead_links("[a](https://example.test/a)")
            assert bool(errors) == dead, (code, errors)
            assert dead or f"https://example.test/a answers {code}" in out.getvalue(), "a refusal is reported"
    finally:
        c.status = real
    print("check_integrations_test: ok")


if __name__ == "__main__":
    main()
