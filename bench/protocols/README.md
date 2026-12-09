<!-- SPDX-License-Identifier: Apache-2.0 -->
# Every protocol of one server

`run.sh` starts one OliviaDB server on this host with every front end on loopback and TLS
(HTTP, the native protocol, the Redis facade, DL/I programs over the native protocol on TCP
and on a Unix socket, MCP on the HTTP listener, the SQL projection over the PostgreSQL
protocol, the Mem0-compatible routes), loads the same
bank data, and runs the same logical operations through each protocol that has them. The
results are in `docs/benchmarks.md`, "Every protocol of one server".

```sh
bench/protocols/run.sh                                  # about 25 minutes
SECONDS_EACH=5 CUSTOMERS=2000 bench/protocols/run.sh    # a short trial
ONLY="native mcp" bench/protocols/run.sh                # some groups only
python3 bench/protocols/table.py bench/protocols/results/<run>.jsonl
```

Needs Rust (it builds `oliviadb-server` and `oliviadb-bench` in release), `openssl` and
Python 3. Results go to `bench/protocols/results/` (ignored by git): `<run>.jsonl` (one JSON
object per measured run, with its `group`), `<run>.env` (host, checkout, sizes, the load
average before and after) and `<run>.load.jsonl` (the load average before each run).

## The order

The protocols are measured and reported in the project's order: the native binary protocol
and MCP (the two primary protocols) first, then DL/I through the server, then SQL and HTTP,
then the Redis facade and the Mem0-compatible routes.

## The operations

| operation | native | MCP | DL/I | SQL, OliviaDB schema | SQL, DBD/PSB | HTTP | Redis | Mem0 |
|---|---|---|---|---|---|---|---|---|
| get by key: one customer | GET route, `Customer/<id>` | `aggregate_read` `Customer/<id>` | GU `CUSTOMER(CUSTNO = id)` | `SELECT id, name, branch FROM customer.customer WHERE id = $1` | `SELECT * FROM bankdb.customer WHERE custno = $1` | `GET /v1/aggregates/Customer/<id>` | `GET Customer/<id>` | – |
| page: 50 customers after a random one | listing, `limit=50&after=` | `aggregate_read` `Customer`, `limit` 50, `after` | GU `CUSTNO >= id`, 49 GN | `... WHERE id > $1 ORDER BY id LIMIT 50` | `... WHERE custno >= $1 ORDER BY custno LIMIT 50` | listing, `limit=50&after=` | – | – |
| unique-index lookup: a customer by card number | lookup route `card_by_pan` | `aggregate_lookup` `card_by_pan` | – (BANKDB has no index) | `customer.card` joined to `customer.customer` by `pan` | – (BANKDB has no index) | `GET /v1/lookup/card_by_pan` | – | – |
| single write, committed: one account | txn route, one relative update | – | GHU, REPL, commit point | – | – | `POST /v1/txn`, one relative update | `SET <account> {"balance": ...} XX` (an absolute value) | – |
| small transaction: the balance and a new transaction | txn route: update and insert | – | GHU, REPL, ISRT, commit point | – | – | `POST /v1/txn`: update and insert | `MULTI`, 2 `SET`, `EXEC` | – |
| agent state: write, read, atomic increment | – | `state_put`, `state_get`, `state_update` | – | – | – | `/v1/state/put`, `get`, `update` | – | – |
| agent memory: remember, recall | – | `memory_remember`, `memory_recall` | – | – | – | `/v1/memory/remember`, `recall` | – | add, search |

A "–" means the protocol does not carry that operation (or this harness does not measure it:
MCP and SQL writes). MCP reads the native aggregates through the server's data tools
(`docs/mcp.md`, "Data of the server"), each answered by the same handler as its HTTP route. SQL
is the projection of `oliviadb-server`'s `sql` section: the user `bench` reads the aggregates
as the principal `bench` under its profile, the user `bench-dli` reads BANKDB through the view
PSB `BANKVIEW.psb` (every segment, `ROWS ... ALL=YES`), each statement prepared once per
connection and its rows read as text. The DL/I bank (DBD `BANKDB`, PSB
`BANKPSB` of `bench/dli-jdbc`, 2 accounts and 10 transactions per customer) is a database of
its own beside the native aggregates (`bench/bench.olv`, 2 accounts and 100 transactions per
customer), with the same number of customers; the operations read and write the same shapes,
not the same bytes.

MCP is measured through real tool calls: one JSON-RPC `tools/call` per operation on
`POST /mcp`, with the headers the server checks (`MCP-Protocol-Version`, `Mcp-Method`,
`Mcp-Name`), on a kept-alive HTTP/1.1 connection per client, the tool's result parsed.

Not in this harness yet: DL/I in the program's process and through the shared-memory call slot, which `cargo bench -p
oliviadb-ops --bench call_paths` measures for GU (`docs/operations.md`, "The local call
path").

SQL's page and lookup statements are scans (a table is read by key only when equalities fix
its leading key columns, `docs/sql.md`, "Plans, limits"), so at the default `scan_rows` of
100,000 they end with SQLSTATE 54000. `SQL_SCAN_ROWS='"unlimited"' ONLY=sql bench/protocols/run.sh`
measures what they cost without the limit. Each measured run first waits for a quiet machine
(`bench/quiet.sh`: `QUIET_CPU`, `QUIET_MAX`) and records the wait with the load.

## What is measured

* Closed loops: `CONCURRENCY` clients (default 16), one connection each, each sending its next
  request when the last one is answered, for `SECONDS_EACH` seconds (default 20).
* ops/s; latency p50, p99, p99.9 as the client sees it; the server's CPU per operation (its
  process CPU time over the run divided by the operations: user and system, every thread);
  the client's CPU per operation.
* Durability on: a write is answered after its log is synced (the server's default).
* The HTTP listener's request-rate limits are off (`http_limits` 0): the clients share one
  address, and the default 1 000 requests a second per address would measure the limiter.
* One process and one machine: the load generator shares the host with the server, so the
  host's load is recorded before each run; read the numbers of a busy host as indicative.
