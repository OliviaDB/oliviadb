<!-- SPDX-License-Identifier: Apache-2.0 -->
# Embedding the DL/I layer in a host runtime

This page is for the people who build a runtime for migrated programs: a COBOL or PL/I
compiler with its own run time, an emulator that executes mainframe object code, a batch
scheduler that runs DL/I steps. Their programs call `CBLTDLI`; this page says how the
runtime hands those calls to OliviaDB in process, and every function it can use. To run a
COBOL program first, start with [Start: a COBOL DL/I program](dli-quickstart.md).

**When you need it**

* Your runtime already parses `CALL 'CBLTDLI'` and has its own DL/I emulation: replace it
  with OliviaDB behind one seam (last section).
* Your runtime keeps program storage itself and wants the PCB masks there (C ABI version 2,
  host-owned masks).
* You need the installation's HDAM randomizing routine, exit routines, data sets (GSAM,
  HSAM), or databases kept in the data sets your job's DD statements name.

## How it works

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-embed.svg"

<figcaption>The host owns program storage; OliviaDB owns the databases. In client mode the same calls go to a server</figcaption>
</figure>

The host owns program storage (byte slices), OliviaDB owns the databases. Two interfaces,
same semantics: the Rust API (`oliviadb-dli`) and the C ABI (`oliviadb-dli-ffi`,
`liboliviadb_dli`, header `open/crates/oliviadb-dli-ffi/include/oliviadb_dli.h`; `cargo build
--release -p oliviadb-dli-lib` builds `target/release/liboliviadb_dli.dylib`, `.so` or `.a`).
A program step is: open a system (a store), load the DBD and PSB library, schedule the PSB,
pass each call with its PCB, I/O area and SSAs, then terminate (commit) or abort (back out).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, replace the DL/I emulation of our runtime (the code
    behind CALL 'CBLTDLI' in runtime/dli/) with liboliviadb_dli through the C ABI: schedule
    the PSB at step start, oliviadb_call for each call with the masks in our storage,
    terminate or abort at step end. Keep our DL/I tests and show they pass unchanged.
    ```

## C ABI versions

`oliviadb_abi_version()` returns 24. Versions only add: a host built against an older version
keeps working. Each version's section below says what it added: 2 host-owned masks, calls
with lengths, randomizers with context, mapped databases, data sets, unload and reload; 3
online use (several programs and threads); 4 the replica; 5 HALDB; 6 layouts; 7 BKO= and the
batch log; 8 extensions; 9 OliviaDB names; 10 the local call path; 11 exit routines; 12 the
AIB, INQY, STAT and SNAP; 13 callers without the variadic convention; 14 client mode; 15 BMPs
and the partition order of a selection exit; 16 the layout of a call site; 17 ordered database-call
groups; 18 a group closed by a commit point; 19 independent reads over distinct database PCBs; 20 a whole database replaced or exported in
one call; 21 unit tests of programs; 22 a program without a PCB list; 23 who holds the lock a call waits for.

The sections below are the reference, interface by interface and version by version.

## Rust API

```rust
use oliviadb_dli::{System, Runtime, PcbRef, Status};
use oliviadb_core::{Options, vfs::OsVfs};

// One System per set of databases (an OliviaDB key space on this node).
let mut sys = System::open(OsVfs::arc(), "/var/lib/oliviadb/bank", Options::default())?;
sys.load_library(Path::new("/src/dbdpsb"))?;          // *.dbd, *.psb: DBDGEN/PSBGEN source
// or sys.define_dbd(text)?, sys.define_psb(text)?

// Optional: the installation's HDAM randomizing modules, by the name DBDs use.
sys.randomizers.register("MYRAND", Arc::new(MyRandomizer));

// Program start (a batch DL/I step): schedule with the PSB.
let mut prog = sys.schedule("PAYPSB", Runtime::EBCDIC)?;
// PCB masks live in host storage: allocate and initialize them.
let mut io_pcb = vec![0u8; prog.mask_len(PcbRef::Io)];
prog.init_mask(PcbRef::Io, &mut io_pcb);
let mut pcbs: Vec<Vec<u8>> = (0..prog.pcb_count()).map(|i| {
    let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
    prog.init_mask(PcbRef::Db(i), &mut m);
    m
}).collect();

// Each CALL 'CBLTDLI' USING func, pcb, io, ssa...:
//   func, io and the SSAs are slices of program storage; the host maps the PCB address
//   the program passed to the index of the mask it allocated.
let st: Status = prog.call(&mut sys, func, PcbRef::Db(i), &mut pcbs[i], io, &[ssa1, ssa2]);

// Program end: commit (normal end) or discard (abnormal end).
prog.terminate(&mut sys)?;   // or prog.abort()
```

* `func`: the 4-byte function code as the program holds it.
* PCB mask: written as the program sees it (status, level, segment name, key feedback
  length and area); fields a call does not change keep their bytes. Layout in
  `oliviadb_dli::pcb`.
* I/O area: OliviaDB writes the segment's bytes (fixed length, or LL bytes for variable-length
  segments) and nothing else; ISRT/REPL/DLET read the segment's length from it (a size
  field over the DBD's maximum or short of the end of the sequence field: V1; in a path
  call the segments lie back to back, each by its own length).
  `prog.io_size(pcb)` is the most a call can touch.
* SSAs: slices; OliviaDB reads only as far as the SSA goes (`oliviadb_dli::ssa::extent` tells how
  far that is when the host only has an address).
* The returned `Status` is also in the PCB.
* `Runtime`: `EBCDIC` (code page 037, big-endian binary: data byte for byte as on the
  source system), `ASCII_BE`, `ASCII_LE`. Keys are stored as the program's bytes, so an
  EBCDIC database must be used by EBCDIC programs to keep its order.
* Several PCBs on the same database share the program's unit of work: each sees the
  others' uncommitted changes.

System service calls go to the I/O PCB: `prog.call(&mut sys, func, PcbRef::Io, &mut
io_pcb, io, &[token])` for calls that only read their extra arguments, or
`prog.call_io(&mut sys, func, &mut io_pcb, &mut [args...])` when the call writes into them
(XRST restores save areas). `args` are the arguments after the PCB exactly as the program
passes them: CHKP `[checkpoint-id]` (basic) or `[io-length, io-area, area-length, area,
...]` (symbolic), XRST likewise, SETS/SETU/ROLS `[io-area, token]`, LOG/INIT/DEQ
`[io-area]`, ROLL/ROLB/SYNC `[]` or `[io-area]`.

A call can end the program abnormally (ROLL: U0778; the victim of a deadlock: U0777):
`prog.abend_code()` is then `Some(code)`, the unit of work has been backed out, and the
host ends the step with `prog.abort()`.

Threading and isolation: a `System` and its programs are used by one thread at a time
(wrap them in a mutex to share). Several programs scheduled on one system are isolated by
record locks (program isolation): when a call needs a lock another program holds it
changes nothing and returns `Status::WAIT` (not an IMS status, never written to the PCB);
the host runs another program and retries the call later
([who holds the lock](#c-abi-version-23-who-holds-the-lock): `Program::waiting_for`). A program whose wait would
close a deadlock cycle is the victim: it gets BC (after INIT STATUS GROUPB) or ends
abnormally with U0777 (`Status::DEADLOCK` is returned and `abend_code()` says U0777).
PROCOPT=GO reads take no locks.

Several systems (or other trees) on one node can share block cache, open files and a
memtable budget: `Options { node: Some(Node::new(cache_bytes, max_open_files,
mem_budget)), .. }`.

## C ABI

```c
#include "oliviadb_dli.h"

