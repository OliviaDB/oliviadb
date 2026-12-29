<!-- SPDX-License-Identifier: Apache-2.0 -->
# Stage 2: Prepare the target

This stage sets up where the databases will live and who may use them: the software, the way
programs reach the data (in their own process, or through a server), the stores and their
layout, the representation of the data, TLS, one API key per job and the PSBs each job may
schedule. At the end the server of the rehearsal runs, empty, with all of this configured.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-overview.svg"

<figcaption>The library runs a program's calls in its own process, or sends them to oliviadb-server when OLIVIADB_DLI_SERVER names one; the server holds the stores and also serves read views to new applications</figcaption>
</figure>

**You are done when** the configuration is written (the server starts on it at the end of
stage 3, once the definitions and randomizing modules it names are in place), each job
has its own key file, and each principal's grants list exactly the PSBs its JCL schedules.

## 1. Choose how programs reach the data

| | In process | Through `oliviadb-server` |
|---|---|---|
| Like on IMS | a DL/I batch step (DLI region) | BMPs and online programs sharing the databases |
| Who opens the store | the program's process, alone: one opener per store at a time | the server, for every program at once |
| Program isolation, deadlocks | within the process | across programs, as IMS's program isolation; a deadlock ends one program with BC (after INIT STATUS GROUPB) or U0777 |
| Credentials | the file system's permissions on the store | an API key per job, grants per PSB |
| New applications beside the programs | not while the program runs | yes: HTTP, SQL and MCP read views on the same stores |
| Switch | nothing set | `OLIVIADB_DLI_SERVER` |

Most migrations use both: the server for everything that shares data, in-process runs for
large batch steps that own a database while they run (a reload, a nightly sweep with the
server stopped). The same executable does both; stage 5 shows it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, go through the JCL in jcl/ and decide for each DL/I step
    whether it runs in process or through the server (the runbook's Prepare the target page,
    step 1): which databases it updates, what else uses them at that time, how long it runs.
    Write the decision per step into docs/migration-plan.md with the reason.
    ```

## 2. Install

* **A release archive** per platform holds `oliviadb` (the operations command),
  `oliviadb-server`, `liboliviadb_dli` (`.so` on Linux, `.dylib` on macOS) and its header
  `oliviadb_dli.h`, side by side ([run the server](../run.md)). The programs link the library;
  the server runs from the same directory.
* **The container image** runs `oliviadb-server` with the `dli` section set from variables
  (`OLIVIADB_DLI_STORE`, `OLIVIADB_DLI_LIBRARY`, `OLIVIADB_DLI_PROGRAMS` with
  `OLIVIADB_NATIVE=1`, `OLIVIADB_DLI_SOCKET`, `OLIVIADB_DLI_DATABASES`,
  `OLIVIADB_DLI_RUNTIME`, `OLIVIADB_DLI_LOCK_TIMEOUT`; [the container image](../docker.md)).
* **OliviaDB Enterprise** delivers `liboliviadb_dli_enterprise` (the same C ABI, with Fast
  Path, HALDB and the IMS unload readers) and `oliviadb-migrate`, to licensees
  ([OliviaDB Enterprise](../enterprise.md)).

Check the library a program will load: `oliviadb_abi_version()` returns the C ABI version
(18 in this build); a program built for an older version keeps working
([C ABI versions](../integration.md#c-abi-versions)).

## 3. Decide the stores

A **store** is a directory that holds databases. A DL/I system has one store for its catalog
and the databases not placed elsewhere (`dli.store`); a database can be kept in a store of
its own (`dli.databases`, `{"DBD": "directory"}`), with its secondary indexes. A unit of work
that changes several stores commits them as one.

Give a database a store of its own when:

* it is large and you want to back it up, restore it or move it on its own disk;
* a batch step should own it in process while the server keeps serving the others: a store
  has one opener at a time, so the step can take that store and leave the rest to the server
  (stop the server's use of it first);
* it is an HDAM database placed by the installation's randomizing module: the `oliviadb`
  command has no option to register a module, so `oliviadb check`, `extract` and `load` refuse
  such a database (stage 3). In a store of its own it does not stop them on the other stores.

Large databases on IMS are often split into **data set groups** (`DATASET` statements), so a
walk over one segment type reads only its blocks. OliviaDB does the same for HDAM and HIDAM
databases: a DBD's `DATASET` statements define the groups ([storage layout](../storage-layout.md);
when they help and when they cost a read). The layout of a database that holds data cannot change
in place, so decide it before the load.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, propose the store layout for our databases: which stay
    in the system store and which get a store of their own (dli.databases), with the reason
    from the runbook's Prepare the target page, step 3, for each. Put every HDAM database
    placed by an installation module in a store of its own, and give the disk each store
    needs from the sizing of stage 1.
    ```

