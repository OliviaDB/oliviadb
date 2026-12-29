<!-- SPDX-License-Identifier: Apache-2.0 -->
# Cross-language conformance cases

Language-neutral case files that every client runs in its own CI, so that the four clients
(Rust, Java, TypeScript, Python) cannot drift apart on what the specification fixes
(OliviaDB/oliviadb#150). A case file has a `version`; a client that does not know the version
fails instead of skipping.

| File | What it fixes | Client functions |
|---|---|---|
| `value-text.json` | The text of a decimal (`unscaled`, `scale`), a date (days since 1970-01-01) and a timestamp (microseconds since the epoch) as `Rows.to_json` renders them (`native-protocol.md`) | Rust `native::{decimal_text, date_text, timestamp_text}`; Python `oliviadb.native.{decimal_text, date_text, timestamp_text}`; TypeScript `decimalText`, `dateText`, `timestampText`; Java `NativeClient.{decimalText, dateText, timestampText}` |
| `key-text.json` (from 0.7.1) | The text of a key in paths and references (`native-protocol.md` 4.16): what is written for the parts of each level, what is also read, and what is refused | Rust `v2::keytext`; Python `v2.{encode_key, parse_key}`; TypeScript `encodeKey`, `parseKey`; Java `v2.KeyText`; the server's writer |
| `model-operations.json` (from 0.7.1) | The requests each operation on the application's own classes sends (`sdk-model.md`) | the entity layer of each client; `model_operations_server.py` sends its requests to a running server |
| `model-open.json` (from 0.7.1) | What the data catalog says of a profile and what `open` and a read do with a class (`sdk-model.md` 1.2 and 1.4) | the entity layer of each client; the server's tests check the `catalog` members against a running server |
| `model-variants.json` (from 0.7.1) | The schema the classes of a `variant on` emit and the requests of an insert and of a change of case (`sdk-model.md` 1.5) | the entity layer of each client |
| `value-parse.json` | What a parser of the text of a date, a timestamp and a decimal takes and refuses (`schema.md` 3, "Values as text"). `refuse` is refused by every parser; `refuse_outside_range` (an instant outside 0001..9999 in UTC) by the server when written, while a client may read it | the parsers of each client and of the server |
| `decimal-arithmetic.json` (from 0.7.1) | Multiplication and rounding of exact decimals, with the rounding names `exact`, `down`, `up`, `floor`, `ceiling`, `half-up`, `half-even` | Rust `v2::Decimal::{try_mul, round_to}`; TypeScript `Decimal.{mul, rescale}`; Java `BigDecimal` and Python `decimal.Decimal` |
| `native-frames.json` | The bytes of the native protocol: varints, frame headers and flags, refused headers, and one message of each kind (HELLO to ERROR, DESCRIBE, ROWS, CHANGE, the DL/I frames of `dli-programs.md` 3), as typed entries | each client's frame codec and its decoders of DESCRIBE, ROWS and CHANGE |

The expected values come from outside OliviaDB (Python's `decimal` and `datetime`), never from a
client's output.

**How a client uses them.** Client CI has no checkout of this repository. A client keeps a copy
of the case file in its tests (`conformance/value-text.json`) and records the SHA-256 of this
repository's file in the test; the test fails when the copy's hash is not the recorded one, and
a client's maintainers update copy and hash together when a case changes here (the file's SHA-256
at the commit that added it: see the client tests). A client that cannot read the file or its
`version` fails; it never skips.

**Adding a case.** Add it to the file (compute the expected value outside OliviaDB), bump nothing
unless the meaning of an existing case changed (then `version`), and update each client's copy.

## `native-refusals.json` (descriptors and rows a client refuses)

A DESCRIBE body and a ROWS body as hex, and the outcome: `read` (decoded, with no error) or
`refused` (the client's protocol error, never another error or a crash), by the rules of
`native-protocol.md` section 5, "What a client refuses". Each client decodes every case, every
key part and the JSON of every node.

## `native-frames.json` (byte-level vectors)

Written by `native_frame_vectors.py` in this directory (`--check` verifies the file), which builds
the bytes from `native-protocol.md` sections 2, 3, 5, 6 and 8 and `dli-programs.md` section 3 with
`struct` and a LEB128 loop of its own. Never from the output of a client or of the server.

* `varints`: `value` (decimal text) and its LEB128 `hex`.
* `frames` and `messages`: `op`, `flags`, `stream`, the `body` and the whole frame `bytes` (hex).
  A message has `entries`: the body as a list of `[type, value]` in byte order. Types: `u8`, `u16`,
  `u32`, `i32` (numbers, big-endian), `u64` (decimal text), `varint` (decimal text), `str` (text
  with a varint length), `lp` (hex, with a varint length), `raw` (hex, no length), and
  `list_varint` / `list_u16` (a count of that kind, then the items; the value is an array of
  items, each an array of entries). A reader walks the body with the entry types and finds the
  same values and no byte left over.
* `refusals`: bytes a receiver refuses and the protocol error `code` (`P01`, `P03`, `P08`), with
  the `max_frame` it applies. `incomplete`: a cut frame, which waits for more bytes and is not refused.
* A client that decodes DESCRIBE, ROWS or CHANGE also checks its decoder's result against the
  entries of those messages (the descriptor's fields, the nodes' keys and values, the change's
  position, version, operation and id).

Not covered yet: compact frames (`dli-programs.md` 3.9), the grouped frames with a commit
point, independent reads (3.8), call-site layouts (3.5), and compressed bodies.
