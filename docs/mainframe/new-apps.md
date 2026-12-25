<!-- SPDX-License-Identifier: Apache-2.0 -->
# Stage 9: Open the data to new applications and agents

Once the databases are in OliviaDB, new code reads them where they are, while the programs go
on writing: over HTTP, the native protocol, SQL and MCP, each caller under a view PSB that says
which segments, fields and records it sees and which values are masked. There is no second
copy to keep in step and no extract job: every reader reads the committed state of the same
stores.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/sql.svg"

<figcaption>Programs and applications write one store; the SQL projection, like HTTP and MCP, serves it to each user under what its profile or view PSB grants</figcaption>
</figure>

**You are done when** each new consumer has its own API key (or SQL user), its own view PSB
with the least it needs, and a test that shows it cannot read what its view leaves out.

## 1. Who sees what: view PSBs

A view PSB is PSBGEN source with read-only `PROCOPT` (`G`, `O`, `P`, or `K` on a SENSEG) plus
OliviaDB's statements:

| Statement | Says |
|---|---|
| `SENSEG`, `SENFLD` | the segment types and fields the reader sees, as for a program |
| `ROWS DBDNAME=..,SEGMENT=..,FIELD=..,OP=EQ\|NE\|IN,VALUE=..` | which database records: a predicate on a segment with a unique sequence field, guarding it and everything below it; `VALUE=$USER.attr` takes the value from the reader's token; `ROWS DBDNAME=..,ALL=YES` every record |
| `MASK DBDNAME=..,SEGMENT=..,FIELD=..,HOW=REDACT\|TOKEN\|(PARTIAL,n)` | a value hidden, replaced by a keyed pseudonym, or shown by its last n characters |

The server maps each principal to its view in `dli.views` (stage 2). A database the view names
no PCB for, a segment no SENSEG names and a record outside `ROWS` are not found (404); a
principal without a view gets 403. Details: [agent PSBs](../agent-data.md#agent-psbs).

## 2. HTTP and the native protocol

`GET /v1/dli/DBD/SEGMENT/KEY` reads a segment by its path; `?tree=true` adds its children by
type, in hierarchic sequence; `GET /v1/dli/DBD/SEGMENT/KEY/CHILD` lists children (`limit`,
`after`). Fields come typed by the DBD's `FIELD` statements (`C` text, `P` a decimal string,
`H` and `F` integers, others hexadecimal). The native protocol serves the same as route `0x07`,
and the client libraries read the answers as they read native aggregates
([DL/I databases](../network-api.md#dli-databases)).

The rehearsal's report key reads part P00001 under `PARTVIEW` (stage 2): the description masked
to its last two characters, the orders database not in its view:

<!-- test: guide-mainframe/90-new-apps.sh -->
```sh
# A report reads the parts over HTTP under its view PSB: DESC masked, ORDDB not in its view.
curl -fsS --cacert server.pem -H "Authorization: Bearer $(cat reports-key)" \
  'https://localhost:8443/v1/dli/PARTDB/PART/P00001?tree=true' > part.json
grep -o '"fields":{[^}]*}' part.json
curl -sS -o /dev/null -w '%{http_code}\n' --cacert server.pem -H "Authorization: Bearer $(cat reports-key)" \
  'https://localhost:8443/v1/dli/ORDDB/ORDER/00000101'
```

<!-- test: guide-mainframe/90-new-apps.out -->
```text
"fields":{"LOC":"NRTH","QTY":"000120"}
"fields":{"LOC":"SOUT","QTY":"000040"}
"fields":{"DESC":"**LT","PARTNO":"P00001"}
404
```

The two STOCK children come first in the answer (`children`), then the PART segment's own
fields: `DESC` is `BOLT` masked to `**LT`. The orders database answers 404: for this reader it
does not exist.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, give our parts web service read access to PARTDB: a
    view PSB in views/ with only the segments and fields it shows, ROWS for its plants, MASK
    on the cost fields; an API key for its principal with the read scope, the view in
    dli.views; and a test that reads one part over GET /v1/dli and shows that a field outside
    SENFLD, a masked value and another plant's part do not come back.
    ```

## 3. SQL

The SQL projection serves the databases as tables over the PostgreSQL protocol, read only, to
`psql`, JDBC, ODBC and BI tools: one table per segment type, one column per field, each child's
table carrying its parents' keys so a report joins the hierarchy. The server that runs the
programs serves it itself (its `sql` section: `listen`, and `users` each with a `name`, a SCRAM
`password` verifier from `oliviadb-sql-server --scram`, and the view `psb` it reads under). A
statement reads one committed version and never waits for a program, nor a program for it.
`INSERT`, `UPDATE` and `DELETE` can be switched on as DL/I calls under the user's PSB, for test
data and small corrections; they bypass the programs' own validation. Set it up: [beside DL/I
programs](../sql.md#beside-dli-programs), [writes as DL/I calls](../sql.md#writes-as-dli-calls).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, add an sql section to our DL/I server with one
    reporting user per role, each under its own view PSB, SCRAM verifiers made with
    oliviadb-sql-server --scram, and TLS. Show with psql that a report joins PART and STOCK,
    sees what a batch program committed, and sees nothing of a unit of work in progress.
    ```

## 4. Agents over MCP

The server's MCP endpoint offers the tool `dli_read` (the same reads as `GET /v1/dli`) to an
agent whose key has the `read` scope, under that principal's view PSB, read only.
`"mcp_data": false` in the configuration keeps data out of MCP sessions ([MCP
server](../mcp.md)). **OliviaDB Enterprise** adds agent data access: search (`data_recall`),
change notification (`data_watch`) and browsing of IMS databases under agent PSBs with row
filters from the user's token ([agent data access](../agent-data.md)), and field meanings
derived from the COBOL copybooks ([semantic catalog](../semantic-catalog.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect our support agent to the DL/I server over MCP:
    an API key for its principal with the read scope, a view PSB with ROWS on the agent
    user's branch from its token and MASK on personal fields, and a test conversation that
    reads one customer through dli_read and shows a masked field and a refused path.
    ```

## 5. New data beside the old

New applications usually need data of their own too (a customer's preferences, a case, a
note). Keep it in **native aggregates** described in the schema language, in the same server,
with typed keys and typed clients generated for Rust, TypeScript, Python and Java ([write a
schema](../schemas.md), [typed clients](../typed-clients.md)). The DL/I databases stay as the
programs keep them, read through the views above; a new aggregate refers to them by their keys.
When a program is eventually rewritten, its data can move to an aggregate then, one database at
a time, or never.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, design the native aggregates our new claims service
    needs beside the IMS databases (which stay as the programs keep them): write the schema,
    the access profile of the service, generate the typed TypeScript client, and show one
    request that reads a policy from the DL/I database under the service's view PSB and
    writes a claim aggregate that refers to it by its key.
    ```

Back to [the runbook](../guide-mainframe.md), or on to [troubleshooting](troubleshooting.md).
