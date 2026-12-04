# Changelog

Notable changes to the specifications, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Format versions are in the
documents themselves; `COMPATIBILITY.md` maps them to releases.

## [Unreleased]

## [0.1.1] - 2026-12-04

### Added
- DL/I programs through a server (`dli-programs.md`, draft): program isolation and deadlock
  outcomes as IMS documents them (BC, U0777; U3310 for an optional lock wait limit), units of
  work committed at commit points, the client mode of `liboliviadb_dli` (C ABI 14, additive),
  and the native protocol's DL/I frames (`0x30`-`0x38`, with the library members and the
  outcome of a commit point whose answer was lost).

### Changed
- `COMPATIBILITY.md`: a row per release; 0.1.0 had C ABI 13, 0.1.1 has 14.

## [0.1.0] - 2026-12-03

### Added
- DL/I databases over the network API, read only: `GET /v1/dli/{path}` (`DBD/SEG/key/...`, a
  segment, its subtree in hierarchic sequence with `tree=true`, or a listing) and native route
  `0x07 DLI` (`native-protocol.md` 6.4): answers in the form of aggregate answers, fields typed
  by the DBD's TYPE= and re-encoded into schema-language layouts on the wire, under the
  caller's PSB sensitivity, ROWS predicates and masks.
- Store lock (`storage-format.md`, "Store lock"): one opener per tree across processes, an
  advisory lock on `LOCK` holding the holder's process id; a second opener fails at once naming
  it; the operating system releases the lock when the holder ends.
- Native protocol: what a TLS client does (section 1): offers ALPN `oliviadb/1` and refuses
  another or none, verifies the chain (platform roots or a CA file) and the server name.
- Storage format: units of work across trees (`storage-format.md`, "Units of work across trees"):
  the marker and decision records, the undo list, the commit steps and recovery at open.
- Network API: `POST /v1/admin/memory/index/purge` (`memory_index_purge`) and `purge` on
  `POST /v1/admin/subjects/erase`: the recall index's purge after an erasure (`memory-index.md`).
- Agent memory's recall index on disk, format 1 (draft, `memory-index.md`): index entries in
  the record's tree and commit, term tokens under the tenant key, vectors sealed like the
  record's text, a memory budget, erasure and an explicit, resumable upgrade.
- Path keys format 2 (typed keys) is final (version 1): key length bounds, mandatory parts,
  the collations of version 1, fixed decimal scale; the draft's open list settled.
- Native protocol and row format, version 1 (draft, `native-protocol.md`): multiplexed
  frames over TCP, TLS or a Unix socket; reads answered with stored key and value bytes and
  per-connection type descriptors; requests mapped one to one to the HTTP routes.
- Native protocol: `string(n)` fields travel without their trailing pad blanks (section 6.3);
  decoders restore the layout bytes exactly, hidden and masked strings as zeros; P13 for a
  value that does not restore.
- Network API: `each` on a tree read (`GET /v1/aggregates/{path}?tree=true&each=N`): at most
  N children in each listing of the subtree, the first in key order, so a whole aggregate
  with the newest children of each kind is one request.
- Network API: relative updates, `"add"` in an update (`POST /v1/txn`, `PATCH /v1/aggregates/...`).
