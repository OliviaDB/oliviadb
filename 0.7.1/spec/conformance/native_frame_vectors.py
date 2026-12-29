#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Writes (or with --check, verifies) native-frames.json next to this script.

The vectors are produced here from spec/native-protocol.md (sections 2, 3, 5, 6, 8) and
spec/dli-programs.md (section 3) with `struct` and a LEB128 loop written for this file. No
OliviaDB client or server code is involved (OliviaDB/oliviadb#437). The JSON is read by the
tests of the server and of every client, not this script. It lives in conformance/ of the
specification repository, with the JSON it writes (spec/ of the core is a pinned copy).

A message is a list of *entries*, each `[type, value]`, in the order of its bytes:
  u8 u16 u32 i32      a number (big-endian)
  u64                 a decimal string (big-endian)
  varint              a decimal string (unsigned LEB128)
  str                 UTF-8 text with a varint length
  lp                  lower-case hex of the bytes, with a varint length
  raw                 lower-case hex of bytes with no length (a fixed-size field)
  list_varint, list_u16   a count (varint or u16) and then that many items; the value is an
                      array of items, each an array of entries
A reader walks the bytes with the entries' types and finds the same values and no byte left.
"""
import json, struct, sys, pathlib

HERE = pathlib.Path(__file__).resolve().parent
OUT = HERE / "native-frames.json"  # next to this script, in conformance/ of the specification repository


def varint(v):
    out = bytearray()
    while v >= 0x80:
        out.append((v & 0x7F) | 0x80)
        v >>= 7
    out.append(v)
    return bytes(out)


def enc(entries):
    out = b""
    for t, v in entries:
        if t == "u8":
            out += struct.pack(">B", v)
        elif t == "u16":
            out += struct.pack(">H", v)
        elif t == "u32":
            out += struct.pack(">I", v)
        elif t == "i32":
            out += struct.pack(">i", v)
        elif t == "u64":
            out += struct.pack(">Q", int(v))
        elif t == "varint":
            out += varint(int(v))
        elif t == "str":
            b = v.encode()
            out += varint(len(b)) + b
        elif t == "lp":
            b = bytes.fromhex(v)
            out += varint(len(b)) + b
        elif t == "raw":
            out += bytes.fromhex(v)
        elif t in ("list_varint", "list_u16"):
            out += (varint(len(v)) if t == "list_varint" else struct.pack(">H", len(v)))
            for item in v:
                out += enc(item)
        else:
            raise SystemExit("unknown entry type " + t)
    return out


def norm(entries):
    """u64 and varint values are decimal text in the JSON (a JavaScript number holds 2^53)."""
    out = []
    for t, v in entries:
        if t in ("u64", "varint"):
            v = str(v)
        elif t in ("list_varint", "list_u16"):
            v = [norm(i) for i in v]
        out.append([t, v])
    return out


def frame(op, flags, stream, body):
    # length = the bytes after the length field = 6 + body (spec section 2)
    return struct.pack(">IBBI", 6 + len(body), op, flags, stream) + body


def hx(b):
    return b.hex()


def lpx(b):  # an lp entry from bytes
    return ["lp", hx(b)]


def options(pairs):
    return ["list_varint", [[["str", k], ["str", v]] for k, v in pairs]]


doc = {"version": 1, "source": "native-protocol.md sections 2, 3, 5, 6, 8; dli-programs.md section 3; written by tools/native_frame_vectors.py"}
doc["varints"] = [{"value": str(v), "hex": hx(varint(v))} for v in [0, 1, 127, 128, 300, 16384, 2**32, 2**64 - 1]]

# Frames with a body that is not a structured message.
plain = [
    ("ping", 0x21, 0, 7, enc([["lp", hx(b"hi")]])),
    ("pong-empty", 0x22, 0, 0xFFFFFFFF, enc([["lp", ""]])),
    ("cancel", 0x20, 0, 9, struct.pack(">I", 5)),
    ("credit-300", 0x23, 0, 5, varint(300)),
    ("end", 0x16, 0, 5, b""),
    ("json-more", 0x13, 0x02, 3, enc([["u16", 200], lpx(b'{"a":1}')])),
]
doc["frames"] = [{"name": n, "op": o, "flags": f, "stream": st, "body": hx(b), "bytes": hx(frame(o, f, st, b))} for n, o, f, st, b in plain]

# Structured messages: (name, op, flags, stream, entries).
LAYOUT = hx(bytes(range(32)))  # a layout hash is 32 bytes; this one is 00 01 .. 1f
# a node key (path-keys.md): type code 0x0100, no bucket, string(binary) "A1" as 41 31 then 00 01
KEY1 = hx(b"\x01\x00A1\x00\x01")
ID16 = hx(bytes(range(0xA0, 0xB0)))


def keypart(name, ty, desc=0, coll="binary"):
    return [["str", name], ["str", ty], ["u8", desc], ["str", coll]]


def field(num, name, ty, place, off, length, scale, shown):
    return [["varint", num], ["str", name], ["str", ty], ["u8", place], ["varint", off], ["varint", length], ["u8", scale], ["u8", shown]]


def packed(unscaled, digits=19):
    """decimal(18,2) as packed decimal: 19 digit nibbles and a sign nibble C (schema.md 4.1)."""
    return bytes.fromhex(str(unscaled).zfill(digits) + "C")


def value(name, unscaled, presence=None):
    """A node's value as it travels (native-protocol.md 6.3): name string(4) trimmed, ssn
    string(4) masked (length 0), balance decimal(18,2) in 10 bytes, then an optional presence byte."""
    b = bytes([len(name)]) + name.encode() + b"\x00" + packed(unscaled)
    return hx(b + (bytes([presence]) if presence is not None else b""))


def descriptor(did, with_presence):
    e = [["varint", did], ["raw", LAYOUT], ["str", "Account"], ["str", "Account"], ["u16", 0x0100], ["u8", 0], ["u8", 0],
         ["list_varint", [keypart("id", "string(4)")]],
         ["varint", 19 if with_presence else 18],
         ["list_varint", [field(1, "name", "string(4)", 0, 0, 4, 0, 1), field(2, "ssn", "string(4)", 0, 4, 4, 0, 2),
                          field(3, "balance", "decimal(18,2)", 0, 8, 10, 2, 1)]],
         ["list_varint", []],  # variants
         ["list_varint", []],  # defaults: none
         ["list_varint", [[["u16", 0x0200], ["str", "Entry"]]]]]  # children
    if with_presence:
        e.append(["list_varint", [[["varint", 3], ["varint", 18], ["u8", 0]]]])
    return e


def node(desc, depth, key, value, nflags, extra=()):
    return [["varint", desc], ["varint", depth], ["lp", key], ["lp", value], ["u8", nflags]] + list(extra)


NODE_A = node(1, 0, KEY1, value("Ann", 1234567), 0)
NODE_LISTS_MASKS = node(1, 0, hx(b"\x01\x00A2\x00\x01"), value("Bob", 5), 0x03,
                        [["list_varint", [[["u16", 0x0200]]]], ["list_varint", [[["varint", 2], ["str", "***"]]]]])
# score is the bits of an IEEE 754 binary32: 1.5 is 0x3fc00000
NODE_SEARCH = node(1, 0, KEY1, value("Ann", 1234567), 0x0C, [["str", "Account/A1"], ["u32", 0x3FC00000]])
NODE_HIT = node(1, 0, KEY1, value("Ann", 1234567), 0x10, [["str", "Account/A1/Entry/1"]])

msgs = [
    ("hello", 0x01, 0, 1, [["list_u16", [[["u16", 1]]]], options([("client", "t/1"), ("compression", "none")])]),
    ("ready", 0x02, 0, 1, [["u16", 1], ["str", "s/1"], ["u32", 1048576], options([])]),
    ("auth-token", 0x03, 0, 2, [["str", "token"], lpx(b"key-a")]),
    ("auth-ok", 0x04, 0, 2, [["str", "acme"], ["str", "svc"]]),
    ("request-get", 0x10, 0, 3, [["u8", 1], ["str", "Account/A1"], options([("limit", "2")]), ["lp", ""]]),
    ("request-txn", 0x10, 0, 4, [["u8", 4], ["str", ""], options([]), lpx(b"{}")]),
    ("error-404", 0x14, 0, 3, [["u16", 404], lpx(b'{"status":404,"title":"not found"}')]),
    # section 5
    ("describe", 0x11, 0, 3, descriptor(1, False)),
    ("describe-with-presence", 0x11, 0, 3, descriptor(2, True)),
    ("undescribe", 0x17, 0, 3, [["varint", 1]]),
    # section 6: the first frame of a result (more bit set; flags: base present, bit 2)
    ("rows-first", 0x12, 0x02, 3, [["u8", 0x04], ["str", ""]] + NODE_A),
    # the last frame: version (bit 0), next (bit 1), cuts (bit 5); nodes with lists and masks
    ("rows-last", 0x12, 0, 3, [["u8", 0x23], ["u64", "100"], ["str", "A2"],
                                ["list_varint", [[["str", "Account/A1/Entry"], ["str", "7"]]]]] + NODE_LISTS_MASKS),
    # SEARCH: tokens (bit 4), parent and score on the node
    ("rows-search", 0x12, 0, 3, [["u8", 0x10], ["u64", "42"]] + NODE_SEARCH),
    # LOOKUP: async state (bit 3), a hit, then an entry without a node (descriptor 0)
    ("rows-lookup", 0x12, 0, 3, [["u8", 0x08], ["u64", "55"], ["u8", 1]] + NODE_HIT + [["varint", 0], ["str", "Account/A9"], ["str", "Account/A9/Entry/2"]]),
    # section 6.2
    ("change-insert", 0x15, 0, 5, [["u8", 0x02], ["str", "p1"], ["u64", "7"], ["u8", 1], ["raw", ID16], ["str", ""]] + NODE_A),
    ("change-replace", 0x15, 0, 5, [["u8", 0x03], ["str", "p2"], ["u64", "8"], ["u8", 2], ["raw", ID16], ["str", ""]] + NODE_A + NODE_A),
    ("change-erased", 0x15, 0, 5, [["u8", 0x04], ["str", "p3"], ["u64", "9"], ["u8", 3], ["raw", ID16], ["str", ""],
                                   ["str", "Account/A1"], ["str", "Account"], ["str", '{"id":"A1"}']]),
    ("started", 0x18, 0, 5, [["str", "p0"]]),
    ("caught-up", 0x19, 0, 5, [["str", "p3"]]),
    # dli-programs.md section 3
    ("dli-schedule", 0x30, 0, 3, [["str", "bank"], ["str", "PSB1"], ["u8", 1], options([("bko", "1")])]),
    ("dli-scheduled", 0x31, 0, 3, [["u32", 5], ["list_varint", [[["u8", 0], lpx(b"\x00\x00\x00\x00")], [["u8", 1], lpx(b"\x01\x02\x03")]]]]),
    ("dli-library", 0x37, 0, 3, [["str", "bank"]]),
    ("dli-members", 0x38, 0, 3, [["list_varint", [[["u8", 0], ["str", "DBD1"], ["u64", "99"], lpx(b"DBD   NAME=DBD1")]]]]),
]
CALL = [["u32", 5], ["u16", 1], ["raw", hx(b"GU  ")], ["u64", "0"], lpx(b"\x00\x01"),
        ["list_varint", [[lpx(b"          ")], [lpx(b"ACCT    (ID      =A1  )")]]]]
RESULT = [["i32", 0], ["lp", ""], ["varint", 10], lpx(b"\x00\x01\x02"), ["list_varint", [[["varint", 0], lpx(b"Ann       ")]]],
          ["list_varint", [[["u16", 2], ["raw", hx(b"GE")], ["str", "ACCT"]]]], ["str", ""]]
ABEND = [["i32", -2], lpx(b"U0777"), ["varint", 0], ["lp", ""], ["list_varint", []], ["list_varint", []], ["str", "program backed out"]]
msgs += [
    ("dli-call", 0x32, 0, 3, CALL),
    ("dli-result", 0x33, 0, 3, RESULT),
    ("dli-result-abend", 0x33, 0, 3, ABEND),
    ("dli-end", 0x34, 0, 3, [["u32", 5], ["u8", 2], ["u64", "9"]]),
    ("dli-outcome", 0x35, 0, 3, [["u64", "9"]]),
    ("dli-done", 0x36, 0, 3, [["u8", 1]]),
    ("dli-call-ahead", 0x3B, 0, 3, CALL + [["u16", 0xFFFF], ["u16", 4]]),
    ("dli-results", 0x3C, 0, 3, [lpx(enc(RESULT)), ["list_varint", [[lpx(enc(RESULT))]]]]),
    ("dli-settle", 0x3D, 0, 3, [["u32", 5], ["u16", 2]]),
    ("dli-take-back-server", 0x3F, 0, 3, [["u32", 5], ["u32", 1]]),
    ("dli-take-back-client", 0x3F, 0, 4, [["u32", 5], ["u32", 1], ["u16", 0xFFFF]]),
    ("dli-call-group", 0x41, 0, 3, [["u32", 5], ["u16", 1], ["u16", 0xFFFF], lpx(b"\x00\x01"),
                                    ["list_varint", [[["raw", hx(b"REPL")], ["list_varint", [[lpx(b"Ann       ")]]]],
                                                     [["raw", hx(b"GHN ")], ["list_varint", [[lpx(b"          ")], [lpx(b"ACCT    ")]]]]]]]),
    ("dli-group-result", 0x42, 0, 3, [["list_varint", [[lpx(enc(RESULT))], [lpx(enc(ABEND))]]]]),
]
doc["messages"] = [
    {"name": n, "op": o, "flags": f, "stream": st, "entries": norm(e), "body": hx(enc(e)), "bytes": hx(frame(o, f, st, enc(e)))} for n, o, f, st, e in msgs
]

doc["refusals"] = [
    {"name": "length-below-header", "max_frame": 1048576, "bytes": hx(struct.pack(">I", 5) + b"\x21\x00\x00\x00\x00\x07"), "code": "P01"},
    {"name": "length-above-max-frame", "max_frame": 64, "bytes": hx(struct.pack(">I", 100)), "code": "P08"},
    {"name": "undefined-flag-bit", "max_frame": 1048576, "bytes": hx(frame(0x21, 0x04, 7, enc([["lp", ""]]))), "code": "P03"},
]
cut = frame(0x21, 0, 7, enc([["lp", hx(b"hi")]]))
doc["incomplete"] = [{"name": "header-cut", "max_frame": 1048576, "bytes": hx(cut[:7])},
                     {"name": "body-cut", "max_frame": 1048576, "bytes": hx(cut[:-1])}]

text = json.dumps(doc, indent=1) + "\n"
if "--check" in sys.argv:
    sys.exit(0 if OUT.read_text() == text else "native-frames.json differs from what the script writes")
OUT.write_text(text)