oliviadb_system *sys = oliviadb_open("/var/lib/oliviadb/bank", /*sync=*/1);
oliviadb_load_library(sys, "/src/dbdpsb");
oliviadb_program *p = oliviadb_schedule(sys, "PAYPSB", OLIVIADB_RUNTIME_EBCDIC);
oliviadb_set_current(p);                         /* entry-point calls of this thread go to p */
void *iopcb = oliviadb_pcb_address(p, 0), *dbpcb = oliviadb_pcb_address(p, 1);
/* pass iopcb, dbpcb, ... to the program as its PCB list */
CBLTDLI(func, dbpcb, ioarea, ssa1, NULL);   /* or with a parmcount, or oliviadb_set_argc(n) */
oliviadb_terminate(p);                           /* commit and free; oliviadb_abort(p) discards */
oliviadb_close(sys);
```

Here OliviaDB owns the PCB storage (as IMS does) and resolves the PCB address a call passes.
Entry points: `CBLTDLI`, `CEETDLI`, `ASMTDLI` (function, PCB, I/O area, SSAs), `PLITDLI`
(parmcount, function, address of a PCB pointer, ...), `AIBTDLI` (function, AIB, ...; the
PCB is found by the AIB's resource name). Argument counts: a leading parmcount (as IMS
allows), else `oliviadb_set_argc`, else the count of the running GnuCOBOL `CALL` (`cob_get_num_params`,
found with `dlsym` in the process's symbols, so a GnuCOBOL program passes no count) or of the running GCC
COBOL `CALL` (`__gg__call_parameter_count` of libgcobol, found the same way), else a
NULL-terminated list; a process with libgcobol gets no NULL-terminated reading, a call without a count is
refused. A C host in a process that also loaded libcob or libgcobol gives its own count
(parmcount or `oliviadb_set_argc`), because their count is that of the last COBOL `CALL`. The five entries
are also exported in lowercase (`cbltdli` ...), the names `gcobol` gives these `CALL`s. `oliviadb_dli_call(p, argc, argv)`
takes an explicit argument vector. Return value: 0 for a blank status, else the two
status characters, -1 when the call cannot be attributed (`oliviadb_last_error()`).

System service calls through the entry points take their argument sizes from the call's
own length fields (symbolic CHKP/XRST area lengths, the LL of SETS/ROLS/LOG/INIT I/O areas);
the checkpoint ID is 8 bytes for CHKP and 14 for XRST, and the I/O area length of their symbolic
forms, which IMS no longer uses, is not read.

An argument a call only reads may be a constant in read-only storage, in process and in client
mode: a COBOL literal as the checkpoint ID (`CALL 'CBLTDLI' USING 'CHKP' IO-PCB 'CHKP0001'`), the
I/O area of ISRT, REPL, DLET, SETS, LOG and INIT, function codes and SSAs. The library writes
only the bytes a call returns: the PCB (and AIB), the I/O area of a Get, INQY, STAT or ROLS, the
save areas of XRST.
Return values beyond phase 0: -2 when the call ended the program abnormally
(`oliviadb_abend_code(p)`; end it with `oliviadb_abort(p)`), -3 when the call must be retried after
another program releases a lock.

Randomizers from C: `oliviadb_register_randomizer(sys, "MYRAND", fn)` before the DBD's first
use.

A store has one opener at a time, across processes (`spec/storage-format.md`, "Store lock").
`oliviadb_open` on a store another process (or another system of this process) holds returns
NULL, and scheduling a PSB whose database is mapped (`oliviadb_map_database`) to a held store
returns NULL; `oliviadb_last_error()` then reads `in use: store DIR is open in process PID; one
process opens a store at a time`. Nothing waits: the host decides whether to retry, end the
step or report the database unavailable. The lock is released by `oliviadb_close` or when the
process ends, however it ends. A server that serves DL/I databases over the network API holds
their stores while it runs ([network API](network-api.md), "DL/I databases").

## HDAM and PHDAM root order: your own randomizing routine

The order in which an unqualified GN visits the roots of an HDAM or PHDAM database (and of
a DEDB) is the order the database's randomizing routine gives: by block, then root anchor
point, then key within an anchor point. That routine is the installation's (the `RMNAME=`
module of the DBD). OliviaDB does not include, reconstruct or imitate any vendor's module.

**When the module is not registered.** A DBD that names a module that is not registered is
refused when the program is scheduled (`oliviadb_schedule` returns NULL, the server answers the
schedule with an error), before any call, and the error names the module
(`randomizing module X is not registered`). A call that reaches the module and finds it failing
gets AO.

**When the module is not the one that wrote the database.** A store keeps each root under the block
and anchor point its module gave. When a database is opened, the first 1,000 roots are compared with
what the registered module gives for their keys. A root elsewhere, or a module that fails on one,
refuses the database (`database X: randomizing module Y does not place the roots where the store
holds them`): no call runs and nothing is written, because a root placed by another module would not
be found by its key. A changed `RMNAME=` (blocks, anchor points) is refused the same way. The
comparison cannot see a module that places the compared keys alike and others differently;
`oliviadb check` compares every root. An empty database has nothing to compare: it opens, and
`check` says `empty, nothing to compare`.

IMS does not run an HDAM database without its
module, and another module would give another order. An installation that accepts
OliviaDB's order registers `OLVHASH1` under the name `*` (`oliviadb_register_olvhash1(sys, "*")`, C ABI 15, or `System::randomizers.register("*", Arc::new(OlvHash1))`
in Rust), which serves every module not registered itself. `OLVHASH1` takes the FNV-1a hash of the root key's bytes (64-bit offset
basis X'CBF29CE484222325', prime X'00000100000001B3'), `h`; the relative block is
`1 + h mod blocks` and the anchor point `1 + (h / blocks) mod anchors`, with blocks and anchor
points from the DBD's `RMNAME=`. An unqualified GN then visits roots by relative block, then
anchor point, then ascending key within an anchor point (the order IMS keeps within an
anchor point: Database Administration, SC19-4214-02, "When not enough root storage room
exists", p.156). This order is deterministic and the same on every node and every run; it
is OliviaDB's behaviour, and it differs from the source system's, whose module computes other
blocks and anchor points. Everything else (which roots exist, GU by key, the order of
dependents, a GN qualified on the root key) does not depend on it.

To get the source system's root order, register the installation's own routine under the
name its DBDs use, before the database is first used. A server that loads it from a shared library
(`--randomizer MODULE=lib.so`) refuses the file when other accounts can write it or, unless the
server runs as root, when it belongs to another account than the server's or root, and refuses it
on the same grounds when this is true of the directory that holds it:

* **Rust:** implement `oliviadb_dli::randomizer::Randomizer` (`randomize`, or
  `try_randomize` for a routine that can fail: the call then gets AO) and
  `sys.randomizers.register("MYRAND", Arc::new(MyRandomizer))`. The routine gets the root
  key and the DBD's RMNAME= parameters (`Rmname`: anchor points per block, blocks, bytes)
  and returns the relative block number and anchor point, both 1-based.
* **C ABI:** `oliviadb_register_randomizer2(sys, "MYRAND", fn, ctx)` (above: key, module
  name, all RMNAME parameters; non-zero return for a failure) or the version 1
  `oliviadb_register_randomizer`. The name `*` serves every module not registered itself.
  A host that runs the installation's original load module (a runtime that executes
  mainframe object code) registers a callback that calls it.
* **A routine you write again:** an installation that wrote its own routine can
  reimplement the same computation in Rust or C from its own source and register it as
  above; it must give the same block and anchor point for every key, or roots are not
  found where the migrated data put them. A vendor-supplied module is used as the module
  itself (through a host that runs it), never rebuilt from its tables or by probing it.

* **A standalone server:** `oliviadb serve --randomizer NAME=LIB` loads the routine from a
  shared library the installation builds, which exports `oliviadb_randomizer` with the
  callback signature of `oliviadb_register_randomizer2` (its `ctx` is NULL); `NAME` is the
  module name of RMNAME= or `*`. A library that cannot be loaded, or exports no such
  function, stops the server from starting (`docs/operations.md`). The library is code inside the
  server: one that other accounts can write, or that belongs to another account (not checked for a
  server run by root), is not loaded, and a name that is not a file is not searched for.
* **The network server:** `"randomizers"` in its `dli` section, the same pairs as a JSON
  object: `{"*": "OLVHASH1", "CUSTRAND": "lib/libcustrand.so"}` (paths relative to the
  configuration file; spec `dli-programs.md`, section 4). A database the server serves is
  refused when its store is first opened if its module is registered neither way; an entry
  whose library cannot be loaded stops the server from starting.

## C ABI version 2

`oliviadb_abi_version()` returns 2; every version 1 function keeps working. Version 2 adds:

* **Host-owned masks.** `oliviadb_mask_len(p, i)` (I/O PCB 48, DB PCB 36 + KEYLEN),
  `oliviadb_mask_init(p, i, mask, len)` fills a mask in host storage; `oliviadb_register_mask(p, i,
  mask, len)` lets `CBLTDLI` and the other entry points accept that address as PCB `i`.
* **Calls with lengths.** `oliviadb_call(p, pcb, func, mask, mask_len, args, nargs)`: PCB by
  index (0 = I/O PCB), the mask in host storage (or NULL for the library's), and
  `oliviadb_arg {ptr, len}` for every argument after the PCB: I/O area and SSAs, or the
  argument areas of a system service call. Nothing is read or written beyond the given
  lengths (a zero length means "as far as the call needs", as for the entry points).
* **Randomizers with context.** `oliviadb_register_randomizer2(sys, name, fn, ctx)`: the
  callback gets `ctx`, the module name the DBD uses, the key and all RMNAME parameters
  (anchors, blocks, bytes), and returns non-zero for a failure (the call gets status AO,
  `oliviadb_last_error()` says why). The name `*` serves every module not registered itself.
* **Definitions by name.** `oliviadb_set_resolver(sys, fn, ctx)`: when a PSB, a database, an
  index database or a related database is needed and not defined, the callback supplies
  its DBDGEN/PSBGEN source.
* **Where data lives.** `oliviadb_map_database(sys, dbd, path)` keeps a database (and its
  secondary indexes) in the store at `path`, e.g. the data set a step's DD names; maps are
  set before the database is first used. A `path` that holds a store's files but no `CURRENT`
  is refused by the mapping itself (`corruption:`, nothing is changed). A `path` that does not
  exist is a new, empty database: check it before you map it. A database not mapped itself but related to a
  mapped one (logical parent or child, source of a logical DBD, index database) goes into
  that database's store. A unit of work spanning several stores commits atomically
  (before-images in each store, decision in the system store; an interrupted commit is
  rolled back when a store is next opened). Logically related databases may be mapped to
  different stores (see "Logical relationships across stores" below).
* **Abend code.** `oliviadb_abend_code(prog)` is exported (the header declared it before; a
  test now checks that every header function is exported).
* **Sequential data sets as records.** HSAM/SHSAM data sets hold one record per segment in
  hierarchic sequence (segment code, 1-based in DBD order, then the data; OliviaDB's layout,
  not the IMS physical block format): a program reading the database rebuilds it from the
  data set, a load writes the data set at the end of the program, so the host reads and
  writes them with the data set calls. `oliviadb_dataset_write_v` / `oliviadb_dataset_read_v` take
  and give variable-length records in RDW form. GSAM data sets with
  RECFM=V, VB or U must go through these two calls: their records keep their own lengths.
  Scheduling such a PCB on an input data set given with `oliviadb_dataset_write` (fixed-length,
  each record padded to one length) fails with an error naming `oliviadb_dataset_write_v`, and
  `oliviadb_dataset_read` of such a PCB's output returns -1 when a record's length differs from
  the length asked for.
* **Data sets (GSAM, HSAM, SHSAM).** `oliviadb_set_dd(sys, dd, dataset)` (NULL: dummy),
  `oliviadb_clear_dds`, `oliviadb_dataset_write` / `oliviadb_dataset_read` for fixed-length records. GSAM
  input reads DD1 and output rewrites DD2; an HSAM load writes DD2, other HSAM PCBs read DD1.
  Settings apply to programs scheduled afterwards. `dataset` and the names the other calls take are
  names of data sets in the store, not file paths. Rust (`set_dd_dataset`, `write_dataset`,
  `read_dataset`) and Java (`setDd`, `writeDataset`, `readDataset`) have the same.
* <a id="data-sets-on-a-server"></a>**Data sets against a server.** In client mode the calls above
  are refused: the data sets are in the DL/I server's store, not the client's, and there is no DD
  setting, so each is named by the DBD's `DD1=` (input) or `DD2=` (output). Put records into one and
  take them out with a program: `ISRT` on a GSAM PCB with `PROCOPT=LS` writes the data set `DD2=`
  names, `GN` on a GSAM PCB with `PROCOPT=GS` reads the one `DD1=` names. To read back what a DBD
  wrote, give the reading PSB a second DBD whose `DD1=` is that name. The DBDs and PSBs are in the
  server's library.
* <a id="gsam-restart"></a>**Restart with GSAM.** Take symbolic checkpoints (`CHKP` with I/O area length
  and I/O area) and begin the program with `XRST`; a basic `CHKP` holds no GSAM positions. `XRST`
  with the checkpoint ID restores the save areas and repositions every GSAM PCB: the next `GN`
  returns the record after the one read last before the checkpoint, and the output data set is cut
  to the records written by then, so the next `ISRT` follows them. After `GB` the position is the
  beginning of the data set, at a checkpoint too. Give the restarted run the same data sets: the
  input and the output as the run that ended left it. A data set with fewer records than the
  position, another `RECFM=` or `RECORD=`, another length of the last record before the position,
  or a dummy ends the program U0273 with the reason, and no save area and no data set is changed.
  A checkpoint made by 0.6 holds no positions: its `XRST` in a PSB with GSAM PCBs ends U0273; run
  the job again from the start. OliviaDB 0.6 restarting from a checkpoint made by 0.7 restores the
  save areas and, as before, starts the GSAM data sets again.
* **Unload and reload.** `oliviadb_export(sys, dbd, path)` and `oliviadb_import(sys, dbd, path,
  runtime)` in the portable format of `spec/unload-format.md`. A load takes the sorted bulk path
  into an empty database; into a database whose segments were deleted it is refused with an error
  that names the deleted keys (tombstones), since the deleted keys would hide the loaded segments.
  Java: `OliviaDbSystem.exportDatabase`, `importDatabase` and `loadHdUnload` (JNI `exportDatabase`,
  `importDatabase`, `loadHdUnload`); `loadHdUnload` fails with an error that names the call in a
  library without the Enterprise extension.

The Rust API has the same: `System::map_database`, `System::set_resolver`,
`System::export_database` / `import_database`, `System::set_dd` / `clear_dds` /
`put_dataset` / `dataset`, `Randomizer::try_randomize` (with
`Rmname.bytes`), `Program::last_error`.

Main storage databases (ACCESS=MSDB) start from an MSDBINIT data set:
`System::load_msdbinit(bytes, runtime)` (enterprise crate `oliviadb-dli-migrate`, trait
`Migrate`) takes its records one after the other (LL,
X'0000', DBD name, count, type, key length, key, segment) and replaces the contents of
each MSDB it names. MSDB and DEDB PCBs also take the FLD call (function code `FLD `, the
field search arguments in the I/O area, at most one SSA).

### Logical relationships across stores

A logical relationship links segment types "in the same or different databases" (IMS 15.5
Database Administration, Chapter 17 "Creating logical relationships", "Bidirectional
virtually paired logical relationship", p.234), so databases mapped to different stores may be
logically related, and a logical DBD may draw its segments from databases in several stores.
Nothing a program sees depends on the mapping:

* **Where things are kept.** Each segment stays in its own database's store. The entries that
  lead from a logical parent to its logical children (OliviaDB's form of the logical child
  pointers) are kept in the logical child's store, under that store's namespace; a segment
  deleted from its physical path but still reached through a relationship is kept aside in
  its own database's store. Namespace numbers are per store, so a key is always read in the
  store of the database it belongs to.
* **Opening.** Opening a database opens the databases it is related to (logical parents,
  logical children, the sources of a logical DBD), each in the store it is mapped to; a
  related database that is not mapped itself goes into the store of the one that names it.
* **Reading.** A call through a logical DBD reads every segment of a concatenated segment,
  and every virtual logical child, in the store of its database, within the program's unit
  of work (it sees the program's own uncommitted changes in every store).
* **Rules.** The insert, replace and delete rules apply as in one store (Database
  Administration, Chapter 17, "Insert rules" p.267, "Replace rules" p.271, "Delete rules"
  p.277): an ISRT checks the logical parent in its store (IX), a physically paired logical
  child is inserted, replaced and deleted with its pair in the other store, delete rules P,
  L, V and B look at the logical children in their store.
* **Locks.** Lock names carry the store, so equal keys in two stores do not collide. A call
  through a logical DBD locks every physical database record on the path of the segment it
  reaches (the logical root's, and each concatenated segment's logical child and destination
  parent), in its own store, under the name a physical PCB of that database uses; an insert,
  replace or delete of a physically paired logical child locks the record of its pair too.
  Two programs reaching one record through different paths are kept apart, as IMS keeps them
  (Database Administration, "Locking to provide program isolation").
* **Commit.** A unit of work that changed several stores commits them as one (spec
  storage-format.md, "Units of work across trees"); after a crash at any step its writes
  stand in every store or are rolled back in every store when the stores are next opened.
* **Check.** `oliviadb check` reads each logical child's logical parent in the parent's store.

A host that runs each step against the data sets its DD statements name maps each physical
database to its data set; a logical DBD has no data set of its own (DATASET LOGICAL) and needs
none mapped.

## C ABI version 3: online use

`oliviadb_abi_version()` returns 3; version 1 and 2 functions are unchanged.

* **One system, several programs, several host threads.** Each call holds the system's
  lock for its duration and never waits inside. A call that needs a lock another program
  holds returns -3 with nothing done: the host retries it (after other tasks ran). A
  deadlock is detected on the wait-for graph: the victim gets BC after INIT STATUS GROUPB
  (its unit of work backed out, the program still scheduled), otherwise it ends abnormally
  (-2, `oliviadb_abend_code` U0777). A program is used by one thread at a time; callbacks
  (resolver, randomizers) run under the lock and must not call the library.
* **Sync point and backout that keep the program scheduled.** `oliviadb_sync(prog)` commits
  (atomically across stores), releases locks, resets positions (as after SYNC);
  `oliviadb_backout(prog)` discards uncommitted updates, releases locks, resets positions. No
  terminate/schedule or system reopen per SYNCPOINT.
* **Online region.** `oliviadb_set_online(sys, 1)`: a ROLB call backs out and goes on, and
  [the Q command code reserves segments](#the-q-command-code-and-deq).
* **Lock granularity.** `oliviadb_set_lock_level(sys, 1)`: segment-level locks, the segment
  in the call's mode with its ancestors shared. Readers and holders of different
  dependents of one record proceed together; a hold on (or delete of) a segment waits for
  readers of its dependents. Default 0: database record (program isolation).
* **Unavailable data.** `oliviadb_set_unavailable(sys, dbd, 1)`: calls on the database get BA
  after INIT STATUS GROUPA or GROUPB (the call does nothing); without INIT the program ends
  abnormally (U3303) and is backed out.

* **Uncommitted inserts.** An inserted segment is locked exclusively until the
  inserter's sync point; another program whose call would reach it (a direct read of its
  key, or a sequential read passing its place) gets -3 and retries; after the inserter's
  sync point it sees the segment, after its backout it does not. This follows IMS program
  isolation as described in *IMS Locking with Program Isolation or the IRLM* (IBM
  Techdocs, R. Lewis, version 8/26/2011), sections "Database Record Locks" (locks on a
  database record holding updates are kept until a sync point; inserting a root also locks
  its key) and "Segment Locks" (a program reaching an updated, uncommitted dependent
  segment waits), and IBM's definition of program isolation in the IMS documentation ("separates all the activity of an application program from any other
  active application program until that application program indicates, using a
  synchronization point, that the data it has modified or created is consistent").
  Through secondary-index and logical views there is no wait: the insert is not visible
  until committed.

Tests: `oliviadb-dli-ffi/tests/online.rs`. Four threads × 25 read-modify-write units of work on
one record, with waits retried, give exactly 100 increments. A deadlock between two
programs gives BC to the GROUPB program, and the other continues. Backout and sync keep
programs scheduled. Segment level is checked against record level, and BA against U3303.

## The Q command code and DEQ

A program that reads a segment with the Q command code (`*QA` in an SSA; `LOCKED` and
`LOCKCLASS` in EXEC DLI) reserves it: other programs cannot change it until the program's
sync point, or until a DEQ of the class, even after its PCB has moved to another database
record.

**Which programs reserve.** IMS ignores Q in a batch program without data sharing
(Application Programming APIs, "Q command code"), and so does OliviaDB, unless the program is
said to be an online one:

| program | said by |
|---|---|
| every program of an online system | `oliviadb_set_online(sys, 1)`, `System::online` |
| a BMP | `oliviadb_set_bmp(prog, 1)`, `Program::set_bmp`, `oliviadb dli-run --bmp` |
| a program of a [DL/I server](#c-abi-version-14-client-mode) | `oliviadb_set_online(sys, 1)` on the client before it schedules; it fails against a server older than 0.7.1. A BMP says the same (`oliviadb_set_bmp` is not available in client mode) |

A reservation stops every other program, whether that program reserves anything itself or not.

**What is reserved, and against whom** (Application Programming APIs, "Considerations for root
and dependent segments"):

| reserved | a PCB that can change data (PROCOPT I, R, D, A or L) | a read-only PCB |
|---|---|---|
| a root | cannot read or change anything in that database record | reads it, with or without hold |
| a dependent segment | reads it without hold; a get-hold, REPL or DLET of it, and a DLET of a segment above it, wait | reads it without hold; a get-hold waits |

A call that waits returns -3 (in client mode it is answered when it is granted), takes part in
the deadlock search, and is under the server's lock wait limit, like any lock wait. Asking for Q
waits like a read: while another program has changed the segment and not committed, or holds
its record by a get-hold (Database Administration, "Locking for Q command codes": "a Q command
code lock at share level is obtained for the segment. This lock is not released until a DEQ call
with the same class is issued, or until commit time"). Two reservations never wait for each
other. SQL and HTTP writes are DL/I programs and wait too; HTTP reads show committed data and are
not affected.

**Use a get-hold when the program is going to change the segment.** A reservation is a share
lock: two programs can both reserve one dependent segment with `GU *QA`, and if both then ask
for it with GHU, each waits for the other. That is a deadlock; one program is the victim at
once (BC after INIT STATUS GROUPB, otherwise U0777) and the other goes on. A GHU with Q instead
(`GHU ... *QA`) makes the second program wait at its first call. A reserved root is closed to
other programs that can change data, so a second one waits at its Q call and no such deadlock
arises.

**Release.** DEQ on the I/O PCB with the class (A to J) in a one-byte I/O area releases that
class (EXEC DLI `DEQ LOCKCLASS`: B to J, as the manual gives; A is the class `LOCKED` takes,
released at the sync point). A segment reserved in two classes stays reserved until both are
released. Segments the program changed stay locked until its commit point, and the record the
PCB is positioned in stays locked as for any read ("DEQ call"). Every sync point, backout, ROLL,
abnormal end, deadlock and end of the program releases all reservations; so does a server's
ending the program of a client that went away. ROLS to a token set by SETS keeps them: the
manuals do not say, OliviaDB keeps them.

**MAXQ.** PSBGEN `MAXQ=n` bounds the calls with Q between sync points; the next one ends the
program abnormally with U0779, backed out (Messages and Codes, abend 0779). DEQ does not give a
call back. IMS's default is `MAXQ=0`, so there the first Q call of an online program without
MAXQ ends it. **OliviaDB 0.7.1 differs:** without MAXQ (or with `MAXQ=0`) the segment is
reserved and no limit applies; the library warns once per PSB on standard error. Code MAXQ on
the PSBGEN.

**Status codes.** In a program that reserves, a Q without a lock class A to J is GL (AJ on a
DEDB); a batch program gets AJ. A DEQ with another
class is GL in a program that reserves; a batch program keeps the statuses it had. The DEQ call
page names the classes A to J, the GL page B to J: A is accepted, as `*QA` takes it.

**Where the manuals are silent, or Q is not supported.** ISRT takes Q (Application Programming
APIs, Table 57, "Command codes and related calls", lists ISRT for Q); the inserted segment is
locked until the commit point anyway. MSDBs and a secondary index processed as a database do not
support Q (Application Programming, "Reserving segments for the exclusive use of your program");
that such a call gets AJ is OliviaDB's choice. On a DEDB a reservation is made as in full
function, and DEQ against the DEDB PCB releases the program's reservations in that database;
buffers and the FW status are not modelled. That ROLS keeps reservations is OliviaDB's choice.

## C ABI version 4: replica of an IMS database

`oliviadb_abi_version()` returns 4; earlier functions are unchanged. These functions and those of
version 5 work in the Enterprise library only ([version 8](#c-abi-version-8-extensions)). A read-only copy of IMS
databases is built and kept current with no program running on the source system:

* **Initial load.** `oliviadb_load_hd_unload(sys, dbd, data, len, runtime)` loads a database
  from the data set an HD Reorganization Unload wrote (records with their record
  descriptor words, as a binary transfer with RDWs gives them); the database's previous
  contents are replaced (an input without a segment does not empty a database that holds some,
  and a record of another length than the DBD's is refused). `oliviadb_load_msdbinit(sys, data, len, runtime)` loads main storage
  databases from MSDBINIT records.
* **Change capture.** `oliviadb_apply_capture_log(sys, data, len, runtime, &pending)` and
  `oliviadb_apply_capture_log2(sys, data, len, runtime, &pending, &mismatches)` (ABI 24) apply
  the committed units of work found in IMS log records with data capture records, one OliviaDB
  commit per unit; changes after the last commit point stay pending, backed-out work is
  dropped, a log applied twice changes nothing the second time. A unit of work is applied whole
  or not at all: an image of another length than the DBD allows, or an insert whose parent
  segment is not in the copy (and is not inserted earlier in the unit), is an error that names
  the segment, and nothing of that unit is applied. A replace or delete of a segment that is not
  there (or an insert of one that is) is counted in `*mismatches`. This needs data capture
  logging on the source: the customer's database administrator adds
  `EXIT=(*,KEY,DATA,LOG)` to the DBD statement of each database to replicate (IMS System
  Utilities, "DBD statement"; no exit routine is involved) and runs DBDGEN and ACBGEN;
  IMS then writes changed-data records (type X'99') to its log, from which log extracts
  are taken.
* **As of.** `oliviadb_version_at(sys, dbd, time, &version)` gives the OliviaDB version that holds
  the database as it was at a source time (store clock of the log);
  `oliviadb_schedule_at(sys, psb, runtime, version)` schedules a read-only program that sees
  that version (updates get AM, no locks); `oliviadb_retain_versions_from(sys, version)` lets
  older versions go.

The Rust API: `System::load_hd_unload`, `System::load_msdbinit` (trait
`oliviadb_dli_migrate::Migrate`), `System::apply_changes` with a `capture::ChangeSource`
(`oliviadb_dli_capture::DataCaptureLog` for IMS logs; other sources implement the same trait), `System::version_at`,
`System::schedule_at`, `System::retain_versions_from`.

## C ABI version 5: HALDB

`oliviadb_abi_version()` returns 5; earlier functions are unchanged.

* **Partitions.** `oliviadb_define_partitions(sys, text, runtime)` takes the DBRC commands
  that define a HALDB in RECON (`INIT.DB DBD(name) TYPHALDB [HIKEY | PARTSEL(exit)]`,
  `INIT.PART DBD(name) PART(name) KEYSTRNG(...) [RANDOMZR() ANCHOR() HIBLOCK() BYTES()]`;
  other commands and keywords are ignored), before the database is first used. The
  store keeps them; a later different definition is refused.
* **Partition selection exits.** `oliviadb_register_partition_selector(sys, name, fn, ctx)`:
  the callback gets the root key and sets the partition ID (1, 2, ... in INIT.PART
  order), 0 for none (the call gets FM). Used when RECON names PARTSEL or the DBD names
  PSNAME and RECON does not say HIKEY.
* **HALDB control statements.** `oliviadb_set_haldb_control(sys, text)`: the DFSHALDB data
  set (`HALDB PCB=(nnn,partition)`, nnn counting the PSB's database PCBs, or the PCB
  label) for programs scheduled afterwards.

Rust: `System::define_partitions_dbrc` / `define_partitions`,
`System::register_partition_selector` (`oliviadb_dli_fp::haldb::PartitionSelector`),
`System::set_haldb_control` (trait `oliviadb_dli_fp::HaldbSystem`), `Program::restrict_pcb`.

## Fast Path and HALDB are extensions

`oliviadb-dli` parses DEDB, MSDB, PHDAM, PHIDAM and PSINDEX DBDs like every other, but uses
such a database only when the extension for it is registered on the `System`
(`oliviadb_dli::ext`: trait `FastPath` for MSDB calls, FLD, DEDB subset pointers and the end
of a BMP; trait `Haldb` for partitions and control statements). Without it, opening the
database's store or scheduling a PSB with a PCB on it fails with an error that names the
missing extension ("... need the Fast Path extension, which is not registered"), and the
FLD call ends with AO and that reason in the last error. The enterprise crate
`oliviadb-dli-fp` implements both; `oliviadb_dli_fp::install(&mut sys)` registers them (the C
library does so for every system it opens).

## C ABI version 6: layouts

`oliviadb_abi_version()` returns 6; earlier functions are unchanged. Layouts and the writer's
layout id are described in `spec/schema.md` 4; what is implemented is listed there.

* **Registry.** `oliviadb_register_layout(sys, dbd, json, len)` registers a layout (its JSON
  form, with or without `source`) for a segment type of `dbd` in the store's layout
  registry and returns its local number (the same for the same layout; a new source is
  kept as metadata). `oliviadb_set_segment_layout(sys, NULL, dbd, segment, n)` makes it the
  segment type's default; with a program name it binds it to that program's writes.
  `oliviadb_set_layout_registration(sys, 0)` refuses registration on this node (a standby,
  or a standby promoted to primary, until registration is replicated).
* **Writer layout.** Every version of a segment stored in a database created from this
  version on carries the layout its writer used, outside the segment bytes: I/O areas,
  key feedback and unloads in the source's formats are unchanged. The writer's layout is the one set for the next call
  (`oliviadb_set_write_layout(prog, segment, n, variant)`), else the program's binding
  (`oliviadb_set_program_name(prog, name)`; the PSB name by default), else the segment type's
  default, else none. A database created before keeps its format.
* **JSON export.** `oliviadb_export_json(sys, dbd, version, path)`: the database as of a
  version, one JSON document per database record, each segment decoded by its writer's
  layout.

Rust: `System::register_layout`, `layout_by_digest`, `layout_by_number`,
`set_default_layout`, `bind_layout`, `writer_layout`, `export_json`,
`Program::set_program_name`, `Program::set_write_layout`, `registry::Registration`;
`oliviadb_dli_view::catalog::SemanticCatalog::register_layouts` registers the copybook layouts of
a semantic catalog and binds them to the programs that write the segments.

## C ABI version 7: BKO= and the log of a batch step

`oliviadb_abi_version()` returns 7; earlier functions are unchanged, but a program scheduled
with `oliviadb_schedule` now runs as BKO=N (before, dynamic backout was on by default).
`oliviadb_schedule_batch(sys, psb, runtime, bko, disk_log)` schedules the program of a DL/I batch step with its BKO= setting (nonzero:
BKO=Y) and whether its log data set is on disk (nonzero). Dynamic backout needs both, as
IMS's (System Definition, "BKO= parameter for procedures": the default is N; Y applies only
if the log data set is on DASD). With it a ROLB without an I/O area backs out to the last
commit point and returns, and SETS and ROLS work; without it they get AL (a BMP,
`oliviadb_set_bmp`, is not a batch program: there they work whatever BKO says). A ROLB with an
I/O area gets AD in a batch program either way (Application Programming, "Backing out to a prior commit
point", Batch programs; Messages and Codes, "AL"). In Rust, `Program::set_dynamic_backout` (default `System::dynamic_backout`, off); in Java,
`OliviaDbSystem.scheduleBatch(psb, runtime, bko, diskLog)`. A host passes what the step's JCL
says: the BKO= value (the procedure parameter, or its position in the PARM= of
DFSRRC00) and whether the log DD (IEFRDER) is a disk data set. The same setting decides
a deadlock victim in batch after INIT STATUS GROUPB: BC when it changed nothing or has
dynamic backout, otherwise the 777 pseudoabend (-2, `oliviadb_abend_code` U0777); its changes
are backed out either way (Application Programming APIs, "INIT call", INIT STATUS GROUPB).

## C ABI version 8: extensions

`oliviadb_abi_version()` returns 8; the functions are those of version 7 plus
`oliviadb_extensions()`. Two libraries implement this C ABI with the same functions:

* `liboliviadb_dli` (crate `oliviadb-dli-ffi`, built as a library by `oliviadb-dli-lib`): the full-function DL/I layer. `oliviadb_extensions()`
  returns 0. `oliviadb_load_msdbinit`, `oliviadb_load_hd_unload`, `oliviadb_apply_capture_log`,
  `oliviadb_define_partitions`, `oliviadb_set_haldb_control` and `oliviadb_register_partition_selector`
  return -1 and `oliviadb_last_error()` names what is missing; a DEDB, MSDB, PHDAM, PHIDAM or
  PSINDEX database is refused when first used (`oliviadb_schedule` returns NULL with the reason).
  Before version 8 these were part of the one library.
* `liboliviadb_dli_enterprise` (enterprise crate `oliviadb-dli-ffi-ent`): every function of
  `liboliviadb_dli` plus Fast Path, HALDB, IMS log capture and IMS unload formats, registered when
  the shared library is loaded; `oliviadb_extensions()` returns 15 (`OLIVIADB_EXT_FAST_PATH |
  OLIVIADB_EXT_HALDB | OLIVIADB_EXT_CAPTURE | OLIVIADB_EXT_IMS_UNLOAD`). A host that links it statically
  calls `oliviadb_enterprise_init()` first.

The JNI libraries follow the same split: `liboliviadb_dli_jni` (crate `oliviadb-dli-jni`) and
`liboliviadb_dli_jni_enterprise` (enterprise crate `oliviadb-dli-jni-ent`; Java loads it with
`-Doliviadb.jni.lib=<file>`). In Rust, a library registers its functions with
`oliviadb_dli_ffi::ext::register` (trait `oliviadb_dli_ffi::ext::Extensions`).

The JNI binding gives Java opaque handle numbers, never the C ABI's pointers: a number that was
not given out, one of the other kind, or one already closed is refused (-1, 0 for a new handle)
with the reason in `lastError`; closing twice does nothing the second time, and a close waits
for calls in progress on that handle. The C ABI checks every length a caller gives (and the
product `reclen * count` of `oliviadb_dataset_write`) against `isize::MAX` before it reads
through a pointer, and refuses a larger one with -1.

## C ABI version 9: OliviaDB names

`oliviadb_abi_version()` returns 9. Version 9 is version 8 with every name changed to the
product's name OliviaDB; arguments, results and behaviour are those of version 8.

| version 8 | version 9 |
|-----------|-----------|
| `libhdbdli` (`.dylib`, `.so`, `.a`) | `liboliviadb_dli` (package `oliviadb-dli-lib`) |
| `libhdbdli_enterprise` | `liboliviadb_dli_enterprise` (enterprise package `oliviadb-dli-ffi-ent`) |
| `libhdbdli_jni`, `libhdbdli_jni_enterprise` | `liboliviadb_dli_jni`, `liboliviadb_dli_jni_enterprise` |
| header `hdb_dli.h` | header `oliviadb_dli.h` |
| functions `hdb_*` (`hdb_open`, `hdb_call`, ...) | functions `oliviadb_*` (`oliviadb_open`, `oliviadb_call`, ...) |
| types `hdb_system`, `hdb_program`, `hdb_arg`, `hdb_rmname`, `hdb_*_fn` | `oliviadb_system`, `oliviadb_program`, `oliviadb_arg`, `oliviadb_rmname`, `oliviadb_*_fn` |
| macros `HDB_RUNTIME_*`, `HDB_EXT_*` | `OLIVIADB_RUNTIME_*`, `OLIVIADB_EXT_*` |
| `hdb_enterprise_init()` | `oliviadb_enterprise_init()` |
| Java property `-Dhdb.jni.lib`, package `dev.hdb.dli.jni` | `-Doliviadb.jni.lib`, `com.oliviadb.dli.jni` |

The IMS entry points (`CBLTDLI`, `CEETDLI`, `ASMTDLI`, `PLITDLI`, `AIBTDLI`) keep their
names. The old names are gone: no library `libhdbdli` is built any more and no `hdb_*`
symbol is exported (the temporary forwarding package `hdb-dli-ffi` has been removed). A
host still linked against `libhdbdli` or calling `hdb_*` must switch to the names of
version 9 above.

## C ABI version 10: the local call path

`oliviadb_abi_version()` returns 10. Version 10 adds a client of the DL/I server's local call
path (`oliviadb serve --local SOCKET`, `docs/operations.md`, "The local call path"): the
host's program makes its calls through a shared-memory call slot to the server on its node,
instead of running DL/I in the host's process, so a stray store of the program cannot
reach the server's buffers. Every function of version 9 keeps working.

| function | does |
|----------|------|
| `oliviadb_local_connect(socket, mode)` | attach; `OLIVIADB_LOCAL_WAKE` (sleep between calls) or `OLIVIADB_LOCAL_POLL` (spin: the lowest latency) |
| `oliviadb_local_schedule(c, psb)` | schedule a program; returns the number of PCBs (I/O PCB first) |
| `oliviadb_local_mask_len(c, i)`, `oliviadb_local_mask_init(c, i, mask, len)` | masks in host storage, as `oliviadb_mask_len` / `oliviadb_mask_init` |
| `oliviadb_local_call(c, pcb, func, mask, mask_len, args, nargs)` | a call, as `oliviadb_call`: the I/O area and the SSAs (or a system service call's areas) with their lengths; the I/O area and the mask are copied back |
| `oliviadb_local_sync(c)`, `oliviadb_local_term(c)`, `oliviadb_local_backout(c)` | sync point, normal end, back out |
| `oliviadb_local_reconnect(c)`, `oliviadb_local_outcome(c)` | after the server's death: attach again (same session; schedule again), and whether the sync point that went unanswered committed (1) or not (0) |
| `oliviadb_local_close(c)` | detach (a program still scheduled is backed out) |

Return values are those of `oliviadb_call` (0, the status characters, -1; -3 when a lock was
not granted within the server's `--lock-wait`: nothing was done) and `OLIVIADB_LOCAL_LOST`
(-5) when the server died: the unit of work since the last sync point, the positions and the
locks are gone (`oliviadb_last_error()` says what was in flight). Program storage is in the
server's character set (`oliviadb serve --ascii` or EBCDIC); the function code is passed as
the program has it. Evidence: `oliviadb-dli-lib/tests/c_abi.rs` `local_call_path` (a C
program in both modes against a server with EBCDIC storage).

## C ABI version 11: exit routines named in a DBD

Version 11 adds (`oliviadb_abi_version()` returns 12 since version 12, below):

* **Index maintenance exit routines** (XDFLD `EXTRTN=`, Exit Routines, SC19-4217-02,
  "Secondary Index Database Maintenance exit routine", p.107-110):
  `oliviadb_register_index_exit(sys, name, fn, ctx)` before the database is first used. The
  routine is called when an ISRT, REPL or DLET changes an index source segment, after the
  NULLVAL test passes, with `ctx`, its name, the indexed segment's and the XDFLD's names,
  the index entry (the search fields then the subsequence fields: OliviaDB's form of the
  manual's indexing segment, which also has constant, duplicate data and symbolic pointer)
  and the index source segment. It returns 0 to keep the entry and 4 to suppress it (a sparse
  index); any other value fails the call that changed the source with AO and the call has no
  effect. In Rust: `System::register_index_exit` with an `oliviadb_dli::index::IndexExit`.
  A database whose routine is not registered is not opened (the routine is loaded when the
  database is opened, p.108).
* **Compression-only edit routines** (SEGM `COMPRTN=`):
  `oliviadb_declare_compression_only(sys, name)`. A routine that only compresses changes
  nothing a program sees, so OliviaDB stores the segments as programs see them,
  uncompressed: plan the disk space for the expanded data. Only the key prefix shared with
  the neighbouring entry is left out. A routine not declared refuses its database: edit routines
  that change data are not supported yet.

Data Capture exit routines (`EXIT=name`) refuse their database; `EXIT=*` (logging only) is
accepted. Evidence: `oliviadb-dli/tests/exits.rs`, `oliviadb-dli-lib/tests/c_abi.rs`
`index_exit_from_c`.

## C ABI version 12: the AIB

`oliviadb_abi_version()` returns 12. `AIBTDLI` reads and sets the AIB fields at the offsets of
the AIB mask (Application Programming, IMS 15.5, "Specifying the AIB mask", Table 36) and
answers with the AIB return and reason codes of Messages and Codes, Volume 4, IMS 15.5,
chapter 19, "AIB return and reason codes" (page numbers: that manual's PDF). This table is the
one list a host that handles `AIBTDLI` itself should answer by too:

| field | offset | what `AIBTDLI` does | AIBRETRN / AIBREASN | source |
|---|---:|---|---|---|
| AIBID | 0 | must be `DFSAIB` and two blanks, else the call is refused (-1) | not set | AIB mask, Table 36 |
| AIBLEN | 8 | below 128: no call | X'104' / X'228' | PDF p.324 |
| AIBSFUNC | 12 | not blank on a call that takes no subfunction (every call but INQY): no call; INQY's, below | X'104' / X'218' | PDF p.323 |
| AIBRSNM1 | 20 | the PCB name (`IOPCB` for the I/O PCB); not found: no call | X'104' / X'208' | PDF p.322 |
| AIBOALEN | 44 | the I/O area's length; zero or negative on a call that returns data (GU, GHU, GN, GHN, GNP, GHNP): no call | X'104' / X'210' | PDF p.323 |
| AIBOAUSE | 48 | set to the length of the data the call returned (0 for a call that returns none or ends with a status) | | AIB mask, Table 36 |
| AIBRETRN, AIBREASN | 64, 68 | 0/0 for a blank status; any other status: the status is in the PCB, the reason code is left as it was | X'000' / X'000'; X'900' / unchanged | PDF p.338 (0900) |
| AIBERRXT | 72 | not set (the manual ties it to codes OliviaDB does not return) | | |
| AIBRSA1 | 76 | a PCB token, see below | | |

**AIBRSA1 on a 64-bit host.** IMS returns the PCB's address in AIBRSA1, a 4-byte field. A
64-bit host's address does not fit, so OliviaDB returns a token instead: the PCB's number in
the PSB's PCB list plus 1 (the I/O PCB is 1, the first DB PCB 2), a fullword in the program's
byte order. `oliviadb_pcb_address(p, token - 1)` gives the PCB's address; 0 is never a
token. A program that uses AIBRSA1 as an address works only where the host maps it back (a
31-bit run time that keeps PCBs below the line can store the address itself); the token
keeps the field's meaning, "which PCB the call used", on every host.

### INQY

`AIBTDLI` serves INQY (Application Programming APIs, IMS 15.5, "INQY call", printed pages
47-59 and 129-143; codes from Messages and Codes, Volume 4, IMS 15.5, printed pages). In
Rust it is `Program::inquire(sys, sfunc, pcb, io)`, which returns an `Inquiry` (status, the PCB
to write it to, AIBRETRN/AIBREASN, the lengths, AIBRSA1/AIBRSA2); `oliviadb_dli::inqy` has the
ENVIRON layout and `System::environment` the values only the host knows. INQY through the PCB
interface (CBLTDLI and the others) gets AD (p.48).

| subfunction (AIBSFUNC) | PCB (AIBRSNM1) | what OliviaDB returns | source |
|---|---|---|---|
| not in the manual's list | any | X'104'/X'218', no call | 0104/0218, p.315 |
| any but FIND | not the I/O PCB (null: not the I/O PCB or an alternate PCB) | AD in the named PCB, X'900' | Table 22, p.59; AD, p.137-138 |
| ENVIRON, ENVIRON2, PROGRAM | I/O PCB, no I/O area address | X'104'/X'610', no call | 0104/0610, p.320 |
| the same | AIBOALEN zero or negative | X'104'/X'210', no call | 0104/0210, p.315 |
| ENVIRON | I/O PCB | 108 bytes: the table in `oliviadb_dli::inqy` | Table 18, p.50-52 |
| ENVIRON2 | I/O PCB | 160 bytes: ENVIRON's, then ENVIRON2's fields | Table 19, p.52-53 |
| PROGRAM | I/O PCB | the program name (`oliviadb_set_program_name`, else the PSB name), 8 bytes | p.59 |
| ENVIRON, ENVIRON2, PROGRAM | AIBOALEN shorter than the output | the part that fits, AG in the I/O PCB, X'100'/X'00C', AIBOALEN the length returned, AIBOAUSE the length needed | p.48-49; AG, p.139; 0100/000C, p.311 |
| DBQUERY | I/O PCB | NA or blank in each DB PCB (GSAM PCBs are left; DEDB and MSDB are always blank); in the I/O PCB BJ (no DB PCB, or none available), BK (some NA) or blank; X'900' unless blank | p.49 |
| FIND | any named PCB | AIBRSA1 the PCB token (as for every AIB call, above); no PCB is changed | p.55 |
| LERUNOPT | I/O PCB, online | AIBRSA2 0: OliviaDB keeps no Language Environment overrides | p.58, p.143 |
| LERUNOPT | I/O PCB, batch | AD (the manual names the online environments only, p.143; the status is OliviaDB's choice) | p.143 |
| null, MSGINFO | I/O PCB | AQ: both report on messages and destinations, and OliviaDB has no transaction manager | AQ, p.143; p.130 |

NA marks a PCB whose database the host marked unavailable (`oliviadb_set_unavailable`): the
same test that gives a call on the PCB BA (after INIT STATUS GROUPA) or ends the program
U3303. OliviaDB marks a database unavailable as a whole, never for update only, so it does not
return NU. The same statuses come from INIT DBQUERY (with the database organization in each
DB PCB's segment-name field, p.42-43) and are in the masks from the start when a database is
unavailable at schedule ("Automatic INIT DBQUERY", p.43). DBQUERY changes other PCBs' masks
than the one in the call: the library writes them into the masks a host registered with
`oliviadb_register_mask`, else into its own; in Rust they come from
`Program::take_mask_updates` and `Program::write_status`.

### STAT and SNAP

STAT and SNAP on a full-function DB PCB (Application Programming APIs, IMS 15.5, "STAT
call" and "SNAP call", printed pages 66-71; the statistics formats: Application Programming,
IMS 15.5, "Retrieving database statistics: the STAT call", printed pages 139-150). OliviaDB
has one buffer pool, the storage engine's block cache: STAT reports it as the OSAM pool
(DBAS, DBES) and as one VSAM data subpool (VBAS, VBES). Which OliviaDB counter fills which
field is the table at the top of `oliviadb-dli/src/program/stat.rs`; fields without a
counterpart are 0.

| case | OliviaDB |
|---|---|
| DBASF/U/S, DBESF/U/S/O, VBASF/U/S, VBESF/U/S, ` E1 ` with DBESF/O/U | the statistics; unformatted (U) by the manual's word lists, formatted (F, S, O) as records of the documented number and length with OliviaDB's `LABEL value` text (the manual shows them as figures without byte positions) |
| DBES, VBAS, VBES: the second call of a series | the totals (BSIZ `ALL`) and GA; the next call starts over, as does any other call on the PCB |
| a function the manual does not define, ` E1 ` elsewhere | AC |
| the I/O PCB, a GSAM or Fast Path PCB | AD |
| an I/O area below the function's minimum | AO (OliviaDB's choice for a short I/O area) |
| SNAP without an I/O area | AB |
| SNAP | blank; the destination, identification and options (by the LL of Table 26, defaults LOG, NOTGIVEN, YYYN) and OliviaDB's text of the PCB's state are kept for the host (`System::take_snaps`, at most 1000); no SNAP dump is written |

`CBLTDLI` and the other entry points that get addresses only take the I/O area's length from
the stat function (`oliviadb_dli::program::stat_io_len`) and SNAP's from its LL.

## C ABI version 13: callers that do not use the variadic convention

`CBLTDLI`, `CEETDLI`, `ASMTDLI`, `PLITDLI` and `AIBTDLI` are declared variadic, but most
callers of DL/I are not C: a GnuCOBOL `CALL 'CBLTDLI' USING ...` passes its arguments as to a
function with that many parameters. On Linux (x86-64, aarch64) and on macOS x86-64 both kinds
of caller put the arguments in the same registers and stack slots, and the entries stay as
they were. On Apple arm64 they differ (variadic arguments go on the stack, fixed ones in
x0-x7 first), so there:

* `CBLTDLI` and the others take eight fixed parameters and the rest variadically: what a
  caller that does not use the variadic convention passes.
* Each has a plainly variadic twin, `oliviadb_CBLTDLI_va` (and `oliviadb_CEETDLI_va`,
  `oliviadb_ASMTDLI_va`, `oliviadb_PLITDLI_va`, `oliviadb_AIBTDLI_va`; exported on every
  platform), and `oliviadb_dli.h` maps the names to the twins there, so C sources keep calling
  `CBLTDLI(...)`. C programs built for Apple arm64 against an older header must be rebuilt.

The argument count rules do not change (a parmcount first, else `oliviadb_set_argc`, else the
count of a running GnuCOBOL `CALL`, else up to the first NULL), and the library takes no argument past the count they give: an argument
slot a caller did not pass is never read. `oliviadb_abi_version()` returns 13. Tests:
`oliviadb-dli-lib/tests/c_abi.rs` `fixed_arity_callers` (`tests/c/fixed.c`: calls through
fixed-arity prototypes, ten arguments, and the twin) and the GnuCOBOL program of
[DL/I from COBOL, C, Rust, Java and Python](dli-quickstart.md) (`tools/docs-snippets.py`, on Linux and on
Apple arm64).

## C ABI version 14: client mode

Many DL/I programs (GnuCOBOL and C programs, the Rust, Java and Python bindings) and network
clients can work on the same databases at once through one `oliviadb-server`, which holds the
stores and runs the calls (`spec/dli-programs.md`; the server's side: [the network
API](network-api.md), "DL/I programs"). The programs do not change: the library sends their
calls to the server when told to.

The `OLIVIADB_DLI_*` variables below fill every setting the connect options (the JSON object of
`oliviadb_connect`, `Library.connect()` in Python) do not give; an option wins over its variable.

| setting | meaning |
|---|---|
| `OLIVIADB_DLI_SERVER` | `host:port` (the native protocol over TLS, ALPN `oliviadb/1`) or `unix:/path` (a Unix socket of the server's host) |
| `OLIVIADB_DLI_OPEN_TIMEOUT_MS` | how long the open waits for the server's answers to the handshake (default 10000). A socket whose other end is not the DL/I server's client address (the `oliviadb serve --local` socket is) fails the open with the reason instead of waiting |
| `OLIVIADB_DLI_KEY`, `OLIVIADB_DLI_KEY_FILE` | the API key; the file form keeps it out of child processes' environments |
| `OLIVIADB_DLI_CA_FILE`, `OLIVIADB_DLI_SERVER_NAME` | TLS: a CA file instead of the platform's roots; the name the certificate must carry |
| `OLIVIADB_DLI_STORE` | the store, when the server serves several |
| `OLIVIADB_DLI_READ_AHEAD` | the most GN/GNP calls the server may run ahead of a program (default 1024, the window follows the program per PCB; `0` off) |
| `OLIVIADB_DLI_RECORD_PREFETCH` | `0`: never ask for the database record after a GU (default on); also the connect option `record_prefetch` |
| `OLIVIADB_DLI_COMPACT` | `0`: ask for no compact call frames; `1`: ask for them on every connection. Default: on for a connection to another host, off over a Unix socket and to a loopback address (`localhost`, `127.0.0.0/8`, `::1`), where a byte costs nothing and finding the differing bytes costs more than it saves (issue 625). The server must offer `dli_compact`. Also the connect option `compact` |
| `OLIVIADB_DLI_PATTERN` | `0`: learn no call patterns and send none (default on); also the connect option `pattern`; server side `programs.pattern_bytes` (0 off) |
| `OLIVIADB_DLI_DEFER_REPL` | `1`: a REPL right after a successful GHU, GHN or GHNP answers blank at once and is sent with the program's next call, in the same request when that is a GHU, GHN or GHNP on the same PCB (one round trip per record of an update sweep instead of two); also the connect option `defer_repl`. **Off by default, and a change of the REPL's meaning**: the REPL's own status (DA for a changed key field, an abnormal end, a lost connection) comes with the next call, which then answers that status and does not run; a commit point (`oliviadb_sync`), group, INQY or program end sends the REPL first and fails with the status in `oliviadb_last_error`; a backout drops it. Use it only for programs that check the status of a REPL by the status of the call that follows, or not at all, as an adapter batching its UPDATE statements does. **What the manual says, and why it stays opt-in**: IMS's DL/I status code tables (IBM Documentation, IMS 13, "About DL/I status codes", https://www.ibm.com/support/knowledgecenter/SSEPH2_13.1.0/com.ibm.ims13.doc.msgs/compcodes/ims_dlistatuscodestables.htm) list for REPL the codes `DA` (segment key field or nonreplaceable field changed), `RX` (violated replace rule), `DJ` (no preceding successful GHU or GHN call, or an SSA supplied at a level not retrieved), `AM` (call function not compatible with the processing option, segment sensitivity or definition), `AJ`, `AC`, `AU`, and the unavailable-data and lock codes `BA`, `BB`, `BD`; every one is the status of the REPL call itself, which an application tests right after the call. With `defer_repl` the REPL answers blank, so a program that branches on `DA`, `RX` or `AM` of the REPL itself sees them one call late, on a GHU, GHN or GHNP that did not run, and `BA`/`BB`/`BD` of the REPL are not seen where the program expects them. The page gives no timing beyond the call (it says nothing of a status coming later), so the deferred form cannot be claimed to conform: it is an adapter option, not the default. A program whose REPLs cannot fail on those codes (its own key never changes, its PSB allows replace, it holds the segment) loses nothing; for any other the default (one round trip more per REPL) is the DL/I behaviour. |

* `oliviadb_open(dir, sync)` returns a system bound to the server (`dir` and `sync` are not
  used); `oliviadb_connect(address, options)` does the same with an address and a JSON object
  of the settings (`key`, `key_file`, `ca_file`, `server_name`, `store`, `read_ahead`; NULL: the
  environment's). `oliviadb_is_remote(sys)` says which kind a system is. A server that cannot
  be reached, or refuses the credential, fails the open (NULL, the reason in
  `oliviadb_last_error()`); the library never opens the store itself instead.
* `oliviadb_define` and `oliviadb_load_library` check the definitions against the server's
  library: the same source hash, or -1 naming the member. The library keeps the server's
  definitions in memory for what the C ABI works out in the host (mask lengths, SSA and I/O
  area lengths of calls given by address only, the AIB's PCB names).
* Calls, `oliviadb_terminate` (commit), `oliviadb_abort` (back out), `oliviadb_sync`,
  `oliviadb_backout` and `oliviadb_abend_code` behave as in process. A call that needs a lock
  another program holds waits in the server until it is granted (never -3); a deadlock gives
  BC (INIT STATUS GROUPB) or ends the program with U0777 (-2); the server's lock wait limit,
  when set, ends it with U3310 (-2).
* Group commit of sync points, in process and through the server, always on (no switch): a sync
  point writes its unit of work to the log without syncing it and the program keeps its locks;
  one log sync, made without the system's lock, makes every commit written before it durable;
  the call returns, and the locks go, only once its commit is durable. A sync point across
  several stores and the end of a program still sync before they return.
* GN and GNP read ahead (`spec/dli-programs.md` 3.6): after a GN or GNP that returned a
  segment, the server runs the same call again, as many times as the PCB's window says (4 first, growing to 1024 while the program takes every result, shrinking to what a walk used when it stopped early), and sends the results with
  the answer; the program's next identical calls (same PCB, function, SSAs, PCB mask and I/O
  area length) are answered from them without a round trip. Any other call of the program,
  an update among them, ends the read-ahead first, and the server puts the program back to
  the last result it was given. Isolation is as without it: the server takes the locks the
  program's own calls would take and stops at a record another program holds for update or
  an uncommitted insert instead of waiting, so a result is never older than the program's own
  call would see. Another program never waits for a record the program has not reached: when
  it needs one a read-ahead holds (or inserts where its calls looked), the server asks the
  library on a second connection of the same session to take the read-ahead back; a thread of
  the library answers at once with how many results the program was given, and the program
  holds only the record it is on, as without read-ahead. Without that second connection
  nothing is read ahead. PROCOPT=GO, Fast Path, GSAM and POS=M PCBs are not read ahead.
  After a GU followed at once by an unqualified GNP, the GU's answer carries the unqualified
  GNPs under the segment it found, the database record, up to the server's
  `programs.record_prefetch_bytes`; see [fewer round trips](dli-quickstart.md#fewer-round-trips-read-ahead-and-the-whole-record).
  A call pattern the library learned (the same shape of GU, GN and GNP calls on a PCB, again and
  again) is sent with the first call of a repetition and the server runs the rest, up to
  `programs.pattern_bytes`; see the same page.
* **Programs and connections.** Each scheduled program has a connection of its own, two with
  read-ahead, so a call that waits for a lock holds up no other program of the handle, and a
  connection that ends takes only its program with it. A connection whose program ended is kept
  for the next one (up to 8). Count the programs a host has scheduled at once against the
  server's `native_limits.max_connections` (1024) and, over TCP,
  `max_connections_per_address` (256); `read_ahead` 0 halves the number. At the limit nothing
  that worked with one connection fails: the library first gives up read-ahead connections;
  then a thread that already has a program puts the next one on the same connection (there, a
  lock wait between those two programs holds the connection), and another thread's
  `oliviadb_schedule` waits for a connection to be free, at most `schedule_timeout_ms`
  (`OLIVIADB_DLI_SCHEDULE_TIMEOUT_MS`, also a connect option; none by default).
* **Which commit point `oliviadb_outcome` means.** With several programs, take each one's
  `oliviadb_program_id` when you schedule it, and after `OLIVIADB_LOST` ask
  `oliviadb_program_outcome(sys, id)`: it answers for that program alone, also after
  `oliviadb_terminate`. `oliviadb_outcome(sys)` answers for the calling thread's lost commit
  point and returns -1 rather than choose between two programs. Do not treat -1 as "yes".
* Functions that act on the local engine (randomizers, index exits, resolvers, data sets,
  `oliviadb_map_database`, layouts, export and import, replicas, HALDB control, reads at a
  version) return -1 naming the function: the server's configuration holds those.
* `OLIVIADB_LOST` (-5): the connection ended during the call. The server backs the unit of
  work since the last commit point out. When the call was a commit point (CHKP, SYNC,
  `oliviadb_sync`, `oliviadb_terminate`), `oliviadb_outcome(sys)` connects again with the
  program's session and answers 1 when it committed, 0 when it did not (several programs:
  above). The program restarts from its
  last checkpoint (XRST) as after an abnormal end. The library repeats no call by itself.

`oliviadb_abi_version()` returns 14; every function of version 13 keeps its behaviour when no
server is named. Tests: `oliviadb-dli-lib/tests/c_abi_client.rs` (the C programs of
`tests/c` against a server, and the client mode's own cases).

## C ABI version 15: BMPs and the partition order of an exit

* **A program run as a BMP.** `oliviadb_set_bmp(prog, 1)` after `oliviadb_schedule`: the
  program may use DEDBs and MSDBs, and one that ends with Fast Path calls after its last
  sync point ends abnormally (`oliviadb_terminate` returns -1 and `oliviadb_last_error()`
  names U1008; its changes since then are backed out). A program that is neither a BMP nor
  in an online system (`oliviadb_set_online`) is a DB batch program, and IMS gives a DB
  batch program no access to DEDBs or MSDBs (Application Programming, "DB batch
  processing"): its calls on them get AO and `oliviadb_last_error()` says why. Not in
  client mode.
* **The partition order of a selection exit.**
  `oliviadb_register_partition_selector2(sys, name, select, next, ctx)` is
  `oliviadb_register_partition_selector` with a second callback: `next(ctx, id, &next_id)`
  sets the partition processed after partition `id` (asked with 0 for the first) and 0 at
  the end. IMS asks the exit for the first and the next partition, and sequential
  processing visits the partitions in that order (Database Administration, "Partition
  selection using a partition selection exit routine"); with
  `oliviadb_register_partition_selector` they are visited in partition ID order. An order
  that leaves a partition out or names one twice is refused when the database is first
  used.

* **OliviaDB's own randomizing module.** `oliviadb_register_olvhash1(sys, name)` registers
  `OLVHASH1` under `name` (`"*"`: every module not registered by its own name). A DBD whose
  `RMNAME=` module is registered neither way is refused when a program using its database is scheduled.

`oliviadb_abi_version()` returns 15 for these.

## C ABI version 16: the layout of a call site's I/O area

A host that compiles the program knows the record layout of the I/O area at each call site:
the copybook of `CALL 'CBLTDLI' USING function, pcb, io-area` or the `INTO`/`FROM` area of
`EXEC DLI`. It passes it before the call, with the copybook's text:

```c
int64_t n = oliviadb_call_layout(prog, 1 /* database PCB 1 */, json, strlen(json), -1 /* no variant */);
```

`json` is a layout (spec/schema.md 4.1: `node_type` the segment, `length`, `fields` with
`offset`, `length`, `encoding`) whose `source` names the copybook and carries its text:
`{"kind": "copybook", "name": "ACCTREC", "text": "       01 ACCT-REC. ..."}`. The layout is
registered in the database's layout registry (the same layout keeps its number; the text is
kept once, under its SHA-256) and the next call's ISRT or REPL of that segment records it in
the version header, so the change stream, the JSON export and the SQL projection decode that
version with it. The result is the layout's number, or -1 with `oliviadb_last_error()` (no
such PCB, a layout that does not parse or fit the segment, a segment the database does not
have). It works the same in client mode: the server registers the layout (one extra round
trip, before writes only). The registered layouts and their texts are listed by
`GET /v1/admin/layouts` and the `oliviadb layouts` command ([layouts](layouts.md)).

## C ABI version 17: ordered database-call groups

`oliviadb_abi_version()` returns 17. `oliviadb_call_group` sends an ordered group to the DL/I server on one database PCB.
Use it for a run of prepared `ISRT`s or for `REPL`/`DLET` followed by a get hold.
Every member has its own inputs and output status, I/O area and optional PCB mask.
A group stops on its first nonblank status or failure; all returned statuses are available
before the application makes another call. Commit points, program isolation, positioning
and holds are the ordinary calls' rules, not group-level rules.

### Replace a segment and move on in one round trip

A program that replaces the segment it holds and then reads the next one (the loop of a batch
update: `GHN`, change the area, `REPL`, `GHN`, ...) does not need a round trip for the `REPL`: send
the `REPL` and the next hold call as one group with `oliviadb_call_group` (the group of 3.7 of the
DL/I programs specification). The server runs the `REPL` first, keeps the update locks the hold
walk took, and runs the next `GHN` (or `GHU`, `GHNP`) in the same request, so the update costs no
round trip of its own and the program loses nothing it had before:

```c
unsigned char io_next[SEG_LEN];
oliviadb_arg repl_args[1] = { { io_cur, SEG_LEN } };      /* the changed segment, as for REPL */
oliviadb_arg ghn_args[2]  = { { io_next, SEG_LEN }, { ssa, SSA_LEN } };
oliviadb_group_call g[2] = {
    { {'R','E','P','L'}, repl_args, 1, NULL, 0 },
    { {'G','H','N',' '}, ghn_args,  2, NULL, 0 },
};
int n = oliviadb_call_group(prog, 1, pcb, sizeof pcb, g, 2);
/* n < 0: the group or the connection failed (do not send it again). Otherwise g[0].status is the
 * REPL's own status, g[1].status the GHN's. When the REPL's status is not blank, n is 1: the GHN
 * was not run, and g[0].status is what the program sees from its REPL. */
