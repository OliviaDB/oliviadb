#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Writes the page that is the source of the README banner (docs/assets/readme/hero.png).

The colours and type are those of the covers on olivia-db.com/blog. The tree and the request are
a real example: the schema and data of example.sh, read on the released server.
"""
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent

GROVE, TAG, OLIVE, MIST, BARK, WHITE = "#16352B", "#1E4537", "#CFDB98", "#EDF1EC", "#2F2A24", "#F2F6F3"


def box(x, y, w, label, fill):
    return (f'<rect x="{x}" y="{y}" width="{w}" height="50" rx="9" fill="{fill}" stroke="#7F8F3A" stroke-width="2"/>'
            f'<text x="{x + w / 2}" y="{y + 34}" text-anchor="middle" class="node">{label}</text>')


def tag(x, w, label):
    return (f'<rect x="{x}" y="219" width="{w}" height="60" rx="10" fill="{OLIVE}"/>'
            f'<text x="{x + w / 2}" y="260" text-anchor="middle" class="tag">{label}</text>')


svg = [
    f'<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="640" viewBox="0 0 1280 640">',
    '<clipPath id="card"><rect width="1280" height="640" rx="20"/></clipPath><g clip-path="url(#card)">',
    f'<rect width="1280" height="640" fill="{MIST}"/><rect width="1280" height="316" fill="{GROVE}"/>',
    f'<text x="56" y="92" class="head"><tspan fill="{OLIVE}">OliviaDB</tspan>, built for the</text>',
    '<text x="56" y="174" class="head">agentic enterprise</text>',
    tag(56, 256, "Hierarchical"), tag(328, 252, "Distributed"), tag(596, 204, "AI-native"),
    f'<text x="826" y="236" class="claim">ACID transactions, OLTP speed,</text>',
    f'<text x="826" y="272" class="claim">serializable across customers</text>',
    # the tree: one customer record
    f'<path d="M361 390V410M196 432V410H526V432M196 482V522M108 544V522H284V544M526 482V544" '
    'fill="none" stroke="#7F8F3A" stroke-width="3"/>',
    box(251, 340, 220, "Customer 42", OLIVE),
    box(86, 432, 220, "Account 1001", "#DAE3AE"),
    box(416, 432, 220, "Account 2207", "#DAE3AE"),
    box(26, 544, 164, "Txn 12-03", "#E9EFD2"),
    box(202, 544, 164, "Txn 12-01", "#E9EFD2"),
    box(444, 544, 164, "Txn 12-02", "#E9EFD2"),
    # the read
    f'<rect x="672" y="340" width="572" height="190" rx="16" fill="{GROVE}"/>',
    f'<text x="702" y="386" class="cap" fill="{OLIVE}">The whole customer, one call</text>',
    f'<text x="702" y="443" class="code" fill="{WHITE}">GET /v1/aggregates/</text>',
    f'<text x="702" y="486" class="code" fill="{WHITE}">  Customer/42<tspan fill="{OLIVE}">?tree=true</tspan></text>',
    # logo
    f'<image href="{(HERE.parents[1] / "docs/assets/mark.png").as_uri()}" x="672" y="546" width="66" height="60"/>',
    f'<text x="748" y="590" class="word">OliviaDB</text>',
    '</g></svg>',
]

html = f"""<!DOCTYPE html>
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Written by gen.py; edit that file. -->
<meta charset="utf-8">
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Schibsted+Grotesk:wght@500;700;800&amp;family=JetBrains+Mono:wght@500&amp;display=block">
<style>
  html, body {{ margin: 0; background: transparent; }}
  svg {{ display: block; font-family: "Schibsted Grotesk", sans-serif; }}
  .head {{ font-weight: 800; font-size: 80px; letter-spacing: -1.5px; fill: {WHITE}; }}
  .tag {{ font-weight: 700; font-size: 34px; fill: #2F3817; }}
  .node {{ font-weight: 700; font-size: 28px; fill: #2F3817; }}
  .cap {{ font-weight: 700; font-size: 30px; }}
  .code {{ font-family: "JetBrains Mono", monospace; font-weight: 500; font-size: 30px; white-space: pre; }}
  .claim {{ font-weight: 700; font-size: 26px; fill: {WHITE}; }}
  .word {{ font-weight: 800; font-size: 40px; fill: {GROVE}; }}
  .note {{ font-weight: 500; font-size: 21px; fill: #55635C; }}
</style>
{"".join(svg)}
"""
pathlib.Path(sys.argv[1]).write_text(html)
