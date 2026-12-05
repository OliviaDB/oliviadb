<!-- SPDX-License-Identifier: Apache-2.0 -->
# The SQL projection

The SQL projection shows your hierarchical (DL/I) databases as read-only SQL tables, served over
the PostgreSQL protocol. `psql`, JDBC (pgJDBC), ODBC and BI tools connect to it as to a
PostgreSQL server, with no driver of OliviaDB's own. Each segment type is a table, each field a
column, and a child's table carries its parents' keys, so a report joins the hierarchy as it
would join relational tables.

Use it when:

* analysts and BI tools need reports on data that DL/I programs keep;
* you check a migration: count and compare records with SQL instead of a program;
* a team that knows SQL needs to read the data without learning DL/I calls.

It does not write. The hierarchy stays the system of record, changed only by the programs;
`INSERT`, `UPDATE`, `DELETE` and DDL are refused. Each user sees only what a profile (an agent
PSB) grants: segment types, fields, rows, masked values.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/sql.svg"

<figcaption>Programs write the hierarchical databases; the SQL projection serves them read only over the PostgreSQL protocol, each user seeing only what its profile grants; on an HA pair it runs on the standby</figcaption>
</figure>

## Turn it on and off

The projection is a server of its own, `oliviadb-sql-server --config FILE`, beside the
databases it reads. It is on while that process runs.

| Where | On | Off |
|---|---|---|
| One machine | run `oliviadb-sql-server --config sql.json` (the file below) | stop the process |
| The container image | on by default: port 5432, the demo bank's databases (`OLIVIADB_REPLICA`, `OLIVIADB_LIBRARY` and `OLIVIADB_AGENT_PSB` choose others), user `OLIVIADB_SQL_USER` (default `oliviadb`) with the password `OLIVIADB_SQL_PASSWORD` or the generated `/data/sql-password` | `OLIVIADB_SQL=0` ([the container image](docker.md)) |
| An HA pair (Enterprise) | `oliviadb-ha-node ... --sql sql.json` on each node: the standby serves, the primary refuses sessions while it has a standby | leave out `--sql` |

The configuration file is JSON; paths in it are relative to the file:

