#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Writes the page that is the source of the README banner (docs/assets/readme/hero.png).

The logo, the name, the claim and three tags, in the colours and type of olivia-db.com.
"""
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
MARK = (HERE / "mark.png").as_uri()

html = f"""<!DOCTYPE html>
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Written by gen.py; edit that file. -->
<meta charset="utf-8">
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Schibsted+Grotesk:wght@600;700;800&amp;display=block">
<style>
  * {{ box-sizing: border-box; margin: 0; }}
  html, body {{ background: transparent; }}
  .banner {{ width: 1280px; height: 440px; padding: 0 76px; border-radius: 20px; background: #EDF1EC;
    display: flex; align-items: center; gap: 68px; font-family: "Schibsted Grotesk", sans-serif; }}
  img {{ width: 374px; }}
  .name {{ font-weight: 800; font-size: 148px; line-height: 1; letter-spacing: -.035em; margin-left: -6px; color: #16352B; }}
  .claim {{ font-weight: 600; font-size: 45px; line-height: 1.15; letter-spacing: -.015em; margin: 16px 0 34px; color: #2C6B52; }}
  .tags {{ display: flex; gap: 16px; }}
  .tags span {{ font-weight: 700; font-size: 32px; line-height: 1; padding: 15px 26px 17px; border-radius: 12px;
    background: #CFDB98; color: #2C3412; white-space: nowrap; }}
</style>
<div class="banner"><img src="{MARK}" alt=""><div>
<div class="name">OliviaDB</div>
<div class="claim">Built for the agentic enterprise</div>
<div class="tags"><span>Hierarchical</span><span>Distributed</span><span>AI-native</span></div>
</div></div>
"""
pathlib.Path(sys.argv[1]).write_text(html)
