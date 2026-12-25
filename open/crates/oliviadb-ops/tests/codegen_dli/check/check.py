# SPDX-License-Identifier: Apache-2.0
"""The Python that `oliviadb codegen python --package auth_dli` wrote from dbd/, psb/ and cpy/:
the encodings against ../vectors.json, then the access classes on a live oliviadb-server.

usage: check.py VECTORS  (auth_dli and oliviadb_dli on the path; OLIVIADB_DLI_LIB the library;
OLIVIADB_DLI_SERVER and OLIVIADB_DLI_KEY_FILE a server with grants for AUTRD and AUTUPD on an
empty store)
"""

from __future__ import annotations

import dataclasses
import json
import sys
import tempfile
from decimal import Decimal
from typing import Any

from auth_dli import _runtime, authdb
from auth_dli.psb.autrd import Autrd
from auth_dli.psb.autupd import Autupd
from oliviadb_dli import Library, Runtime

SEGMENTS: dict[str, type[_runtime.Segment]] = {"AUTSUM": authdb.Autsum, "AUTDTL": authdb.Autdtl, "AUTNOTE": authdb.Autnote}


def value(cls: type[_runtime.Segment], attr: str, v: Any) -> Any:
    f = next(f for f in cls.FIELDS if f.attr == attr)
    if f.kind == "hex":
        return bytes.fromhex(v.removeprefix("hex:"))
    if f.kind in ("packed", "zoned", "binary") and not f.integer:
        return Decimal(v)
    return v


def record(vectors: dict[str, Any], name: str, **change: Any) -> Any:
    cls = SEGMENTS[name]
    values = {k: value(cls, k, v) for k, v in vectors[name]["values"].items()}
    return cls(**(values | change))


def refused(expected: type[Exception], contains: str, f: Any, *args: Any) -> None:
    try:
        f(*args)
    except expected as e:
        assert contains in str(e), f"{e} does not say {contains!r}"
        return
    raise AssertionError(f"{getattr(f, '__name__', f)}{args}: no {expected.__name__}")


def encodings(vectors: dict[str, Any]) -> None:
    for name, cls in SEGMENTS.items():
        data = bytes.fromhex(vectors[name]["hex"])
        want = record(vectors, name)
        assert cls.from_bytes(data) == want, (name, cls.from_bytes(data), want)
        assert want.to_bytes() == data, (name, want.to_bytes().hex())
    summary = record(vectors, "AUTSUM")
    assert authdb.Autsum.SUM_OPEN == summary.sum_status
    bad = bytearray.fromhex(vectors["AUTSUM"]["hex"])
    bad[5] = 0x11  # the sign nibble of SUM-ACCT-ID becomes 1
    refused(_runtime.CodecError, "invalid sign", authdb.Autsum.from_bytes, bytes(bad))
    refused(_runtime.CodecError, "digits", record(vectors, "AUTSUM", sum_acct_id=10**11).to_bytes)
    refused(_runtime.CodecError, "decimal places", record(vectors, "AUTSUM", sum_limit=Decimal("1.005")).to_bytes)
    refused(_runtime.CodecError, "unsigned", record(vectors, "AUTSUM", sum_cust_id=-1).to_bytes)
    refused(_runtime.CodecError, "bytes", record(vectors, "AUTSUM", sum_status="XX").to_bytes)
    # DTL-CARD-BIN and DTL-CARD-REST apply when DTL-KIND is C (cpy/copybooks.json).
    other = bytearray.fromhex(vectors["AUTDTL"]["hex"])
    other[8] = 0xE9  # "Z"
    d = authdb.Autdtl.from_bytes(bytes(other))
    assert (d.dtl_kind, d.dtl_card_bin, d.dtl_card_rest, d.dtl_card_text) == ("Z", None, None, "4111111111111111")
    refused(_runtime.CodecError, "variant", record(vectors, "AUTDTL", dtl_kind="Z").to_bytes)


