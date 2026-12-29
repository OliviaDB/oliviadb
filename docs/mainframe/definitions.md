<!-- SPDX-License-Identifier: Apache-2.0 -->
# Stage 3: Import the definitions

On IMS, DBDGEN and PSBGEN turn the sources into control blocks, and ACBGEN joins them. In
OliviaDB there is no generation step: the DL/I layer reads the DBDGEN and PSBGEN sources from
the library directory whenever a store is opened or a program scheduled. Importing the
definitions therefore means three things: the library holds every member the programs need,
every member parses, and every randomizing module an HDAM database names is registered.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/ims-to-aggregate.svg"

<figcaption>IMS segments become node types of an aggregate: the DBD's hierarchy is the aggregate's, the PSB's sensitivity is the profile's</figcaption>
</figure>

**You are done when** `oliviadb schema export` reads the whole library (stage 1, step 3), the
server starts on it and names every database it holds, and every HDAM database has its
module registered or a recorded decision to accept OliviaDB's order of roots.

## 1. The library

`lib/` holds one `NAME.dbd` per DBD and one `NAME.psb` per PSB, as the members are on the
mainframe. A program's PSB needs every DBD it names, and every DBD those name in turn: the
index databases of its secondary indexes (`LCHILD` and `XDFLD`), the logical parents and
children of its logical relationships, the physical databases a logical DBD is built from. A
member that is missing is reported when the database is first opened or the PSB scheduled,
naming it.

A sparse secondary index (`NULLVAL=` on one character search field) is exported with the matching
`where` condition; `EXTRTN=` exit routines are kept for the DL/I engine and refused for a native
index ([Indexes](../indexes.md)).

The server reads the library when it starts, and an in-process host when it calls
`oliviadb_load_library`. A changed member takes effect at the next start of the server (or
run of the program). A DBD whose segment layout changes (lengths, sequence fields) needs its
database unloaded and reloaded, as on IMS.

What OliviaDB made of the library, in the schema language (the form new applications and
profiles are written in):

<!-- test: guide-mainframe/31-schema.sh -->
```sh
oliviadb schema export --lib lib --name plant
```