```

Each member keeps its own status code, so a refused `REPL` (`DA`, `DJ`, `AM`, and the like) is
returned as the REPL's status, never as the next call's, and the following call is not run (the
rule of 3.7: a group stops on its first nonblank status). That is the soundness condition; it is
why a `REPL` that "answers blank at once" without being run (`OLIVIADB_DLI_DEFER_REPL`) is off by
default and a group is the way to do this. A group needs client mode and a server that offers
`dli_call_group`; the ordinary calls work as before. The example's behaviour (the `REPL` runs
before the next hold, the update locks are kept, a stopped group does not run what follows) is
tested by `grouped_replace_and_delete_run_before_the_next_hold_without_releasing_update_locks` and
`grouped_load_returns_the_failing_member_and_does_not_run_the_rest`
(`open/crates/oliviadb-server/tests/dli_programs.rs`); the documentation snippet runner builds
`capi.c` in process, where groups do not exist, so this example is not run by it.

## C ABI version 18: a group closed by a commit point

`oliviadb_call_group_sync` is `oliviadb_call_group` for a group of `ISRT`s, one `REPL` or one `DLET`
that is followed by the program's sync point (`oliviadb_sync`), in one request instead of two
(the update loop's `REPL` and sync point cost one round trip, not two). When every member
returned a blank status, the server makes the commit point before it answers, so the log is
durable exactly as after `oliviadb_sync`, and `*committed` is 1. When a member stopped the group
(a nonblank status, an abnormal end) nothing is committed and `*committed` is 0: the program sees
the statuses and decides, as it would after the separate call. A loss of the connection is a commit
point's (`OLIVIADB_LOST`, then `oliviadb_outcome`), and the group is never sent again. The server
must offer `dli_call_group=2` (this version's servers do); an older one is refused before anything is
sent. The wire frames are `DLI_CALL_GROUP_SYNC` and `DLI_GROUP_SYNC_RESULT`
(`spec/dli-programs.md` 3.7).

## C ABI version 19: independent reads over distinct database PCBs

`oliviadb_abi_version()` returns 19. `oliviadb_call_reads` sends 2 to 64
GU, GN or GNP calls, each through its own full-function database PCB (each PCB once, no get-hold),
in one request. Each member carries its PCB number, the PCB's mask and its argument areas. The
server runs them in member order as the ordinary calls: the statuses, positions, locks and waits
are those of the same calls issued one by one, and one member's GE or GB does not stop the others
(an abnormal end or a refusal does, and is the last result). The server must offer
`dli_call_reads=1`; an older one is refused before anything is sent. A loss of the connection
leaves the PCBs' positions unknown: the request is never sent again. The wire frames are
`DLI_CALL_READS` and `DLI_READS_RESULT` (`spec/dli-programs.md` 3.8). Not yet in the Java, Python
or JavaScript bindings.

Use individual calls when the next member's inputs depend on the mutation's feedback,
there is application work between calls, or the program must make a commit point.
The group API requires client mode and a server that negotiates the feature. Group sizes,
response and connection-loss rules are in [DL/I programs §3.7](spec/dli-programs.md#37-ordered-database-call-groups).

## C ABI version 20: replace a whole database in one call

`oliviadb_abi_version()` of 20 or more has them. A host that sets a database to a given content before a
program runs (a test harness seeding it, a reorganisation reloading it) does not delete every
root and insert every segment again: it gives the segments in hierarchic sequence, as
(segment name, segment image), and the library does what `System::replace_records` does in Rust.

```c
int64_t oliviadb_replace_records(oliviadb_system *sys, const char *dbd, size_t count,
                                 const char *const *segments, const unsigned char *const *images,
                                 const size_t *lens, int runtime, int check_only);
