# SPDX-License-Identifier: Apache-2.0
"""SIGN LEADING, SIGN ... SEPARATE and COMP-5 in the Python generated from ../flags: the ASCII bytes are what GnuCOBOL
3.2 (-std=ibm, little-endian host) stores for these values; EBCDIC is the Enterprise COBOL Language
Reference's ("SIGN clause", "USAGE clause" COMPUTATIONAL-5)."""

from decimal import Decimal

from flags_dli.flagdb import Flags
from oliviadb_dli import Runtime

RECORD = Flags(k="AB", a=-123, b=Decimal("-12.50"), d=120, e=-2, f=513, g=Decimal(-5), h=120, t=Decimal("-123.45"), l=120)
ASCII = bytes.fromhex("4142" "7030313233" "7031323530" "7800" "feffffff" "0102" "fbffffffffffffff" "0078" "31323334352d" "2b3030313230")
EBCDIC = bytes.fromhex("c1c2" "d0f0f1f2f3" "d0f1f2f5f0" "0078" "fffffffe" "0201" "fffffffffffffffb" "0078" "f1f2f3f4f560" "4ef0f0f1f2f0")

for runtime, data in ((Runtime.ASCII_BE, ASCII), (Runtime.EBCDIC, EBCDIC)):
    assert Flags.from_bytes(data, runtime) == RECORD, (runtime, Flags.from_bytes(data, runtime))
    assert RECORD.to_bytes(runtime) == data, (runtime, RECORD.to_bytes(runtime).hex())
print("python (SIGN LEADING, COMP-5): ok")
