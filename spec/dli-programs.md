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
  members the server lists for this principal (section 3): a listed member must have the same
  source hash (the definitions live in the server); a difference fails the call (-1) and
  `oliviadb_last_error()` names the member. A member of `dir` that the server does not list is
  not an error of `oliviadb_load_library`: a directory shared by several users holds more PSBs
  than one of them is granted. `oliviadb_define` of a member that is not listed fails
  with "PSB X (or DBD X) is not on the server or not granted to this user".
  Scheduling a PSB the server did not list fails with "PSB X is not on the server or not
  granted to this user". Programs keep their host code unchanged, and a program built against
  other definitions than the server's does not run against it.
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
  goes on, `oliviadb_close` closes the connections no program holds.
* Functions that act on the local engine (randomizer, exit and resolver registration,
  dataset transfer, layout registration, mapping a database to a directory, unload) fail
  with -1 and an error that names the function and client mode: the server's configuration
  holds those, except the data sets. A server has no DD setting: each GSAM data set is in the
  DL/I server's store and is named by the DBD (`DD1=` input, `DD2=` output); the client loads it
  with `ISRT` and reads it with `GN` on a GSAM PCB. The one layout function that works in client mode is a call site's layout
  (`oliviadb_call_layout`, section 3.5): the server registers it.
* A server that cannot be reached, or refuses the credential, fails `oliviadb_open` (NULL,
  the reason in `oliviadb_last_error()`). The library never falls back to opening the store
  itself.

**Programs and connections.** A call that needs a lock is answered when it is granted, so a
host's programs must not wait for one another's answers: each scheduled program has a
connection of its own, with a `dli_session` of its own, and with read-ahead the control
connection of that session (section 3.6). A connection whose program ended may be kept and
given to the next program; a kept connection that has ended since is replaced when the next
program is scheduled. When a connection ends, its program's calls return `OLIVIADB_LOST` and
the other programs go on. `oliviadb_close` waits for no call: a program still scheduled keeps
its connection until it ends.

**At the server's connection limit** a program is scheduled all the same as long as the handle
has a connection: the library first closes a control connection (that program runs without
read-ahead) and opens later connections without one; then, for a thread that already has a
program on the handle, it puts the new one on that program's connection (waiting could be a wait
for itself); any other thread's schedule waits until a connection is free, at most
`schedule_timeout_ms` (`OLIVIADB_DLI_SCHEDULE_TIMEOUT_MS`; none by default), past which it
fails. A program that waits to be scheduled holds no locks.

**Which commit point is asked about.** `oliviadb_program_outcome(sys, program)` answers for the
last commit point of that program (`oliviadb_program_id`), also after the program has ended and
after other programs were scheduled; a commit point that was never sent, or that the server
refused, did not commit. `oliviadb_outcome(sys)` answers for the calling thread's commit point
whose answer was lost; a thread with more than one such, or a thread with none while more than
one program has one, gets -1 and the name of the other function. With none in question it
answers for the latest commit point of the calling thread's program; a thread with none is
answered when only one program can be meant.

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

Version 16 added the following entry point without changing the functions of version 15.