def calls(vectors: dict[str, Any]) -> None:
    summary, detail = record(vectors, "AUTSUM"), record(vectors, "AUTDTL")
    key = summary.sum_acct_id
    lib = Library.load()
    with lib.open(tempfile.mkdtemp()) as system:
        assert system.is_remote(), "set OLIVIADB_DLI_SERVER"
        with Autupd.schedule(system) as db:
            assert db.autsum.get(key) is None
            db.autsum.insert(summary)
            db.autsum.insert(record(vectors, "AUTSUM", sum_acct_id=2, sum_status="C"))
            refused(_runtime.DuplicateKeyError, "II", db.autsum.insert, summary)
            later = record(vectors, "AUTDTL", autkey=bytes.fromhex("23002C000000001C"), dtl_date=23002, dtl_time=1)
            db.autdtl.insert(key, later)
            db.autdtl.insert(key, detail)
            refused(_runtime.NotFoundError, "GE", db.autdtl.insert, 999, detail)
        # Committed at the end of the block; another program reads it.
        with Autrd.schedule(system) as read:
            assert read.autsum.get(key) == summary
            assert [r.sum_acct_id for r in read.autsum.list()] == [2, key]
            assert read.autsum.list(limit=1)[0].sum_acct_id == 2
            assert read.autdtl.list(key) == [detail, later], "sequence field order"
            assert read.autdtl.get(key, detail.autkey) == detail
            assert read.autdtl.list(2) == [] and read.autdtl.list(999) == []
            assert read.autdtl.get(key, bytes(8)) is None
        # What the PSB does not allow has no method, and the library refuses the call.
        for name in ("insert", "replace", "delete"):
            assert not hasattr(read.autsum, name), name
        assert not hasattr(Autupd.__new__(Autupd), "autsum")
        with Autrd.schedule(system) as read:
            refused(_runtime.NotAllowedError, "AM", read._insert, "AUTHDB", 0, (authdb.Autsum,), authdb.Autsum, (), record(vectors, "AUTSUM", sum_acct_id=3))
        with Autupd.schedule(system) as db:
            assert not hasattr(db.autdtl, "replace") and not hasattr(db.autdtl, "delete")
            assert not hasattr(db.autnote, "insert") and db.autnote.get(key, 0) is None, "PROCOPT=GRD; no note was written"
            assert db.autsum.get(3) is None
            db.autsum.replace(record(vectors, "AUTSUM", sum_limit=Decimal("9999999.99"), sum_count=7))
            got = db.autsum.get(key)
            assert got is not None and (got.sum_limit, got.sum_count) == (Decimal("9999999.99"), 7)
            refused(_runtime.NotFoundError, "GE", db.autsum.delete, 999)
            db.commit()
            db.autsum.delete(2)
            assert db.autsum.get(2) is None
            db.rollback()
            assert db.autsum.get(2) is not None
        # An exception backs the program out.
        try:
            with Autupd.schedule(system) as db:
                db.autsum.delete(2)
                raise RuntimeError("stop")
        except RuntimeError:
            pass
        with Autrd.schedule(system) as read:
            assert [r.sum_acct_id for r in read.autsum.list()] == [2, key]


@dataclasses.dataclass(kw_only=True)
class Zoned(_runtime.Segment):
    SEGMENT = "ZONED"
    DBD = "ZONED"
    LENGTH = 6
    FIELDS = (
        _runtime.Field("s", "S", 0, 3, "zoned", integer=True),
        _runtime.Field("u", "U", 3, 3, "zoned", signed=False, integer=True),
    )
    s: int
    u: int


def ascii_zoned() -> None:
    """The ASCII runtimes: the bytes GnuCOBOL 3.2 stores for PIC S9(3) and PIC 9(3) (digits X'3n',
    a negative sign as X'7n' in the last byte)."""
    for value, data in ((-120, b"12p120"), (120, b"120120"), (-129, b"12y120")):
        assert Zoned(s=value, u=120).to_bytes(Runtime.ASCII_BE) == data
        assert Zoned.from_bytes(data, Runtime.ASCII_BE) == Zoned(s=value, u=120)
    old = bytes.fromhex("f1f2d0f1f2f0")  # as the Java mapping up to 0.6.5 wrote it
    assert Zoned.from_bytes(old, Runtime.ASCII_BE) == Zoned(s=-120, u=120)
    try:
        Zoned.from_bytes(b"1p0120", Runtime.ASCII_BE)
    except _runtime.CodecError:
        pass
    else:
        raise AssertionError("a sign in the middle of a zoned field was read")


def main() -> None:
    with open(sys.argv[1]) as f:
        vectors = json.load(f)
    encodings(vectors)
    ascii_zoned()
    calls(vectors)
    print("python: ok")


if __name__ == "__main__":
    main()
