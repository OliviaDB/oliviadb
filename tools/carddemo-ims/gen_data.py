#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Sample data for CardDemo's authorization database, written for this demo.

CardDemo's own sample data is an IMS unload whose segment prefix is documented only in a licensed
macro; OliviaDB's open core does not read it. This script writes the two flat files CardDemo's
load program PAUDBLOD reads, in the record layouts of the copybooks CIPAUSMY (a 100-byte summary)
and CIPAUDTY (a 200-byte detail), with packed decimal (COMP-3) and binary (COMP) fields as a
GnuCOBOL program stores them, from a fixed seed: the same bytes every run.

  gen_data.py gen DIR TODAY           ROOT.FILEO CHILD.FILEO and expect.OUTFIL1, expect.OUTFIL2,
                                      expect.PADFILOP (what the unload programs must write)

TODAY is a YYDDD date as COBOL's ACCEPT FROM DAY gives it.
"""
import datetime
import os
import sys


def packed(value, digits):
    """COMP-3: `digits` decimal digits, sign nibble C or D."""
    s = "%0*d" % (digits, abs(value))
    nib = [int(c) for c in s] + [0xC if value >= 0 else 0xD]
    if len(nib) % 2:
        nib.insert(0, 0)
    return bytes(nib[i] << 4 | nib[i + 1] for i in range(0, len(nib), 2))


def unpacked(b):
    nib = [x for c in b for x in (c >> 4, c & 15)]
    if any(n > 9 for n in nib[:-1]) or nib[-1] not in (0xC, 0xD, 0xF):
        return None
    v = int("".join(map(str, nib[:-1])))
    return -v if nib[-1] == 0xD else v


def text(s, n):
    return s.encode("ascii").ljust(n)[:n]


class Rng:
    def __init__(self, seed):
        self.x = seed

    def next(self, n):
        self.x = (self.x * 6364136223846793005 + 1442695040888963407) % (1 << 64)
        return (self.x >> 33) % n


MERCHANTS = [  # name, city, state, zip, mcc, type, entry mode, typical amounts in cents
    ("CORNER MARKET", "SPRINGFIELD", "IL", "627010000", "5411", "POS", 5, [475, 1230, 2340, 3899, 5420, 8715]),
    ("TRADER JOES 128", "PORTLAND", "OR", "972050000", "5411", "POS", 7, [2150, 4380, 6795, 9210]),
    ("SHELL STATION 4417", "COLUMBUS", "OH", "432150000", "5541", "POS", 5, [3120, 4575, 5890]),
    ("BLUE BOTTLE COFFEE", "OAKLAND", "CA", "946070000", "5814", "POS", 7, [475, 625, 1190]),
    ("WALGREENS 10233", "DENVER", "CO", "802020000", "5912", "POS", 5, [899, 2340, 4125]),
    ("HOME DEPOT 0627", "AUSTIN", "TX", "787010000", "5200", "POS", 5, [4799, 12999, 24650]),
    ("MARRIOTT DOWNTOWN", "CHICAGO", "IL", "606010000", "7011", "POS", 5, [18900, 36450, 86000]),
    ("AMAZON MKTPLACE", "SEATTLE", "WA", "981090000", "5942", "ECOM", 81, [1299, 3450, 12999, 21475]),
    ("NETFLIX.COM", "LOS GATOS", "CA", "950320000", "4899", "ECOM", 81, [1549]),
    ("DELTA AIR LINES", "ATLANTA", "GA", "303200000", "4511", "ECOM", 81, [34800, 51260, 86000]),
    ("UBER TRIP", "SAN FRANCISCO", "CA", "941030000", "4121", "ECOM", 81, [1380, 2275, 3640]),
    ("BEST BUY 00412", "MINNEAPOLIS", "MN", "554010000", "5732", "POS", 7, [7999, 24999, 129999]),
    ("FIRST STATE ATM", "DALLAS", "TX", "752010000", "6011", "ATM", 5, [4000, 10000, 20000]),
]
DECLINES = ["4100", "4400"]  # insufficient funds, daily limit exceeded: reasons the detail screen decodes


def terms(acct):
    """Credit limit, cash limit, balances of one account, in cents. The account file the screens
    read and the IMS summary are both written from this, so they agree."""
    r = Rng(7000 + acct)
    limit = [1000000, 1500000, 2000000, 2500000, 3000000, 5000000][r.next(6)]
    bal = limit * (8 + r.next(33)) // 100 // 100 * 100 + 25 * r.next(40)
    cash_limit = limit // 5
    cash_bal = 0 if r.next(3) else 5000 * (1 + r.next(8))
    return limit, cash_limit, bal, cash_bal


def summary(acct, cust, approved, declined, appr_amt=0, decl_amt=0):
    limit, cash_limit, bal, cash_bal = terms(acct) if acct else (0, 0, 0, 0)
    return (
        packed(acct, 11) + b"%09d" % cust + b"A" + b"".join(text(s, 2) for s in ["AC", "  ", "  ", "  ", "  "])
        + packed(limit, 11) + packed(cash_limit, 11) + packed(bal, 11) + packed(cash_bal, 11)
        + approved.to_bytes(2, "big") + declined.to_bytes(2, "big")
        + packed(appr_amt, 11) + packed(decl_amt, 11) + b" " * 34
    )


def detail(date9c, time9c, d, card):
    m = MERCHANTS[d["m"]]
    ok = d["ok"]
    return (
        packed(date9c, 5) + packed(time9c, 9) + text(d["yymmdd"], 6) + text(d["hhmmss"], 6)
        + b"%016d" % card + text(m[5], 4) + text(d["exp"], 4)
        + text("0100", 6) + text("MQ", 6) + text("A%05d" % d["code"], 6)
        + text("00" if ok else "05", 2) + text("0000" if ok else d["reason"], 4)
        + b"%06d" % 0 + packed(d["amt"], 12) + packed(d["amt"] if ok else 0, 12)
        + text(m[4], 4) + text("USA", 3) + b"%02d" % m[6] + text("M%014d" % d["mid"], 15)
        + text(m[0], 22) + text(m[1], 13) + text(m[2], 2)
        + text(m[3], 9) + text("T%014d" % d["tid"], 15)
        + text("P", 1) + text(" ", 1) + text("", 8) + b" " * 17
    )


def yyddd(d):
    return (d.year % 100) * 1000 + d.timetuple().tm_yday


def gen(out, today):
    yy, ddd = divmod(today, 1000)
    base = datetime.date(2000 + yy, 1, 1) + datetime.timedelta(days=ddd - 1)
    rng = Rng(20240101)
    roots, kids = [], []
    valid_n = 0
    for n in range(22):
        acct = 1 + n   # accounts 1 to 22; account 1 is the example everywhere
        if n == 9:
            root = b" " * 6 + summary(0, 0, 0, 0)[6:]  # an account id that is not a number
            roots.append((root[:6], root, []))
            continue
        count = 202 // 21 + (1 if valid_n < 202 % 21 else 0)
        old = valid_n in (2, 14)  # two accounts whose authorizations are all old and approved
        valid_n += 1
        limit, cash_limit, bal, cash_bal = terms(acct)
        cards = [4000000000000000 + rng.next(10**9) * 1000 + rng.next(999) for _ in range(1 + rng.next(2))]
        ages = sorted({rng.next(20) for _ in range(count * 3)})[:count]
        while len(ages) < count:
            ages.append(max(ages) + 1)
        if old:
            ages = [20 + i for i in range(count)]
        approved = declined = appr_amt = decl_amt = 0
        details, used = [], set()
        for k, age in enumerate(ages):
            ok = (old or rng.next(6) != 0) and not (acct == 1 and k == 2)  # account 1 shows a decline too
            mi = rng.next(len(MERCHANTS)) if ok else rng.next(len(MERCHANTS) - 1)
            m = MERCHANTS[mi]
            amt = m[7][rng.next(len(m[7]))] if ok else 25000 + 5000 * rng.next(60)
            day = base - datetime.timedelta(days=age)
            while True:
                hh, mm, ss = 7 + rng.next(16), rng.next(60), rng.next(60)
                if (age, hh, mm, ss) not in used:
                    used.add((age, hh, mm, ss))
                    break
            d = dict(m=mi, ok=ok, amt=amt, yymmdd=day.strftime("%y%m%d"), hhmmss="%02d%02d%02d" % (hh, mm, ss),
                     exp="%02d%02d" % (27 + rng.next(4), 1 + rng.next(12)), code=rng.next(99999),
                     reason=DECLINES[rng.next(2)], mid=rng.next(10**9), tid=rng.next(10**9))
            approved += ok
            declined += not ok
            appr_amt += amt if ok else 0
            decl_amt += 0 if ok else amt
            date9c = 99999 - yyddd(day)
            details.append(detail(date9c, 999999999 - ((hh * 10000 + mm * 100 + ss) * 1000), d, cards[k % len(cards)]))
        assert bal + appr_amt <= limit, (acct, bal, appr_amt, limit)
        details.sort(key=lambda d: d[:8])
        # PAUT9CTS = 99999 - YYDDD, then the time: keys are distinct, in IMS's order by bytes.
        assert len({d[:8] for d in details}) == len(details)
        root = summary(acct, 1 + n, approved, declined, appr_amt, decl_amt)
        roots.append((root[:6], root, details))
    roots.sort(key=lambda r: r[0])
    rf = b"".join(r[1] for r in roots)
    kf = b"".join(r[0] + d for r in roots for d in r[2])
    nk = sum(len(r[2]) for r in roots)
    assert len(roots) == 22 and nk == 202, nk
    valid = [r for r in roots if unpacked(r[0]) is not None]
    open(os.path.join(out, "ROOT.FILEO"), "wb").write(rf)
    open(os.path.join(out, "CHILD.FILEO"), "wb").write(kf)
    open(os.path.join(out, "expect.OUTFIL1"), "wb").write(b"".join(r[1] for r in valid))
    open(os.path.join(out, "expect.OUTFIL2"), "wb").write(b"".join(r[0] + d for r in valid for d in r[2]))
    open(os.path.join(out, "expect.PADFILOP"), "wb").write(b"".join(d for r in valid for d in r[2]))
    print("PAUTSUM0 %d" % len(roots))
    print("PAUTDTL1 %d" % nk)


if __name__ == "__main__":
    a = sys.argv[1:]
    if len(a) == 3 and a[0] == "gen":
        gen(a[1], int(a[2]))
    else:
        sys.exit(__doc__)