| function | does |
|---|---|
| `oliviadb_call_layout(prog, pcb, json, len, variant)` | a call site's layout (section 3.5): the layout of the I/O area of the program's next call through database PCB `pcb` (1: the PSB's first database PCB), JSON as `schema.md` 4.1 with its `source` (`kind`, `name`, `text`); `variant` the REDEFINES variant the writes record (-1: none). Returns the layout's local number, or -1 with `oliviadb_last_error()`; in client mode `OLIVIADB_LOST` when the connection ended |

### 2.3 C ABI version 17 (additive)

`oliviadb_abi_version()` returns 17. Earlier entry points keep their behaviour.
`oliviadb_call_group` runs an ordered database-call group in client mode (section 3.7).
It returns the number of member results, each with its own status, I/O area and optional
PCB mask, or a negative group-level error. Ordinary DL/I entry points do not group calls.

### 2.4 C ABI version 19 (additive)

`oliviadb_abi_version()` returns 19. Earlier entry points keep their behaviour.
`oliviadb_call_reads` runs independent retrievals through distinct database PCBs in one
request in client mode (section 3.8). It returns the number of member results, each with its own
status, I/O area and PCB mask, or a negative request-level error.

### 2.5 C ABI version 22 (additive)

`oliviadb_abi_version()` returns 22. Earlier entry points keep their behaviour, and so does the
`CALL` interface. The two functions serve a COBOL program whose `PROCEDURE DIVISION` has no PCB
list of its own; neither sends a frame, in process and in client mode alike.

| function | does |
|---|---|
| `oliviadb_program_pcb(number, address)` | stores in `*address` the address of PCB n of the current program's PCB list, `number` a binary fullword n (from 1) in the program's byte order; NULL and -1 when n is outside the list or there is no current program |
| `oliviadb_set_pcb_list(prog, io_pcb)` | the host that passes the PCB list says whether number 1 is the I/O PCB (`io_pcb` non-zero, the default) or the first database PCB (a DL/I batch program of a PSB without `CMPAT=YES`) |

### 2.6 C ABI version 23 (additive)

`oliviadb_abi_version()` returns 23. Earlier entry points keep their behaviour. A host asks who
blocks a call that returned -3; neither function sends a frame.

| function | does |
|---|---|
| `oliviadb_program_id(prog)` | the program's number, greater than 0 and not reused within the process; 0 for NULL (0 is never a program's number) |
| `oliviadb_waiting_for(prog, ids, cap)` | the programs that block the call: those that hold a lock it needs in a conflicting mode and those queued before it, as of now, under the lock table's lock. Writes at most `cap` numbers to `ids`; returns how many there are (more than `cap`: ask again); 0 when nothing blocks it or the last call did not wait; -1 on error |

A program that makes another call instead of repeating the one that returned -3 gives up its
place in the lock queue. In client mode no call returns -3 (a call that waits for a lock is
answered when it is granted, section 3.2), so `oliviadb_waiting_for` returns -1 and says so.

### 2.7 C ABI version 24 (additive)

`oliviadb_abi_version()` returns 24. Earlier entry points keep their behaviour, except that
`oliviadb_outcome` may answer -1 where it cannot say which program is meant (above).

| function | does |
|---|---|
| `oliviadb_program_outcome(sys, program)` | in client mode, whether the last commit point of the program with `oliviadb_program_id` `program` committed: 1 yes, 0 no; -1 not in client mode or no such program; `OLIVIADB_LOST` while the server cannot be reached |

## 3. The DL/I frames of the native protocol

A DL/I program runs on a connection of the native protocol (`native-protocol.md`, sections
1 to 3: HELLO, READY, AUTH, AUTH_OK; TLS on TCP, none on a Unix socket). HELLO's options
carry `dli_session`, a value the client chooses (16 random bytes in hexadecimal) that names
its programs across reconnections (section 3.4). The name belongs to the caller's tenant and
principal: the same name used by another caller is another session. A connection may run several programs; each
has one call in flight at a time. The frames use the stream id as other requests do: one
request, one answer.

