#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Writes parts.dat: made-up multi-segment mainframe data (EBCDIC code page 037, variable-length
records, each with a 4-byte record descriptor word), and parts.expected: the number of records
of each kind that the file holds. usage: make_data.py DIR"""
import sys

PARTS = [
    ("P0000001", "WIDGET", 1250, ["FIRST NOTE", "SECOND"]),
    ("P0000002", "GADGET", 990, []),
    ("P0000003", "SPROCKET", 15, ["ONLY NOTE"]),
]


def ebc(s, n):
    return s.ljust(n).encode("cp037")


def packed(v, digits):
    # S9(digits) COMP-3: digits as nibbles, then the sign nibble (C positive, D negative).
    s = str(abs(v)).rjust(digits, "0") + ("C" if v >= 0 else "D")
    if len(s) % 2:
        s = "0" + s
    return bytes.fromhex(s)


def record(body):
    return (len(body) + 4).to_bytes(2, "big") + b"\0\0" + body


out = b""
for no, desc, price, notes in PARTS:
    out += record(ebc("P", 1) + ebc(no, 8) + ebc(desc, 12) + packed(price, 7))
    for n in notes:
        out += record(ebc("N", 1) + ebc(n, 10))
d = sys.argv[1]
open(d + "/parts.dat", "wb").write(out)
open(d + "/parts.expected", "w").write("PART %d\nNOTE %d\n" % (len(PARTS), sum(len(p[3]) for p in PARTS)))