## 4. Decide the data's representation

Segment bytes are stored as they are loaded; OliviaDB does not convert them. The programs read
them with the character set and byte order they were compiled for, and the server and the
host are told that representation (`runtime`):

| `runtime` (server), `OLIVIADB_RUNTIME_*` (host) | Programs | The data |
|---|---|---|
| `ebcdic` (default), `OLIVIADB_RUNTIME_EBCDIC` | compiled for EBCDIC, big-endian binary: a runtime that keeps the mainframe's program storage | as IMS wrote it, byte for byte |
| `ascii-be`, `OLIVIADB_RUNTIME_ASCII_BE` | ASCII text, big-endian binary (`COMP`): GnuCOBOL's default | converted, field by field, at the load (stage 4) |
| `ascii-le`, `OLIVIADB_RUNTIME_ASCII_LE` | ASCII text, little-endian binary | converted at the load |

One system has one representation. The rehearsal's programs are built with GnuCOBOL, so it
uses `ascii-be` and converts the data in stage 4. Before you choose it for your own system,
read what it does to the order of keys and how code pages are treated.

### What each side sees

**A GnuCOBOL program is an ASCII program.** Data from the mainframe is converted once, at the
load, into an `ascii-be` (or `ascii-le`) system. Programs that keep the mainframe's EBCDIC
storage need an `ebcdic` system. One system has one representation, so the two kinds of
programs cannot share one system.

The same records, with the keys `a1`, `A1`, `ZZ` and `1A`, in an `ebcdic` system and in an
`ascii-be` one:

