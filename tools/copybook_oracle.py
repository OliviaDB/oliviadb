#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Random copybooks laid out by GnuCOBOL: the fixtures of the copybook reader's layout test.

Each case is a level-01 record made of the data description clauses the reader accepts (groups,
USAGE and SIGN at group and item level, OCCURS, REDEFINES, SYNCHRONIZED, edited pictures,
FILLER), some with their items in a member brought in by COPY ... REPLACING. A small COBOL program asks GnuCOBOL where every named item is (ADDRESS OF), how long
it is (LENGTH OF) and, in a table, how far apart its occurrences are. The answers, not anything
OliviaDB computes, are what the test expects.

SYNCHRONIZED on the level-01 record synchronizes every elementary item (Enterprise COBOL Language
Reference, "SYNCHRONIZED clause"); GnuCOBOL ignores it there. In those cases the reader is given the
clause on the record only, and GnuCOBOL the same record with the clause on every elementary item.

    python3 -I tools/copybook_oracle.py [--cases 400] [--seed 1] > open/crates/oliviadb-dli-view/tests/copybook-layouts.txt

Needs cobc (GnuCOBOL 3.2, -std=ibm). Fixture form: "case N", the copybook lines prefixed "|",
for a case with COPY the member's lines prefixed "@", then "NAME offset length [stride ...]" lines
(a stride for each table the item is or is in, outermost first; the record itself is "R")."""

import argparse
import os
import random
import re
import subprocess
import sys
import tempfile

# Elementary items: (picture and usage, the usage a group may give it instead).
DISPLAY = ["X({n})", "A({n})", "9({n})", "S9({n})", "S9({n})V99", "9({n})V9(3)"]
EDITED = ["Z,ZZ9.99", "$$,$$9.99", "+++9", "9(3)CR", "99/99/99", "9B9B9", "---,--9.99", "**9"]
SIGNED_EDITED = ("+", "-", "CR")
NUMERIC = ["9({n})", "S9({n})", "S9({n})V99"]
BINARY = ["COMP", "BINARY", "COMP-4", "COMP-5"]
PACKED = ["COMP-3", "PACKED-DECIMAL"]


class Case:
    def __init__(self, rng: random.Random):
        self.rng = rng
        self.lines = []
        self.cobc = []  # the lines GnuCOBOL gets, where they differ from the reader's
        self.record_sync = False
        self.names = []  # (name, number of tables above it and its own)
        self.n = 0

    def name(self, p: str) -> str:
        self.n += 1
        return f"{p}{self.n}"

    def picture(self, pool: list, top: int) -> str:
        return self.rng.choice(pool).format(n=self.rng.randint(1, top))

    def elementary(self, level: int, usage: str, sign: bool, sync: bool, depth: int, name: str, redefines: str, occurs: int) -> None:
        r = self.rng
        clause = f" REDEFINES {redefines}" if redefines else ""
        kind = usage or r.choice(["display"] * 5 + ["edited", "binary", "binary", "packed", "comp1", "comp2", "index"])
        if kind == "display":
            pic = self.picture(DISPLAY, 9)
            clause += f" PIC {pic}"
            if pic.startswith("S") and r.random() < 0.35:
                clause += r.choice([" SIGN LEADING SEPARATE", " SIGN IS TRAILING SEPARATE CHARACTER", " SIGN TRAILING", " TRAILING SEPARATE"])
        elif kind == "edited":
            clause += f" PIC {r.choice([e for e in EDITED if not (sign and any(x in e for x in SIGNED_EDITED))])}"
        elif kind == "binary":
            digits = r.choice([1, 4, 5, 9, 10, 18])
            own = "" if usage else " " + r.choice(BINARY)
            if own == " COMP-5" and digits < 3:  # refused: the compilers differ
                digits = 4
            clause += f" PIC {r.choice(['S', ''])}9({digits}){own}"
        elif kind == "packed":
            own = "" if usage else " " + r.choice(PACKED)
            clause += f" PIC {self.picture(NUMERIC, 15)}{own}"
        elif kind == "comp1":
            clause += "" if usage else " COMP-1"
        elif kind == "comp2":
            clause += "" if usage else " COMP-2"
        elif kind == "index":
            clause += "" if usage else " USAGE INDEX"
        if occurs:
            clause += f" OCCURS {occurs}"
        own = not self.record_sync and r.random() < 0.08
        if own:
            clause += r.choice([" SYNC", " SYNCHRONIZED", " SYNC LEFT"])
        self.add(f"{level:02d}  {name}{clause}.", f"{level:02d}  {name}{clause} SYNC." if self.record_sync else None)

    def add(self, line: str, cobc: str = None) -> None:
        self.lines.append(line)
        self.cobc.append(cobc or line)

    def items(self, level: int, depth: int, usage: str, sign: bool, sync: bool, tables: int, redefining: bool) -> None:
        r = self.rng
        last = None  # the last sibling that may be redefined
        for _ in range(r.randint(1, 4)):
            filler = r.random() < 0.08
            name = "FILLER" if filler else self.name("F")
            occurs = r.randint(2, 4) if tables < 2 and r.random() < 0.15 else 0
            redefines = ""
            # A redefinition is not longer than what it redefines: a byte or a shorter picture.
            if last and not usage and r.random() < 0.15:
                redefines, occurs = last, 0
            here = tables + (1 if occurs else 0)
            # Only the entry just before (or its redefinitions) may be redefined.
            if not redefines:
                last = None if filler or occurs else name
            if redefines:
                clause = f"{level:02d}  {name} REDEFINES {redefines} PIC X"
                self.add(clause + ".", clause + " SYNC." if self.record_sync else None)
            elif depth < 3 and r.random() < 0.25:
                gu = usage or (r.choice(["binary", "packed", "display"]) if r.random() < 0.35 else "")
                clause = ""
                if gu and not usage:
                    clause += {"binary": " BINARY", "packed": " COMP-3", "display": ""}[gu]
                    gu = "" if gu == "display" else gu
                gs = sign
                if not gu and r.random() < 0.2:
                    clause += r.choice([" SIGN LEADING SEPARATE", " SIGN TRAILING SEPARATE", " SIGN IS TRAILING"])
                    gs = True
                gy = sync
                if occurs:
                    clause += f" OCCURS {occurs}"
                self.add(f"{level:02d}  {name}{clause}.")
                self.items(level + r.choice([1, 2, 5]), depth + 1, gu, gs, gy, here, redefining)
            else:
                self.elementary(level, usage, sign, sync, depth, name, "", occurs)
            if not filler:
                self.names.append((name, here))

    def build(self) -> tuple:
        """The record as the reader gets it, the record as GnuCOBOL gets it, and the COPY member (or "")."""
        self.record_sync = self.rng.random() < 0.12
        self.add("01  R SYNC." if self.record_sync else "01  R.", "01  R.")
        self.items(5, 0, "", False, False, 0, False)
        if self.rng.random() >= 0.15:
            return "\n".join(self.lines), "\n".join(self.cobc), ""
        # The items go into a member. Its names start with :P:, and two operands form a chain: what
        # the first puts there the second must not replace again (OliviaDB/oliviadb#964).
        # On lines of its own: a fixed-format line ends at column 72.
        replacing = "COPY M REPLACING ==:P:== BY ==F==\n        ==PIC X(5)== BY ==PIC X(7)==\n        ==PIC X(7)== BY ==PIC X(2)==."
        member = re.sub(r"\bF(?=\d)", ":P:", "\n".join(self.lines[1:]))
        cobc_member = re.sub(r"\bF(?=\d)", ":P:", "\n".join(self.cobc[1:]))
        return f"{self.lines[0]}\n    {replacing}", f"{self.cobc[0]}\n    {replacing}", (member, cobc_member)


def program(text: str, names: list) -> str:
    body = "".join(f"       {line}\n" for line in text.split("\n"))
    out = [
        "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. L.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n",
        body,
        "       01  WS-P USAGE POINTER.\n       01  WS-N REDEFINES WS-P PIC 9(18) COMP-5.\n",
        "       01  WS-B PIC 9(18) COMP-5.\n       01  WS-O PIC 9(9).\n       01  WS-S PIC 9(9).\n       01  WS-L PIC 9(9).\n",
        "       PROCEDURE DIVISION.\n           SET WS-P TO ADDRESS OF R\n           MOVE WS-N TO WS-B\n",
        "           MOVE LENGTH OF R TO WS-L\n           DISPLAY \"R 0 \" WS-L\n",
    ]
    for name, tables in names:
        def ref(second: int) -> str:
            return name + (f"({', '.join('2' if k == second else '1' for k in range(tables))})" if tables else "")

        out.append(f"           SET WS-P TO ADDRESS OF {ref(-1)}\n           COMPUTE WS-O = WS-N - WS-B\n")
        out.append(f"           MOVE LENGTH OF {ref(-1)} TO WS-L\n")
        out.append(f"           DISPLAY \"{name} \" WS-O \" \" WS-L WITH NO ADVANCING\n")
        for k in range(tables):
            out.append(f"           SET WS-P TO ADDRESS OF {ref(k)}\n           COMPUTE WS-S = WS-N - WS-B - WS-O\n")
            out.append("           DISPLAY \" \" WS-S WITH NO ADVANCING\n")
        out.append("           DISPLAY \"\"\n")
    out.append("           STOP RUN.\n")
    return "".join(out)


def oracle(text: str, names: list, member: str, d: str):
    with open(os.path.join(d, "M.cpy"), "w") as f:
        f.write("".join(f"       {line}\n" for line in member.split("\n")))
    with open(os.path.join(d, "l.cbl"), "w") as f:
        f.write(program(text, names))
    c = subprocess.run(["cobc", "-x", "-std=ibm", "-o", "l", "l.cbl"], cwd=d, capture_output=True, text=True, check=False)
    if c.returncode != 0:
        return None, c.stderr
    out = subprocess.run(["./l"], cwd=d, capture_output=True, text=True, check=True).stdout
    rows = []
    for line in out.splitlines():
        p = line.split()
        rows.append((p[0], *map(int, p[1:])))
    return rows, ""


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cases", type=int, default=400)
    ap.add_argument("--seed", type=int, default=1)
    a = ap.parse_args()
    rng = random.Random(a.seed)
    done = refused = 0
    print("# SPDX-License-" "Identifier: Apache-2.0")
    print("# Made by tools/copybook_oracle.py: offsets and lengths as GnuCOBOL 3.2 (-std=ibm) gives them.")
    with tempfile.TemporaryDirectory() as d:
        while done < a.cases:
            case = Case(rng)
            text, cobc_text, members = case.build()
            member, cobc_member = members or ("", "")
            rows, err = oracle(cobc_text, case.names, cobc_member, d)
            if rows is None:
                refused += 1
                if refused <= 3:
                    print(f"cobc refused:\n{cobc_text}\n{cobc_member}\n{err}", file=sys.stderr)
                if refused > a.cases:
                    raise SystemExit("cobc refuses most cases")
                continue
            done += 1
            print(f"case {done}")
            for line in text.split("\n"):
                print("|" + line)
            for line in member.split("\n") if member else []:
                print("@" + line)
            for row in rows:
                print(*row)
    print(f"{done} cases, {refused} not accepted by cobc", file=sys.stderr)


if __name__ == "__main__":
    main()
