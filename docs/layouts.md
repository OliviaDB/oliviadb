<!-- SPDX-License-Identifier: Apache-2.0 -->
# Layouts

A layout says how the bytes of a record are laid out: which field sits at which offset, how
long it is, how it is encoded (text in a code page, packed decimal, binary, floating point).
OliviaDB keeps the layouts of your data in a registry inside the database, each with the
sources it came from: the COBOL copybook, the Java class, the schema declaration, and the text
of that source. Every stored version of a record names the layout its writer used, so the
change stream, the JSON export and the SQL projection decode old and new versions correctly.

You never register a layout by hand. The programs and clients that use the data register it
when they first use it:

* a host that compiles COBOL programs (`CALL 'CBLTDLI' USING ... io-area`, `EXEC DLI INTO`)
  gives the layout of the I/O area at each call site, with the copybook's text;
* the semantic catalog registers the copybook layouts it binds to DL/I calls
  ([semantic catalog](semantic-catalog.md));
* the Java DL/I mapping registers the layout of each mapped class;
* a server with a schema registers each aggregate's layout with its declaration.

Use the registry when you want to know which layouts a database holds and where they came
from, or when a program needs a copybook for data it did not write.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/layouts.svg"

<figcaption>Programs, a host's call sites, the Java mapping and the native schema register layouts with their source texts; the registry keeps them in the database; the admin API and oliviadb layouts list and show them and write a COBOL copybook from one</figcaption>
</figure>

## Turn it on and off

| What | On | Off |
|---|---|---|
| The registry | always: it is part of every store | it cannot be turned off; a store made before layouts existed keeps its format and records no layouts |
| Registration on a node | on | `oliviadb_set_layout_registration(sys, 0)` (C ABI): the node writes with the layouts it has and refuses new ones; a standby of an HA pair refuses always |
| A call site's layout | the host calls `oliviadb_call_layout` before the call | the host does not call it: the write records the program's binding or the segment's default |
| Reading over the network API | an API key with the `admin` scope: `GET /v1/admin/layouts`, the console's Layouts tab | keys without `admin` get 403 |
| Reading a store directly | `oliviadb layouts list`, `show`, `copybook` with `--store DIR --lib DIR` | |

## Read the registry of a server

This example starts a network server with a one-aggregate schema, writes one customer (the
server registers the aggregate's layout when it first writes it), lists the registry over the
admin API and writes a copybook from the layout. Every block runs in CI, in order, in one
directory (`tools/docs-snippets.py`, group `guide-layouts`), with `oliviadb-server` and
`oliviadb` on `PATH`.

<!-- test: guide-layouts/01-server.sh -->
```sh
cat > shop.olv <<'OLV'
schema shop version 1
aggregate Customer {
  key id: string(8)
  name: string(20)
  balance: decimal(9,2)
  visits: int32
}
profile ops for service "ops" {
  get Customer/{id}
  insert Customer
}
OLV
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "dir": "data", "schema": "shop.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)", "tenant": "shop",
               "principal": "ops", "scopes": ["read", "write", "admin"]}]}
EOF2
oliviadb-server --config config.json > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz > /dev/null; do sleep 0.2; done
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  -H 'content-type: application/json' -X POST https://localhost:8443/v1/aggregates/Customer/C1 \
  -d '{"fields": {"name": "Ada", "balance": "10.50", "visits": 3}}' > /dev/null
```

The registry now holds the customer's layout: 29 bytes (the name, 20; the balance, packed in
5; the visit count, 4), its source the aggregate's declaration in the schema language:

<!-- test: guide-layouts/02-list.sh -->
```sh
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  https://localhost:8443/v1/admin/layouts > layouts.json
python3 -c 'import json; l = json.load(open("layouts.json"))["layouts"][0]
print(l["node_type"], l["length"], l["number"], [s["kind"] for s in l["sources"]])'
```

<!-- test: guide-layouts/02-list.out -->
```text
Customer 29 1 ['dsl']
```

`GET /v1/admin/layouts/{id}` gives one layout with its fields and the source texts. From it,
`oliviadb layouts copybook` writes the COBOL record a program would use for these bytes:

<!-- test: guide-layouts/03-copybook.sh -->
```sh
ID=$(python3 -c 'import json; print(json.load(open("layouts.json"))["layouts"][0]["id"])')
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  "https://localhost:8443/v1/admin/layouts/$ID" > customer.json
oliviadb layouts copybook --from customer.json --out CUSTOMER.cpy
sed -n '/ 01 /,$p' CUSTOMER.cpy
```

<!-- test: guide-layouts/03-copybook.out -->
```text
       01  CUSTOMER.
           05  CUSTOMER-NAME PIC X(20).
           05  CUSTOMER-BALANCE PIC S9(7)V9(2) COMP-3.
           05  CUSTOMER-VISITS PIC S9(9) COMP-5.
```