| Who reads or writes | `ebcdic` | `ascii-be` |
|---|---|---|
| COBOL program (`CBLTDLI`, `EXEC DLI`) | the stored bytes, code page 037: `A1` is `X'C1F1'` | the stored bytes, ASCII and Latin-1 (ISO-8859-1): `A1` is `X'4131'` |
| Its GN order | `a1`, `A1`, `ZZ`, `1A` | `1A`, `A1`, `ZZ`, `a1` |
| HTTP `GET /v1/dli/...` and MCP `dli_read` (read only) | text in UTF-8, in the order `a1`, `A1`, `ZZ`, `1A`; `after` continues in that order | the same text, in the order `1A`, `A1`, `ZZ`, `a1` |
| SQL, `SELECT` without `ORDER BY` | text in UTF-8, in the database's order: `a1`, `A1`, `ZZ`, `1A` | text in UTF-8, in the database's order: `1A`, `A1`, `ZZ`, `a1` |
| SQL `ORDER BY`, `<`, `>`, `BETWEEN`, `min`, `max` | compare the text by code points: `1A`, `A1`, `ZZ`, `a1`, **not the database's order** | the same, which here is the database's order |
| SQL `INSERT` and `UPDATE` ([writes turned on](../sql.md#writes-as-dli-calls)) | UTF-8 in, stored as code page 037; a character 037 does not have, such as `€`, is refused | UTF-8 in, stored as Latin-1; a character Latin-1 does not have is refused |
| Classes of `oliviadb codegen --dbd` | strings; the class converts with code page 037 (`Runtime.EBCDIC`) | strings; Latin-1 (`Runtime.ASCII_BE`) |
| `oliviadb extract`, `bulk export --format ims-unload` | the stored bytes, in the database's order | the stored bytes, in the database's order |
| `bulk export --format ndjson` | text in UTF-8, in the database's order | text in UTF-8, in the database's order |

So in an `ebcdic` system `?after=A1` over HTTP continues with `ZZ` and `1A`, while SQL
`WHERE partno > 'A1'` returns `ZZ` and `a1`. A GnuCOBOL program run with `--runtime ebcdic`
passes its function code in ASCII and gets status `AD` on its first call. HTTP does not write
DL/I databases; programs and SQL do, and each reads what the other wrote. In an `ascii-be`
system a program that puts UTF-8 bytes into a field stores one Latin-1 character per byte, so
HTTP and SQL show two characters where the program meant one.

### Key order: what `ascii-be` changes

OliviaDB keeps keys in the order of their bytes, unless a database is set to [keep EBCDIC
key order](#keep-the-ebcdic-order). EBCDIC puts lower-case letters first, then
upper-case letters, then digits; ASCII puts digits first, then upper-case, then lower-case.
The same four keys, loaded and read in key sequence:

| `runtime` | Order of the keys |
|---|---|
| `ebcdic` (as IMS) | `a1`, `A1`, `ZZ`, `1A` |
| `ascii-be` | `1A`, `A1`, `ZZ`, `a1` |

So with converted data GN and GNP in key sequence, and SSAs with `>`, `>=`, `<` or `<=`, can
return segments in another order, or other segments, than on IMS, **with no status code that
says so**.

* **Keys that keep their order**: purely numeric keys, and keys of upper-case letters `A` to
  `Z` only (padding blanks are lowest in both). Generally, two keys change places only when,
  at the first byte where they differ, they hold characters of two different groups (lower
  case, upper case, digit) or two special or national characters.
* **Keys to check**: letters mixed with digits, upper case mixed with lower case, special or
  national characters, and signed zoned fields declared `TYPE=C`. The last byte of such a
  field is `{`, `A` to `I`, `}` or `J` to `R`, and in ASCII `{` and `}` come after the letters.
* Packed and binary keys keep their bytes, and a key stored as `HIGH-VALUES` or `LOW-VALUES`
  stays the highest or the lowest.
* On HDAM the order of the roots comes from the randomizing routine, which is now given other
  bytes: compare it on its own ([parity](parity.md)), numeric keys included.

What can break: matching a database against files sorted on the mainframe (sequence errors,
unmatched records); programs that check the sequence of what they read; the order of reports
(a control break on a key prefix still groups, because equal prefixes stay together); range
SSAs; and restarts or paging that continue after a key saved under the old order, or that use
`'9999'`, `'ZZZZ'` or the like as an upper limit. [Find the affected fields in your
data](data.md#find-the-fields-whose-order-changes) before you choose. If the order matters,
keep `ebcdic`, which needs programs that keep EBCDIC storage, or [keep the EBCDIC order](#keep-the-ebcdic-order)
of the database's keys, or change the programs and the files together.

**The programs' own comparisons** are a separate matter. GnuCOBOL's
`cobc -fdefault-colseq=EBCDIC` (`oliviadb-cobc` passes `cobc`'s options on) makes a program
compare in EBCDIC order. With GnuCOBOL 3.2.0, `-std=ibm`:

| | without the option | with it |
|---|---|---|
| `IF "A1" < "1A"`, `IF "a1" < "A1"` | false | true |
| `SORT` of the four keys | `1A`, `A1`, `ZZ`, `a1` | `a1`, `A1`, `ZZ`, `1A` |
| `SEARCH ALL` of a table laid out in EBCDIC order | misses entries | finds every entry |
| reading and `START` on an indexed file (BDB handler) | ASCII order | ASCII order, unchanged |

The option does not change the database's order. Use it **together with** [EBCDIC key
order](#keep-the-ebcdic-order): a program built with it then sorts its files in the order it
reads the database in. With only one of the two, do not match files against the database
without checking.

### Keep the EBCDIC order

A database of an `ascii-be` or `ascii-le` system can keep its keys in the order of code page
037, so that GN, GNP and SSAs with `>`, `>=`, `<`, `<=` answer as on IMS. The programs and the
data stay in ASCII. Choose it when the database is loaded, while it is empty:

```sh
oliviadb load --store STORE --lib LIB --ascii --key-order ebcdic --in extract.ndjson
oliviadb bulk load --native-socket SOCKET --job bank1 --format ims-unload --dbd BANK.dbd \
    --in BANK.unl --key-order ebcdic < api-key
```

The command prints the character positions of every key. They come from the DBD: `TYPE=C`
fields (also when `TYPE=` is left out), less every field of type `P`, `X`, `H` or `F` in them.
Only those bytes are ordered as code page 037 orders them; packed and binary parts keep their
order. Check the keys the command names as taken for characters by default or as overlapped.
Which `TYPE=` were left out only the DBD tells, so a schema cannot: `oliviadb schema export`,
which turns DBDs into a schema, names those fields when it writes it.
The positions are stored with the database and stay when the DBD changes.

* It applies to DL/I calls, secondary indexes, SQL (`ORDER BY`, ranges, `min` and `max` of a
  character column) and the listings. In SQL, the result of an expression over a column (a
  function, `||`, a cast to `text`) is ordered by code points, and so is a key with a packed or
  binary field inside it.
* A SQL statement can read databases with and without the option. A comparison of two
  character values is in code page 037 order if either comes from a database with it, and so
  is a sort, `min` or `max` over a column that holds values of both (such as a `CASE`).
  PostgreSQL would refuse such a mix of collations; OliviaDB orders it this way.
* It is for HIDAM, HDAM, HISAM and SHISAM databases. HALDB (PHDAM, PHIDAM), DEDB, MSDB, HSAM,
  SHSAM, GSAM, index and logical DBDs are refused; a logical database takes the order of its
  physical databases.
* It is never changed in place. To change it, or for a database that already holds data:
  unload, then load into an empty database.
* A program with `runtime` `ebcdic` is refused: EBCDIC data is in this order without it.
* An HDAM randomizing routine is given the bytes of the stored key, which are those it is
  given on IMS.
* One letter has no place: U+00FF (`ÿ`, X'DF' in code page 037) has the same ASCII byte as
  HIGH-VALUES and sorts as HIGH-VALUES. `bulk load` of an EBCDIC unload refuses such a key;
  `load` and programs, which see only X'FF', take it as HIGH-VALUES.
* A store with such a database is refused by OliviaDB versions before 0.7.1.

### Code pages

OliviaDB converts EBCDIC code page 037 and no other: `oliviadb bulk convert --runtime
ebcdic` and the generated clients read EBCDIC text as 037. Data in another page (273, 297,
500, 1047, 1140 and so on) loads without an error, and its national and some special
characters come out as other characters. Against 037:

| Page | What reading it as 037 gives |
|---|---|
| 1140 | differs in one byte: the euro sign reads as `¤` |
| 500 | seven characters change places among `[ ] ! \| ^ ¬ ¢` |
| 273 | 22 bytes differ: `Ä` reads as `¢`, `Ö` as `\`, `Ü` as `!`, `ä` as `{`, `ö` as `¦`, `ü` as `}`, `ß` as `~` |

With `runtime` `ebcdic` the bytes are loaded and returned unchanged, so programs see what they
saw; the wrong characters appear where OliviaDB turns the bytes into text. With `ascii-be`
the conversion writes them into the stored data. Such data must therefore be [converted with
the right table](data.md#data-in-another-code-page) first, into single-byte text (Latin-1,
ISO-8859-1) and not UTF-8: `PIC X(n)` holds n bytes, and `Ä` is one byte in Latin-1 and two
in UTF-8. Latin-1 has no euro sign; `bulk convert` refuses it, so decide what replaces it.

To find the page your data is in: look for the `CODEPAGE` option in the COBOL compile
listings, ask which code page the terminal emulators and the text transfers are set to, and
ask the system programmer. Then look at the data itself: names that hold `¢`, `\`, `!`, `{`
or `~` after decoding as 037 point at another page.

## 5. Security

* **TLS.** `tls` names the server's certificate and key (PEM). HTTPS is then served on
  `listen` and the native protocol on `native_listen` (port 7655), both over TLS. Programs on
  other hosts trust it with `OLIVIADB_DLI_CA_FILE` (a CA file) and, when the address is not
  the certificate's name, `OLIVIADB_DLI_SERVER_NAME`. Use your own CA's certificate in
  production; the rehearsal makes a self-signed one.
* **A Unix socket for programs on the server's host** (`dli.programs.unix`): no TLS; its file
  permissions guard it, and the API key is still checked.
* **One API key per job.** `api_keys` holds the SHA-256 of each key (`oliviadb-server
  --hash-key - < key-file`), never the key, with its `tenant`, `principal` and `scopes` (`read` for
  reads, `write` for writes, `admin` for operator work). Programs read the key from a file
  (`OLIVIADB_DLI_KEY_FILE`; it stays out of child processes' environments), readable by the
  job's user only. Keys are replaced without a restart ([rotate keys and
  certificates](../operations.md#rotate-keys-and-certificates)).
* **Grants per PSB.** `dli.programs.grants` maps a tenant's principals to the PSBs they may schedule; a
  principal not named schedules none. The PSB itself is the program's limit, as on IMS:
  `SENSEG`, `SENFLD` and `PROCOPT`.
* **Views for everything that is not a program.** `dli.views` maps a tenant's principal to a view PSB:
  PSBGEN source with read `PROCOPT` and OliviaDB's `ROWS` (which records) and `MASK` (which
  values are masked) statements ([agent PSBs](../agent-data.md#agent-psbs)). Keep view PSBs out
  of the library directory: the library holds what programs schedule, and its parser does not
  take `ROWS` or `MASK` (`PSB line 7: unknown statement ROWS`).
* **Narrower than the PSB.** The standalone DL/I server `oliviadb serve --schema FILE` runs
  each program under a profile of the schema (as `oliviadb schema export` writes them) that may
  take grants away from its PSB, never add; `--environment staging` runs programs under their
  whole PSB and records each call the profile would refuse in the audit log (`--audit FILE`),
  so you can tighten a profile before you enforce it ([programs under access
  profiles](../operations.md#programs-under-access-profiles)). Programs reach `oliviadb serve`
  through its local call path or its Rust client; COBOL hosts with `OLIVIADB_DLI_SERVER` use
  `oliviadb-server`.

## 6. Configure and start the server

The rehearsal's view PSBs: one for the migration team (it loads and unloads both databases,
stage 4) and one for reports (stage 9: parts only, the description masked but its last two
characters).

<!-- test: guide-mainframe/views/OPSVIEW.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PCB   TYPE=DB,DBDNAME=ORDDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ORDER,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=OPSVIEW
         ROWS  DBDNAME=PARTDB,ALL=YES
         ROWS  DBDNAME=ORDDB,ALL=YES
         END
```

<!-- test: guide-mainframe/views/PARTVIEW.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTVIEW
         ROWS  DBDNAME=PARTDB,ALL=YES
         MASK  DBDNAME=PARTDB,SEGMENT=PART,FIELD=DESC,HOW=(PARTIAL,2)
         END
```

`ROWS DBDNAME=...,ALL=YES`: every record of the database (a view without `ROWS` for a database
is refused); `MASK ... HOW=(PARTIAL,2)`: the field shows only its last two characters.

Two small helper files start and stop the server; later stages use them:

<!-- test: guide-mainframe/server-start -->
```sh
# Start oliviadb-server on config.json and wait until it answers (at most 30 seconds).
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null
```

<!-- test: guide-mainframe/server-stop -->
```sh
# Stop the server and wait until it has released the stores.
kill "$(cat oliviadb.pid)"
while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.2; done
```

The certificate, the keys and the configuration:

<!-- test: guide-mainframe/20-target.sh -->
```sh
# The server's certificate (use your own CA's in production).
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
# One API key per job: the migration team, the batch programs, the reports.
(umask 077; for k in migration batch reports; do openssl rand -hex 24 > $k-key; done)
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "native_socket": "ops.sock",
 "dir": "data", "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
  {"sha256": "$(oliviadb-server --hash-key - < migration-key)",
   "tenant": "plant", "principal": "migration", "scopes": ["admin", "read", "write"]},
  {"sha256": "$(oliviadb-server --hash-key - < batch-key)",
   "tenant": "plant", "principal": "batch", "scopes": ["read"]},
  {"sha256": "$(oliviadb-server --hash-key - < reports-key)",
   "tenant": "plant", "principal": "reports", "scopes": ["read"]}],
 "dli": {"store": "plant", "library": "lib", "runtime": "ascii-be",
         "databases": {"ORDDB": "orders"},
         "randomizers": {"ORDRAND": "randomizers/libordrand.so"},
         "views": {"plant": {"migration": "views/OPSVIEW.psb", "reports": "views/PARTVIEW.psb"}},
         "programs": {"unix": "dli.sock", "grants": {"plant": {"batch": ["RPTPSB", "ORDPSB"]}}}}}
EOF2
```

The server starts at the end of stage 3, once the randomizing module it names is built.

Every key of the configuration:

| Key | Here | Meaning |
|---|---|---|
| `listen` | `127.0.0.1:8443` | HTTPS (with `tls`): health, admin, HTTP reads |
| `native_listen` | `127.0.0.1:7655` | the native protocol over TLS: DL/I programs on other hosts |
| `native_socket` | `ops.sock` | the native protocol on a local Unix socket: the bulk loads of stage 4 (`oliviadb bulk`) |
| `dir` | `data` | the server's own data directory (agent memory, native aggregates, keys) |
| `tls.cert`, `tls.key` | | the certificate and its key; without `tls`, plain HTTP on a loopback address only |
| `api_keys[]` | | `sha256` of the key, `tenant`, `principal` (what grants and views name), `scopes` |
| `dli.store` | `plant` | the DL/I system's store, held by the server while it runs |
| `dli.library` | `lib` | the DBD and PSB sources |
| `dli.runtime` | `ascii-be` | the data's representation (step 4) |
| `dli.databases` | `{"ORDDB": "orders"}` | databases in stores of their own (step 3) |
| `dli.randomizers` | `{"ORDRAND": "randomizers/libordrand.so"}` | the randomizing modules of HDAM databases, by the module name of `RMNAME=` (stage 3); paths are relative to the configuration file |
| `dli.views` | | tenant and principal to view PSB: reads over HTTP, the native protocol, SQL and MCP, and the operator's bulk loads |
| `dli.programs.unix` | `dli.sock` | a Unix socket for programs on this host |
| `dli.programs.grants` | `{"acme": {"batch": [...]}}` | tenant and principal to the PSBs it may schedule |
| `dli.programs.lock_timeout_s` | off | a call that waited this long ends its program with U3310, backed out; without it a call waits until granted or a deadlock is found |
| `dli.programs.record_prefetch_bytes`, `pattern_bytes` | 262144 each | read-ahead limits (stage 8); `0` turns each off |

**What success looks like** (at the end of stage 3): `{"status":"ok"}` from `/readyz`, and
the first lines of `server.log` name the databases it holds (`DL/I databases, read only, held
exclusively: ORDDB, PARTDB`; read only for HTTP readers, while programs update them through
`programs`). **If it does not start**, the last line of `server.log` names the cause: a store
another process holds (`store DIR is open in process PID`; stop that process), a member of the
library that does not parse (with the line), a view PSB in the library (step 5), an HDAM module
without a randomizer entry (stage 3), a certificate file that cannot be read.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write the oliviadb-server configuration for our DL/I
    migration from the runbook's Prepare the target page: TLS with the certificate in
    certs/, the stores from docs/migration-plan.md, runtime as we decided, one API key per
    job of jcl/ (key files mode 0600, only hashes in the configuration), grants listing exactly
    the PSBs each job schedules, one view PSB for the migration team outside lib/. Start it,
    show /readyz and the databases it holds, and stop it.
    ```

Next: [stage 3, import the definitions](definitions.md).