| opcode | direction | body |
|---|---|---|
| `0x30 DLI_SCHEDULE` | client → server | `store: str`; `psb: str`; `runtime: u8` (0 EBCDIC, 1 ASCII big-endian binary, 2 ASCII little-endian); `options: varint count, (str, str)*` (`bko`, `disk_log`, as the schedule functions take them; `online`, section 3.1) |
| `0x31 DLI_SCHEDULED` | server → client | `program: u32`; `pcbs: varint count, (kind: u8, mask: lp)*` (the I/O PCB first; each PCB's mask as the program starts) |
| `0x32 DLI_CALL` | client → server | `program: u32`; `pcb: u16` (0 the I/O PCB, i the PSB's PCB i; `0xFFFF` INQY through the AIB, below); `function: 4 bytes` (as the program has it); `seq: u64` (a commit point's sequence number, section 3.4; 0 for other calls); `mask: lp` (the PCB's mask in host storage); `areas: varint count, lp*` (the I/O area then the SSAs, or a system service call's areas, each with its length) |
| `0x33 DLI_RESULT` | server → client | `rc: i32` (the call's return value as in process: 0, the status characters, -2 abnormal end); `abend: lp` (the abend code's text, `U0777`; empty if none); `used: varint` (bytes of the I/O area the call returned data in: AIBOAUSE); `mask: lp`; `areas: varint count, (index: varint, data: lp)*` (the areas the call wrote, by index in the request); `updates: varint count, (pcb: u16, status: 2 bytes, segment: str)*` (statuses the call set in other PCBs, as INIT and INQY DBQUERY do; `segment` empty when the name is left as it was); `error: str` (the text `oliviadb_last_error()` gives, empty if none) |
| `0x34 DLI_END` | client → server | `program: u32`; `how: u8` (0 normal end: commit; 1 abnormal end: back out; 2 commit point, the program goes on; 3 back out to the last commit point, the program goes on); `seq: u64` (section 3.4) |
| `0x35 DLI_OUTCOME` | client → server | `seq: u64`: did the commit point with this sequence number of this `dli_session` commit |
| `0x36 DLI_DONE` | server → client | `result: u8` (DLI_END: 0 done; DLI_OUTCOME: 1 committed, 0 not) |
| `0x37 DLI_LIBRARY` | client → server | `store: str`: the library of that store's DL/I system |
| `0x38 DLI_MEMBERS` | server → client | `members: varint count, (kind: u8 (0 DBD, 1 PSB), name: str, hash: u64, source: lp)*`: the PSBs of the principal's grant and the DBDs they reach (PCB DBDNAME and PROCSEQ, logical and index relationships), each with its source hash and source; no other member (none without a grant) |
| `0x39 DLI_LAYOUT` | client → server | `program: u32`; `pcb: u16` (1 the PSB's first database PCB); `variant: i32` (-1 none); `layout: lp` (UTF-8 JSON, `schema.md` 4.1, with its `source`): a call site's layout, section 3.5 |
| `0x3A DLI_LAYOUT_NUMBER` | server → client | `number: u32`: the layout's local number in the registry of the PCB's database |
| `0x3B DLI_CALL_AHEAD` | client → server | the DLI_CALL fields, then `served: u16` (how many results of the program's last read-ahead the program was given; `0xFFFF` all, or none outstanding) and `ahead: u16` (the most calls to run ahead of this one, section 3.6; 0 none), then, when `dli_pattern` was negotiated, optionally a call pattern (section 3.6, Patterns) |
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

Option `online=Y`: the program is an online one as far as the Q command code goes, so its Q
command codes reserve segments and DEQ releases them (IMS ignores Q in a batch program without
data sharing). The library sends it for programs scheduled after `oliviadb_set_online(sys, 1)`.
A server that takes the option says so: HELLO's option `dli_online=1` is echoed in READY, and
against a server that does not echo it `oliviadb_set_online` fails, since the server would
ignore the option and reserve nothing. A reservation is released as the program's other locks
are, and with them when the server ends a program whose client went away.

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

A layout only says what ISRT and REPL record. When the PCB the request names cannot change data
(neither its PROCOPT nor that of a sensitive segment holds A, I, R, D or L), or the key has no
write scope, the server reads and stores nothing and answers DLI_LAYOUT_NUMBER 0, so a reading
program goes on. A database's registry takes at most 4096 layouts from call sites: a new one past
that is refused (422), one that is there keeps its number. A layout keeps at most 16 sources from
call sites; a further one is not stored.

### 3.6 Read-ahead for GN and GNP

A program that reads a database in sequence makes one call after another that differ only in
what they return. Through a server each costs a round trip. The server may therefore run such
a call again ahead of the program and send the results it will get, and the library gives them
to the program's next identical calls without asking.

A call that reserves (an SSA with a Q command code, in an online program) is never run ahead: it
takes its reservation and counts against MAXQ when the program makes it. A new reservation has
other programs' read-aheads of that record taken back (below).

Negotiation. HELLO's option `dli_read_ahead` (a number, the most calls the client wants run
ahead; `0` or absent: none) asks for it; a server that runs calls ahead answers READY with
`dli_read_ahead` set to the most it runs (1024 here). Without it in READY the client uses
DLI_CALL only. The library asks for 1024 unless `OLIVIADB_DLI_READ_AHEAD` or the connect option
`read_ahead` says otherwise (0: off).

The server. For DLI_CALL_AHEAD it first settles the program's last read-ahead (below), then
runs the call as DLI_CALL does. When the call is GN or GNP on a database PCB, carries no
commit point's sequence number, ended with status blank, GA or GK and `ahead` is above 0, it
runs the same call again, each time with the PCB mask the one before left, up to `ahead` times
(at most 1024) and while the answer stays within half of `max_frame`. When the call is a GU on a database PCB that ended with status blank, GA or GK
and `ahead` is above 0, the calls run ahead are not the GU again but unqualified GNPs (no SSAs),
each under the parent the GU established: a program that reads a segment and then its dependents
(a dossier: a database record) is given the GU and those GNPs in one reply. The rules below, for
stopping and for isolation, apply to those GNPs as to a GN's. These GNPs stop also when the
results already carry the server's record limit (`programs.record_prefetch_bytes`, section 4:
256 KiB unless set; 0 runs none), and none are run when the PCB is sensitive to one segment type
only (there is nothing below the segment). The library asks for them only after it has seen the
program make a GU and then, at once, an unqualified GNP on the same PCB (kept per PCB), and
`record_prefetch=0` (`OLIVIADB_DLI_RECORD_PREFETCH=0`) never asks; a read-ahead after a GU that
gave no result switches that off for the PCB until the pattern is seen again. How many it asks for
follows section 3.6's window, below, with its own window for each PCB: 32 first. A GNP of the
program that does not match the next result (it has SSAs, or another PCB or function) ends the
read-ahead as for a GN. The server puts the program back to where it was after the last result
the client reports as given (`served`), exactly as for GN. It stops after a result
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

Patterns. Calls that do not repeat unchanged (a GU of a customer, GNPs of the ACCT type, then
GNPs of the TXN type) are run ahead when the client sends their shape. HELLO's option
`dli_pattern=1` asks for it (with `dli_read_ahead`); a server that runs patterns answers READY
with `dli_pattern=1` (`programs.pattern_bytes`, section 4, is not 0). A DLI_CALL_AHEAD may then
end, after `ahead`, with `new: u8` (1 when the pattern differs from the last one the client
sent for this PCB) and the pattern as a length-prefixed string: `cycle: u8`, `steps: varint`
(1 to 64), and for each step `repeat: u8` (for 1, then `times: varint`, the most calls of the run, 0 for no bound), the function (4 bytes), the I/O area length (varint),
the number of SSAs (varint, at most 15) and each SSA (length-prefixed); at most 16 KiB of SSAs.
Step 0 is the call of the request itself. After a call that ended with blank, GA or GK the server
runs the steps that follow, up to `ahead` calls and `programs.pattern_bytes` bytes, each call
with its own I/O area length and SSAs, under every rule of this section (isolation, stopping,
settling by `served`). Which step is next is the same function on both sides: after step `j`
with a result that returned a segment (blank, GA, GK) it is `j` again when the step `repeats` and fewer than `times` of its calls (0: any number) have been made in the run,
else `j + 1`; after GE it is `j + 1`; after GB or any other status there is none; after the last
step it is step 0 when the pattern cycles, else there is none. Only GU, GN and GNP steps are
run: a pattern with any other function is run not at all. The client gives a result to the program
only when its call is the step the result belongs to, with the same SSAs and I/O area length and
the mask the last result left; else the read-ahead ends as for a GN. The client learns a pattern
from the retrieval calls of one PCB: a run of identical calls is one step that repeats, with `times` the most calls seen in a run of it (a pattern is not run further than the program was seen to walk); a call
that begins a new run with the shape of the first run's call (function, I/O area length, each
SSA's length and first eight bytes) ends the repetition, which is the pattern (cycling when
that call is the first byte for byte); a call that is not a GU, GN or GNP, or is on another PCB,
discards the repetition in progress. A pattern read-ahead the program was not given in full
shrinks the window; one it was given none of three times is forgotten. `pattern=0`
(`OLIVIADB_DLI_PATTERN=0`) never sends one.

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
program's next call goes to the server and settles it with the number the client answered. The window, the number of calls the library asks the server to run ahead (`ahead`), is kept
for each PCB, one for a walk (GN, GNP, GHN, GHNP) and one for the record after a GU. A window of
a walk starts at 4. It doubles, up to the 1024 the server runs, when the program was given every
result of a read-ahead that the server ended by its own limit (not at the data's end, GB or GE);
after the program stopped early that needs a streak of such read-aheads that doubles each time
(up to 8 in a row) and halves each time a larger window was then used in full. When the program
leaves results unused (any other call, or the end of the program, while some are not given), the
window becomes the calls the walk made after its first call (at least 1), so a program that reads
short walks over-fetches about one result a walk and one that sweeps reaches the full window in
about ten requests. A read-ahead the program was given in full that ended with the data leaves the
window as it is.

Settling. The server keeps, for the program's last read-ahead, where the program was before
each result: the PCB's position and its positional locks as the program's own calls would have
left them. When told that `n` results were given, it puts the program back to where it was
after the `n`th (its later locks go) and counts those `n` calls in its call statistics; the
others are not counted. A read-ahead taken back is settled with the number the client gave in
its DLI_TAKE_BACK, whatever a later `served` says. Any request of the program other than
DLI_CALL_AHEAD, DLI_SETTLE and DLI_CALL_GROUP settles it as all given.

Hold walks. A GHN or GHNP on a database PCB is run ahead as a GN or GNP is, the same call again
with `ahead` results at most, but each call takes its record's hold lock (the lock a get hold call
takes: IMS 15 Application Programming APIs, "GHN call"; the record stays locked for update until
the program moves to another record without changing it). Those hold locks are the read-ahead's
too: another program's request for such a record, one the program has not been given, is
answered by taking the read-ahead back exactly as for a share lock (above), so no other program
waits for a record the program has not reached. The IBM pages leave open whether locks may be taken
before the call that returns the record is made; the rule above is what makes the answer the same
as without it: the program never holds, nor makes anybody wait for, more than its own calls
would. A read-ahead the program has been given part of keeps its locks beyond the results given
until the program's next request settles it, or the sync point, program end or refusal ends it
(all of them go with the program's other locks).

A read-ahead across a REPL. A program that updates what it reads makes a REPL after each
GHN. A DLI_CALL_AHEAD whose function is REPL, on the PCB of a hold walk that has a read-ahead
(it is not taken back), whose database is a physical one, and whose `ahead` is `0xFFFF`, asks the
server to carry the read-ahead on: it puts the program where the first `served` results leave it,
runs the REPL there (the REPL's status is its own: the REPL is not deferred, and an exclusive lock
for the replaced segment is taken as without read-ahead), and then puts the program back where
the whole read-ahead leaves it, with the locks of the results beyond `served` still held. A
REPL changes the data of the one segment, not the sequence after it (Application Programming
APIs, IMS 15.4, "REPL call", https://www.ibm.com/docs/en/SSEPH2_15.4.0/pdf/IMS_15.4_Application_Programming_APIs.pdf:
a REPL must be preceded by a get hold call (GHU, GHN or GHNP), and uses only unqualified SSAs;
the status codes of a REPL of a changed key are the REPL's own. The manual text on a changed
sequence field was read from search excerpts of that PDF, not the page itself, and the pages
say nothing of what a REPL does to a secondary index entry or a logical path, which is why only
physical databases are carried across), so the results beyond are what the program's own calls would return. The answer
is DLI_RESULTS with the REPL's result, no results ahead, and one more byte after them: 1 when the
read-ahead was kept, 0 when it was settled at `served` instead (the PCB is not a hold walk, the
read-ahead was taken back, or the database is a logical view or secondary index). The client
may then go on giving its results only when that byte is 1 and the REPL's status was blank; a
take-back that arrives while the REPL runs is answered at once by the client and settles the
read-ahead at the count it gives when the REPL has ended. A DLET or an ISRT is never carried
across (a deleted segment's dependents and an inserted segment are part of the sequence ahead);
neither is a REPL with `ahead` below `0xFFFF`: they settle the read-ahead first, as every call.

A REPL cannot ride the next GHN in one request without deferring it: the program is answered the
REPL's own status before it makes the GHN, so a request that carries both must not run the GHN
unless the REPL answered blank, which is the group of 3.7 and which the library sends only for
`defer_repl`. With a read-ahead the GHN needs no request at all, and the group would save a
round trip only on the one GHN per read-ahead that is not already read.

### 3.7 Ordered database-call groups

A synchronous DL/I call still completes with its own status before the application makes
another call. An application can opt in to an ordered group when it already knows the next
call's inputs and will make that call **only after blank status**, with no intervening
processing that affects either call. The group is an OliviaDB transport operation, not a new
IMS call. HELLO asks with `dli_call_group=1` (or `2`, below); READY echoes it if supported. Without that
option in READY the client must use individual calls or report lack of support before
sending anything.

`0x41 DLI_CALL_GROUP` (client to server) carries `program: u32`, `pcb: u16`,
`served: u16` (as in section 3.6), `mask: lp`, and a varint count followed by that many
members. Each member is `function: 4 bytes` in the program's encoding, then a varint area
count (1–64) and the areas, each `lp` (I/O area first, then SSAs). The group uses one database
PCB throughout (not the I/O PCB or GSAM), and contains either 1–4096 ISRTs, or two calls:
REPL or DLET followed by GHU, GHN or GHNP. Inputs are independent; the client supplies them
all, not references to an earlier member's output. No sync point is part of the group.
The request fits in `max_frame`. Before running any member the server validates the
envelope and also requires
`16 + sum(32 + PCB mask size + member I/O area size) <= floor(max_frame/2)`.
Clients may use smaller groups.

The server claims the program for the group, settles ordinary read-ahead using `served`,
and runs each member with the ordinary call engine, using the mask left by the preceding
call. It does not hold a system-wide lock across calls. It stops at the first nonblank
status, abnormal end or server refusal; later calls do not run. `0x42 DLI_GROUP_RESULT`
(server to client) carries a varint count followed by that many length-prefixed
DLI_RESULT bodies in order, including the stopping result. A member refused by the
server has return code −1 and error text. A normally answered group never defers a
status to another call. Earlier writes are not rolled back merely because a later
call returned a nonblank status. They remain subject to the program's ordinary commit,
backout and abnormal-end rules. A connection loss does not license a retry of the
group; the program on that connection ends abnormally as in section 3.4.

For an update loop, get the first held segment normally. After computing its replacement,
send REPL and the next GHN in one group. The result includes both outcomes; the next GHN
does not run if REPL fails. Use a single mutation where the program must make a commit
point, inspect additional feedback, compute the next SSA from the mutation's result, or
do other intervening work. DLET follows the same transport rule; the next retrieval
starts at the position left by the actual delete. For load, group the prepared ISRTs
between the application's existing commit points, preserving order (including parent
before dependent) and stopping at the first nonblank status. ISRTs are ordinary calls,
with no bypass of load-mode rules, exits, validation or locking.

Isolation and hold. IMS's [GU/GHU call](https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_gughucall.htm)
and [GN/GHN call](https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_gnghncall.htm)
describe keeping the hold across other processing and the limits on intervening calls on
the same PCB. [REPL](https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_replcall.htm)
requires a preceding get hold and describes release of an unchanged segment's lock on
moving to another database record. [DLET](https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_dletcall.htm)
requires a get hold and removes the held segment and its physical dependents.
[Locking to provide program isolation](https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.dag/ims_lockprogisolation.htm)
and [processing options](https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apg/ims_processingoptions.htm)
distinguish positioning locks from update locks held to commit. A group does not replace
get-hold locks with read locks, lock any future record early, or preserve prefetched bytes
across a mutation. It acquires and releases exactly the locks of its executed calls.

#### A group that ends with a commit point

An update program's usual pair is a replacement and the sync point that follows it. A client
that wants both in one trip asks with `dli_call_group=2` (READY echoes `2` if supported; `1`
alone is the group of this section without the frames below). The frames are
`0x43 DLI_CALL_GROUP_SYNC` (client to server) and `0x44 DLI_GROUP_SYNC_RESULT` (server to client).

DLI_CALL_GROUP_SYNC has the body of DLI_CALL_GROUP followed by `seq: u64`, the commit point's
sequence number (section 3.4, never 0). The group is either 1 to 4096 ISRTs, or one REPL, or one
DLET, on one database PCB. The server runs the members as for DLI_CALL_GROUP and stops at the
first nonblank status, abnormal end or refusal. When every member ran and returned blank, it
then makes the program's commit point exactly as DLI_END with `how` 2 and the same `seq` does
(the log is durable before the answer is sent, the program's locks are released, its positions
are as that commit point leaves them), and answers `committed: 1`. Otherwise it makes no commit
point and answers `committed: 0`, the program's unit of work as it stands, and the program
decides (its next call may back out or make a commit point). DLI_GROUP_SYNC_RESULT is the body of
DLI_GROUP_RESULT followed by `committed: u8`. A commit point that fails answers with the error
frame DLI_END's failure would. The program's own calls produce the same statuses, results and
log as the separate calls would: the group only sends them together. A connection loss during
the request is as one during a commit point (section 3.4): the client asks DLI_OUTCOME with
`seq`, and never repeats the group.

### 3.8 Independent reads over distinct database PCBs

A program that has several database PCBs (one PSB, several views of one or more databases)
often issues a retrieval on each one before it looks at any answer: a GU on the customer
PCB and a GU on the rate PCB, say. Each such call is a round trip. The frames below send them
in one request. The client asks with `dli_call_reads=1` in HELLO; READY echoes it if supported.
Without it in READY the client uses individual calls.

`0x45 DLI_CALL_READS` (client to server) carries `program: u32`, `served: u16` (as in section
3.6), and a varint count (2 to 64) followed by that many members. Each member is
`pcb: u16`, `function: 4 bytes` in the program's encoding, `mask: lp` (the PCB's mask as the
client holds it, as in DLI_CALL) and a varint area count (0 to 64) with the areas, each `lp`
(I/O area first, then SSAs). Every member's function is GU, GN or GNP, and every `pcb` is a
different full-function database PCB (not the I/O PCB, not GSAM). The members are independent:
the client supplies every input before it sees any answer. Get-hold calls are not members; a hold
takes locks that a program's later update depends on, and it is made with the ordinary call.

