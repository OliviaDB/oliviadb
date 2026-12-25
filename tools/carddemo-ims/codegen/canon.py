# SPDX-License-Identifier: Apache-2.0
"""canon.py FILE: the segment lines "SEGMENT|account|NAME=value|..." of a reader, with the fields
of each line sorted by name, trailing blanks dropped and the lines sorted, so the readers compare
whatever order they list fields in. Lines that are no segment are left out."""
import sys

out = []
for line in open(sys.argv[1], encoding="ascii"):
    if line.startswith(("PAUTSUM0|", "PAUTDTL1|")):
        segment, account, *fields = line.rstrip("\n").split("|")
        out.append("|".join([segment, account, *sorted(f.rstrip() for f in fields)]))
print("\n".join(sorted(out)))
