# SPDX-License-Identifier: Apache-2.0
"""Optional fields in the generated Python (spec/sdk-dsl.md 2): ``T | None`` in the model, ``None``
in a patch clears (the patch's fields default to ``UNSET``), over HTTP and over the native
protocol. Expected values are worked out by hand from the writes."""

from __future__ import annotations

import os

from oliviadb import OliviaDbClient
from oliviadb import dsl as d
from oliviadb.native import NativeClient
from people import Db, Note, Person, PersonTier


def run(db: Db, id: str) -> None:
    db.insert(Person.all(), Person.New(id=id, name="Ann", phone="555"))
    p = db.get(Person.key(id))
    assert (p.phone, p.note, p.age, p.tier) == ("555", None, None, None), p
    # A value, an empty string and a zero are not absent.
    db.update(Person.key(id), Person.Patch(note="", age=0))
    p = db.get(Person.key(id))
    assert (p.note, p.age, p.phone) == ("", 0, "555"), p
    # None clears; a field the patch does not name keeps its value.
    db.update(Person.key(id), Person.Patch(note=None, age=None, tier=PersonTier.GOLD))
    p = db.get(Person.key(id))
    assert (p.note, p.age, p.phone, p.tier) == (None, None, "555", PersonTier.GOLD), p
    db.update(Person.key(id), Person.Patch(phone=None, tier=None))
    p = db.get(Person.key(id))
    assert (p.phone, p.tier, p.name) == (None, None, "Ann"), p
    # Issue 256: a put of a node that exists writes the whole node: None clears an optional field.
    db.update(Person.key(id), Person.Patch(phone="777", note="keep?", age=9))
    w = db.put(Person.all(), Person.New(id=id, name="Ann2", phone=None, note="n"))
    assert w.op == "update", w
    p = db.get(Person.key(id))
    assert (p.name, p.phone, p.note, p.age, p.tier) == ("Ann2", None, "n", None, None), p


def main() -> None:
    key = os.environ["OLIVIADB_KEY"]
    host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
    http = Db(OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=key))
    native = NativeClient.connect_tcp(host, int(port), "token", key)
    rows = Db(native)
    try:
        run(http, "H1")
        run(rows, "N1")
        assert http.get(Person.key("N1")) == rows.get(Person.key("N1"))
        # A required field refuses None before anything is sent.
        try:
            http.update(Person.key("H1"), Person.Patch(name=None))  # type: ignore[arg-type]
        except ValueError:
            pass
        else:
            raise AssertionError("a required field accepted None")
        # OliviaDB/oliviadb#280: a typed null in conditions (spec/schema.md 3: `{"f": null}` holds
        # when the field is absent, `{"f": {"ne": null}}` when it has a value). H1 and N1 have no
        # phone after `run`; P1 has one.
        http.insert(Person.all(), Person.New(id="P1", name="Bo", phone="1"))
        for db in (http, rows):
            absent = db.list(Person.all(), where=Person.Where(phone=None)).nodes
            present = db.list(Person.all(), where=Person.Where(phone=d.PRESENT)).nodes
            assert [p.id for p in absent] == ["H1", "N1"], absent
            assert [p.id for p in present] == ["P1"], present
            with db.txn() as t:
                t.check(Person.key("H1"), Person.Where(phone=None))
                t.check(Person.key("P1"), Person.Where(phone=d.PRESENT))
            for who, cond in (("P1", Person.Where(phone=None)), ("H1", Person.Where(phone=d.PRESENT))):
                try:
                    with db.txn() as t:
                        t.check(Person.key(who), cond)
                except Exception as e:
                    assert "412" in str(e), e
                else:
                    raise AssertionError(f"check {cond} passed on {who}")
        # A required field has no absent value: refused before anything is sent.
        try:
            with http.txn() as t:
                t.check(Person.key("H1"), Person.Where(name=None))  # type: ignore[typeddict-item]
        except d.RequestRefusedError:
            pass
        else:
            raise AssertionError("a required field was checked for absence")
        # OliviaDB/oliviadb#352: a note has no key; the identity of a note read or inserted names it, whatever
        # is inserted before it since, where a position would name another note.
        for db, id in ((http, "H1"), (rows, "N1")):
            notes = Person.key(id).notes()
            first = db.insert(notes, Note.New(text="a")).twin_id()
            db.insert(notes, Note.New(text="b"))
            assert first is not None
            db.insert(notes, Note.New(text="z"), position=("before", first))
            read = db.list(notes).nodes
            assert [n.text for n in read] == ["z", "a", "b"], read
            assert read[1].twin_id() == first, (read[1].twin_id(), first)
            db.delete(Person.key(id).note(first))
            assert [n.text for n in db.list(notes).nodes] == ["z", "b"]
    finally:
        native.close()
    print("dsl optional: all tasks passed over HTTP and the native protocol")


main()