int64_t oliviadb_export_records(oliviadb_system *sys, const char *dbd, oliviadb_record_fn fn, void *ctx);
```

`oliviadb_replace_records` validates the whole input first with the database untouched (segment
names, hierarchic sequence, parent types, duplicate keys, secondary index entries); then it removes
the old segments with the index entries they own and writes the new ones in one commit batch. An
error leaves the old content, and a crash leaves the old or the new content, never a mixture. The
keys are rebuilt from the images' sequence fields. The roots need not come in key order: each root's
subtree must be contiguous, parents before children, and the database keeps its segments in key order,
so the result is the same as for input sorted by root key (a repeated root key is refused). With `check_only` non-zero it validates and
writes nothing. It returns the segment count, or -1 with `oliviadb_last_error`. Programs scheduled
on the store may go on: the call holds the system's lock like any other call, and their next call
sees the new content. The batch holds the old keys and the new segments in memory at once.
`oliviadb_export_records` hands each committed segment, in hierarchic sequence, to `fn` (name and
image valid until it returns; a non-zero return stops the walk and fails the call), so
`oliviadb_replace_records(export)` leaves a database as it is. Neither works in client mode. The
Python package binds them as `System.replace_records`, `check_records` and `export_records`
(`oliviadb-dli` with C ABI 20).

## C ABI version 21: unit tests of programs

`oliviadb_test_schedule(dir, library, psb, runtime)`, `oliviadb_test_reset()` and
`oliviadb_test_end()` serve a test framework that runs the program under test in one process, case
after case: schedule once on a store, back out between cases, close at the end. What each does and
a COBOL Check run that uses them: [Unit tests with COBOL Check](cobol-check.md). They are plain
C entries, so a `CALL` from COBOL reaches them like any other; they are not wrapped in the Python and
Java bindings, whose own tests use the engine API.

## C ABI version 22: a program without a PCB list

For a COBOL program whose `PROCEDURE DIVISION` takes no PCB masks (the translator's
`--pcb-from-library`, [Run a DL/I program](dli-run.md#oliviadb-dlipp)). The `CALL 'CBLTDLI'`
interface is unchanged.

* `int oliviadb_program_pcb(const void *number, void **address)`: the address of PCB n (from 1)
  of the current program's PCB list; `number` is a binary fullword in the program's byte order.
  Outside the list, `*address` is NULL and the return is -1 with `oliviadb_last_error()`.
* `int oliviadb_set_pcb_list(prog, io_pcb)`: the host that passes the list says whether number 1
  is the I/O PCB (the default: a BMP, or a PSB with `CMPAT=YES`) or the first database PCB.
  `oliviadb-dlirun` sets it.

## C ABI version 23: who holds the lock

A call that needs a lock another program holds returns -3 (`Status::WAIT`). A host with locks of
its own (rows of another database, records of a file, named resources) has to know **who** holds
it, to see a deadlock that goes through both kinds of lock: program A changed a customer, program
B locked an order in the host and then asked for that customer, and now A asks the host for the
order. OliviaDB sees only B's wait and the host only A's. Cycles among DL/I programs alone need
none of this: the call that would close one ends with `U0777`.

| | |
|---|---|
| `uint64_t oliviadb_program_id(prog)` | the program's number: greater than 0, not reused within the process. 0 is never a program's |
| `int oliviadb_waiting_for(prog, ids, cap)` | the programs that block `prog`'s call that returned -3, as of now. Writes at most `cap` ids and returns how many there are: more than `cap`, ask again with more room. 0: nothing blocks it any more, make the call again. -1: error |

In Rust the same is `Program::id` and `Program::waiting_for(&system)`. No structure changed: a
host that looks the two functions up at run time checks `oliviadb_abi_version() >= 23` first; one
that links them needs a library of that version.

What the answer says:

* It is taken from the lock table at the moment of asking, under its lock, so it never names a
  program that has already released. The holder can change while a program waits: ask again.
* It names the programs that hold a lock the call needs (several when it is shared) **and the
  programs queued before this one** for it, as PostgreSQL's `pg_blocking_pids` does: both keep
  the call waiting.
* A program that makes another call instead of repeating the refused one, or reaches a sync
  point, backs out or ends, gives up its place in the queue and is no longer named. A program that
  neither calls again nor ends keeps its place, later calls do wait behind it, and it is named.
* Only numbers leave: no key, segment name or data.
* Ask from the thread that uses the program, or while no thread is in one of its calls.
* The programs named are those of this system: one process at a time opens a store, so no other
  process holds its locks.

**Client mode** has no such answer, because no call returns -3 there: a call that needs a lock
waits inside the server until it is granted, a deadlock is found or the server's lock wait limit
ends the program (U3310). `oliviadb_waiting_for` returns -1 and says so. A host therefore cannot
see a cycle through its own locks and the server's; set `dli.programs.lock_timeout_s` to end such
a wait.

In Python (`oliviadb-dli`), `schedule` takes the host's own name for a program:

```python
a = system.schedule("CUSTPSB", Runtime.ASCII_BE, owner="A")
b = system.schedule("CUSTPSB", Runtime.ASCII_BE, owner="B")
a.call(1, "GHU", io, [b"CUSTOMER(CUSTNO   =0001)"])
a.call(1, "REPL", io)
try:
    b.call(1, "GHU", io2, [b"CUSTOMER(CUSTNO   =0001)"])
