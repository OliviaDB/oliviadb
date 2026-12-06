<!-- SPDX-License-Identifier: Apache-2.0 -->
# DL/I programs through a server

**Status: draft for 0.1.1, open to review with the core implementation.**

Many DL/I programs and network clients work on the same DL/I databases at once: GnuCOBOL
and other batch programs that `CALL 'CBLTDLI'`, programs half moved to Java, Python or Rust,
and agents reading over the network API. A store has one opener at a time
(`storage-format.md`, "Store lock"), so they all go through one server that holds the
stores, runs the DL/I calls, isolates the programs from each other and commits their units
of work. The programs do not change: `liboliviadb_dli` sends their calls to the server when
it is told to (section 2), with the same C ABI, so `CALL 'CBLTDLI'`, the Rust, Java and
Python bindings and the C hosts work either way.

## 1. The server

* **One DL/I system per store**, held by the server for as long as it runs (the store lock).
  The server's configuration names the stores it serves and, per principal, the PSBs it may
  schedule (section 4). Several programs are scheduled at once, each in its own unit of work.
* **Program isolation** as IMS describes it for the program isolation (PI) lock manager (IMS
  15 Database Administration, SC27-6784-00, chapter 15, "Locking to provide program
  isolation", PDF p. 191): the database record is locked when a program first gets position
  in it (the root, or for HDAM and PHDAM the anchor point); a PCB whose processing option
  allows updates keeps other programs out of the record until it moves to another record or
  reaches a commit point; a segment the program inserts, replaces or deletes stays locked
  until its commit point. A request that conflicts waits; the call is answered when the lock
  is granted.
* **Deadlocks** end one program of the cycle. IMS's rules for the program chosen are given
  for its own regions (Database Administration, chapter 30 "Tuning databases", "Contention for DEDB control
  interval (CI) resources", PDF p. 676: of two BMPs, the one that went through sync point
  last); OliviaDB's choice is stated in its documentation and is not a compatibility
  promise. What the chosen program sees is IMS's: when it has issued INIT STATUS GROUPB, a
  BC status if it made no changes, or made changes and runs with dynamic backout; otherwise
  abnormal end U0777 (Application Programming APIs, SC27-6779-00, INIT call, "Enabling
  deadlock occurrence status codes: INIT STATUS GROUPB", PDF p. 57; Messages and Codes
  Volume 3, GC27-6791-00, abend 0777, PDF p. 361). Its database changes since its last
  commit point are backed out and its locks released.
* **Lock wait limit** (optional, off by default): with `lock_timeout` set, a request that
  waited that long ends the program abnormally with U3310, as IRLM's LOCKTIME does (Messages
  and Codes Volume 3, abend 3310, PDF p. 632); its unit of work is backed out. Without it a
  request waits until it is granted or a deadlock is found, as under program isolation.
* **Units of work** are committed at the program's commit points (SYNC, CHKP, normal end) in
  one atomic commit across the stores they touched (`storage-format.md`, "Units of work
  across trees"); ROLB and ROLS back out as the DL/I layer does today. A program whose
  connection ends before its normal end, or that ends abnormally, is backed out to its last
  commit point and its locks are released.
* **Readers see committed data only.** The read-only view (`native-protocol.md` 6.4, route
  `0x07 DLI`) reads at a committed version, so it sees each unit of work whole or not at
  all, never a program's uncommitted changes, and takes no program isolation locks (a
  version is immutable; readers do not wait for programs and programs do not wait for
  readers).
* **The server's death**: the stores are recovered at the next start; every unit of work
  committed before the death is there and none that was not. A program learns the death
  from its connection's end (section 3.4).

## 2. Client mode of `liboliviadb_dli`

The library runs DL/I in the host's process (today's mode) unless a server is named:

| setting | meaning |
|---|---|
| `OLIVIADB_DLI_SERVER` | `host:port` (the native protocol over TLS, `native-protocol.md`), or `unix:/path` (the native protocol on a Unix socket of the server's host, without TLS: the socket's file permissions guard it) |
| `OLIVIADB_DLI_KEY`, `OLIVIADB_DLI_KEY_FILE` | the credential (an API key; section 4); the file form keeps it out of the environment of child processes |
| `OLIVIADB_DLI_CA_FILE`, `OLIVIADB_DLI_SERVER_NAME` | TLS: a CA file instead of the platform's roots, and the name the server's certificate must carry (default: the host of `OLIVIADB_DLI_SERVER`) |
| `OLIVIADB_DLI_STORE` | the store on the server, when it serves several (default: its default store) |

