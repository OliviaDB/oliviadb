<!-- SPDX-License-Identifier: Apache-2.0 -->
# The SQL projection

The SQL projection shows the data of an OliviaDB store as SQL tables, served over the
PostgreSQL protocol: read-only, unless the server turns on
[writes as DL/I calls](#writes-as-dli-calls) for data described by a DBD/PSB. `psql`, JDBC (pgJDBC), ODBC and BI tools connect to it as to a PostgreSQL
server, with no driver of OliviaDB's own. Each node type is a table, each field a column, and a
child's table carries its parents' keys, so a report joins the hierarchy as it would join
relational tables.

There is one engine and one storage model; what differs is how the data is described, and the
projection serves both kinds:

| The data is described by | Tables show | The user's profile is | The projection runs in |
|---|---|---|---|
| a **DBD and PSB** (IMS segments, bytes as IMS wrote them) | segment types; columns from the layout (copybook, DBD fields) | an agent PSB (SENSEG, SENFLD, ROWS, MASK) | the network server that runs the DL/I programs, `oliviadb-server` with its `dli` and `sql` sections ([beside DL/I programs](#beside-dli-programs)); `oliviadb-sql-server` beside a store no program holds; or `oliviadb-ha-node --sql` |
| an **OliviaDB schema** (DDL, the `.olv` language) | aggregate node types; typed columns from the schema | the schema's access profile for the user's principal (grants, `fields`, `except`, `rows`, `mask`, `pii masked`) | the network server, `oliviadb-server`, with its `sql` section |

Use it when:

* analysts and BI tools need reports on the data;
* you check a migration: count and compare records with SQL instead of a program;
* a team that knows SQL needs to read the data without learning DL/I calls or the network API.

By default it does not write. Programs and applications change the data; `INSERT`, `UPDATE`,
`DELETE` and DDL are refused. For data described by a DBD/PSB, a server can be switched to take
`INSERT`, `UPDATE` and `DELETE` as DL/I calls, for test data, small corrections and migration
checks ([writes as DL/I calls](#writes-as-dli-calls)). Each user sees only what its profile
grants: node types, fields, rows, masked values.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/sql.svg"

<figcaption>Programs and applications write one store; one SQL projection serves it read only over the PostgreSQL protocol, data described by a DBD/PSB and data described by an OliviaDB schema alike, each user seeing only what its profile grants</figcaption>
</figure>

## Turn it on and off

Inside the network server, `oliviadb-server`, the projection is on while the server's
configuration has an `sql` section, off without one: for data described by an OliviaDB schema
([below](#data-described-by-an-oliviadb-schema)) and for the databases of its `dli` section,
which the DL/I programs use at the same time ([beside DL/I programs](#beside-dli-programs)).
For a store that no server holds, the projection is a server of its own, `oliviadb-sql-server
--config FILE`; it is on while that process runs.

| Where | On | Off |
|---|---|---|
| The network server (schema-described data, and DBD/PSB-described data beside DL/I programs) | `"sql": {"listen": "127.0.0.1:5433", "users": [...]}` in `config.json` | leave out `sql` |
| One machine | run `oliviadb-sql-server --config sql.json` (the file below) | stop the process |
| The container image | on with the demo or custom SQL paths: port 5432, the demo bank's databases (`OLIVIADB_REPLICA`, `OLIVIADB_LIBRARY` and `OLIVIADB_AGENT_PSB` choose others), user `OLIVIADB_SQL_USER` (default `oliviadb`) with the password `OLIVIADB_SQL_PASSWORD` or the generated `/data/sql-password` | `OLIVIADB_SQL=0` ([the container image](docker.md)) |
| An HA pair (Enterprise) | `oliviadb-ha-node ... --sql sql.json` on each node: the standby serves, the primary refuses sessions while it has a standby | leave out `--sql` |

The configuration file of `oliviadb-sql-server` is JSON; paths in it are relative to the file. An
unknown key at the top level or in an entry of `users` is named in a warning at start (never its
value) and ignored in 0.7.1; from 0.7.2 such a configuration is refused:

| Key | Meaning | Default |
|---|---|---|
| `listen` | the address of the PostgreSQL protocol | `127.0.0.1:5432` |
| `replica`, `library` | the store that holds the databases; the directory of their DBD sources | required |
| `databases` | the DBDs served | those the users' PSBs name |
| `users` | each `{"name", "password", "psb", "attrs", "scan_rows", "timeout_ms", "profile"}`: the password as a SCRAM-SHA-256 verifier (`oliviadb-sql-server --scram`, below; `plain:<password>`, the password in clear text in the file, is for tests), the profile PSB, the user's attributes for row rules (`$USER.<attribute>`), the user's [limits](#limits), and `"profile": true` to grant `EXPLAIN` (default `false`) | required |
| `tls` | `{"cert", "key"}` (PEM files): TLS for clients that ask for it | none |
| `require_tls` | refuse a connection that has not negotiated TLS (SQLSTATE 28000, before any password exchange): libpq's `sslmode=disable`, or a negotiation stripped on the way, cannot carry query results in clear. `false` admits plaintext beside TLS | `true` when `tls` is set; `true` without `tls` is refused at start |
| `require_tls13` | take TLS 1.3 only (below) | `false`: TLS 1.3 and 1.2 |
| `key_file` | 32 bytes: the key of TOKEN masks (the agent API's key file gives the same tokens) | a new random key at each start |
| `max_connections`, `max_connections_per_address` | sessions in all (one more is refused with SQLSTATE 53300), and from one client address | 100; 0 (no limit per address) |
| `max_unauthenticated_per_address` | a fixed limit of connections from one client address that have not authenticated yet; one more is refused with SQLSTATE 53300. Without it, connections that have not authenticated may take three quarters of `max_connections`; with all of those taken, a newcomer waits up to 2 s for one before it is refused, and after 1 s one from another address takes the oldest place of the address that holds the most | 0 (no limit) |
| `statement_memory_bytes`, `sql_memory_bytes` | memory one statement holds while it runs (joined rows, derived tables, sort, group and DISTINCT keys, and the values its expressions build), and all statements of the process together; more is refused with SQLSTATE 53200 (a statement that holds less than 4 MiB is never refused because of the others) | 536870912 (512 MiB); 1073741824 (1 GiB) |
| `auth_timeout_ms`, `idle_timeout_ms` | time a client has to authenticate; time an authenticated session may stay idle | 60 000; 0 (no limit) |

**Sizing the memory limits.** A statement holds roughly, for every row it joins, sorts or
groups, 24 bytes, plus 48 bytes and the text of every column of the row; a sort and a
projection hold the row a second time. With the default 512 MiB, a `count(*)`, a `GROUP BY`,
a `DISTINCT` or an `ORDER BY` of one column over a million rows of four short columns runs;
an `ORDER BY` of every column of them needs about 1 GiB (such a scan also needs the user's
`scan_rows` above its default of 100,000). The limit counts what statements hold, not
the process: at the peak the process can use about twice `sql_memory_bytes` (measured 1.79 GiB under
the default 1 GiB, nearly all anonymous memory, Debian 13 image), so plan a container's memory limit as
that plus the block cache and the rest of the server. After a statement that held more than 64 MiB,
`oliviadb-server` gives the free memory back to the system. When a statement is refused
with SQLSTATE 53200, the message names the setting to raise.

**Upgrading.** Releases before this limit ran a statement however much memory it took. After
the upgrade, a statement that needs more than the limit is refused with SQLSTATE 53200.

`OLIVIADB_SQL_LOG=1` in the environment logs statements and errors on standard error,
one line each (`0` or unset: no log; another value is refused at start). The literals of a statement
are in the log.

## A first session

This session serves the parts database, described by a DBD, of [the DL/I start page](dli-quickstart.md) to a
reporting user. Every block runs in CI, in order, in one directory (`tools/docs-snippets.py`,
group `guide-sql`), with `oliviadb`, `oliviadb-sql-server` and `psql` on `PATH`.

The database's DBD, in the file `lib/PARTDB.dbd`: a `PART` root keyed by part number, with `STOCK` children keyed
by location.

<!-- test: guide-sql/lib/PARTDB.dbd -->
```text
         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1
         FIELD NAME=DESC,BYTES=14,START=7
         SEGM  NAME=STOCK,PARENT=PART,BYTES=10
         FIELD NAME=(LOC,SEQ,U),BYTES=4,START=1
         FIELD NAME=QTY,BYTES=6,START=5
         DBDGEN
         FINISH
         END
```

Some data. In production the programs fill the store, or it is loaded from an IMS unload
([migrate from the mainframe](guide-mainframe.md)). Here two parts with their stock are
loaded from OliviaDB's text extract format (one JSON line per database record), each
segment's bytes given in hexadecimal and encoded in EBCDIC (code page 037), as IMS keeps them:

<!-- test: guide-sql/01-data.sh -->
```sh
python3 - > parts.txt <<'PY'
import json
x = lambda s: "x:" + s.encode("cp037").hex()
print(json.dumps({"oliviadb_extract": 1, "dbd": "PARTDB", "version": "1"}))
for no, desc, stock in [("P00001", "BOLT", [("NRTH", "000120"), ("SOUT", "000040")]),
                        ("P00002", "HEX NUT", [("NRTH", "000300")])]:
    print(json.dumps({"dbd": "PARTDB", "segment": "PART", "data": x(no + desc.ljust(14)),
                      "children": [{"segment": "STOCK", "data": x(loc + qty)} for loc, qty in stock]}))
PY
oliviadb load --store replica --lib lib --in parts.txt
```

<!-- test: guide-sql/01-data.out -->
```text
loaded 5 segments into PARTDB
```

SQL takes and returns UTF-8 text whether the store is `ebcdic`, as here, or `ascii-be`. In an
`ebcdic` store, `ORDER BY` and comparisons compare that text, so they do not follow the order a
DL/I program reads the keys in ([What each side sees](mainframe/target.md#what-each-side-sees)).

The reporting user's profile is an agent PSB ([agent data access](agent-data.md)): it may read
both segment types (`SENSEG`) and every row of the database (`ROWS ... ALL=YES`; a user with a
[row rule](#a-row-rule) sees less). It is kept outside `lib/`, which holds the programs' DBDs and
PSBs.

<!-- test: guide-sql/reports.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         ROWS  DBDNAME=PARTDB,ALL=YES
         PSBGEN LANG=COBOL,PSBNAME=REPORTS
         END
```

A second user sees the stock of its own site only, by a rule on the `STOCK` segment with the
user's attribute:

<!-- test: guide-sql/site.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         ROWS  DBDNAME=PARTDB,SEGMENT=STOCK,FIELD=LOC,OP=EQ,           X
               VALUE=$USER.SITE
         PSBGEN LANG=COBOL,PSBNAME=SITE
         END
```

Start the projection. The configuration holds the password only as a SCRAM-SHA-256 verifier,
which `oliviadb-sql-server --scram` makes from the password on its standard input:

<!-- test: guide-sql/02-start.sh -->
```sh
printf '%s\n' 'change-me' > reports-password
cat > sql.json <<JSON
{"listen": "127.0.0.1:5432", "replica": "replica", "library": "lib",
 "users": [{"name": "reports", "psb": "reports.psb",
            "password": "$(oliviadb-sql-server --scram < reports-password)"},
           {"name": "north", "psb": "site.psb", "attrs": {"site": "NRTH"},
            "password": "$(oliviadb-sql-server --scram < reports-password)"}]}
JSON
oliviadb-sql-server --config sql.json >> sql.log 2>&1 &
echo $! > oliviadb.pid
until pg_isready -q -h 127.0.0.1 -p 5432; do sleep 0.2; done
```

Connect with `psql` as `reports`, list the tables, and join the hierarchy. The tables are
listed from `information_schema.tables` ([PostgreSQL: the `tables`
view](https://www.postgresql.org/docs/current/infoschema-tables.html)), which prints the same
in every psql; `\dt partdb.*` lists them too, under a title that depends on the psql version:

<!-- test: guide-sql/03-query.sh -->
```sh
export PGPASSWORD=$(cat reports-password)
psql -X "host=127.0.0.1 port=5432 user=reports dbname=oliviadb" \
  -c "SELECT table_schema, table_name, table_type FROM information_schema.tables WHERE table_schema = 'partdb' ORDER BY 2" \
  -c 'SELECT p.partno, p.desc, s.loc, s.qty FROM partdb.part p JOIN partdb.stock s ON s.part_partno = p.partno ORDER BY 1, 3' \
  -c 'SELECT count(*) AS parts FROM partdb.part'
```

<!-- test: guide-sql/03-query.out -->
```text
 table_schema | table_name | table_type
--------------+------------+------------
 partdb       | part       | BASE TABLE
 partdb       | stock      | BASE TABLE
(2 rows)

 partno |      desc      | loc  |  qty
--------+----------------+------+--------
 P00001 | BOLT           | NRTH | 000120
 P00001 | BOLT           | SOUT | 000040
 P00002 | HEX NUT        | NRTH | 000300
(3 rows)

 parts
-------
     2
(1 row)
```

* The schema `partdb` is the database; the tables `part` and `stock` are its segment types, the
  columns their fields, in lower case.
* `stock` carries its parent's key as `part_partno`, so the join follows the hierarchy.
* Without `ORDER BY`, rows come in hierarchic order (the order a DL/I program reads them in).

A write is refused, whatever the profile says (`-v VERBOSITY=verbose` shows the SQLSTATE):

<!-- test: guide-sql/04-write.sh -->
```sh
export PGPASSWORD=$(cat reports-password)
psql -X -v VERBOSITY=verbose "host=127.0.0.1 port=5432 user=reports dbname=oliviadb" \
  -c "UPDATE partdb.stock SET qty = '000000'" 2>&1 || true
```

<!-- test: guide-sql/04-write.out -->
```text
ERROR:  25006: cannot execute UPDATE in a read-only transaction (the SQL projection is read-only)
```

### A row rule

The user `north` has the same password here, and `site.psb`:

<!-- test: guide-sql/04-zrow-rule.sh -->
```sh
export PGPASSWORD=$(cat reports-password)
psql -X "host=127.0.0.1 port=5432 user=north dbname=oliviadb" \
  -c 'SELECT part_partno, loc, qty FROM partdb.stock ORDER BY 1' \
  -c 'SELECT count(*) AS parts FROM partdb.part'
```

<!-- test: guide-sql/04-zrow-rule.out -->
```text
 part_partno | loc  |  qty
-------------+------+--------
 P00001      | NRTH | 000120
 P00002      | NRTH | 000300
(2 rows)

 parts
-------
     0
(1 row)
```

A rule holds for a row when the row's own segment or one above it has the field. A rule with
`OP=EQ` or `OP=IN` on a child segment therefore shows that segment's matching rows, with the keys
of their parents (`part_partno`), and hides every row that has no such field: the parents, so a
join of `part` and `stock` returns no row, and segment types beside it. To show parts and their
stock together, put the rule on a field of the root segment, which guards everything below it.

A rule with `OP=NE` keeps the parents and the segment types beside the guarded one. A segment of
the guarded type is hidden when the rule cannot judge it: it is too short for the field or ends in
the middle of it, or the field's bytes are no value of it.

Stop the projection with `kill $(cat oliviadb.pid)`.

## Data described by an OliviaDB schema

The same projection serves aggregates described in the schema language, from the network
server that holds them: a schema per aggregate, a table per node type, typed columns, and each
SQL user reading as a principal under the profile the schema declares for it, exactly as that
principal reads through the network API.

This part continues in the same directory. It stops the projection of the parts database,
starts a network server with a small schema, an API key for the application that writes, and
an `sql` section with two SQL users, then writes two customers over HTTPS:

<!-- test: guide-sql/05-native.sh -->
```sh
kill $(cat oliviadb.pid)
cat > shop.olv <<'OLV'
schema shop version 1
aggregate Customer {
  key id: string(8)
  name: string(20)
  tax_id: string(12)
  branch: string(4)
  child Order [no: int32] unique {
    total: decimal(9,2)
    placed: timestamp
  }
}
profile app for service "shop-app" {
  get Customer/{id}/**
  insert Customer
  insert Customer/{id}/Order
}
profile analyst for service "reports" {
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  list Customer limit 100
  list Customer/{id}/Order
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
               "principal": "shop-app", "scopes": ["read", "write"]}],
 "sql": {"listen": "127.0.0.1:5433",
         "users": [{"name": "north", "password": "$(oliviadb-sql-server --scram < reports-password)",
                    "tenant": "shop", "principal": "reports", "attrs": {"branch": "N"}}]}}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
until pg_isready -q -h 127.0.0.1 -p 5433; do sleep 0.2; done
put() {
  curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
    -H 'content-type: application/json' -X POST "https://localhost:8443/v1/aggregates/$1" -d "$2" > /dev/null
}
put Customer/C1 '{"fields": {"name": "Ada", "tax_id": "123456789012", "branch": "N"}}'
put Customer/C2 '{"fields": {"name": "Bo", "tax_id": "999888777666", "branch": "S"}}'
put Customer/C1/Order/1 '{"fields": {"total": "19.9", "placed": "2026-03-01T10:00:00Z"}}'
put Customer/C2/Order/1 '{"fields": {"total": "5", "placed": "2026-03-02T11:30:00.5Z"}}'
```

The SQL user `north` reads as the principal `reports`: its branch's customers only, the tax id
showing its last four characters, the orders of those customers, every column typed by the
schema:

<!-- test: guide-sql/06-native-query.sh -->
```sh
export PGPASSWORD=$(cat reports-password)
psql -X "host=127.0.0.1 port=5433 user=north dbname=oliviadb" \
  -c 'SELECT c.id, c.name, c.tax_id, o.no, o.total, o.placed FROM customer.customer c JOIN customer."order" o ON o.customer_id = c.id' \
  -c "SELECT table_schema, table_name, table_type FROM information_schema.tables WHERE table_schema = 'customer' ORDER BY 2"
```

<!-- test: guide-sql/06-native-query.out -->
```text
 id | name |    tax_id    | no | total |         placed
----+------+--------------+----+-------+------------------------
 C1 | Ada  | ********9012 |  1 | 19.90 | 2026-03-01 10:00:00+00
(1 row)

 table_schema | table_name | table_type
--------------+------------+------------
 customer     | customer   | BASE TABLE
 customer     | order      | BASE TABLE
(2 rows)
```

Key lists, `LIKE` on a text key and `interval` arithmetic work on these tables as in PostgreSQL
(the notes on key lists and on `interval` further down this page have the rules). The user still sees only its
own branch: `C2` is in the lists and is not returned.

<!-- test: guide-sql/07-lists-and-intervals.sh -->
```sh
export PGPASSWORD=$(cat reports-password)
psql -X -At "host=127.0.0.1 port=5433 user=north dbname=oliviadb" \
  -c "SELECT id FROM customer.customer WHERE id = ANY (ARRAY['C1', 'C2']) ORDER BY id" \
  -c "SELECT id FROM customer.customer WHERE id = ANY ('{C1,C9}') ORDER BY id" \
  -c "SELECT id FROM customer.customer WHERE id LIKE 'C%' ORDER BY id" \
  -c "SELECT count(*) FROM customer.customer WHERE id LIKE 'c%'" \
  -c "SELECT timestamp '2026-01-31 00:00:00' + interval '1 month'" \
  -c "SELECT interval '1 day 2 hours'" \
  -c "SELECT placed + interval '1 month' FROM customer.\"order\"" \
  -c "SELECT count(*) FROM customer.\"order\" WHERE placed >= timestamp '2026-03-05 00:00:00' - interval '1 month'"
```

<!-- test: guide-sql/07-lists-and-intervals.out -->
```text
C1
C1
C1
0
2026-02-28 00:00:00
1 day 02:00:00
2026-04-01 10:00:00+00
1
```

* The schema `customer` is the aggregate; the tables `customer` and `order` its node types.
* A type the profile does not reach is no table; a field a grant leaves out (`fields`,
  `except`) is no column; a masked field is `text`.
* `AS OF VERSION n` and `AS OF TIMESTAMP '...'` read an older version when the profile allows
  it (`consistency ..., as_of allowed`); versions are those the network API names.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add an sql section to our oliviadb-server configuration
    so that the analysts' principal can read the Customer aggregate with psql: one SQL user per
    branch with its branch attribute, SCRAM verifiers made with oliviadb-sql-server --scram,
    and a psql script that shows each user sees only its branch's rows, the masked tax id, and
    that an UPDATE is refused with SQLSTATE 25006.
    ```

Stop the server with `kill $(cat oliviadb.pid)`.

The `sql` section of the network server's configuration:

| Key | Meaning | Default |
|---|---|---|
| `listen` | the address of the PostgreSQL protocol | required |
| `users` | each `{"name", "password", "tenant", "principal", "attrs", "scan_rows", "timeout_ms"}`: the password as a SCRAM-SHA-256 verifier (`oliviadb-sql-server --scram`; `plain:<password>` keeps the password in clear text in the file and is for tests: `oliviadb-server` warns of it at start unless `environment` is `staging`), the tenant and principal the user reads as (the schema's profile for that principal applies), the attributes its `rows` rules read (`$user.<attribute>`), the user's [limits](#limits); `"profile": true` grants the user `EXPLAIN` (default `false`, [observability](observability.md)); or, for data described by a DBD/PSB, `"psb"` (the agent PSB's file) in place of `tenant` and `principal` ([beside DL/I programs](#beside-dli-programs)) | required |
| `key_file` | 32 bytes: the key of TOKEN masks of users with a `psb` | a new random key at each start |
| `max_connections`, `max_connections_per_address`, `auth_timeout_ms`, `idle_timeout_ms` | as for `oliviadb-sql-server` | as there |
| `require_tls` | as for `oliviadb-sql-server`; the certificate is the server's `tls` | `true` when the server has a certificate |
| `require_tls13` | take TLS 1.3 only (below) | `false`: TLS 1.3 and 1.2 |

A user's `principal` must match a profile of the schema: a user whose principal matches
none is refused when the server starts (naming the user and the principal; on a `staging`
server a warning on standard error) and at login, instead of seeing an empty catalog. This
catches a typo in the configuration.

The server's `tls` certificate serves the projection too, and `SIGHUP` replaces it here as on the
other listeners ([rotate certificates](operations.md#rotate-keys-and-certificates));
`oliviadb-sql-server` reads its certificate at start only. `OLIVIADB_SQL_LOG=1` logs statements.

**Logins.** A failed login is answered after a pause, 100 ms doubling per further failure from
the same address up to 5 s, shared with the other listeners (forgotten after 10 minutes without a
failure), and the connection is closed. `SIGHUP` and `POST /v1/admin/reload` read `sql.users`
again with the API keys: a user removed there cannot log in any more, and a session already open
goes on until it closes (restart the server to end it). `oliviadb-sql-server` reads its users at
start only.

**TLS.** Both SQL listeners accept TLS 1.3 and TLS 1.2, so that clients that use an operating
system without TLS 1.3 connect (Npgsql, and with it Power BI, on Windows 10 or macOS). TLS 1.2
is taken with ephemeral elliptic-curve key exchange and authenticated encryption only
(`ECDHE-ECDSA` and `ECDHE-RSA` with AES-GCM or ChaCha20-Poly1305). `"require_tls13": true`
(in the `sql` section, or at the top of `oliviadb-sql-server`'s configuration) makes them take
TLS 1.3 only, as the other listeners do.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, set up OliviaDB's SQL projection for our IMS data (DBD/PSB):
    an agent PSB per reporting role (SENSEG, SENFLD, ROWS, MASK), a sql.json with SCRAM
    verifiers and TLS, and a psql script that checks each role sees only its tables, columns
    and rows and that writes are refused. Run it against a local oliviadb-sql-server and show
    the output.
    ```

## Beside DL/I programs

DL/I programs that run through the network server ([the DL/I start page](dli-quickstart.md),
step 4) hold their store in that server's process: no other process may open it while they
run, so `oliviadb-sql-server` cannot serve it then. The server serves it to SQL itself. A user
of its `sql` section with a `psb` (an agent PSB, as for `oliviadb-sql-server`) reads the
databases of the `dli` section from the same DL/I system the programs write:

* **Each statement reads one committed version.** A program's changes appear once its unit of
  work reaches its sync point (`CHKP`, `SYNC`, the end of the program), all of them in the
  same statement; a unit of work that is backed out never appears. This is the read a program
  in another region gets under program isolation, without its locks.
* **A statement never waits for a program**, and a program never waits for a statement: SQL
  reads a version, it takes no locks on the records.
* Tables, columns, types, rights and limits are those of the rest of this page for data
  described by a DBD/PSB.

This part continues in the same directory, on the parts database of the first session. It
stops the network server of the previous part and starts one that holds the parts database
for its programs (`dli`, with a PSB for the batch programs in the library) and serves it to the
SQL user `reports` through its agent PSB. The batch programs' PSB is `lib/PARTPSB.psb` (a
grant that names a PSB the library does not hold stops the server at start):

<!-- test: guide-sql/lib/PARTPSB.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTPSB
         END
```

<!-- test: guide-sql/07-programs.sh -->
```sh
kill $(cat oliviadb.pid)
while kill -0 $(cat oliviadb.pid) 2>/dev/null; do sleep 0.2; done
cat > programs.json <<EOF2
{"listen": "127.0.0.1:8444", "dir": "data-programs",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)", "tenant": "plant",
               "principal": "batch", "scopes": ["read", "write"]}],
 "dli": {"store": "replica", "library": "lib",
         "programs": {"unix": "dli.sock", "grants": {"plant": {"batch": ["PARTPSB"]}}}},
 "sql": {"listen": "127.0.0.1:5434",
         "users": [{"name": "reports", "psb": "reports.psb",
                    "password": "$(oliviadb-sql-server --scram < reports-password)"}]}}
EOF2
oliviadb-server --config programs.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until pg_isready -q -h 127.0.0.1 -p 5434; do sleep 0.2; done
export PGPASSWORD=$(cat reports-password)
psql -X "host=127.0.0.1 port=5434 user=reports dbname=oliviadb" \
  -c 'SELECT p.partno, s.loc, s.qty FROM partdb.part p JOIN partdb.stock s ON s.part_partno = p.partno ORDER BY 1, 2'
```

<!-- test: guide-sql/07-programs.out -->
```text
 partno | loc  |  qty
--------+------+--------
 P00001 | NRTH | 000120
 P00001 | SOUT | 000040
 P00002 | NRTH | 000300
(3 rows)
```

Programs schedule `PARTPSB` on the Unix socket `dli.sock` (or the native protocol over TLS)
with the API key, as on the DL/I start page; the SQL session shows what their units of work
committed. In the `sql` section, a user with `psb` reads data described by a DBD/PSB, a user
with `tenant` and `principal` reads native aggregates; one server may have both. `key_file`
(32 bytes, relative to the configuration) is the key of TOKEN masks, as for
`oliviadb-sql-server`. A user with a `psb` needs the `dli` section; its PSB's databases are
opened when the server starts.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, add an sql section to the oliviadb-server that runs our
    DL/I programs, with one reporting user per role under its own agent PSB (SENSEG, ROWS,
    MASK), SCRAM verifiers made with oliviadb-sql-server --scram, and TLS. Show with psql that
    a report sees what a batch program committed and nothing of a unit of work in progress.
    ```

## Columns from the copybook

A DBD usually declares only the keys of a segment. With the server's `dli.mapping` (the file
`oliviadb codegen java --emit-json` writes from the DBD and the segments' COBOL copybooks, see
[the mapping](dli-codegen.md)), the tables of the users with a `psb` take their columns
from it, the same fields the network API answers with:

* one column per elementary copybook field (`OCCURS` items one column per occurrence,
  `SUM-FLAG(2)` is `sum_flag_2_`); a field over the key's bytes is the key column under the
  copybook's name; the segment's REDEFINES variants are views as for any layout;
* **a DBD `FIELD` over the bytes of a copybook item is a second column for them**, under the DBD's name (on the key:
  the key column `sum_acct_id` and the column `acctid`). Either one is enough for an `INSERT`; a statement that gives
  columns over the same bytes different values is refused (`22000`) and writes nothing.
  A condition on either column of a key reads by key, so both refuse a value the data's code page cannot hold (`22P05`);
* the type follows the PICTURE: packed and zoned decimals are `numeric(p,s)` with the scale of the
  implied decimal point (`PIC S9(7)V99 COMP-3` holding 12345.67 reads `12345.67`, not 1234567),
  binary items are `numeric` of the digits their size holds (5 for two bytes, 10 for four, 20 for
  eight) and their scale, text is `character(n)`, as for DBD fields;
* `INSERT` and `UPDATE` encode with the same layout, so `UPDATE authdb.autsum SET sum_limit = 25000.00`
  stores the packed digits 002500000 and the sign a COBOL program reads, and the bytes of the
  fields the statement does not set are kept;
* a segment the mapping does not cover keeps the columns of the DBD's FIELD statements, and
  without `dli.mapping` all of them do. A mapping that is out of date with the DBD is refused when the
  server starts.

The standalone `oliviadb-sql-server` has no mapping setting: it shows the DBD's FIELD statements.

## Writes as DL/I calls

The server that runs the DL/I programs can also take `INSERT`, `UPDATE` and `DELETE` on data
described by a DBD/PSB. Each statement becomes the DL/I calls a program would issue, under the
SQL user's profile PSB, scheduled as one more program of the server's DL/I engine. An access
profile `for program` of the same name ([programs under access
profiles](operations.md#programs-under-access-profiles)) holds programs only, not these
statements: what the SQL user may change is what its PSB grants.

| SQL | DL/I calls |
|---|---|
| `INSERT INTO db.seg (...) VALUES (...)` | `ISRT` under the parent the ancestor key columns name |
| `UPDATE db.seg SET ... WHERE ...` | for each row read: `GHU` on its concatenated key, then `REPL` |
| `DELETE FROM db.seg WHERE ...` | for each row read: `GHU`, then `DLET`, which removes the segment and every segment under it |
| a statement, or `BEGIN` ... `COMMIT` | one unit of work: its sync point at the end, or its backout on `ROLLBACK` or an error |

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/sql-writes.svg"

<figcaption>An SQL write becomes DL/I calls under the user's profile PSB, one more program of the server's DL/I engine, beside the batch programs and under the same program isolation</figcaption>
</figure>

What they are for:

* **test data**: a few segments for a test case, without writing a load program;
* **small corrections**: one field of one record, under a profile that allows exactly that;
* **migration checks**: insert, change and delete known records and compare what the programs
  and reports then show.

What to know before you use them:

* **They bypass the programs' validation.** A COBOL or PL/I program checks its input before it
  writes (ranges, codes, cross-field rules, other databases it updates in the same unit of
  work). An SQL write checks only what DL/I and the DBD check: the hierarchy, unique keys,
  field encodings. Routine business updates belong in the programs.
* **DELETE cascades.** `DLET` removes the segment with all its physical dependents, whether
  the profile PSB is sensitive to them or not. `DELETE FROM partdb.part WHERE ...` deletes
  each part's stock too.
* **Keys cannot change.** DL/I does not change a segment's key field (status `DA`), so an
  `UPDATE` that gives a key column, the segment's or an ancestor's, another value is refused with SQLSTATE
  `0A000` before any call that writes. A key column set to the value it has is no change, so a full-row `UPDATE` as an
  ORM sends it works. To change a key, insert the new row and delete the old one.
* **Encodings.** Values are encoded as the read path decodes them: character fields in the
  data's code page, padded with blanks; packed, zoned and binary fields by their scale and
  length. A value that does not fit is refused (`22001` too long, `22003` out of range). An
  `UPDATE` writes back every byte it did not set exactly as it read it. An `INSERT` gives
  every column, or another column over the same bytes (no defaults, no NULLs: `23502`); bytes of the segment that no field covers
  are set to blanks of the data's code page.
* **Rows are named by their keys.** `UPDATE` and `DELETE` need a unique sequence field at
  every level of the segment's path; `INSERT` at every level above it (the insert rule of the
  DBD places the new segment among its twins).
* **Locking beside running programs.** The calls take program isolation's locks, as any
  program's: a write waits for a record a program changed until that program's sync point,
  and holds what it changed until its own commit. A deadlock whose last request is the SQL
  statement ends the unit of work with `40P01`; the lock wait limit
  (`dli.programs.lock_timeout_s`) with `55P03`. Each statement reads the committed data as
  of its start together with its own transaction's changes, as PostgreSQL's [Read Committed](https://www.postgresql.org/docs/16/transaction-iso.html#XACT-READ-COMMITTED)
  does: inside `BEGIN` a `SELECT` sees the rows earlier statements inserted, changed or
  deleted, and a second `UPDATE` of a row applies to the first one's result (they are the
  unit of work's uncommitted changes, which only this session reads). A statement that reads
  an older version (`AS OF`) sees committed data only. A row that another unit of work
  changed or deleted after the statement read it is refused with `40001`: run the statement
  again. After an error in
  `BEGIN` ... `COMMIT` the transaction is backed out and statements are refused (`25P02`)
  until `ROLLBACK`; `COMMIT` then answers `ROLLBACK`.
* **The switch and the rights.** Writes are off unless the `sql` section says `"writes":
  true` (the container image: `OLIVIADB_SQL_WRITES=1`); off, every write is refused with
  `25006` as before, and a profile PSB with an update `PROCOPT` is refused when the server
  starts. On, the profile PSB's `PROCOPT` (of the segment's `SENSEG`, else of the PCB) decides:
  `I` inserts, `R` replaces, `D` deletes, `A` all of them, `G` only reads; without the right
  option a write is refused with `42501`. A writer's PCB has no field-level sensitivity
  (`SENFLD`, `PROCOPT=K`) and reads every row (`ROWS ... ALL=YES`); masked columns cannot be
  set. Writes run on the server that holds the store for its programs, not on
  `oliviadb-sql-server`, and users of native aggregates stay read only.
* **What DL/I maintains.** Secondary indexes and logical relationships are maintained by the
  DL/I rules of the calls, as for a program's calls.

This part continues in the same directory. A profile PSB for the user that corrects data,
with `PROCOPT=A`:

<!-- test: guide-sql/fixer.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=FIXER
         ROWS  DBDNAME=PARTDB,ALL=YES
         END
```

The server of the previous part, restarted with `"writes": true` and the user `fixer`:

<!-- test: guide-sql/08-writes.sh -->
```sh
kill $(cat oliviadb.pid)
while kill -0 $(cat oliviadb.pid) 2>/dev/null; do sleep 0.2; done
cat > writes.json <<EOF2
{"listen": "127.0.0.1:8444", "dir": "data-programs",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)", "tenant": "plant",
               "principal": "batch", "scopes": ["read", "write"]}],
 "dli": {"store": "replica", "library": "lib",
         "programs": {"unix": "dli.sock", "grants": {"plant": {"batch": ["PARTPSB"]}}}},
 "sql": {"listen": "127.0.0.1:5434", "writes": true,
         "users": [{"name": "fixer", "psb": "fixer.psb",
                    "password": "$(oliviadb-sql-server --scram < reports-password)"}]}}
EOF2
oliviadb-server --config writes.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until pg_isready -q -h 127.0.0.1 -p 5434; do sleep 0.2; done
export PGPASSWORD=$(cat reports-password)
psql -X "host=127.0.0.1 port=5434 user=fixer dbname=oliviadb" \
  -c 'BEGIN' \
  -c "INSERT INTO partdb.stock (part_partno, loc, qty) VALUES ('P00002', 'SOUT', '000075')" \
  -c "UPDATE partdb.stock SET qty = '000110' WHERE part_partno = 'P00001' AND loc = 'NRTH'" \
  -c 'COMMIT' \
  -c "DELETE FROM partdb.part WHERE partno = 'P00001'" \
  -c 'SELECT p.partno, s.loc, s.qty FROM partdb.part p JOIN partdb.stock s ON s.part_partno = p.partno ORDER BY 1, 2'
```

<!-- test: guide-sql/08-writes.out -->
```text
BEGIN
INSERT 0 1
UPDATE 1
COMMIT
DELETE 1
 partno | loc  |  qty
--------+------+--------
 P00002 | NRTH | 000300
 P00002 | SOUT | 000075
(2 rows)
```

The `DELETE` of part `P00001` removed its two stock segments with it. A key column cannot
change, and a part that does not exist has no stock:

<!-- test: guide-sql/09-refused.sh -->
```sh
export PGPASSWORD=$(cat reports-password)
psql -X -v VERBOSITY=verbose "host=127.0.0.1 port=5434 user=fixer dbname=oliviadb" \
  -c "UPDATE partdb.part SET partno = 'P00009' WHERE partno = 'P00002'" 2>&1 || true
psql -X -v VERBOSITY=verbose "host=127.0.0.1 port=5434 user=fixer dbname=oliviadb" \
  -c "INSERT INTO partdb.stock (part_partno, loc, qty) VALUES ('P00009', 'NRTH', '000001')" 2>&1 || true
```

<!-- test: guide-sql/09-refused.out -->
```text
ERROR:  0A000: cannot change key column partno of partdb.part: a segment's key field cannot change (DL/I status DA); insert a new row and delete the old one
ERROR:  23503: insert into partdb.stock violates the hierarchy: its parent does not exist (DL/I status GE; the ancestor key columns name the parent)
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, turn on SQL writes ("writes": true) on our oliviadb-server
    for one corrections user under a profile PSB that may only replace the STOCK segment
    (SENSEG PROCOPT=R), and show with psql that its UPDATE works, that an INSERT and a DELETE
    are refused with 42501, and that a key change is refused with 0A000.
    ```

Stop the server with `kill $(cat oliviadb.pid)`.

## Limits

| Limit | Default | Past it | Change it |
|---|---|---|---|
| Rows one statement may read without a key (a scan) | 100,000 | SQLSTATE 54000, the statement ends | the user's `scan_rows` (a number, or `"unlimited"`) |
| Time one statement may run (reading and evaluating expressions) | 30 s | SQLSTATE 57014 | the user's `timeout_ms`; lower within a session with `SET statement_timeout` |
| Nesting of one statement: parentheses, function arguments, `NOT`, signs and `CASE` count one level, a subquery four | 128 levels | SQLSTATE 54001 | – |
| Operators other than `AND` and `OR` that build on each other's result (`a + b + c`, `x::text::int`), in one expression; an array subscript counts eight | 1,000 | SQLSTATE 54001 | – |
| Tables and joins: the items of `FROM` in one statement, its subqueries included | 128 | SQLSTATE 54001 | – |
| Columns of a result | 32,767 | SQLSTATE 54011 | – |
| Parameters of a statement | 65,535 | SQLSTATE 54000 | – |
| Conditions joined by `AND` or `OR`, values of an `IN` list | no limit of their own | – | – |
| Sessions | 100 | SQLSTATE 53300 | `max_connections`, `max_connections_per_address` |
| Memory of one statement; of all statements together | 512 MiB; 1 GiB | SQLSTATE 53200 | `statement_memory_bytes`, `sql_memory_bytes` |
| One value built by an expression (`replace`, `\|\|`, `concat`, `string_agg`, arrays, string functions) | a quarter of `statement_memory_bytes` (128 MiB), under 1 GiB | SQLSTATE 53200, before the value is made | `statement_memory_bytes` |
| Writes, DDL, `SELECT ... FOR UPDATE` | refused | SQLSTATE 25006 | – |
| The primary of an HA pair that has a standby | refuses sessions | SQLSTATE 57P03, naming the standby | connect to the standby |
| The SQL accepted | a subset of PostgreSQL's `SELECT` | the construct is refused by name | [SQL](#sql), below |

A function or operator on a table's column of a type it does not take is refused with SQLSTATE
42883, as PostgreSQL does (`upper` of a `numeric`, `+` of a `character` column and a number);
write the cast (`n::text`) where one is meant.

## Reference

The projection is the open crate `oliviadb-sql` (`open/crates/oliviadb-sql`): the server
`oliviadb-sql-server`, or `oliviadb-ha-node --sql` on the nodes of an HA pair.

### Where it runs

* On the **standby** of an HA pair, and on a **single node**. A primary that has a standby
  refuses SQL sessions and statements (SQLSTATE `57P03`, naming the standby): reports do
  not load the node that takes the writes. After a failover the promoted node serves
  alone until a standby is back; then the projection moves to the new standby. The
  decision is taken at the start of a session and before every statement
  (`oliviadb_sql::server::Serving`; in `oliviadb-ha-node` from `Node::has_standby`: the standby
  acknowledged within `t_fail`).
* **Each node holds an independent DL/I replica that the operator keeps equal.**
  `oliviadb-ha-node --sql` opens the store named by `replica` in its `--sql` configuration; it does
  not replicate layer-1 (DL/I) data between the two nodes, has no flag to read a live change stream
  (only startup `"load"` and `"apply"` entries in the `--sql` file), and does not compare the two
  copies or log if they differ. If only one copy is updated, a takeover can move readers to an
  older state without a warning. Because one process opens a store at a time (`oliviadb apply`
  refuses a replica held open by a running node), update both replicas one at a time from the same
  change file (`oliviadb apply`, or the same `"apply"` entry in `--sql`):
  1. Stop the **standby** (`SIGTERM`) and wait for it to exit. After `t_fail`, the primary sees no
     standby and serves SQL itself on the previous state.
  2. Apply the change file to the stopped standby's `replica` directory (with `oliviadb apply`, or
     by updating `"apply"` in its `--sql` file) and start the standby again. Once it rejoins the
     pair, the SQL projection moves back to the standby, now serving the updated state.
  3. Stop the **primary** (`SIGTERM`) and wait for it to exit. The updated standby takes over as
     primary and continues serving SQL on the updated state.
  4. Apply the same change file to the stopped node's `replica` directory and start it again. It
     rejoins as standby with the same state, and SQL moves back to it.
  Check `SHOW oliviadb.version` or `SHOW oliviadb.position` to confirm what a node serves; for a
  live stream without restarts, embed `oliviadb_sql::server::Server` next to your applier (see
  [Open](#open)).
* Every session knows the version it reads and how fresh it is: `SHOW oliviadb.version` (the
  newest version), `SHOW oliviadb.position` (the source time of the newest change applied),
  `SHOW oliviadb.lag_ms` (now minus that source time), `SHOW oliviadb.role`
  (`standby`, `primary`, `single`). `SHOW oliviadb.lag_ms` reads the applied units' source
  times in store-clock (STCK) units — an unsigned 64-bit count of microseconds since
  `1900-01-01 00:00:00 UTC` shifted left by 12 bits (bit 51 is one microsecond), as IMS data
  capture logs write them. On a store fed from a portable change file (`oliviadb apply --format
  ims-changes`, `spec/change-file-format.md`), whose `time` is capped at `2^63 - 1`
  (`9223372036854775807`, May 1971 in store-clock units) and may use another integer unit,
  `SHOW oliviadb.lag_ms` does not reflect wall-clock lag. The startup parameters report
  `in_hot_standby` and `default_transaction_read_only = on`.

### Tables (data described by a DBD/PSB)

| SQL | hierarchy |
|---|---|
| schema | database (DBD name, lower case) |
| table | segment type |
| view `<segment>_<field>_<values>` | one REDEFINES variant of the segment |
| column | field of the segment's layout (lower case, `-` as `_`) |
| primary key | the concatenated key: the sequence fields of the ancestors and the segment, plus an occurrence number where twins are not told apart by a unique key |
| foreign key | the ancestors' key columns, referencing the parent table |

* Key columns are named `<ancestor>_<field>` for ancestors and by the field's name for the
  segment itself; occurrence numbers are `<ancestor>_seq` and `seq` (1, 2, ... among
  twins under the same parent with the same key, in hierarchic order). A segment without
  a sequence field has `seq` only.
* **Columns come from the layout** (`spec/schema.md` 4): the registry's default layout of
  the segment when the store has one (copybooks registered from the semantic catalog,
  Java classes), else the semantic catalog's layout, else the DBD's FIELD statements.
* **Every version is decoded by its writer's layout** (the layout number in its meta
  header), else by the default valid at its version; values are matched to columns by
  field name, and a field the writer's layout lacks reads as NULL. As-of reads therefore
  show history in the layout it was written with.
* **Types**: character fields `character(n)` (`bpchar`), n the field's length; packed decimal `numeric(2n-1, scale)`;
  zoned decimal `numeric(n, scale)`; binary `numeric(5|10|20, scale)`; other bytes
  `bytea`; occurrence numbers `integer`. Bytes that are not valid for a numeric field's
  encoding read as NULL; in a character field as the text `x:` followed by the bytes in
  hexadecimal.
* **Character fields keep their blanks**, as PostgreSQL's `character(n)` does
  ([PostgreSQL: Character Types](https://www.postgresql.org/docs/current/datatype-character.html)):
  a value is shown padded with blanks to the field's length, as it is stored in the segment;
  trailing blanks are disregarded when it is compared, so `desc = 'BOLT'` and
  `desc = 'BOLT          '` find the same row; converted to text (`||`, `upper`, `substr`, `replace`,
  `char_length`, `string_agg`, a cast to `text` or `varchar`, a comparison with a `text` value) it loses
  its trailing blanks, so `char_length(desc)` of `BOLT` is 4. They count in `octet_length`, `concat`,
  `LIKE`, `~` and an element of an array (`array_to_string`), as in PostgreSQL: `desc LIKE 'BOLT'` finds
  nothing in `character(16)`, write `LIKE 'BOLT%'` or `rtrim(desc) LIKE 'BOLT'`. Leading blanks always count.
* **REDEFINES**: the base table holds the fields every variant has. Each variant is a
  view with the base columns and that variant's fields, holding the rows of that
  variant: the variant the writer recorded in the version (Java `@When`, native clients),
  else the variant whose discriminator values the row's discriminator field has.
* Without `ORDER BY` rows come in hierarchic sequence (key order of the source).

### Rights (data described by a DBD/PSB)

A user's profile is an agent PSB (`docs/agent-data.md`): PSBGEN source with SENSEG,
SENFLD and PROCOPT, plus OliviaDB's ROWS, MASK and PDATA statements. It is compiled by the same
code as for agents (`oliviadb_dli_view::agentpsb::AgentPsb::compile`), from the first version:

* a segment outside SENSEG is not a table of the session (not in any catalog either);
* a field outside SENFLD (or every field but the key under PROCOPT=K) is not a column;
* ROWS predicates filter rows (with the user's attributes, `$USER.<attr>`);
* MASK (REDACT, TOKEN, PARTIAL) and PDATA columns are `text` and show the masked value;
  filters compare the masked value, and a masked key column never steers a key lookup,
  so a hidden value cannot be found by querying for it. TOKEN uses the installation's
  key (`key_file`): tokens equal those the agent API shows.

Masks and predicates are applied by the engine to every row before anything else sees
it (filters, joins, aggregates, results). With `dli.mapping`, SENFLD and MASK name the
copybook's fields, which are the columns.

### Data described by an OliviaDB schema

Served by `oliviadb-server` with an `sql` section (`oliviadb_server::sql`), on the same engine
(`oliviadb_sql`: statements, plans, limits, catalogs, protocol, SCRAM; the source of rows is
`oliviadb_sql::data::Data`).

| SQL | schema |
|---|---|
| schema | aggregate (lower case) |
| table | node type (its name; its type path with `_` when two types share a name) |
| column | key part or field (lower case, other characters as `_`) |
| primary key | the key parts of the type's ancestors (`<type>_<part>`) and its own, plus `seq` (`<type>_seq`) for types whose twins share a key; the occurrence number counts the twins from 1. When a key part of the type is itself called `seq`, the occurrence column is `<type>_seq` (and `<type>_<type>_seq` among the key columns of its children's tables), so no table has two columns of one name |
| foreign key | the ancestors' key columns, referencing the parent's table |

* **Types**: `string(n)` `character varying(n)`; `decimal(p,s)` `numeric(p,s)`; `int8`, `int16`,
  `uint8` `smallint`; `int32`, `uint16` `integer`; `int64`, `uint32` `bigint`; `uint64`
  `numeric(20,0)`; `date` `date` (compared with text as a date, see [SQL](#sql)); `timestamp` `timestamp with time zone` (shown in the session's time zone, UTC until `SET TIME ZONE`:
  `2026-03-01 10:00:00+00`); `bool` `boolean`; `float64` `double precision` (written as
  PostgreSQL 16 writes it: `1.2e-05`, `1e+15`); `bytes(n)` `bytea`; `enum` (the code the schema stores for the member, `open = "O"` shows `O`; a condition compares with the code, a member's name in `=`, `<>`, `<`, `<=`, `>`, `>=`, `IN` and `BETWEEN` against the column is taken for its code, and a text that is neither a code nor a name is refused with `22P02` instead of matching nothing; other places an enum column is used (a function, a `CASE`) compare the stored code as it is),
  `text`, `ref` `text`. A masked field is `text`. Variant fields are columns of the type's
  table, NULL in rows of another case.
* **Rights**, as on the network API: the user reads as its tenant's principal under the
  profile the schema declares for it. A type is a table when the profile grants listing it
  (`list`, `range`, or `get` of a subtree `**`) or getting its nodes; with `get` only, a
  statement must fix the whole key (`WHERE` equalities on every key column), else it is refused
  with `42501`, as the network API refuses the listing. Columns are the fields the grant shows
  (`fields`, `except`); `mask` and `pii masked` give the masked text; `rows` rules hide rows
  of the type and of its ancestors; an erased data subject has no rows. Each statement is one
  call of the profile's quota (`53400` past it), and its consistency rule decides whether an
  older version may be read (`42501` without `as_of allowed`).
* **Versions**: the network API's versions. `AS OF VERSION n` reads version `n` (refused with
  `22023` when its time is still to come, when it does not fit in 64 bits, or when it is older than the history kept; a version whose time
  has passed with no commit since is answered by the newest state); `AS OF TIMESTAMP 'UTC'` (or an RFC 3339 time, `'2026-01-05T10:00:00+01:00'`) the
  newest version at or before that time (versions carry their commit time in milliseconds; a
  time that has passed with no commit since gives the newest state, a time still to come is
  `22023`); `AS OF
  SOURCE` is refused (`0A000`): it names a replicated source system's time.
* **Where it runs**: on the network server, a single node. Statements read under the store's
  read lock one table read at a time; `scan_rows` and `timeout_ms` bound them as below.

### Views

A schema declares [read-only views](schema-language.md#views-a-stable-name-for-moving-data), named
queries over one node type and the keys of its ancestors, so that a query keeps working when the data
moves. A view is a table of the schema `public`, listed in `information_schema.views`; it is not
writable, shows what the profile shows of the base table (grants, masks, row rules, hidden fields: a
hidden column is not in the view), and `EXPLAIN` says `view of <schema>.<table>`.

### Reading as of a version

`AS OF` applies to the whole statement, not to one table, and goes **last**: after `WHERE`,
`GROUP BY`, `ORDER BY` and `LIMIT`. It is not accepted after a table name in `FROM` (the
SQL:2011 form `FROM t FOR SYSTEM_TIME AS OF ...` is refused with `42601`). A statement with a
`WHERE` clause: A date or time that does not exist (February 30, hour 25) is refused with
`22008`, in the literal, in `$1` and in `oliviadb.as_of`.

```sql
SELECT partno, desc FROM partdb.part WHERE partno = 'P1' ORDER BY partno LIMIT 1
  AS OF VERSION 7392811893096448;
```

The forms:

```sql
SELECT ... AS OF VERSION 7392811893096448;
SELECT ... AS OF SOURCE 15781339290763182080;      -- a source time (store clock)
SELECT ... AS OF TIMESTAMP '2026-01-05 10:00:00';  -- UTC, converted to a source time
SET oliviadb.as_of = '2026-01-05 10:00:00';             -- for the session; RESET oliviadb.as_of
```

A source time selects the version that holds the database as the change stream left it
at that time (the newest unit applied at or before it); a time before the first unit is
refused (`22023`). A version beyond what the node holds is refused.

`SHOW oliviadb.lag_ms`, `AS OF SOURCE` and `AS OF TIMESTAMP` (and `SET oliviadb.as_of`)
need the applied units' `time` values in **store-clock (STCK) units**: an unsigned 64-bit
integer counting microseconds since `1900-01-01 00:00:00 UTC` shifted left by 12 bits
(bit 51 is one microsecond), as IMS data capture logs write them. `AS OF TIMESTAMP`
converts the UTC timestamp to a store-clock value before looking up the unit, `SHOW
oliviadb.lag_ms` subtracts the newest unit's store-clock time from now, and `AS OF SOURCE`
compares the integer directly against the applied units' `time` values. Because a portable
change file (`spec/change-file-format.md`, `oliviadb apply --format ims-changes`) currently
caps `time` at `2^63 - 1` (`9223372036854775807`, May 1971 in store-clock units), a current
store-clock time cannot be written in it, so `SHOW oliviadb.lag_ms` and `AS OF TIMESTAMP`
do not reflect wall-clock time on a store fed from a portable change file (use
`AS OF VERSION` to read a commit version, or `AS OF SOURCE` with the file's own integer
`time` values).

### Plans, limits

* A table is read by **key** when equalities fix its leading key columns (from the root
  down; a join on the foreign key is a key lookup per outer row), else by a **scan** of
  the segment type, which skips other subtrees.
* Schema-described data reads less than a scan when the statement allows: a keyset page
  (`WHERE id > $1 ORDER BY id LIMIT n`, also `>=`, `<`-forms written the other way, and a
  fixed prefix of the key before it) seeks to the bound and stops after the rows the
  statement wants, and a table's scan skips each row's children; equalities on every part of a
  synchronous lookup index (`lookup` granted by the profile) read the index entry and the
  record. `key IN (a, b, ...)` is one lookup per distinct value (so a `get`-only grant may
  use it), and so are `key = ANY (array)` (an array parameter, binary or text, `ARRAY[...]`, or
  `'{a,b}'`) and an `OR` of `key = value` tests with literals or parameters;
  `key LIKE 'abc%'` on a text key (case-sensitive, a literal prefix) reads the keys from
  `abc` up to, not including, `abd`; and an upper bound (`key < x`, `key <= x`, `key BETWEEN x AND y`, with or without a
  lower bound) stops the walk at the bound; a query with neither bound reads the keys from
  the first to the last. Text keys compare by bytes and integer keys by value; keys of other
  types (decimal, date, timestamp, descending parts) and asynchronous indexes still scan.
  `ORDER BY key DESC LIMIT n` (every ORDER BY column descending, in key order, no `DISTINCT`
  or aggregate) reads the key range backwards from its last key and stops after the rows
  the statement wants, so a table far over `scan_rows` still answers; `EXPLAIN` shows `Key
  order: backwards`. Without a `LIMIT`, with a mixed `ASC`/`DESC`, on a table with twin
  levels, or through a lookup index, the rows are read forwards and sorted.
* `EXPLAIN` requires the user's `"profile": true` grant. It shows the primary or usable
  lookup index (`Index Scan ... Index Cond: (id = ANY (...))` for an `IN` list), or `Seq
  Scan` with the lines `Key lower bound pushed on` / `Key upper bound pushed on` when the
  walk is a key range, with filters (values omitted), read mode and limits. `EXPLAIN ANALYZE` also runs the read and shows actual output rows, entries
  examined, phase timings and the total `Execution Time`. See [Observability and profiling](observability.md). The grant `profile` is meant for operators. When the statement reads a table under a row rule of the user, `EXPLAIN ANALYZE` leaves out the entries examined, the storage reads and bytes and the phase times, and says so: they would count records the user does not see.
* **Limits** come from the user's profile in the configuration: `scan_rows` (rows a
  statement's scans without a key may read; default 100 000; `"unlimited"`) and
  `timeout_ms` (default 30 000), lowered by `SET statement_timeout`. Exceeding them ends
  the statement with `54000` or `57014`. A client's cancel request ends it too. A session
  cannot raise the user's limit: a higher value, or 0, is accepted and has no effect, and
  `SHOW statement_timeout` answers the limit in force, with a unit as PostgreSQL does
  (`30s`, `5min`, `2500ms`).
* The system's lock is held for at most 512 entries at a time: a long report never holds
  the change stream applier back, and reads one consistent version (MVCC).

### SQL

Read-only: `INSERT`, `UPDATE`, `DELETE`, DDL, `SELECT ... FOR UPDATE`, `READ WRITE`
transactions are refused with `25006`; with [writes as DL/I calls](#writes-as-dli-calls) on,
`INSERT INTO t [(cols)] VALUES (...), ...`, `UPDATE t [alias] SET col = expr, ... [WHERE ...]`,
`DELETE FROM t [alias] [WHERE ...]` and `READ WRITE` are taken (not `RETURNING`, `ON CONFLICT`,
`INSERT ... SELECT`, `DEFAULT`, `UPDATE ... FROM`, `DELETE ... USING`: `0A000`). Supported:

* `SELECT [DISTINCT] ... FROM t [alias] {[INNER|LEFT|CROSS] JOIN t ON ...} | , t` with
  derived tables `(SELECT ...) alias`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY` (columns,
  aliases, positions), `LIMIT`/`OFFSET`/`FETCH FIRST`, `AS OF`;
* expressions: arithmetic in exact decimals, `||`, comparisons, `AND OR NOT`, `IS NULL`,
  `IN (list)`, row values (`(a, b) = (?, ?)`, `<>`, `<`, `<=`, `>`, `>=` and `(a, b) IN ((?, ?), ...)`, as Hibernate 6 writes the
  id of a node with a composite key: read as the comparisons of the parts, so an equality on the key parts reads by key; PostgreSQL 16 documentation,
  9.25.5; `(a, b) IN (SELECT ...)`, `= ANY`, `ROW(a, b)` and a row outside a comparison are refused),
  `IN (SELECT ...)`, `EXISTS`, scalar subqueries (correlated), `LIKE`/`ILIKE` (with `ESCAPE`, `''` included),
  `~` and `!~` regular expressions (literals, `.`, bracket classes with ranges and `^`, groups, `|`, `* + ?`,
  anchors, `\d`, and `\` before a punctuation character). PostgreSQL syntax outside that list is refused, never read
  as something else: back-references (`\1`), `[[:digit:]]`-style classes, `\y \m \A \Z`, `\t \x41 \w \s` and
  other escapes, a backslash inside `[...]`, `(?...)` and `{m,n}` answer SQLSTATE 0A000; a backslash before a
  letter PostgreSQL has no escape for answers 2201B (PostgreSQL manual, 9.7.3 "POSIX Regular Expressions").
  `SIMILAR TO` is not supported (42601),
  `BETWEEN`, `CASE`, casts, `row_number() OVER (PARTITION BY ... ORDER BY ...)`;
* functions: `count sum min max avg string_agg bool_and bool_or` (also with `FILTER (WHERE ...)` and, inside the call, `ORDER BY`: 4.2.7 "Aggregate Expressions"), `upper lower trim
  length substr concat coalesce nullif abs round`, `version() current_database()
  current_schema() current_user`, `oliviadb_version() oliviadb_role() oliviadb_position()`;
* dates and times: a text literal or an untyped parameter compared with a `date` or
  `timestamptz` column is read as that type first (ISO 8601 forms: `2026-03-01T10:00:00Z`,
  `2026-03-01 06:00:00-05`, fractions of any length; a zone in the text of a `date` is
  ignored), so `opened > '2026-03-01T10:00:00Z'` compares instants, not text; text that does
  not read is 22007 (invalid input syntax) or 22008 (field out of range); `date '...'`,
  `timestamp '...'`, `timestamptz '...'`, `::date`, `::timestamp`, `::timestamptz`, `CAST(x
  AS ...)`; `date_trunc(field, ts)` (`microseconds` to `millennium`, `week` by ISO weeks; no
  time zone argument), `extract(field FROM ts)` and `date_part('field', ts)` (`year`,
  `month`, `day`, `hour`, `minute`, `second`, `milliseconds`, `microseconds`, `quarter`,
  `decade`, `century`, `millennium`, `dow`, `isodow`, `doy`, `week`, `epoch`), `now()`,
  `current_date`. Other input forms of PostgreSQL (`3/1/2026`, month names) are refused with
  22007. The session's time zone (`SET TIME ZONE` with an IANA name in any case, a number of hours positive
  east of UTC, or an `INTERVAL`; `SHOW TIME ZONE` answers the name, or `<-07>+07` for an offset; the default
  is UTC) is applied where PostgreSQL applies it: a timestamp with time zone is shown in it
  (`2026-03-02 00:00:00+01`), a text without an offset is read in it (a time that does not exist or is
  ambiguous as in the documentation, B.2), and `date_trunc`, `extract` (not `epoch`), `::date` and a
  cast to text use its wall clock. A zone the database does not know is 22023, as is an unknown `client_encoding`
  (the names of the documentation's table of character sets, compared without case and without `-`, `_` and
  blanks). POSIX-style zone strings other than the database's names (`PST8PDT` is one) are 22023. Time zone
  arguments (`date_trunc(field, ts, zone)`, `AT TIME ZONE`) are not supported. Binary results are
  instants and unchanged;
* `interval`: `interval '1 month'`, `interval '3' day`, `'2 hours'::interval`, `CAST(x AS
  interval)`; the input forms of PostgreSQL's `postgres` style (`1 year 2 mons 3 days
  04:05:06`, `2 days ago`, `@ 1 day`, `P1Y2M3DT4H5M6S`, `01:02:03.5`; a number without a unit is
  seconds; fractions of months become days at 30 a month); a result is written in that style
  (`1 mon`, `1 day 02:00:00`, `-1 years +1 day`) with type `interval` (OID 1186, binary format
  as `interval_send`). Operators: `timestamp ± interval` (months first, the day of the month
  cut to a shorter month: `2026-01-31 + 1 month` is `2026-02-28`), `date ± interval` (a
  `timestamp`), `interval ± interval`, `-interval`, `interval * n`, `n * interval`, `interval
  / n`, `timestamp - timestamp` (an interval of days and time, never months), `date - date`
  (days), `date ± integer`, and `=`, `<>`, `<`, `>`, `BETWEEN`, `IN` on intervals, and `ORDER BY`, `GROUP BY`, `DISTINCT`, `min`, `max` and `count(DISTINCT)` of an interval value (a month
  counts as 30 days, a day 24 hours: `1 day` and `24:00:00` are one group). So `ts >= now() - interval '1 month'` works. `extract(field FROM interval)` (9.9.1: the fields as
  the interval output function shows them, so `extract(minutes FROM interval '80 minutes')` is 20; `year`, `month`,
  `day`, `hour`, `minute`, `second`, `milliseconds`, `microseconds`, `decade`, `century`, `millennium`, and `epoch` of
  an interval without months; `quarter`, the weekday fields and `epoch` of an interval with months answer `0A000`,
  the page gives no rule for them) and `sum` of intervals (an interval) work. Not supported:
  `justify_*`, `age()`, `interval(p)` precision, the
  `sql_standard` and `iso_8601` output styles, intervals as columns, and `avg` of an
  interval. A parameter of type `interval` (OID 1186) is accepted in text and in binary format (the
  `interval_recv` layout: microseconds int64, days int32, months int32; psycopg 3 sends a `timedelta`
  so), and a parameter with no type that is added to or subtracted from a `timestamp` or
  `timestamptz` (`now() - $1`) is read as an interval, as PostgreSQL 16 does for an unknown-type
  operand (documentation 10.2, "Operators"); `$1::interval` is still the form that works for any other
  place. What is not supported is not always refused with `0A000`; the answers a client sees are:
  `avg` of intervals is 22P02, and the field
  range qualifiers `interval '1-2' year to month` and `interval '1 2:03:04' day to second` are 0A000 (an interval
  field range is not supported); `interval(0) '1.7 seconds'` is 42601 (a syntax error at the qualifier). Read each of
  them as "not supported";
* types of expressions follow PostgreSQL: `10/3` is `int4` (integer division), `10.0/3`
  `numeric`, `1.5::float8` `float8`, an aggregate or scalar subquery over `count` `int8`. `sum` of a
  `smallint` or `int` is `bigint` (PostgreSQL 16 documentation, 9.21 "Aggregate Functions"), so the division that
  follows it is an integer division (`sum(score) * 100 / 7` is `9485`), and a total past the `bigint` range fails with
  22003; `sum` of a `bigint` is `numeric`;
  a cast to a length cuts without an error (`'abcdef'::varchar(3)` is `abc`), `character(n)` is padded
  to n, `char` without a length is `character(1)`, and `numeric(p,s)` rounds to s places (22003 when
  the value does not fit);
* a `numeric` quotient and `avg` have PostgreSQL's scale: at least 16 significant digits and no fewer
  places than either operand, here at most 30 places (PostgreSQL goes further);
* integer arithmetic stays in its width and fails with 22003 past it (`integer out of range`,
  `bigint out of range`), also in the RowDescription of a Describe;
* `SET`, `RESET`, `SHOW`, `BEGIN`/`COMMIT`/`ROLLBACK` (each statement reads the newest
  version, or the session's `oliviadb.as_of`), `EXPLAIN`.

Column names are checked when a statement is planned, not when a row is evaluated: a name the
profile's table does not have (a typo, or a column hidden by `SENFLD`, `except` or `fields`)
is SQLSTATE 42703 whatever the rows are, also on an empty result, with a false `WHERE`,
and in the columns a client's Describe asks for (PostgreSQL 16 documentation, Appendix A).

Not supported (refused by name): `UNION`/`INTERSECT`/`EXCEPT`, `RIGHT`/`FULL` joins,
a join group that is not left-deep (`FROM a JOIN (b JOIN c ON ...) ON ...`) and an alias on a group
(`FROM (a JOIN b ON ...) AS j`), which answer 0A000 naming the form (a left-deep group
in parentheses, `((a JOIN b ON ..) JOIN c ON ..)`, is read), window functions other than `row_number`, floating-point literals, `COPY` (0A000, also
`COPY (SELECT ...) TO STDOUT`), the function call protocol. Texts compare by code points (no collations).

### Settings and transaction modes

A setting or a transaction mode is **honoured**, **refused** or **taken without effect**. None of the ones taken without
effect protects anything.

**Honoured**

| Sent | Effect |
|---|---|
| `BEGIN READ ONLY`, `START TRANSACTION READ ONLY`, `SET TRANSACTION READ ONLY`, `SET transaction_read_only = on` | `INSERT`, `UPDATE` and `DELETE` in the transaction are refused with 25006 ([SET TRANSACTION](https://www.postgresql.org/docs/16/sql-set-transaction.html)) |
| `SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY`, `SET default_transaction_read_only = on` | the same for every transaction of the session that follows, statements outside a block included, prepared before or after |
| `options=-c default_transaction_read_only=on` in the connection string ([libpq](https://www.postgresql.org/docs/16/libpq-connect.html#LIBPQ-CONNECT-OPTIONS)) | the same from the start of the connection; `RESET` returns to it |
| `READ WRITE` in the same places | allows writes where the server takes them; in a read-only transaction after its first query it is 25001 |
| `SET LOCAL ...`, `ROLLBACK` | a `LOCAL` value ends with its transaction; a rollback takes back what was set in it |
| `statement_timeout`, `TimeZone`, `oliviadb.as_of`, `application_name` | as described in this page |
| `search_path` | chooses between tables of the same name. Unlike PostgreSQL, an unqualified name that only one schema has is found whatever `search_path` says |

**Refused**

| Sent | SQLSTATE |
|---|---|
| `ISOLATION LEVEL SERIALIZABLE` or `REPEATABLE READ`, in `BEGIN`, `SET` or `SET SESSION CHARACTERISTICS`. The statements of one transaction do not read one snapshot: each reads the newest committed data, which is `READ COMMITTED` | 0A000 |
| a parameter PostgreSQL 16 does not have, in `SET` and `RESET` (a name with a dot is taken, as PostgreSQL takes it) | 42704 |
| `lock_timeout`, `idle_in_transaction_session_timeout`, `idle_session_timeout`, `transaction_timeout` with a value other than 0 | 0A000 |
| `DateStyle` other than ISO, `bytea_output = escape`, `standard_conforming_strings = off` | 0A000 |
| `ROLLBACK TO SAVEPOINT` when the transaction has written since the savepoint, or has written and failed: a part of it cannot be undone, and the transaction commits nothing. `SAVEPOINT` and `RELEASE` are taken | 0A000 |
| `SET ROLE` to another user, `SET SESSION AUTHORIZATION` | 0A000 |
| `IntervalStyle` other than `postgres` | 0A000 |
| `set_config()`, which `pg_dump` calls first: `pg_dump` does not work against the projection | 0A000 |
| a value that is not of the parameter's type for the parameters that are applied, a clause that is not SQL | 22023, 42601 |

`SET row_security = off` is taken with a WARNING (01000): a profile's row rules always filter.

**Taken without effect**: every other parameter of PostgreSQL 16 (`extra_float_digits`, `work_mem`,
`synchronous_commit` and the like; `SHOW` gives the value back), `DEFERRABLE`, the order of day and month in
`DateStyle` (dates are written as ISO), `client_encoding` other than UTF8 (the server speaks UTF8), `LISTEN`,
`UNLISTEN`, `DEALLOCATE`, `CLOSE`, `DISCARD PLANS` / `SEQUENCES` / `TEMP`.

In the start-up packet of a connection, the read-only parameters and the `-c` settings of `options` are applied;
a setting there that cannot be taken is warned about and does not end the connection, so that a driver's defaults
do not shut it out.

### Catalogs

`information_schema` (`schemata`, `tables`, `views`, `columns`, `table_constraints`,
`key_column_usage`, `referential_constraints`) and the parts of `pg_catalog` clients read
(`pg_namespace`, `pg_class`, `pg_attribute`, `pg_type`, `pg_index`, `pg_constraint`,
`pg_settings`, and empty `pg_description`, `pg_trigger`, `pg_policy`, ...), with
`format_type`, `pg_get_indexdef`, `pg_get_constraintdef`, `::regclass`. All show only
what the session's profile lets it see. A few client queries that use constructs outside
the subset are answered from the projection's own catalogs (psql's publications and
triggers of a table, pgJDBC's primary and foreign key metadata; `oliviadb_sql::pgcat`).
`pg_type` has a row for every type the projection sends or accepts, so a driver finds the OID of
a RowDescription column: the types of the columns, `timestamp`, `interval` and its array type
`_interval`, `int2vector`, `_text` (`text[]`), and `name` with `_name`.

Also answered (PostgreSQL 16 documentation, "System Catalogs", chapter 53): `pg_database`
(the served database: owner, UTF8, libc provider, `C` collation, no access list), `pg_roles`
and `pg_user` (the catalogs' owner and the session's own role, which can log in; no other
attribute), an empty `pg_proc`, `pg_opclass`, `pg_enum` and `pg_tablespace` (the projection
defines no functions, non-default operator classes, enum types or extra tablespaces),
`default_table_access_method` (`heap`), `array_agg` (with `ORDER BY`), and
`(array)[n]` subscripts, `current_schemas`, `array_to_string`, `pg_encoding_to_char`,
`replace`, `(VALUES ...) alias(columns)` in FROM, `x op ALL (array)`, `pg_get_keywords()` in
FROM (the key words of PostgreSQL 16, Appendix C: `word`, `catcode`, `barelabel`, `catdesc`, `baredesc`; the
two description columns use the wording of Appendix C, which the function's page leaves open), and
`information_schema.sequences`, `pg_catalog.pg_sequences` and `pg_catalog.pg_sequence` with their columns and no rows (the projection has no
sequences; Hibernate's `ddl-auto=validate` reads them first). pgJDBC's `getIndexInfo` is answered with
the primary key of each table, one row per key part (`TYPE` 3, `ASC_OR_DESC` `A`).
A table has no other index.

What was run against 0.7.0, on a server that takes writes: each client connects, reads a table, and in a
read-only mode cannot write (SQLSTATE 25006).

| Client | Version | Read-only modes tried | Result |
|---|---|---|---|
| psql | 16.16 | `BEGIN READ ONLY`, `SET default_transaction_read_only`, `PGOPTIONS` | works |
| pgJDBC | 42.7.15 (Java 21) | `setReadOnly` in a transaction, `readOnlyMode=always`, `options` in the URL; with `autosave` default and `always` | works |
| psycopg 3 | 3.3.10 | `read_only`, `options`; nested `transaction()` in a read-only session | works |
| SQLAlchemy with psycopg 3 | 2.1.10 | `postgresql_readonly` | works (0.6.8 and earlier need `create_engine(..., use_native_hstore=False)`) |
| pg_dump | 16.16 | | **not supported**: it is told so at its first statement, `set_config()`, and it copies data with `COPY`, which is refused. Export through the [network API](network-api.md) |
| Hibernate ORM | 6.6.4 (pgJDBC 42.7.15) | `Connection.setReadOnly` | works: `ddl-auto=validate` and `none`, `find`, HQL with `like` and `count`; map a `CHAR` column with `@JdbcTypeCode(SqlTypes.CHAR)`, or `validate` fails |

The calls each was tried with in more detail (`x` = works, read-only):

| Client | Calls | Result |
|---|---|---|
| psql 16 (container `postgres:16`; `tools/psql-docker.sh`) | `\dt`, `\dn`, `\d` and `\d+` of a table, `\l`, `\du`, `\df`, `\gdesc`, queries, `EXPLAIN` | x |
| psql 16 describe queries `\dT`, `\dx`, `\dp` (the statements written from `describe.c` of PostgreSQL's REL_16_STABLE, run through the wire protocol) | no types, no extensions, empty access lists | x |
| psql 19 | `\dt`, `\dn`, `\d` (its describe queries start with a comment, which is skipped as PostgreSQL's lexer does), TLS | x |
| pgJDBC 42.7.15 | statements, prepared statements with server-side preparation and binary transfer, `ResultSetMetaData`, `DatabaseMetaData.getSchemas`, `getTables`, `getColumns`, `getPrimaryKeys`, `getImportedKeys`, `getIndexInfo`, `getTypeInfo`, `getBestRowIdentifier` (the primary key columns, so a grid can be edited), `getFunctions`, `getProcedures` (no rows: the projection defines no functions), `getTablePrivileges`, `getColumnPrivileges` (SELECT only: the projection is read-only, and access is by the profile) | x |
| pgJDBC 42.7.3, 42.7.4, 42.7.5, 42.7.11 and 42.7.14 | the `DatabaseMetaData` calls of the row above | x |
| sqlacodegen 5.0.1 (SQLAlchemy 2.1.10, psycopg 3.3.11) | schema reflection (`sqlacodegen --schemas ...`), generating declarative classes with primary keys, foreign keys and relationships | x |
| psycopg 3.3.10 and psycopg2 2.9.13 (Python 3.14) | statements, parameters, binary transfer, `RealDictCursor`, `read_only`, result metadata (type code, precision, scale) | x; named (server-side) cursors and `COPY` refused, see [ETL and BI tools](#etl-and-bi-tools) |
| pgJDBC 42.7.15, `setTransactionIsolation` and `getTransactionIsolation` | `SHOW TRANSACTION ISOLATION LEVEL`, `SET SESSION CHARACTERISTICS` | x (always read committed; a stronger level is warned about) |
| psqlodbc 18.00.0009 (the statements of its `PGAPI_ForeignKeys_new`, read from the tag's source: it schema-qualifies `generate_series` and `array_lower`; the driver itself was run only as 18.00.0008, whose statements are those of 17) | `SQLForeignKeys` by parent table and by child table | x (unit and catalog tests on the driver's statements; 0.6.0 answered 42703 for 18.00.0009) |
| psqlodbc 17 through unixODBC 2.3 (macOS, `isql` and a C program calling the ODBC catalog functions; statements read from the driver's own `CommLog`) | connect, `SQLTables`, `SQLColumns`, `SQLPrimaryKeys`, `SQLForeignKeys` (by parent table, by child table), `SQLStatistics` (the primary key's index), `SQLSpecialColumns`, `SQLGetTypeInfo`, `SQLProcedures`, `SQLProcedureColumns` (no rows: no functions), `SQLTablePrivileges`, `SQLColumnPrivileges`, direct and prepared statements with parameters, transactions, a static cursor, the read-only refusal (25006) | x |

`pgjdbc_metadata_calls_answer`, `sqlacodegen_generates_classes` and `psql_describes_a_table` in
`open/crates/oliviadb-server/tests/sql_native.rs` run the real clients (a `java` and the
driver jars named by `OLIVIADB_PGJDBC_JAR`, or `~/.m2` including 42.7.4 and 42.7.11 beside the
newest; `OLIVIADB_SQLACODEGEN`; `OLIVIADB_PSQL`, which may be `tools/psql-docker.sh`); without
them they report themselves skipped.
`psql_and_jdbc_catalog_queries_answer` runs the recorded queries of both clients
(`tests/fixtures/sql_clients/`, taken from the log of a PostgreSQL 16 server) in the session.
Index metadata beyond the primary key, `pg_description` comments and privileges
(`datacl`) are empty or absent. Where the catalogs differ from PostgreSQL's in a way a tool can see:

* `pg_class.relacl` and `pg_attribute.attacl` are `{oliviadb=r/oliviadb}`: the owner holds SELECT and no other
  privilege (the projection is read-only; a write is `25006`), where PostgreSQL's are NULL for the default
  privileges. NULL is not used because a driver reads it as the owner's default of every privilege and would show the
  tables as writable. psql's `\dp` therefore prints `oliviadb=r/oliviadb` under "Access privileges" and a `col:`
  line per column under "Column privileges", where PostgreSQL prints an empty cell.
* Hibernate 6 and Spring Data JPA read the projection with `@Immutable` entities and `ddl-auto=validate` or `none`
  (tested with Hibernate ORM 6.6.4, as in the table above). HQL `like`, which Hibernate
  writes with `escape ''`, is taken from 0.7.0. Nothing is written: with `ddl-auto=create`, `create-drop` or `update` Hibernate logs each
  refused DDL (`cannot execute CREATE in a read-only transaction`) as a warning and starts anyway, so those settings
  do not fail and do not create anything.
* ODBC's `SQLTablePrivileges` and `SQLColumnPrivileges` (psqlodbc 17) and pgJDBC's `getTablePrivileges` and
  `getColumnPrivileges` report SELECT, and nothing else, for the tables of the projection (grantor and grantee
  `oliviadb`, not grantable): `information_schema.column_privileges` and `table_privileges` list the one privilege.
  Before 0.6.4 ODBC reported INSERT, UPDATE, DELETE and REFERENCES = YES, and pgJDBC no rows.
* psql 16 `\dx` works (no extensions); psql 19's `\dx` calls `pg_available_extensions()`, which answers no rows from 0.6.4 on (before it failed with `the function pg_available_extensions() in FROM is not supported`). The tested psql is 16.
* `pg_tables` lists the tables of the projection only, not the `pg_catalog` and `information_schema` tables
  PostgreSQL lists, and `information_schema.columns` has no rows for `pg_tables`; `pg_matviews` (no rows: no materialized
  views) and `information_schema.constraint_column_usage` (the columns of the primary and foreign keys) exist from 0.6.4 on
  (they were 42P01).
* `::regclass` shows the relation's name, and compared with a number (`WHERE a.attrelid =
  'customer.customer'::regclass`, the usual client form) it is the relation's oid; a name that is no relation of the
  projection is 42P01 there. The literal is read as SQL identifiers (`'customer."order"'::regclass`), and
  `::regclass::oid` is the oid.

### ETL and BI tools

What was run against the projection of a schema-described store (the `shop` schema above: two
tables, a parent key and a child key, a decimal and a timestamp column), as the user `north`.
Python 3.14 with psycopg 3.3.10 and psycopg2 2.9.13, pgJDBC 42.7.15 on Java 17, psql 16 (the
`postgres:16` image), server version string `16.0`. The probes are statement lists a data
integration tool issues: connection setup, catalog browsing, extraction queries. The clients listed here and in
the table above are the tested ones; psqlodbc is among them (found and fixed for it in 0.6.0: parenthesized join groups in `FROM`, `pg_class.relhassubclass`, `pg_index.indnkeyatts`, the lower-case `operator(pg_catalog.=)` shapes of its primary key and best-row-identifier queries, and for `SQLForeignKeys`, `SQLStatistics`, `SQLProcedureColumns` and `SQLColumnPrivileges`: its foreign key query is answered from the key view, `pg_index.indkey` and `indoption` have the `int2vector` type the driver reads them by, `pg_proc` has the argument columns and `has_function_privilege` answers, and `information_schema.column_privileges` lists the four column privileges of the catalogs' owner).
For Informatica, Qlik, DBeaver, DataGrip, Metabase and Power BI this page claims nothing.

A tool that reaches PostgreSQL through psycopg, pgJDBC or the protocol as psql uses it issues
the statements below; a tool that needs more fails with the errors listed here.

| What an ETL tool does | Statement or call | Result |
|---|---|---|
| Connect and identify the server | `SELECT version()`, `SHOW server_version`, `current_setting('server_version_num')`, `SHOW client_encoding`, `SHOW standard_conforming_strings`, `SHOW TimeZone`, `SHOW transaction_isolation`, `SELECT current_database(), current_schema(), current_user` | works (`PostgreSQL 16.0 (OliviaDB SQL projection, read-only)`) |
| Session setup | `SET extra_float_digits`, `SET application_name`, `SET client_encoding`, `SET DateStyle`, `SET statement_timeout`, `SET search_path`, `RESET ALL`, `DISCARD ALL`, `SET TIME ZONE 'UTC'`, `SET NAMES 'UTF8'`, `SHOW TRANSACTION ISOLATION LEVEL`, `SHOW TIME ZONE` | works. The last four forms were refused before 0.6.0 (pgJDBC's `getTransactionIsolation` failed with 42601). `SET TIME ZONE` is applied (see [SQL](#sql)); `SET intervalstyle` to `sql_standard`, `iso_8601` or `postgres_verbose` is refused with 0A000 (the interval styles other than `postgres` are not written), `RESET TIME ZONE` and `RESET ALL` reset the zone |
| Transaction mode | `SET SESSION CHARACTERISTICS AS TRANSACTION ...`, `BEGIN ...`, `setReadOnly(true)` | `READ ONLY` is honoured (a write is 25006); `REPEATABLE READ` and `SERIALIZABLE` are warned about and give read committed: see [Settings and transaction modes](#settings-and-transaction-modes) |
| Table list | `information_schema.tables`, `information_schema.columns` (type, length, precision, scale, nullability), `pg_class` with `pg_namespace`, `pg_attribute` with `format_type`, `pg_catalog.pg_tables` (new in 0.6.0), `pg_catalog.pg_views` (empty), pgJDBC `getSchemas`, `getTables`, `getColumns`, `getPrimaryKeys`, `getImportedKeys`, `getExportedKeys`, `getCrossReference`, `getBestRowIdentifier`, `getTypeInfo`, `getIndexInfo` | works. A parent key is reported as a foreign key (`<table>_parent_fkey`) |
| Structure of a query without data | `SELECT ... WHERE 1=0`, result metadata of psycopg and JDBC (type code, precision and scale of `numeric(9,2)`, `timestamptz`) | works |
| Extraction | `SELECT` with `ORDER BY`, `LIMIT/OFFSET`, `FETCH FIRST n ROWS ONLY`, key range and timestamp predicates for incremental loads, joins of parent and child, `GROUP BY`; prepared statements with parameters (text and binary transfer); pgJDBC with `setFetchSize` inside a transaction (the portal is read in batches) | works |
| Extraction with a named cursor | psycopg's `cursor(name=...)` and psycopg2's server-side cursor (`DECLARE ... CURSOR`, `FETCH`) | **refused**: `DECLARE is not supported by the SQL projection` (psycopg 3 first fails on `pg_catalog.pg_cursors`). Use a client-side cursor, pgJDBC's fetch size, or page by key range |
| Bulk extraction | `COPY ... TO STDOUT` (psycopg `copy`, `copy_expert`, pgJDBC `CopyManager`) | **refused**: 0A000, "use SELECT" |
| Loading into OliviaDB | `INSERT`, `UPDATE`, `DELETE`, `COPY ... FROM`, batch inserts | **refused** (25006): the projection is read-only for schema-described data. Load through the [network API](network-api.md), `oliviadb import` or the [Kafka sink connector](kafka.md) |
| Other catalog and function calls | `pg_stats`, `pg_stat_user_tables`, `pg_stat_activity`, `pg_extension`, `pg_enum`, `pg_total_relation_size`, `pg_table_size`, `pg_is_in_recovery`, `txid_current`, `set_config`, `to_char`, `UNION`, `TABLESAMPLE`, `SHOW ALL`, table privileges (`relacl`: pgJDBC `getTablePrivileges`, `getColumnPrivileges`), `getFunctions`, `getProcedures` | **refused or empty**, with an error that names the missing relation, function or column |
| Statements that are accepted and do nothing | `LISTEN`, `UNLISTEN`, `DEALLOCATE`, `CLOSE` | answered with their command tag; no notification is ever delivered. The full list: [Settings and transaction modes](#settings-and-transaction-modes) |

The user's profile governs what a tool sees: a masked column is `text` and shows the masked value
to the extraction too, and `rows` rules filter the extract, so a tool that counts rows on both
sides compares what the profile allows (see the table list above). For a full extract of a
table with an ETL tool, the choices are a profile that grants the whole table to a service user,
a key-range loop (`WHERE id > $last ORDER BY id LIMIT 1000`), or the [change
stream](network-api.md#change-stream-cdc) after an initial load.

`etl_driver_statements_answer` in `open/crates/oliviadb-server/tests/sql_native.rs` runs the
statements added for this section (`SHOW TRANSACTION ISOLATION LEVEL`, `SET TIME ZONE`, `SET
NAMES`, `pg_tables`, `pg_views`). The rest of the table was run by hand with the clients named
above; the statement lists are not kept as tests. Expected values are PostgreSQL's: the
`SET`/`SHOW` forms from its documentation (SET, "Description"), and `SHOW TRANSACTION ISOLATION
LEVEL`, which the SHOW page does not list, because pgJDBC sends it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect our ETL tool to the OliviaDB SQL projection: list
    the tables with information_schema, extract the Order table incrementally by its timestamp
    with a key-range loop, and compare the row count with the network API's count. Run it with
    psycopg against a local server, and report which statements the projection refused.
    ```

### Evidence

Data described by an OliviaDB schema: `open/crates/oliviadb-server/tests/sql_native.rs` writes
through the network API and reads with SQL per profile (rows rules, `partial(4)` masks showing
the last four characters, `pii masked`, `except`, `get` without `list`, no profile), as of a
version before and after a change, refused writes, DDL and `AS OF SOURCE`, the scan limit; the
SQLSTATEs are PostgreSQL's (Appendix A of its documentation); `float8` and `timestamptz` text
as a PostgreSQL 16 server writes them (`oliviadb_sql::value::float_text`). The guide's psql
session above runs in CI.

Data described by a DBD/PSB:

Expected rows come from outside OliviaDB: segments built by the tests themselves (code page
037, packed decimal) and the rows PostgreSQL returns for the same tables and statements;
psql (a local psql named by `OLIVIADB_PSQL`, psql in an existing container
named by `OLIVIADB_PSQL_CONTAINER`, else a throwaway `postgres:16` container; without any the
tests report themselves skipped),
pgJDBC (`dli/oliviadb-sql-jdbc-test` of the `oliviadb-java` repository), and the HA pair across kill -9 of the
primary (an Enterprise test). Rights tests: a column outside
SENFLD is absent, a masked column masked, a segment outside SENSEG absent, rows outside
ROWS absent, writes refused.

### Open

* `IN` on two parts of one composite key looks up by the first and filters on the other.
* NULL on data described by a DBD, a copybook or a Java class: such a layout has no NULL
  (`docs/schema-language.md`, optional fields), a blank or zero is that value. Use `NULLIF` in the
  query where a blank means none.
* Indexes beyond the primary key: secondary indexes (XDFLD) are not used by plans yet;
  asynchronous indexes with a freshness mark are not built.
* Range conditions on key columns are filters on a scan, except the bounds of a text or
  integer key on schema-described data ([plans](#plans-limits)). On data described by a DBD
  character keys sort by their encoded bytes, SQL texts by code points. 88-level meanings are
  not columns.
* Logical databases and logical relationships, GSAM, HSAM: not served (as for agents).
* The tested clients are psql, pgJDBC, psycopg, psycopg2 and psqlodbc (see [ETL and BI tools](#etl-and-bi-tools)); Arrow Flight for extracts. Server-side cursors (`DECLARE`, `FETCH`), `COPY ... TO STDOUT`, set operations, `to_char` and the table privileges columns (`relacl`) are refused or absent.
* The change stream is applied at startup (`apply`); a node that applies a live stream
  embeds `oliviadb_sql::server::Server` next to its applier.
* Schema-described data: a scan walks the aggregate's entries from the fixed key prefix and
  counts every entry it reads against `scan_rows` (the children of a row are skipped, the
  other node types of a level are not); lookup indexes are used for equalities on all their
  parts only; variants are columns, not views; the projection runs on the network server of a single node, not on an HA standby; pgJDBC and psql are tested against it.
