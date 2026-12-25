# SPDX-License-Identifier: Apache-2.0
"""CardDemo's authorization database read with the code `oliviadb codegen python` wrote from its
DBDs, PSBs and copybooks. usage: read.py STORE LIBRARY"""
import sys

from auth_dli.psb.pautbunl import Pautbunl
from oliviadb_dli import Library, Runtime


def line(account: int, record: object) -> None:
    out = [type(record).SEGMENT, str(account)]  # type: ignore[attr-defined]
    for f in type(record).FIELDS:  # type: ignore[attr-defined]
        value = getattr(record, f.attr)
        out.append(f"{f.name}={value.hex().upper() if isinstance(value, bytes) else value}")
    print("|".join(out))


with Library.load().open(sys.argv[1]) as system:
    system.load_library(sys.argv[2])
    with Pautbunl.schedule(system, Runtime.ASCII_BE) as db:
        for account in range(1, 23):
            summary = db.pautsum0.get(account)
            if summary is None:
                continue
            line(account, summary)
            for detail in db.pautdtl1.list(account):
                line(account, detail)
        try:
            db.pautsum0.list()
        except Exception as e:  # noqa: BLE001 - shown, not handled
            print(f"list: {type(e).__name__}: {e}")
