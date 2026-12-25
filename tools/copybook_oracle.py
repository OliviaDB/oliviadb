#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Random copybooks laid out by GnuCOBOL: the fixtures of the copybook reader's layout test.

Each case is a level-01 record made of the data description clauses the reader accepts (groups,
USAGE and SIGN at group and item level, OCCURS, REDEFINES, SYNCHRONIZED, edited pictures,
FILLER). A small COBOL program asks GnuCOBOL where every named item is (ADDRESS OF), how long
it is (LENGTH OF) and, in a table, how far apart its occurrences are. The answers, not anything
OliviaDB computes, are what the test expects.

    python3 -I tools/copybook_oracle.py --sync-tables 250 [--cases 400] [--seed 1] > open/crates/oliviadb-dli-view/tests/copybook-layouts.txt

Needs cobc (GnuCOBOL 3.2, -std=ibm). Fixture form: "case N", the copybook lines prefixed "|",
then "NAME offset length stride" lines (stride 0 outside a table; the record itself is "R")."""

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
        self.names = []  # (name, tables above it and its own: list of bools)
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
                clause += r.choice([" SIGN LEADING SEPARATE", " SIGN IS TRAILING SEPARATE CHARACTER", " SIGN TRAILING", " TRAILING SEPARATE", " SIGN IS LEADING"])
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
        if sync or r.random() < 0.08:
            clause += r.choice([" SYNC", " SYNCHRONIZED", " SYNC LEFT"])
        self.lines.append(f"{level:02d}  {name}{clause}.")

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
                self.lines.append(f"{level:02d}  {name} REDEFINES {redefines} PIC X.")
            elif depth < 3 and r.random() < 0.25:
                gu = usage or (r.choice(["binary", "packed", "display"]) if r.random() < 0.35 else "")
                clause = ""
                if gu and not usage:
                    clause += {"binary": " BINARY", "packed": " COMP-3", "display": ""}[gu]
                    gu = "" if gu == "display" else gu
                gs = sign
                if not gu and r.random() < 0.2:
                    clause += r.choice([" SIGN LEADING SEPARATE", " SIGN TRAILING SEPARATE", " SIGN IS TRAILING", " SIGN LEADING"])
                    gs = True
                gy = sync
                if occurs:
                    clause += f" OCCURS {occurs}"
                self.lines.append(f"{level:02d}  {name}{clause}.")
                self.items(level + r.choice([1, 2, 5]), depth + 1, gu, gs, gy, here, redefining)
            else:
                self.elementary(level, usage, sign, sync, depth, name, "", occurs)
            if not filler:
                self.names.append((name, here))

    def build_sync_table(self) -> str:
        """A table of a group with SYNCHRONIZED binary items, after an item that shifts it."""
        r = self.rng
        self.lines += ["01  R.", f"05  {self.name('F')} PIC X({r.randint(1, 9)})."]
        self.names.append((self.lines[-1].split()[1], 0))

        def group(level: int, depth: int, tables: int) -> None:
            name = self.name("G")
            occurs = r.randint(2, 4) if tables < 2 and (depth == 0 or r.random() < 0.4) else 0
            here = tables + (1 if occurs else 0)
            self.lines.append(f"{level:02d}  {name}{f' OCCURS {occurs}' if occurs else ''}.")
            self.names.append((name, here))
            for i in range(r.randint(1, 4)):
                if depth < 2 and r.random() < 0.15:
                    group(level + 1, depth + 1, here)
                    continue
                item = self.name("F")
                clause = r.choice([f"PIC X({r.randint(1, 7)})", "PIC S9(4) BINARY SYNC", "PIC S9(9) BINARY SYNC", "COMP-1 SYNC", "COMP-2 SYNC", "PIC S9(3) COMP-3"])
                self.lines.append(f"{level + 1:02d}  {item} {clause}.")
                self.names.append((item, here))

        group(5, 0, 0)
        last = self.name("F")
        self.lines.append(f"05  {last} PIC X.")
        self.names.append((last, 0))
        return "\n".join(self.lines)

    def build(self) -> str:
        sync = self.rng.random() < 0.08
        self.lines.append("01  R SYNC." if sync else "01  R.")
        self.items(5, 0, "", False, sync, 0, False)
        return "\n".join(self.lines)


def program(text: str, names: list) -> str:
    body = "".join(f"       {line}\n" for line in text.split("\n"))
    out = [
        "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. L.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n",
        body,
        "       01  WS-P USAGE POINTER.\n       01  WS-N REDEFINES WS-P PIC 9(18) COMP-5.\n",
        "       01  WS-B PIC 9(18) COMP-5.\n       01  WS-O PIC 9(9).\n       01  WS-S PIC 9(9).\n       01  WS-L PIC 9(9).\n",
        "       PROCEDURE DIVISION.\n           SET WS-P TO ADDRESS OF R\n           MOVE WS-N TO WS-B\n",
        "           MOVE LENGTH OF R TO WS-L\n           DISPLAY \"R 0 \" WS-L \" 0\"\n",
    ]
    for name, tables in names:
        ref = name + (f"({', '.join(['1'] * tables)})" if tables else "")
        out.append(f"           SET WS-P TO ADDRESS OF {ref}\n           COMPUTE WS-O = WS-N - WS-B\n")
        out.append(f"           MOVE LENGTH OF {ref} TO WS-L\n           MOVE 0 TO WS-S\n")
        out.append(f"           DISPLAY \"{name} \" WS-O \" \" WS-L\n")
    out.append("           STOP RUN.\n")
    return "".join(out)


def oracle(text: str, names: list, d: str):
    with open(os.path.join(d, "l.cbl"), "w") as f:
        f.write(program(text, names))
    c = subprocess.run(["cobc", "-x", "-std=ibm", "-o", "l", "l.cbl"], cwd=d, capture_output=True, text=True, check=False)
    if c.returncode != 0:
        return None, c.stderr
    out = subprocess.run(["./l"], cwd=d, capture_output=True, text=True, check=True).stdout
    rows = []
    for line in out.splitlines():
        p = line.split()
        rows.append((p[0], int(p[1]), int(p[2])))
    return rows, ""


def long_number_under_sync(text: str) -> bool:
    """A level-01 SYNCHRONIZED record with a number of more than 9 digits (it may be binary). There
    Enterprise COBOL puts a binary item on a fullword (Language Reference, "SYNCHRONIZED clause");
    GnuCOBOL, given the clause item by item, on a doubleword, so it is no reference."""
    if not text.startswith("01  R SYNC."):
        return False
    return any(int(n) + len(v or "") > 9 for n, v in re.findall(r"9\((\d+)\)(?:V(9+))?", text))


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cases", type=int, default=400)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--sync-tables", type=int, default=150, help="further records: tables with SYNCHRONIZED items")
    a = ap.parse_args()
    rng = random.Random(a.seed)
    done = refused = 0
    print("# SPDX-License-" "Identifier: Apache-2.0")
    print("# Made by tools/copybook_oracle.py: offsets and lengths as GnuCOBOL 3.2 (-std=ibm) gives them.")
    with tempfile.TemporaryDirectory() as d:
        while done < a.cases + a.sync_tables:
            case = Case(rng)
            text = case.build() if done < a.cases else case.build_sync_table()
            if long_number_under_sync(text):
                continue
            rows, err = oracle(text, case.names, d)
            if rows is None:
                refused += 1
                if refused <= 3:
                    print(f"cobc refused:\n{text}\n{err}", file=sys.stderr)
                if refused > a.cases:
                    raise SystemExit("cobc refuses most cases")
                continue
            done += 1
            print(f"case {done}")
            for line in text.split("\n"):
                print("|" + line)
            for row in rows:
                print(f"{row[0]} {row[1]} {row[2]}")
    print(f"{done} cases, {refused} not accepted by cobc", file=sys.stderr)


if __name__ == "__main__":
    main()
