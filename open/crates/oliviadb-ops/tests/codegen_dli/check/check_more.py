# SPDX-License-Identifier: Apache-2.0
"""The Python written from ../more/: segments without a unique sequence field, addressed by
position, and field-sensitive PCBs (SENFLD), on a live oliviadb-server (grants for LOGUPD,
LOGVIEW and LOGCITY). The order of segments without a key and of equal keys is insertion order,
the DBDGEN default insert rule LAST."""

from __future__ import annotations

import tempfile

from log_dli import _runtime, logdb
from log_dli.psb.logcity import Logcity, LogcityCustView
from log_dli.psb.logupd import Logupd
from log_dli.psb.logview import Logview, LogviewCustView
from oliviadb_dli import Library


def main() -> None:
    lib = Library.load()
    with lib.open(tempfile.mkdtemp()) as system:
        with Logupd.schedule(system) as db:
            db.cust.insert(logdb.Cust(custno="C001", city="BERLIN"))
            db.cust.insert(logdb.Cust(custno="C002", city="ROME"))
            for text in ("n0", "n1"):
                db.note.insert("C001", logdb.Note(notex=text))
            assert [n.notex for n in db.note.list("C001")] == ["n0", "n1"]
            for number, text in (("01", "a"), ("02", "b")):
                db.line.insert("C001", 1, logdb.Line(lineno=number, linetx=text))
            got = db.line.list("C001", 1)
            assert [r.linetx for r in got] == ["a", "b"], (got, db.line.list("C001", 0), db.note.list("C001"))
            assert db.line.list("C001", 0) == [] and db.line.list("C001", 5) == []
            assert db.line.get("C001", 1, "02") == logdb.Line(lineno="02", linetx="b")
            assert db.line.get("C001", 0, "02") is None
            db.line.replace("C001", 1, logdb.Line(lineno="02", linetx="B"))
            db.line.delete("C001", 1, "01")
            assert [r.linetx for r in db.line.list("C001", 1)] == ["B"]
            try:
                db.line.insert("C001", 7, logdb.Line(lineno="09", linetx="z"))
            except _runtime.NotFoundError:
                pass
            else:
                raise AssertionError("no parent at position 7")
            for text in ("A", "B"):
                db.visit.insert("C001", logdb.Visit(vdate="20260101", vtext=text))
            assert [v.vtext for v in db.visit.list("C001")] == ["A", "B"]
            second = db.visit.get("C001", 1)
            assert second is not None and second.vtext == "B" and db.visit.get("C001", 2) is None
            db.visit.replace("C001", 1, logdb.Visit(vdate="20260101", vtext="B2"))
            db.visit.delete("C001", 0)
            assert [v.vtext for v in db.visit.list("C001")] == ["B2"]
            db.note.replace("C001", 0, logdb.Note(notex="x0"))
            assert [n.notex for n in db.note.list("C001")] == ["x0", "n1"]
            db.note.delete("C001", 0)
            assert [n.notex for n in db.note.list("C001")] == ["n1"]
            assert [r.linetx for r in db.line.list("C001", 0)] == ["B"]
        with Logview.schedule(system) as view:
            assert view.cust.get("C001") == LogviewCustView(city="BERLIN", custno="C001")
            view.cust.replace(LogviewCustView(city="PARIS", custno="C001"))
            view.cust.insert(LogviewCustView(city="OSLO", custno="C003"))
        with Logcity.schedule(system) as city:
            assert city.cust.list() == [LogcityCustView(city=c) for c in ("PARIS", "ROME", "OSLO")]
            assert city.cust.get("C002") == LogcityCustView(city="ROME")
            assert not hasattr(city.cust, "insert") and not hasattr(city.cust, "replace")
        with Logupd.schedule(system) as db:
            assert db.cust.get("C001") == logdb.Cust(custno="C001", city="PARIS")
            assert db.cust.get("C003") == logdb.Cust(custno="C003", city="OSLO")
    print("python (positions, SENFLD): ok")


if __name__ == "__main__":
    main()
