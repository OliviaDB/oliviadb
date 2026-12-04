#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The code blocks of a published docs page, exactly as a reader copies them.

usage: blocks.py URL                 list the blocks: index and first line
       blocks.py URL INDEX           print block INDEX
       blocks.py URL --has TEXT [N]  print the Nth block (default 0) that contains TEXT

Selecting by content keeps a script working when a page gains or loses blocks; a page that
no longer has the text fails loudly (exit 2), since the reader's command is gone.
"""

import html
import re
import sys
import urllib.request


def blocks(url: str) -> list[str]:
    s = urllib.request.urlopen(url, timeout=60).read().decode()
    m = re.search(r"<article.*?</article>", s, re.S)
    s = m.group(0) if m else s
    return [html.unescape(re.sub(r"<[^>]+>", "", b)) for b in re.findall(r"<pre[^>]*>(.*?)</pre>", s, re.S)]


def main() -> None:
    a = sys.argv[1:]
    if not a:
        sys.exit(__doc__)
    bl = blocks(a[0])
    if len(a) == 1:
        for i, b in enumerate(bl):
            print(f"[{i}] {b.splitlines()[0] if b else ''}")
    elif a[1] == "--has":
        n = int(a[3]) if len(a) > 3 else 0
        hits = [b for b in bl if a[2] in b]
        if len(hits) <= n:
            print(f"{a[0]}: no block {n} containing {a[2]!r}", file=sys.stderr)
            sys.exit(2)
        sys.stdout.write(hits[n])
    else:
        sys.stdout.write(bl[int(a[1])])


if __name__ == "__main__":
    main()