or a host calls `oliviadb_connect` (section 2.1) with the same settings. Then:

* `oliviadb_open(dir, sync)` returns a system bound to the server; `dir` and `sync` are not
  used (the store is `OLIVIADB_DLI_STORE`'s, by default the server's own; the server decides
  durability). Nothing is opened locally, and the local store lock is not taken.
* The library takes the server's library (DLI_LIBRARY, section 3) when it connects, and uses
  its definitions for what the C ABI computes in the host: PCB counts and mask lengths, the
  lengths of SSAs and I/O areas passed by address only, PCB names of the AIB.
* `oliviadb_load_library(sys, dir)` and `oliviadb_define` check the sources against the
  server's library: each DBD and PSB of `dir` (or the source given to `oliviadb_define`) must
  be one the server has, with the same source hash (the definitions live in the server). A
  difference fails the call (-1) and `oliviadb_last_error()` names the member. Programs keep
  their host code unchanged, and a program built against other definitions than the
  server's does not run against it.
* `oliviadb_schedule` and the other schedule functions schedule the PSB in the server (with
  the runtime the host names: the server converts nothing; the program's storage format is
  its own) and return a program whose PCBs, masks and calls behave as in process.
* `CBLTDLI`, `CEETDLI`, `ASMTDLI`, `PLITDLI`, `AIBTDLI`, `oliviadb_call` and `oliviadb_dli_call`
  send each call to the server (section 3.2) and copy back what it returns: the status, the
  PCB mask, the I/O area and any other area the call writes. Return values are as in
  process; a call that ended the program abnormally returns -2 with `oliviadb_abend_code(p)`
  (U0777, U3310, ...), as an in-process abnormal end does.
* `oliviadb_terminate` is the normal end (commit), `oliviadb_abort` the abnormal end (back
  out), `oliviadb_sync` and `oliviadb_backout` a commit point and a backout of a program that
  goes on, `oliviadb_close` closes the connection.
* Functions that act on the local engine (randomizer, exit and resolver registration,
  dataset transfer, layout registration, mapping a database to a directory, unload) fail
  with -1 and an error that names the function and client mode: the server's configuration
  holds those. The one layout function that works in client mode is a call site's layout
  (`oliviadb_call_layout`, section 3.5): the server registers it.
* A server that cannot be reached, or refuses the credential, fails `oliviadb_open` (NULL,
  the reason in `oliviadb_last_error()`). The library never falls back to opening the store
  itself.

### 2.1 C ABI version 14 (additive)

`oliviadb_abi_version()` returns 14. Every function of version 13 keeps its behaviour when
no server is named.