The server claims the program, settles ordinary read-ahead using `served`, and runs the members
in order, each as the ordinary DLI_CALL of that PCB would run, with no read-ahead. The result is
exactly the one the program gets by issuing the same calls one after the other in member order:
the statuses, the positions, the locks taken and the waits are those of the separate calls. A
member's nonblank status (GE, GB, GA and the like) does not stop the others, because the PCBs
share no position; an abnormal end of the program or a server refusal does stop them, and is the
last result, as in section 3.7. `0x46 DLI_READS_RESULT` (server to client) carries a varint count
followed by that many length-prefixed DLI_RESULT bodies in member order, including the stopping
result. The reply budget is the one of section 3.7 (`16 + sum(32 + mask size + I/O area size) <=
floor(max_frame/2)`). A connection loss is as in section 3.4: the retrievals changed no data, but
the positions of the PCBs are unknown to the client, and the program ends abnormally as there.

### 3.9 Compact call frames

A call frame of section 3.2 carries the PCB's mask (about a hundred bytes for a database PCB
with its key feedback area), the I/O area and every SSA whole, and the answer carries the
mask and the I/O area whole again, while from one call to the next a program changes a few
bytes of them: a key, a status. The frames below send the difference. The client asks with
`dli_compact=1` in HELLO; READY echoes it if the server supports it. Without it in READY the
client uses the frames of 3.2 and 3.6, and a server that did not echo it refuses these frames
(P02). Old clients never ask, so they and old servers keep working with each other.