| Key | Meaning | Default |
|---|---|---|
| `listen` | the address of the PostgreSQL protocol | `127.0.0.1:5432` |
| `replica`, `library` | the store that holds the databases; the directory of their DBD sources | required |
| `databases` | the DBDs served | those the users' PSBs name |
| `users` | each `{"name", "password", "psb", "attrs", "scan_rows", "timeout_ms"}`: the password as a SCRAM-SHA-256 verifier (`oliviadb-sql-server --scram`, below), the profile PSB, the user's attributes for row rules (`$USER.<attribute>`), the user's [limits](#limits) | required |
| `tls` | `{"cert", "key"}` (PEM files): TLS for clients that ask for it | none |
| `key_file` | 32 bytes: the key of TOKEN masks (the agent API's key file gives the same tokens) | a new random key at each start |
| `max_connections`, `max_connections_per_address` | sessions in all (one more is refused with SQLSTATE 53300), and from one client address | 100; 0 (no limit per address) |
| `auth_timeout_ms`, `idle_timeout_ms` | time a client has to authenticate; time an authenticated session may stay idle | 60 000; 0 (no limit) |

`OLIVIADB_SQL_LOG=1` in the environment logs statements and errors on standard error.

## A first session

This session serves the parts database of [the DL/I start page](dli-quickstart.md) to a
reporting user. Every block runs in CI, in order, in one directory (`tools/docs-snippets.py`,
group `guide-sql`), with `oliviadb`, `oliviadb-sql-server` and `psql` on `PATH`.

The database's DBD, in `lib/`: a `PART` root keyed by part number, with `STOCK` children keyed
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

The reporting user's profile is an agent PSB ([agent data access](agent-data.md)): it may read
both segment types (`SENSEG`) and every row of the database (`ROWS ... ALL=YES`; a rule such
as `ROWS DBDNAME=PARTDB,SEGMENT=STOCK,FIELD=LOC,OP=EQ,VALUE=$USER.SITE` would show each user
the stock of its own site only). It is kept outside `lib/`, which holds the programs' DBDs and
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

Start the projection. The configuration holds the password only as a SCRAM-SHA-256 verifier,
which `oliviadb-sql-server --scram` makes from the password on its standard input:

<!-- test: guide-sql/02-start.sh -->
```sh
printf '%s\n' 'change-me' > reports-password
cat > sql.json <<JSON
{"listen": "127.0.0.1:5432", "replica": "replica", "library": "lib",
 "users": [{"name": "reports", "psb": "reports.psb",
            "password": "$(oliviadb-sql-server --scram < reports-password)"}]}
JSON
oliviadb-sql-server --config sql.json >> sql.log 2>&1 &
echo $! > oliviadb.pid
until pg_isready -q -h 127.0.0.1 -p 5432; do sleep 0.2; done
```

Connect with `psql` as `reports`, list the tables, and join the hierarchy:

<!-- test: guide-sql/03-query.sh -->
```sh
export PGPASSWORD=$(cat reports-password)
psql -X "host=127.0.0.1 port=5432 user=reports dbname=oliviadb" \
  -c '\dt partdb.*' \
  -c 'SELECT p.partno, p.desc, s.loc, s.qty FROM partdb.part p JOIN partdb.stock s ON s.part_partno = p.partno ORDER BY 1, 3' \
  -c 'SELECT count(*) AS parts FROM partdb.part'
```

<!-- test: guide-sql/03-query.out -->
```text
          List of tables
 Schema | Name  | Type  |  Owner
--------+-------+-------+----------
 partdb | part  | table | oliviadb
 partdb | stock | table | oliviadb
(2 rows)

 partno |  desc   | loc  |  qty
--------+---------+------+--------
 P00001 | BOLT    | NRTH | 000120
 P00001 | BOLT    | SOUT | 000040
 P00002 | HEX NUT | NRTH | 000300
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

Stop the projection with `kill $(cat oliviadb.pid)`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, set up OliviaDB's SQL projection for our DL/I databases:
    an agent PSB per reporting role (SENSEG, SENFLD, ROWS, MASK), a sql.json with SCRAM
    verifiers and TLS, and a psql script that checks each role sees only its tables, columns
    and rows and that writes are refused. Run it against a local oliviadb-sql-server and show
    the output.
    ```

## Limits

| Limit | Default | Past it | Change it |
|---|---|---|---|
| Rows one statement may read without a key (a scan) | 100,000 | SQLSTATE 54000, the statement ends | the user's `scan_rows` (a number, or `"unlimited"`) |
| Time one statement may run | 30 s | SQLSTATE 57014 | the user's `timeout_ms`; lower within a session with `SET statement_timeout` |
| Sessions | 100 | SQLSTATE 53300 | `max_connections`, `max_connections_per_address` |
| Writes, DDL, `SELECT ... FOR UPDATE` | refused | SQLSTATE 25006 | – |
| The primary of an HA pair that has a standby | refuses sessions | SQLSTATE 57P03, naming the standby | connect to the standby |
| The SQL accepted | a subset of PostgreSQL's `SELECT` | the construct is refused by name | [SQL](#sql), below |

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
* Each node reads its own copy of the data (layer-1 data is applied by each node from the
  same change stream, `docs/ha.md`).
* Every session knows the version it reads and how fresh it is: `SHOW oliviadb.version` (the
  newest version), `SHOW oliviadb.position` (the source time of the newest change applied),
  `SHOW oliviadb.lag_ms` (now minus that source time), `SHOW oliviadb.role`
  (`standby`, `primary`, `single`). The startup parameters report `in_hot_standby` and
  `default_transaction_read_only = on`.

### Tables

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
* **Types**: character fields `varchar(n)`; packed decimal `numeric(2n-1, scale)`;
  zoned decimal `numeric(n, scale)`; binary `numeric(5|10|20, scale)`; other bytes
  `bytea`; occurrence numbers `integer`. Bytes that are not valid for a numeric field's
  encoding read as NULL; in a character field as the text `x:` followed by the bytes in
  hexadecimal.
* **REDEFINES**: the base table holds the fields every variant has. Each variant is a
  view with the base columns and that variant's fields, holding the rows of that
  variant: the variant the writer recorded in the version (Java `@When`, native clients),
  else the variant whose discriminator values the row's discriminator field has.
* Without `ORDER BY` rows come in hierarchic sequence (key order of the source).

### Rights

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
it (filters, joins, aggregates, results).

### Reading as of a version

```sql
SELECT ... AS OF VERSION 7392811893096448;
SELECT ... AS OF SOURCE 15781339290763182080;      -- a source time (store clock)
SELECT ... AS OF TIMESTAMP '2026-01-05 10:00:00';  -- UTC, converted to a source time
SET oliviadb.as_of = '2026-01-05 10:00:00';             -- for the session; RESET oliviadb.as_of
```

A source time selects the version that holds the database as the change stream left it
at that time (the newest unit applied at or before it); a time before the first unit is
refused (`22023`). A version beyond what the node holds is refused.

### Plans, limits

* A table is read by **key** when equalities fix its leading key columns (from the root
  down; a join on the foreign key is a key lookup per outer row), else by a **scan** of
  the segment type, which skips other subtrees.
* `EXPLAIN` shows the plan: `Index Scan using <table>_pkey` with the key condition, or
  `Seq Scan`, the filters, the row predicate, the version read, and the limits.
* **Limits** come from the user's profile in the configuration: `scan_rows` (rows a
  statement's scans without a key may read; default 100 000; `"unlimited"`) and
  `timeout_ms` (default 30 000), lowered by `SET statement_timeout`. Exceeding them ends
  the statement with `54000` or `57014`. A client's cancel request ends it too.
* The system's lock is held for at most 512 entries at a time: a long report never holds
  the change stream applier back, and reads one consistent version (MVCC).

### SQL

Read-only: `INSERT`, `UPDATE`, `DELETE`, DDL, `SELECT ... FOR UPDATE`, `READ WRITE`
transactions are refused with `25006`. Supported:

* `SELECT [DISTINCT] ... FROM t [alias] {[INNER|LEFT|CROSS] JOIN t ON ...} | , t` with
  derived tables `(SELECT ...) alias`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY` (columns,
  aliases, positions), `LIMIT`/`OFFSET`/`FETCH FIRST`, `AS OF`;
* expressions: arithmetic in exact decimals, `||`, comparisons, `AND OR NOT`, `IS NULL`,
  `IN (list)`, `IN (SELECT ...)`, `EXISTS`, scalar subqueries (correlated), `LIKE`/`ILIKE`,
  `~` and `!~` regular expressions (literals, `.`, classes, groups, `* + ?`, anchors),
  `BETWEEN`, `CASE`, casts, `row_number() OVER (PARTITION BY ... ORDER BY ...)`;
* functions: `count sum min max avg string_agg bool_and bool_or`, `upper lower trim
  length substr concat coalesce nullif abs round`, `version() current_database()
  current_schema() current_user`, `oliviadb_version() oliviadb_role() oliviadb_position()`;
* `SET`, `RESET`, `SHOW`, `BEGIN`/`COMMIT`/`ROLLBACK` (each statement reads the newest
  version, or the session's `oliviadb.as_of`), `EXPLAIN`.

Not supported (refused by name): `UNION`/`INTERSECT`/`EXCEPT`, `RIGHT`/`FULL` joins,
window functions other than `row_number`, floating-point literals, `COPY`, the function
call protocol. Texts compare by code points (no collations).

### Catalogs

`information_schema` (`schemata`, `tables`, `views`, `columns`, `table_constraints`,
`key_column_usage`, `referential_constraints`) and the parts of `pg_catalog` clients read
(`pg_namespace`, `pg_class`, `pg_attribute`, `pg_type`, `pg_index`, `pg_constraint`,
`pg_settings`, and empty `pg_description`, `pg_trigger`, `pg_policy`, ...), with
`format_type`, `pg_get_indexdef`, `pg_get_constraintdef`, `::regclass`. All show only
what the session's profile lets it see. A few client queries that use constructs outside
the subset are answered from the projection's own catalogs (psql's publications and
triggers of a table, pgJDBC's primary and foreign key metadata; `oliviadb_sql::pgcat`).

Tested clients: psql 16 (`\dt`, `\dn`, `\d table` with keys and referencing tables,
queries, TLS) and pgJDBC 42.7.15 (statements, prepared statements with server-side
preparation and binary transfer, `ResultSetMetaData`, `DatabaseMetaData.getTables`,
`getColumns`, `getPrimaryKeys`, `getImportedKeys`).

### Protocol and authentication

PostgreSQL frontend/backend protocol 3.0: simple and extended query (named statements and
portals, `Execute` with a row limit, binary results for integers, numeric, text and
bytea, binary parameters for integers and text), cancel requests. Authentication is
SCRAM-SHA-256 (no channel binding); an unknown user goes through the same exchange and
fails like a wrong password. TLS when the configuration names a certificate.

### Configuration

```json
{
  "listen": "0.0.0.0:5432",
  "replica": "replica", "library": "library",
  "databases": ["CUSTDB"],
  "load": [{"dbd": "CUSTDB", "unload": "CUSTUNLD.rdw"}],
  "apply": ["capture.log"],
  "tls": {"cert": "server.pem", "key": "server.key"},
  "key_file": "master.key",
  "users": [
    {"name": "teller", "password": "SCRAM-SHA-256$4096:...", "psb": "teller.psb",
     "attrs": {"branch": "NORTH"}, "scan_rows": 100000, "timeout_ms": 30000}
  ]
}
```

`printf '%s\n' "$PASSWORD" | oliviadb-sql-server --scram` prints a verifier for `password`
(the password is read from standard input; on the command line it is refused, since other users
see command lines) (`"plain:..."` is
accepted for tests). `load` fills a replica directory that does not exist yet from
unloaded databases (`"format"`: the build's first unload reader when absent; the
enterprise build reads IMS HD Reorganization Unload data sets, format `hd`, and the other
formats of `oliviadb-dli-migrate`); `apply` applies change logs (units already applied are
skipped): a file name is read by the build's first change log reader, `{"log": FILE,
"format": NAME}` by the reader of that format. The open build has no such readers and
refuses `load` and `apply`; the enterprise build (`oliviadb-ha-node --sql`) reads IMS logs with data
capture records (format `ims-data-capture`, crate `oliviadb-dli-capture`). Relative paths are
relative to the file.
`OLIVIADB_SQL_LOG=1` logs statements and errors on standard error.

### Evidence

Expected rows come from outside OliviaDB: segments built by the tests themselves (code page
037, packed decimal) and the rows PostgreSQL returns for the same tables and statements;
psql (`tests/psql.rs`: a local psql named by `OLIVIADB_PSQL`, psql in an existing container
named by `OLIVIADB_PSQL_CONTAINER`, else a throwaway `postgres:16` container; without any the
tests report themselves skipped),
pgJDBC (`dli/oliviadb-sql-jdbc-test` of the `oliviadb-java` repository), and the HA pair across kill -9 of the
primary (`oliviadb-enterprise/crates/oliviadb-ha/tests/e2e_sql.rs`). Rights tests: a column outside
SENFLD is absent, a masked column masked, a segment outside SENSEG absent, rows outside
ROWS absent, writes refused.

### Open

* Indexes beyond the primary key: secondary indexes (XDFLD) are not used by plans yet;
  asynchronous indexes with a freshness mark are not built.
* Range conditions on key columns are filters on a scan (character keys sort by their
  encoded bytes, SQL texts by code points); 88-level meanings are not columns.
* Logical databases and logical relationships, GSAM, HSAM: not served (as for agents).
* ODBC and BI tools beyond psql and pgJDBC are untested; Arrow Flight for extracts.
* The change stream is applied at startup (`apply`); a node that applies a live stream
  embeds `oliviadb_sql::server::Server` next to its applier.