| function | does |
|---|---|
| `oliviadb_connect(address, options)` | a system bound to the server at `address` (as `OLIVIADB_DLI_SERVER`); `options` a JSON object with `key`, `key_file`, `ca_file`, `server_name`, `store` (NULL: the environment's) |
| `oliviadb_is_remote(sys)` | 1 for a system bound to a server, 0 otherwise |
| `oliviadb_outcome(sys)` | after `OLIVIADB_LOST` (section 3.4): 1 when the commit point in flight committed, 0 when it did not |

`OLIVIADB_LOST` (-5, the value of `OLIVIADB_LOCAL_LOST` of version 10) is returned by a call
when the connection to the server ended.

### 2.2 C ABI version 16 (additive)

`oliviadb_abi_version()` returns 16. Every function of version 15 keeps its behaviour.

| function | does |
|---|---|
| `oliviadb_call_layout(prog, pcb, json, len, variant)` | a call site's layout (section 3.5): the layout of the I/O area of the program's next call through database PCB `pcb` (1: the PSB's first database PCB), JSON as `schema.md` 4.1 with its `source` (`kind`, `name`, `text`); `variant` the REDEFINES variant the writes record (-1: none). Returns the layout's local number, or -1 with `oliviadb_last_error()`; in client mode `OLIVIADB_LOST` when the connection ended |

## 3. The DL/I frames of the native protocol

A DL/I program runs on a connection of the native protocol (`native-protocol.md`, sections
1 to 3: HELLO, READY, AUTH, AUTH_OK; TLS on TCP, none on a Unix socket). HELLO's options
carry `dli_session`, a value the client chooses (16 random bytes in hexadecimal) that names
its programs across reconnections (section 3.4). A connection may run several programs; each
has one call in flight at a time. The frames use the stream id as other requests do: one
request, one answer.

| opcode | direction | body |
|---|---|---|
| `0x30 DLI_SCHEDULE` | client → server | `store: str`; `psb: str`; `runtime: u8` (0 EBCDIC, 1 ASCII big-endian binary, 2 ASCII little-endian); `options: varint count, (str, str)*` (`bko`, `disk_log`, as the schedule functions take them) |
| `0x31 DLI_SCHEDULED` | server → client | `program: u32`; `pcbs: varint count, (kind: u8, mask: lp)*` (the I/O PCB first; each PCB's mask as the program starts) |
| `0x32 DLI_CALL` | client → server | `program: u32`; `pcb: u16` (0 the I/O PCB, i the PSB's PCB i; `0xFFFF` INQY through the AIB, below); `function: 4 bytes` (as the program has it); `seq: u64` (a commit point's sequence number, section 3.4; 0 for other calls); `mask: lp` (the PCB's mask in host storage); `areas: varint count, lp*` (the I/O area then the SSAs, or a system service call's areas, each with its length) |
| `0x33 DLI_RESULT` | server → client | `rc: i32` (the call's return value as in process: 0, the status characters, -2 abnormal end); `abend: lp` (the abend code's text, `U0777`; empty if none); `used: varint` (bytes of the I/O area the call returned data in: AIBOAUSE); `mask: lp`; `areas: varint count, (index: varint, data: lp)*` (the areas the call wrote, by index in the request); `updates: varint count, (pcb: u16, status: 2 bytes, segment: str)*` (statuses the call set in other PCBs, as INIT and INQY DBQUERY do; `segment` empty when the name is left as it was); `error: str` (the text `oliviadb_last_error()` gives, empty if none) |
| `0x34 DLI_END` | client → server | `program: u32`; `how: u8` (0 normal end: commit; 1 abnormal end: back out; 2 commit point, the program goes on; 3 back out to the last commit point, the program goes on); `seq: u64` (section 3.4) |
| `0x35 DLI_OUTCOME` | client → server | `seq: u64`: did the commit point with this sequence number of this `dli_session` commit |
| `0x36 DLI_DONE` | server → client | `result: u8` (DLI_END: 0 done; DLI_OUTCOME: 1 committed, 0 not) |
| `0x37 DLI_LIBRARY` | client → server | `store: str`: the library of that store's DL/I system |
| `0x38 DLI_MEMBERS` | server → client | `members: varint count, (kind: u8 (0 DBD, 1 PSB), name: str, hash: u64, source: lp)*`: every member, its source hash and its source |
| `0x39 DLI_LAYOUT` | client → server | `program: u32`; `pcb: u16` (1 the PSB's first database PCB); `variant: i32` (-1 none); `layout: lp` (UTF-8 JSON, `schema.md` 4.1, with its `source`): a call site's layout, section 3.5 |
| `0x3A DLI_LAYOUT_NUMBER` | server → client | `number: u32`: the layout's local number in the registry of the PCB's database |
| `0x3B DLI_CALL_AHEAD` | client → server | the DLI_CALL fields, then `served: u16` (how many results of the program's last read-ahead the program was given; `0xFFFF` all, or none outstanding) and `ahead: u16` (the most calls to run ahead of this one, section 3.6; 0 none) |
| `0x3C DLI_RESULTS` | server → client | `result: lp` (the call's DLI_RESULT body); `ahead: varint count, lp*` (the results run ahead, each a DLI_RESULT body) |
| `0x3D DLI_SETTLE` | client → server | `program: u32`; `served: u16` (as in DLI_CALL_AHEAD); answered with DLI_DONE |
| `0x3E DLI_WATCH` | client → server | empty: this connection is the control connection of its HELLO's `dli_session`; the stream stays open, and the server sends DLI_TAKE_BACK frames on it (section 3.6) |
| `0x3F DLI_TAKE_BACK` | both | server → client, on the DLI_WATCH stream: `program: u32`, `read_ahead: u32` (the program's read-ahead to take back, numbered from 1 among its DLI_RESULTS that carried results ahead); client → server, on a new stream: the same two fields, then `given: u16` (how many of its results the program was given; `0xFFFF` for a read-ahead already settled); answered with DLI_DONE |

INQY through the AIB (`pcb` `0xFFFF`): `areas` are the AIB (its 128-byte fixed part) and, when
the program passed one, the I/O area; the server finds the PCB by the AIB's resource name and
writes the AIB's output fields (AIBRETRN, AIBREASN, AIBOALEN, AIBOAUSE, AIBRSA1, AIBRSA2) as the
in-process library does; the AIB and the I/O area come back as written areas.

Errors (a program number that is not the connection's, a PSB the principal may not schedule,
a store the server does not serve, a malformed frame) are answered with ERROR and a problem
document, as other requests; protocol errors close the connection as section 8 says.

### 3.1 Scheduling

The server schedules the PSB from its library (section 4) in the store named; the profile
rules of the DL/I server apply (a principal's access profile narrows the PSB). The answer
carries the masks the host copies into its own PCB storage.

### 3.2 Calls

The server runs the call as the in-process library does, with the program's positions,
locks and unit of work kept in the server. The function code, the I/O area and the SSAs are
passed as the program has them, in its runtime's character set and byte order; the areas
written are returned whole. A call that waits for a lock is answered when it is granted, or
with the deadlock's or the lock wait limit's outcome (section 1). Commit points (SYNC, CHKP)
and ROLB, ROLS, SETS, XRST, LOG and STAT are calls on the I/O PCB like the others; a commit
point's DLI_CALL carries the session's next sequence number in `seq` (section 3.4) and is
answered after the commit is durable.

### 3.3 End

DLI_END with `how` 0 commits the unit of work and frees the program; with 1 it backs out;
with 2 it commits and the program goes on (positions reset, as after a SYNC); with 3 it backs
out to the last commit point and the program goes on. A connection that ends ends its programs
abnormally (back out, locks released). A connection with a program scheduled is not closed
for being idle (the program may compute between its calls for as long as it needs).

### 3.4 When the connection ends

A call in flight when the connection ends returns `OLIVIADB_LOST` (-5): the unit of work
since the last commit point is backed out in the server, and positions and locks are gone.
When the call in flight was a commit point (or a normal end) the client cannot tell whether
it committed: it reconnects with the same `dli_session` and asks DLI_OUTCOME for that commit
point's sequence number (the server writes the session's sequence number in the same atomic
commit as the unit of work), and `oliviadb_outcome` gives the answer. The library does not
repeat calls on its own; the program restarts from its last checkpoint (XRST), as after an
abnormal end. The abnormal-end code a program should get when its server is lost is not one
IMS defines for this case; it is reported as `OLIVIADB_LOST` and the error text.

### 3.5 Call-site layouts

A host that compiled the program knows the layout of the I/O area at each call site (the
copybook of `CALL 'CBLTDLI' USING ... IO-AREA`, the `INTO` or `FROM` area of `EXEC DLI`). It
gives it before the call with `oliviadb_call_layout`, the copybook's text in the layout's
`source`; the registry keeps it as `schema.md` 4.2 says, and the call's writes of the layout's
node type (ISRT, REPL) record it in their version headers with the variant given (4.3). The
binding holds for the next call of the program only, as `oliviadb_set_write_layout`'s does.

In client mode the library sends DLI_LAYOUT; the server registers the layout in the PCB's
database under the program's connection and sets it for the program's next call, and answers
DLI_LAYOUT_NUMBER. The library keeps the numbers it got, by PCB, variant and JSON: a layout it
already sent is not sent again before a call that does not write, and is sent again (the
server finds the same entry) before an ISRT or REPL, so that one round trip is added only to
writes. Refusals, answered with ERROR and a problem document (422): no such database PCB, a
layout that does not parse or does not fit the segment (`schema.md` 4.1), a segment the
database does not have, a registry that refuses registration (a standby, 4.2), more than 256
different layouts registered by one scheduled program. A refusal leaves the program
scheduled; the next call records what it would have recorded without the call site's layout.
The layout and its text must fit in one frame (`max_frame`, `native-protocol.md`).

### 3.6 Read-ahead for GN and GNP

A program that reads a database in sequence makes one call after another that differ only in
what they return. Through a server each costs a round trip. The server may therefore run such
a call again ahead of the program and send the results it will get, and the library gives them
to the program's next identical calls without asking.

Negotiation. HELLO's option `dli_read_ahead` (a number, the most calls the client wants run
ahead; `0` or absent: none) asks for it; a server that runs calls ahead answers READY with
`dli_read_ahead` set to the most it runs (64 here). Without it in READY the client uses
DLI_CALL only. The library asks for 64 unless `OLIVIADB_DLI_READ_AHEAD` or the connect option
`read_ahead` says otherwise (0: off).

The server. For DLI_CALL_AHEAD it first settles the program's last read-ahead (below), then
runs the call as DLI_CALL does. When the call is GN or GNP on a database PCB, carries no
commit point's sequence number, ended with status blank, GA or GK and `ahead` is above 0, it
runs the same call again, each time with the PCB mask the one before left, up to `ahead` times
(at most 64) and while the answer stays within half of `max_frame`. It stops after a result
with GB or GE (that result is sent), and before any other outcome: another status, an abnormal
end, a call that sets statuses in other PCBs, a call that writes the I/O area beyond the bytes
it returns, or a lock it cannot get at once. Such a call is not sent and leaves nothing behind.
A result's written area is the I/O area's first `used` bytes only.

Isolation. Under program isolation "when an application program retrieves a segment ... IMS
locks the database record for that application", and "if no updates are performed, the lock is
released when the application moves to another database record" (Application Programming,
IMS 15.1, "Preventing a program from updating data: processing options",
https://www.ibm.com/docs/en/SSEPH2_15.1.0/com.ibm.ims15.doc.apg/ims_processingoptions.htm;
Database Administration, IMS 15, chapter 15, "Locking to provide program isolation"). A program
holds a lock only on the record it has reached; a read-ahead must neither let a result be
changed before the program is given it nor make another program wait for a record the program
has not reached. So:

* A call run ahead takes the locks the program's own call would take and keeps the ones the
  PCB already held. It never waits: where it would wait (another program holds the record for
  update or has an uncommitted insert where the call looks, or waits to have a read-ahead taken
  back for that record or that place) or would be part of a deadlock, it stops, without having
  changed the lock table.
* Those locks are the read-ahead's, not the program's. When another program's request needs a
  record only a read-ahead holds (one the program did not hold before it, through no other PCB,
  not for update), or inserts a segment where a read-ahead's calls looked, the request does not
  wait for the program and is no part of a deadlock: the server sends DLI_TAKE_BACK on the
  session's control connection and runs the request again once answered. The client stops
  giving that read-ahead's results and answers at once, whatever the program is doing, with how
  many it gave; the server then puts the PCB's positional locks to the ones the program's own
  calls hold after that many (the others go). A request that still meets the record the program
  is on waits for the program, as without read-ahead.
* So every result was given while the read-ahead still held its record: no other program could
  change it, or have it uncommitted, before then, and each result is what the program's own call
  would return when it makes it.

The server runs calls ahead only for a program whose session has a control connection of the
same caller: the client opens a second connection with the same `dli_session`, sends DLI_WATCH
and keeps a thread reading it. When the control connection ends, nothing more is run ahead for
the session, and a read-ahead in flight is settled by the program's next request (a request
that needs one of its records waits until then); the library then gives no more results of it.
PCBs without locks are not read ahead: PROCOPT=GO ("IMS does not lock the segment", same page),
Fast Path, GSAM, POS=M, and programs whose profile is in observe mode.

The library. It keeps the results of a read-ahead with the call they belong to: PCB, function,
SSAs, the PCB mask the last result left and the I/O area's length. A call that matches is
answered from the next result (mask, I/O area bytes, `used`, statuses, error text) with no
frame sent. Any other call of the program (another PCB or function, other SSAs, a changed mask,
any update, a commit point, a backout, a call-site layout, INQY) ends the read-ahead: the
server learns how many results were given in that call's DLI_CALL_AHEAD `served`, or, for
DLI_END, DLI_LAYOUT and an INQY through the AIB, in a DLI_SETTLE sent first. A read-ahead whose
results were all given needs no settling. A read-ahead taken back gives no more results; the
program's next call goes to the server and settles it with the number the client answered. The library asks for few calls first (4) and doubles
the number each time the program takes every result, halving it when it leaves some.

Settling. The server keeps, for the program's last read-ahead, where the program was before
each result: the PCB's position and its positional locks as the program's own calls would have
left them. When told that `n` results were given, it puts the program back to where it was
after the `n`th (its later locks go) and counts those `n` calls in its call statistics; the
others are not counted. A read-ahead taken back is settled with the number the client gave in
its DLI_TAKE_BACK, whatever a later `served` says. Any request of the program other than DLI_CALL_AHEAD and DLI_SETTLE
settles it as all given.

## 4. Server configuration

The `dli` section of the server (`docs/network-api.md`, "DL/I databases") gains:

```json
"dli": {"store": "dli/system", "library": "dli/library", "runtime": "ebcdic",
        "programs": {"unix": "/run/oliviadb/dli.sock", "lock_timeout_s": null,
                     "grants": {"batch-cobol": ["PARTPSB", "PAYPSB"], "parts-api": ["PARTPSB"]}},
        "views": {"parts-agent": "dli/PARTVIEW.psb"}}
```

`programs` turns the DL/I frames on (on the native listener and, with `unix`, on that socket);
`grants` names, per principal, the PSBs it may schedule (a principal not named schedules
none). The read-only view (`views`) is served beside the programs, at committed versions.

`randomizers` (optional) names the installation's randomizing modules for HDAM and PHDAM
databases, as the standalone server's `--randomizer NAME=LIB` does:

```json
"randomizers": {"*": "OLVHASH1", "CUSTRAND": "/opt/site/lib/libcustrand.so"}
```

Each key is a module name as a DBD's `RMNAME=` gives it, or `*` for every module not named;
each value is the path of a shared library that exports the C ABI's randomizer routine
(`oliviadb_randomizer`, the signature of `oliviadb_register_randomizer2`'s callback with a
NULL context), relative to the configuration file, or `OLVHASH1`, OliviaDB's own module. A
database whose module is registered neither by its name nor under `*` is refused, naming the
module, when the server first opens its store: at start for a database `views` serve (the
server does not start), else when a program schedules or calls on it. A library that cannot be loaded or does not
export the routine stops the server at start too, naming the entry. `"*": "OLVHASH1"` is the
installation's explicit choice of OliviaDB's order of roots over its own module's: roots are
then visited in another order than IMS visits them, the data are the same.

## 5. Tests the implementation carries

* The existing scenarios, unchanged, in client mode: the C ABI tests, the GnuCOBOL programs
  of the quickstart and the smoke kit, the Rust, Java and Python bindings' scenarios, and the
  reference replay (its ratchet in client mode too).
* Concurrency, each outcome derived from the rules above: two programs updating different
  database records proceed; the same record waits until the holder's commit point; a
  deadlock gives BC (INIT STATUS GROUPB) or U0777 and backs out only the chosen program;
  the lock wait limit gives U3310; a client killed in the middle of a unit of work is backed
  out and its locks released; a server killed and restarted keeps exactly the committed
  units of work, and DLI_OUTCOME answers for the commit point in flight.
* The read-only view during writes: a reader sees a unit of work whole or not at all.
* Call-site layouts (section 3.5), in process and in client mode with the same outcome: the
  number, the version headers of the writes, the source text by its digest, the refusals.
* Read-ahead (section 3.6): results in hierarchic sequence (GB, GE last); settling part of
  a read-ahead puts the position and locks back; another program's update or uncommitted
  insert stops it, and the program then reads the committed data; another program's update of a
  record read ahead beyond the program's position, or insert where its calls looked, does not
  wait for the program (the read-ahead is taken back), while the record the program is on still
  makes it wait; a new read-ahead does not take a record another program waits for; no
  read-ahead without a control connection; the program's own updates through any PCB are seen by
  its next GN; PROCOPT=GO is not read ahead; calls not given are not counted.

## 6. Open

* Shared memory between the library and a server on the same host (the call slot of `oliviadb
  serve --local`, `docs/operations.md`) as a faster path than the Unix socket, if measurements
  show the socket's cost matters.
* The abnormal-end code for a lost server (section 3.4).