Each end keeps, for each scheduled program and PCB (the I/O PCB is 0), a *shadow*: the mask and
the areas, by index, as they were after the last compact exchange of that program on that PCB,
and none before the first. A shadow is changed only when a compact answer is delivered (an ERROR
answer changes nothing), by the rules below; it is lost with the connection and with the
program's end (DLI_END with `how` 0 or 1). The shadow is a protocol state, not a copy of the
program's storage: a program may change its buffers between calls however it likes, the
difference is taken against the shadow.

A *delta* of a byte string `new` against `old` (empty when there is no shadow) is: `length: varint`
(of `new`), `runs: varint count, (gap: varint, bytes: lp)*`. Run *k* covers the bytes of `new` that
start `gap` bytes after the end of run *k-1* (after offset 0 for the first), and holds those bytes;
every byte of `new` outside a run equals the byte of `old` at the same offset (a byte past the end
of `old` is always in a run). A sender may join runs; a receiver takes any runs that stay inside
`length`, and refuses (400) a run that does not, and a length over the frame limit.

| opcode | direction | body |
|---|---|---|
| `0x47 DLI_CALL_C` | client to server | `program: varint`; `pcb: varint`; `function: 4 bytes`; `seq: varint`; `mask: delta` against the shadow's mask; `areas: varint count, delta*` (area *i* against the shadow's area *i*) |
| `0x48 DLI_RESULT_C` | server to client | `rc: varint` (the zigzag of DLI_RESULT's `rc`: `(rc << 1) ^ (rc >> 31)` on 32 bits); `abend: lp`; `used: varint`; `mask: delta` against the request's mask; `areas: varint count, (index: varint, delta)*` (each against the request's area of that index); then `updates` and `error` exactly as in DLI_RESULT |
| `0x49 DLI_CALL_AHEAD_C` | client to server | the fields of DLI_CALL_C, then those DLI_CALL_AHEAD has after its areas (`served`, `ahead`, an optional pattern) unchanged |
| `0x4A DLI_RESULTS_C` | server to client | as DLI_RESULTS, with each result in the compact form: the first against the request, each result run ahead against the result before it; what follows the results (the byte of a REPL that kept its read-ahead) unchanged |

The server expands a compact request to the call of the same fields as DLI_CALL (or
DLI_CALL_AHEAD) and runs it exactly as that call runs; the answer is that call's, in the compact
form. After a delivered answer both ends set the shadow of (program, PCB) to: the mask of the
answer (of the first result, for DLI_RESULTS_C), and each area as the answer wrote it, else as
the request had it. The program number and the PCB number are varints (a number past 2^32 or
2^16 is 400); the function code is as the program has it (3.2). The other frames (groups, reads,
layouts, end) are as before and do not touch shadows.

For a GU on a database PCB whose mask is under 128 bytes, the same call repeated is 14 bytes of
body when nothing differs (1 program, 1 PCB, 4 function, 1 seq, the mask's length and a zero,
the area count, the length and a zero for each of two areas), against about the mask, the I/O
area and the SSA whole; its answer, when the call returns what it returned before, is the
return code, abend, used (1 byte each), the mask's length and a zero, the area count, one area (index,
length, a zero), and 2 bytes for updates and error.

## 4. Server configuration

The `dli` section of the server (`docs/network-api.md`, "DL/I databases") gains:

```json
"dli": {"store": "dli/system", "library": "dli/library", "runtime": "ebcdic",
        "programs": {"unix": "/run/oliviadb/dli.sock", "lock_timeout_s": null,
                     "grants": {"acme": {"batch-cobol": ["PARTPSB", "PAYPSB"], "parts-api": ["PARTPSB"]}}},
        "views": {"acme": {"parts-agent": "dli/PARTVIEW.psb"}}}
```

`programs.record_prefetch_bytes` (optional, 262144 unless set; 0: none) is the most bytes the
results run ahead of a GU carry (section 3.6).

`programs.pattern_bytes` (optional, 262144 unless set; 0: none, and `dli_pattern` is not offered) is
the most bytes the results run ahead of a client's call pattern carry (section 3.6, Patterns).

`programs` turns the DL/I frames on (on the native listener and, with `unix`, on that socket);
`grants` names, per tenant and principal, the PSBs it may schedule (a principal not named
schedules none). The read-only view (`views`) is served beside the programs, at committed versions.
An entry of `grants` or `views` without a tenant (`{"batch-cobol": [...]}`) is for the one tenant
the configuration names (every API key, and `jwt.default_tenant` when there is a `jwt` block), and
for nobody when it names more than one or a `jwt` block has no `default_tenant`.

`DLI_SCHEDULE` also asks for a scope. A PSB that only reads needs `read`. A PSB that can change
data needs `write` as well: one with a database or GSAM PCB, or a sensitive segment of one, whose
PROCOPT holds A, I, R, D or L (IMS 15.5 System Utilities, the PCB, GSAM PCB and SENSEG statements
of PSB generation; a PCB without PROCOPT has A). Without the grant or the scope the answer is 403,
and for a scope it names the one missing.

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
export the routine stops the server at start too, naming the entry.

A registered module is compared with the database when the store is opened: when one of its first
1,000 roots is held under another block or anchor point than the module gives for its key, or the
module fails on it, the database is refused in the same way, naming it, and nothing is written. An
empty database has nothing to compare.

`"*": "OLVHASH1"` is the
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
* Compact call frames (section 3.9): not offered unless HELLO asks, and refused without it; a
  call's answer expanded equals the answer of the same call of section 3.2 (the return code,
  mask, areas, updates, error), for DLI_CALL_C and DLI_CALL_AHEAD_C; a repeated call is the bytes
  the layout gives (counted), and a call that changes one SSA byte is one run of one byte; a run
  past its field, a length past the frame limit and a truncated body are 400; the same program
  run with and without the option reads and writes the same, in fewer bytes.
* Independent reads (section 3.8): the results equal those of the same calls issued one by one
  in member order, statuses and positions included (a member that returns GE or GB does not stop
  the others; a later GN on each PCB continues from its position); refusals before anything runs
  of a repeated PCB, a hold call, an update call, the I/O PCB, a GSAM PCB, fewer than two or
  more than 64 members; no support without the READY option.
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