Stop the server with `kill $(cat oliviadb.pid)`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, list the layouts our OliviaDB server holds (GET
    /v1/admin/layouts with the admin key in ADMIN_KEY), say for each segment or aggregate which
    sources registered it and whether their texts are kept, and write a COBOL copybook for each
    layout of database PARTDB with oliviadb layouts copybook into copy/.
    ```

## A host's call sites

A host that compiles COBOL (or PL/I) programs and runs their DL/I calls through
`liboliviadb_dli` knows, at each call, the record the I/O area is described by. Before the call
it passes that layout and the copybook's text:

```c
/* json: {"node_type": "ACCT", "length": 16, "fields": [...],
          "source": {"kind": "copybook", "name": "ACCTREC", "text": "       01 ACCT-REC. ..."}} */
int64_t n = oliviadb_call_layout(prog, 1, json, strlen(json), -1);
CBLTDLI(isrt, pcb, io_area, acct_ssa, NULL);
```

The layout is registered in the registry of the PCB's database (the same layout keeps its
number; the copybook's text is kept once) and the ISRT records it in the stored version. It
works the same when the library runs in client mode against a server: the server registers it,
and the library sends it again only before a call that writes. The exact rules are in
[embedding the DL/I layer](integration.md), "C ABI version 16".

Against a server, a PCB that cannot change data (PROCOPT without A, I, R, D and L) or a key
without the write scope stores no layout: the call answers 0 and the program goes on, since a
layout only says what ISRT and REPL record. The registry of a database takes at most 4096 layouts
from call sites; a new one past that is refused (-1, `oliviadb_last_error` says so), and a layout
that is there keeps its number.

Nothing removes a layout from the registry, so a full database stays full. As the operator, find
the program that sends layouts that keep changing (`oliviadb layouts list` shows them), and fix
it or take the write scope from its key. The layouts that are stored keep their numbers, and data
calls go on; only new layouts from call sites are no longer recorded.

The Java DL/I API calls the same function through its JNI binding (`Native.callLayout`, the
same arguments), so a Java host gives a call site's layout as a C host does.

## Read a store directly

On the machine that holds a DL/I store, without a server:

```sh
oliviadb layouts list --store data/store --lib lib
oliviadb layouts show ID --store data/store --lib lib
oliviadb layouts copybook ID --store data/store --lib lib --out copy/ACCT.cpy
```

`list` prints a line per layout (the store's registry, its number, database, segment, length,
the start of its id, its sources; `--json` for all of it), `show` one layout with its source
texts, `copybook` the COBOL record. A layout is named by its id or by the first characters of
it (at least 8) when they name one layout. `--online` reads a snapshot of a store in use;
`--at VERSION` reads the registry as it was at that version.

## Reference

**The registry.** Content-addressed: a layout's id is the SHA-256 of its canonical JSON without
its sources, so registering the same layout twice gives the same entry; each layout also has a
small number per store, from 1, which stored versions carry. Sources (`kind`, `name`, and the
digest of the text when a text was given) are kept per layout; a text at most 1 MiB, kept once
under its SHA-256 however many sources name it. The registry is part of the store: backed up,
replicated and read as of a version like the data (spec/schema.md 4.2).

**The copybook.** One 01 record named after the segment or aggregate, a 05 item per field in
offset order, `FILLER` for the bytes no field describes. Names are upper-cased, `_` becomes
`-`, and each is prefixed with the record's name (so a field named `COUNT`, a COBOL reserved
word, becomes `CUSTOMER-COUNT`). The rules are the Enterprise COBOL V6.3 Language
Reference's (SC27-8713-02, "COBOL words" and "Computational items"):

| Field encoding | COBOL item |
|---|---|
| `char(N)` (text in code page N), `bytes` | `PIC X(length)` (the bytes as they are stored: `char(1208)` text is UTF-8) |
| `zoned` | `PIC S9(i)V9(s)`: one digit a byte |
| `packed` | `PIC S9(i)V9(s) COMP-3`: two digits a byte, the last half byte the sign |
| `binary-be` of 2, 4, 8 bytes | `PIC S9(4)`, `S9(9)`, `S9(18) COMP-5` (`9(...)` when unsigned): COMP-5 holds every value of those bytes |
| `float-hex` of 4, 8 bytes | `COMP-1`, `COMP-2` |

Refused, with the field named: little-endian binary and IEEE floating point (Enterprise COBOL
has no usage for them), binary of another length, more than 31 digits, overlapping fields, a
name that makes no COBOL word or one longer than 30 characters, REDEFINES variants (not
generated yet) and the variable-length tail of a native layout (`text`, `ref` fields).

**Where it is tested.** `oliviadb-core` `copybook` tests (the Language Reference's sizes),
`oliviadb-ops/tests/layouts.rs` (the command), `oliviadb-server/tests/layouts.rs` (the admin
API), `oliviadb-server/tests/dli_programs.rs` and `oliviadb-dli-lib/tests/c_abi_client.rs` (call
sites, in process and in client mode), and this page's examples.