except LockWaitError as e:
    print(e.holders)        # ['A']
print(b.waiting_for())      # ['A'], until A commits or backs out
```

The Java and Node bindings have the same (`LockWaitException.holders()`, `DliProgram.waitingFor()`;
`LockWaitError.holders`, `program.waitingFor()`). From C:

<!-- test: dli/waiting.c -->
```c
#include <stdio.h>
#include <string.h>
#include "oliviadb_dli.h"

static const char *DBD =
    "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=CUSTOMER,PARENT=0,BYTES=8\n"
    "         FIELD NAME=(CUSTNO,SEQ,U),BYTES=4,START=1,TYPE=C\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=CUSTOMER,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=CUSTPSB\n";

/* One call on the database PCB; ssa may be NULL. */
static int call(oliviadb_program *p, const char *func, char *io, const char *ssa) {
    oliviadb_arg args[2] = {{io, 8}, {(void *)ssa, ssa ? strlen(ssa) : 0}};
    return oliviadb_call(p, 1, func, NULL, 0, args, ssa ? 2 : 1);
}

int main(int argc, char **argv) {
    oliviadb_system *sys = oliviadb_open(argv[argc - 1], 1);
    if (!sys || oliviadb_define(sys, DBD, strlen(DBD)) || oliviadb_define(sys, PSB, strlen(PSB))) return 1;
    char io[8], one[] = "CUSTOMER(CUSTNO   =0001)";
    oliviadb_program *load = oliviadb_schedule(sys, "CUSTPSB", OLIVIADB_RUNTIME_ASCII_BE);
    memcpy(io, "0001ADA ", 8);
    call(load, "ISRT", io, "CUSTOMER ");
    oliviadb_terminate(load);

    oliviadb_program *a = oliviadb_schedule(sys, "CUSTPSB", OLIVIADB_RUNTIME_ASCII_BE);
    oliviadb_program *b = oliviadb_schedule(sys, "CUSTPSB", OLIVIADB_RUNTIME_ASCII_BE);
    /* A changes customer 0001; B asks for it and gets -3. */
    call(a, "GHU ", io, one);
    call(a, "REPL", io, NULL);
    int rc = call(b, "GHU ", io, one);
    uint64_t ids[8];
    int n = oliviadb_waiting_for(b, ids, 8);
    printf("B: %d, waits for %d program(s)%s\n", rc, n, n == 1 && ids[0] == oliviadb_program_id(a) ? ": A" : "");
    oliviadb_terminate(a);
    printf("A ended: B waits for %d\n", oliviadb_waiting_for(b, ids, 8));
    printf("B again: %d\n", call(b, "GHU ", io, one));
    oliviadb_terminate(b);
    oliviadb_close(sys);
    return 0;
}
```

<!-- test: dli/waiting.out -->
```text
B: -3, waits for 1 program(s): A
A ended: B waits for 0
B again: 0
```

## C ABI version 24: the commit point of one program

`oliviadb_program_outcome(sys, program)` is for a host bound to a DL/I server with several
programs: it says whether the last commit point of the program with that
`oliviadb_program_id` committed (1), did not (0), or cannot be asked (-1; `OLIVIADB_LOST`
while the server cannot be reached). Take the id after `oliviadb_schedule`:
`oliviadb_terminate` frees the program. A host that looks the function up at run time checks
`oliviadb_abi_version() >= 24` first.

## A DL/I backend interface for an existing runtime

A runtime that already parses `CALL 'CBLTDLI'` and has its own DL/I emulation can switch to
OliviaDB behind one trait-shaped seam:

| runtime event | OliviaDB call |
|---------------|----------|
| job step with a PSB starts | `sys.schedule(psb, runtime)`, `init_mask` for each PCB |
| `CALL 'CBLTDLI'` / `'PLITDLI'` / `'AIBTDLI'` | `prog.call(&mut sys, func, pcb_index, pcb_mask, io_area, ssas)` |
| step ends normally / abends | `prog.terminate(&mut sys)` / `prog.abort()` |
| DBD/PSB libraries | `sys.load_library(dir)` or `define_dbd` / `define_psb` |
| data sets of a database | one `System` directory holds all databases of a key space |

Served: DL/I levels 1 to 5 (calls, command codes C D F L N P Q U V -, path calls, system
service calls CHKP XRST ROLL ROLB ROLS SETS SETU SYNC INIT LOG DEQ, secondary indexes
with PROCSEQ, index databases read as databases, field sensitivity, logical
relationships with logical databases), GSAM and HSAM/SHSAM. Not served yet (the call
returns a status rather than pretending): POS (AD or AJ); GSCD (AD: no IMS control blocks);
GUR (AD through a PCB, AIB X'104'/X'248': no IMS catalog database); INIT VERSION (BF: no
database versioning). See `docs/status.md` and `docs/dli-coverage.md`.

## Interface changes

C ABI 14: additive (client mode: `oliviadb_connect`, `oliviadb_is_remote`, `oliviadb_outcome`,
`OLIVIADB_LOST`); `oliviadb_open` binds to a DL/I server when `OLIVIADB_DLI_SERVER` is set.

C ABI 13: on Apple arm64 `CBLTDLI`, `CEETDLI`, `ASMTDLI`, `PLITDLI` and `AIBTDLI` take calls
that do not use the variadic convention, and C callers reach the variadic twins
`oliviadb_<NAME>_va` through the header: C programs built there against an older header must
be rebuilt. Other platforms: no change.

Since C ABI version 7: dynamic backout off by default (`System::dynamic_backout` false; it was
on), per program (`Program::set_dynamic_backout`); C ABI version 7 `oliviadb_schedule_batch`.

Since L2-L4: C ABI version 2 (above); `Store::bucket` and `Store::key_prefix` return
`Result` (a randomizer can fail); `Randomizer::try_randomize` has a default, so existing
implementations keep compiling; `FnRandomizer` wraps a fallible function.

Since phase 0:

All phase-0 signatures are unchanged. Added: `Program::call_io`, `Program::abend_code`,
`Status::WAIT`, `Status::DEADLOCK`, `Status::RA`, `Status::BC`, `Options::node` and
`Node`; `prog.call(.., PcbRef::Io, ..)` now executes system service calls (phase 0
returned AD); `Program::io_size` now covers a path call through every segment of the
view. C ABI: `oliviadb_abend_code`, return values -2 and -3.
