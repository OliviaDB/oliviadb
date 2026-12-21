#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of gen_data.py: packed decimal, record sizes, determinism."""
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import gen_data as g  # noqa: E402

# COMP-3 as GnuCOBOL stores it: the digits, then the sign in the last nibble (C plus, D minus). Whether
# the bytes are right is settled by run.sh, where CardDemo's own programs read and write these records
# and the unload equals the load.
assert g.packed(12345, 5) == bytes([0x12, 0x34, 0x5C])
assert g.packed(-12, 3) == bytes([0x01, 0x2D])
assert g.packed(7, 11) == bytes([0, 0, 0, 0, 0, 0x7C])
assert g.unpacked(bytes([0x12, 0x34, 0x5C])) == 12345
assert g.unpacked(bytes([0x01, 0x2D])) == -12
assert g.unpacked(b"  ") is None and g.unpacked(bytes([0x1A, 0x5C])) is None

with tempfile.TemporaryDirectory() as d:
    for run in ("a", "b"):
        os.mkdir(os.path.join(d, run))
        g.gen(os.path.join(d, run), 26354)
    for f in ("ROOT.FILEO", "CHILD.FILEO", "expect.OUTFIL1"):
        a = open(os.path.join(d, "a", f), "rb").read()
        assert a == open(os.path.join(d, "b", f), "rb").read(), f"{f} differs between runs"
    r = open(os.path.join(d, "a", "ROOT.FILEO"), "rb").read()
    k = open(os.path.join(d, "a", "CHILD.FILEO"), "rb").read()
    assert len(r) == 22 * 100 and len(k) == 202 * 206  # CIPAUSMY is 100 bytes, CIPAUDTY 200 (+6 key)
    assert len(open(os.path.join(d, "a", "expect.OUTFIL1"), "rb").read()) == 21 * 100
print("gen_data: ok")