Each DBD is an `aggregate` with its segments as node types and its sequence fields as keys,
kept as their bytes (`format 1`: compared as DL/I compares them); each PSB is a `profile ...
for program "PSB"` with one grant per call its PROCOPT allows. Every attribute without a place
in the schema language is kept in `ims {...}` members. A full example with every line
explained is on the [DL/I start page](../dli-quickstart.md#1-the-database-and-the-psb).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, check that lib/ is complete: for every PSB, every DBD
    it names and every DBD those name (index databases, logical parents and children, the
    sources of logical DBDs) must be in lib/. List what is missing per PSB, then run
    oliviadb schema export --lib lib and tell me for each PSB which segments and calls it
    grants.
    ```

## 2. Randomizing routines

On IMS, an HDAM (and PHDAM) database places its roots with the randomizing module its DBD
names in `RMNAME=`: the module turns a root key into a block and a root anchor point. The order
an unqualified GN visits the roots in is that placement's order: by block, then anchor point,
then key. OliviaDB does not include or imitate any vendor's module, so a DBD that names a
module is refused until the module is registered, before any call:

```text
invalid: DBD ORDDB: randomizing module ORDRAND is not registered: register the installation's module under that name (or OLVHASH1 under "*" to accept a different order of roots)
```

You have three choices per module:

| Choice | How | What programs see |
|---|---|---|
| **The installation's own routine, rewritten** from its source in C or Rust | a shared library that exports `oliviadb_randomizer`, registered by module name | the same root order as on IMS, if it computes the same block and anchor point for every key |
| **The original load module**, run by a host that executes mainframe object code | the host registers a callback (`oliviadb_register_randomizer2`) that calls the module | the same root order as on IMS |
| **OliviaDB's own order** | register `OLVHASH1` under `*` | everything as on IMS except the order of roots in an unqualified GN (a GU by key, the dependents' order and a GN qualified on the root key do not depend on it) |

A vendor-supplied module is used as itself, through a host that runs it; it is never rebuilt
from its tables or by probing it. Programs that read an HDAM database from start to end with
unqualified GN and depend on that order (a report that prints in that order, a program that
stops at a key) need one of the first two choices.

The function the shared library exports:

```c
int oliviadb_randomizer(void *ctx, const char *module, const unsigned char *key, size_t len,
                        const oliviadb_rmname *rm, uint32_t *block, uint32_t *anchor);
```

* `ctx` is NULL; `module` is the module name of the DBD's `RMNAME=`; `key` and `len` the root's
  sequence field.
* `rm` holds the `RMNAME=` parameters: `anchors` (root anchor points per block), `blocks`
  (blocks in the root addressable area), `bytes`.
* The function sets `block` and `anchor`, both counted from 1, and returns 0; any other return
  is a failure, and the call that needed the placement gets AO.

The rehearsal's module, `ORDRAND`, rewritten from what its source does:

<!-- test: guide-mainframe/randomizers/ordrand.c -->
```c
/* ORDRAND, the installation's randomizing module for ORDDB, rewritten in C from its own
 * source: the order number's digits as a number n; block 1 + n mod blocks, root anchor
 * point 1 + (n / blocks) mod anchors. The low half of each byte is the digit, in EBCDIC
 * (X'F0' to X'F9') and in ASCII (X'30' to X'39') alike. */
#include <stddef.h>
#include <stdint.h>
#include "oliviadb_dli.h"

int oliviadb_randomizer(void *ctx, const char *module, const unsigned char *key, size_t len,
                        const oliviadb_rmname *rm, uint32_t *block, uint32_t *anchor) {
    (void)ctx;
    (void)module;
    uint64_t n = 0;
    for (size_t i = 0; i < len; i++) {
        unsigned d = key[i] & 0x0F;
        if (d > 9) return 1; /* not a digit: the call gets AO */
        n = n * 10 + d;
    }
    *block = 1 + (uint32_t)(n % rm->blocks);
    *anchor = 1 + (uint32_t)((n / rm->blocks) % rm->anchors);
    return 0;
}
```

Where to register a module:

| Where | Setting |
|---|---|
| `oliviadb-server` | `dli.randomizers`: `{"ORDRAND": "randomizers/libordrand.so"}`; `"*"` for every module not named; `"OLVHASH1"` in place of a path for OliviaDB's order. A library that cannot be loaded stops the server from starting |
| `oliviadb serve` (the standalone DL/I server) | `--randomizer ORDRAND=randomizers/libordrand.so`, repeatable; `--randomizer '*=OLVHASH1'` |
| A host in process (C) | `oliviadb_register_randomizer2(sys, "ORDRAND", fn, ctx)`, or `oliviadb_register_olvhash1(sys, "*")`, before the database is first used |
| A host in process (Rust) | `sys.randomizers.register("ORDRAND", Arc::new(MyRandomizer))` |
| The `oliviadb` command (`check`, `extract`, `load`, `restore --lib`) | none: it cannot register a module, so it refuses the database. Keep such a database in a store of its own (stage 2) and load, unload and verify it through the server (stage 4) |

Details and the order `OLVHASH1` gives: [HDAM and PHDAM root
order](../integration.md#hdam-and-phdam-root-order-your-own-randomizing-routine).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, list every RMNAME= module of our DBDs. For each one whose
    source is in randomizers/, rewrite it in C as a shared library exporting
    oliviadb_randomizer (the runbook's Import the definitions page, step 2), build it, and
    write a test that compares its block and anchor point with the values the IMS routine
    gives for the keys in ims/randkeys.txt. For each module without source, tell me which of
    the three choices of the page we have. Do not reconstruct a vendor's module.
    ```

## 3. Build the modules and start the server

The rehearsal builds `ORDRAND`, shows that the `oliviadb` command refuses the HDAM database
without it, and starts the server of stage 2, which registers it:

<!-- test: guide-mainframe/30-definitions.sh -->
```sh
# The installation's randomizing module, built as a shared library.
cc -shared -fPIC -o randomizers/libordrand.so randomizers/ordrand.c -I "$OLIVIADB_HOME"
# The oliviadb command cannot register a module: it refuses the HDAM database, naming it.
printf '%s\n' '{"oliviadb_extract":1,"dbd":"ORDDB"}' > empty.txt
if oliviadb load --store scratch --lib lib --in empty.txt 2> refused.txt; then exit 1; fi
cat refused.txt
# The server registers it (dli.randomizers) and serves every database of the library.
sh server-start
grep 'held exclusively' server.log
curl -fsS --cacert server.pem https://localhost:8443/readyz; echo
```

<!-- test: guide-mainframe/30-definitions.out -->
```text
oliviadb load: DBD ORDDB: randomizing module ORDRAND is not registered: register the installation's module under that name (or OLVHASH1 under "*" to accept a different order of roots); give it with --randomizer NAME=LIB or OLIVIADB_DLI_RANDOMIZERS
oliviadb-server DL/I databases, read only, held exclusively: ORDDB, PARTDB
{"status":"ok"}
```

* `cc -shared -fPIC`: a shared library; `-I "$OLIVIADB_HOME"` finds `oliviadb_dli.h`. On Linux
  and macOS alike the server loads it by the path in its configuration.
* The `oliviadb load` of an empty extract fails (exit status 3) with the message above: the
  refusal comes before any data is read.
* `held exclusively: ORDDB, PARTDB`: the server opened both databases, the HDAM one with its
  module. It holds their stores until it stops.

**If it fails**: `randomizing module X is not registered` names a module with no entry in
`dli.randomizers`; a message about the library file names a path that does not exist or a
library that does not export `oliviadb_randomizer`; `DBD line N` or `PSB line N` names a
member that does not parse (stage 1, step 3).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, build every randomizing module in randomizers/ as a
    shared library, add each to dli.randomizers in the server configuration under its RMNAME=
    name, start the server and show that its log names every database of lib/ as held. Then
    stop it. If a module is refused or the server does not start, show me the message and
    the member or file it names.
    ```

Next: [stage 4, move the data](data.md).
