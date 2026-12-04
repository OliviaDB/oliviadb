<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# The container image

One container that runs OliviaDB with nothing else to install: the network API, the native
protocol, MCP for agents and the web console (`oliviadb-server`), and the SQL projection
(`oliviadb-sql-server`), as a non-root user, with everything kept in one volume. Use it to try
OliviaDB in a minute, and in production when you run containers anyway (Kubernetes, Nomad,
Docker on a VM). Images: `ghcr.io/oliviadb/oliviadb` and Docker Hub, Linux `amd64` and
`arm64`, tagged by release (`0.1`, `0.1.3`).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/docker.svg"

<figcaption>The entrypoint writes both configurations from the environment at every start; everything the servers keep is in /data</figcaption>
</figure>

## Quick start

```sh
docker run -d --name oliviadb -p 8443:8443 -p 7655:7655 -p 5432:5432 \
  -e OLIVIADB_NATIVE=1 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.1
docker exec oliviadb cat /data/api-key > api-key          # the generated API key
docker cp oliviadb:/data/tls/server.pem server.pem         # the self-signed certificate
curl -fsS --cacert server.pem https://localhost:8443/readyz
```

It prints `{"status":"ok"}`. Then:

* the console: `https://localhost:8443/console`, enter the key;
* the API: `curl --cacert server.pem -H "Authorization: Bearer $(cat api-key)" https://localhost:8443/v1/admin/stats`;
* SQL on the demo bank: `docker exec oliviadb cat /data/sql-password`, then
  `psql "host=localhost user=oliviadb dbname=oliviadb sslmode=require" -c 'SELECT * FROM bankdb.cust LIMIT 5'`;
* MCP clients: `https://localhost:8443/mcp` with `Authorization: Bearer <key>`
  ([MCP server](mcp.md)).

The generated key has the `read`, `memory` and `admin` profiles: it can do everything,
operator reports included. For production give each application its own key and profile
(below, "Your own configuration"), and keep this one for operators.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a docker compose file for OliviaDB: the image
    ghcr.io/oliviadb/oliviadb:0.1, a named volume for /data, our certificate mounted at
    /data/tls, OLIVIADB_NATIVE=1, no demo bank, and a healthcheck. Start it and show that
    /readyz answers and that a key from the volume reads /v1/admin/stats.
    ```

## Ports and the volume

| Port | What | Turn off |
|---|---|---|
| 8443 | HTTPS: the network API, `/console`, `/mcp`, `/healthz`, `/readyz`, `/metrics` (admin) | always on |
| 7655 | the native protocol over TLS (client libraries, DL/I programs) | off unless `OLIVIADB_NATIVE=1` |
| 5432 | the SQL projection over the PostgreSQL protocol, TLS | `OLIVIADB_SQL=0` |

| Path in `/data` | What | Back up |
|---|---|---|
| `state/` | the server's data directory: agent memory, agent state, native aggregates, the per-tenant keys (`state/memory/keys`) and the master key (`state/master.key`, made at the first start) | yes ([operations](operations.md#back-up-and-restore)) |
| `tls/server.pem`, `tls/server.key` | the certificate chain and key (PEM), self-signed at the first start when either is missing | yes, or keep them where you issue them |
| `api-key`, `sql-password` | generated secrets (mode 0600), when the environment does not give them | yes, with the secrets |
| `demo/` | the demo bank: `library/` (DBD, PSB), `psb/` (agent PSBs), `replica/` (the store), made at the first start | no: it is made again from its seed |
| `server.json`, `sql.json` | the configurations, written at every start from the environment | no |

**Your own certificate**: put `server.pem` (the chain) and `server.key` into `tls/` before
the first start, or mount them: `-v /etc/oliviadb/tls:/data/tls:ro`. They serve HTTPS, the
native protocol and SQL. The server reads them at start: after you replace them, restart
the container.

## Every variable

| Variable | Default | Effect | Turn off |
|---|---|---|---|
| `OLIVIADB_API_KEY` | generated into `/data/api-key` | the key of the one identity the image configures (profiles `read`, `memory`, `admin`) | give your own configuration instead (below) |
| `OLIVIADB_TENANT`, `OLIVIADB_PRINCIPAL` | `demo`, `operator` | that identity's tenant and principal; the principal names its profile in a schema | |
| `OLIVIADB_NATIVE` | `0` | `1`: the native protocol on port 7655, TLS with the same certificate | `0` |
| `OLIVIADB_SCHEMA` | none | a schema file (a path in the container, mounted): its aggregates are served under its access profiles ([schemas](schemas.md)) | unset |
| `OLIVIADB_CACHE_MB` | none: 64 MiB per tree | one block cache of that many MiB for every tree | unset |
| `OLIVIADB_RECALL_INDEX_MB` | 256 | the agent memory's recall index budget in MiB | |
| `OLIVIADB_MODELS` | none: the lexical embedder, no model | the directory in the container with the built-in models' weights (a volume filled by `tools/fetch-models.sh --server`) ([built-in models](models.md)) | unset |
| `OLIVIADB_MODELS_EMBEDDER` | `bge-small-en-v1.5` | with `OLIVIADB_MODELS`: `bge-small-en-v1.5`, `all-MiniLM-L6-v2` or `lexical` | `lexical` |
| `OLIVIADB_MODELS_RERANKER`, `OLIVIADB_MODELS_GUARD`, `OLIVIADB_MODELS_MASKER` | `1` | with `OLIVIADB_MODELS`: the reranker, the prompt-injection guard, the personal-data masker | `0` each |
| `OLIVIADB_SQL` | `1` | the SQL projection (`oliviadb-sql-server`) on port 5432 | `0` |
| `OLIVIADB_SQL_USER`, `OLIVIADB_SQL_PASSWORD` | `oliviadb`, generated into `/data/sql-password` | the SQL user (stored as a SCRAM-SHA-256 verifier) | |
| `OLIVIADB_REPLICA`, `OLIVIADB_LIBRARY`, `OLIVIADB_AGENT_PSB` | the demo's | the store, DBD and PSB library and agent PSB the SQL projection serves (paths under `/data`) | |
| `OLIVIADB_DEMO` | `1` | the demo bank, made at the first start | `0` |
| `OLIVIADB_DEMO_CUSTOMERS`, `OLIVIADB_DEMO_DAYS`, `OLIVIADB_DEMO_SEED` | `200`, `60`, `1` | the demo's size and seed | |
| `OLIVIADB_TLS_NAME` | `localhost` | the name in the self-signed certificate | mount your own |
| `OLIVIADB_DLI_STORE` | none | a DL/I store served by the server (with `OLIVIADB_DLI_LIBRARY`, and `OLIVIADB_DLI_PSB` or `OLIVIADB_DLI_PROGRAMS`); the server holds it while it runs ([DL/I programs](network-api.md#dli-programs)) | unset |
| `OLIVIADB_DLI_LIBRARY` | none | the DBD and PSB sources | |
| `OLIVIADB_DLI_PSB` | none | the view PSB of `OLIVIADB_PRINCIPAL` for reads (`GET /v1/dli/...`) | unset |
| `OLIVIADB_DLI_PROGRAMS` | none | the PSBs `OLIVIADB_PRINCIPAL` may schedule, separated by spaces or commas; programs connect over the native protocol (`OLIVIADB_NATIVE=1`) | unset |
| `OLIVIADB_DLI_SOCKET` | none | also serve DL/I programs on this Unix socket (a path under a mounted directory) | unset |
| `OLIVIADB_DLI_LOCK_TIMEOUT` | none: wait until granted or a deadlock | seconds a DL/I call may wait for a lock before its program ends with U3310 | unset |
| `OLIVIADB_DLI_DATABASES` | none | databases kept in stores of their own, `DBD=directory,...` | |
| `OLIVIADB_DLI_RUNTIME` | `ebcdic` | the DL/I data's representation: `ebcdic`, `ascii-be` or `ascii-le` | |

A value the entrypoint cannot use stops the container with a message naming the variable
(for example `OLIVIADB_DLI_STORE needs OLIVIADB_DLI_LIBRARY`); `docker logs oliviadb` shows it.

## Your own configuration

The variables cover one identity. For several keys or JWT issuers, an audit log, a
`public_url`, or limits, write `oliviadb-server`'s configuration yourself, mount it, and run
the server with it instead of the entrypoint (`docker run --entrypoint /usr/bin/tini ...
ghcr.io/oliviadb/oliviadb:0.1 -- oliviadb-server --config /etc/oliviadb/server.json`; the
entrypoint takes no arguments): its keys are described in the
[network API](network-api.md) and on [run the server](run.md).

## Upgrades

1. Back up `/data/state` ([operations](operations.md#back-up-and-restore)).
2. Pull the new image and start a container with the same volume:

    ```sh
    docker pull ghcr.io/oliviadb/oliviadb:0.1
    docker stop oliviadb && docker rm oliviadb
    docker run -d --name oliviadb -p 8443:8443 -p 7655:7655 -p 5432:5432 \
      -e OLIVIADB_NATIVE=1 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.1
    ```

3. Check: `/readyz` answers, and `GET /v1/admin/check` reports `"result":"clean"`.

A tag such as `0.1` moves to the newest 0.1 release; pin `0.1.3` to choose when you move.
When a release needs a step of its own (for example a recall index rebuilt after a change of
embedder), the server refuses to start and names the command; run it with the container's
binaries, with the server stopped: `docker run --rm --entrypoint oliviadb-server -v
oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.1 memory-index reindex --config
/data/server.json`.

## The image

| | |
|---|---|
| Build | multi-stage: `rust:1.100-trixie` builds `oliviadb-server`, `oliviadb`, `oliviadb-sql-server` (`--locked`); the runtime stage is `debian:trixie-slim` |
| User | `oliviadb`, uid 10001, no shell; `/data` is its home and the only writable place |
| Health | `HEALTHCHECK` with `curl` on `https://127.0.0.1:8443/readyz` every 10 s |
| Init | `tini` (signals, zombies), then `docker/entrypoint.sh`, which starts `oliviadb-sql-server` and then `exec oliviadb-server` |
| Build it yourself | `docker build -f docker/Dockerfile -t oliviadb:dev .` |

## Licences of what goes into the image

* OliviaDB's binaries: the crates of `Cargo.lock`, checked by `tools/licenses.py` and listed in
  `THIRD_PARTY.md` (copied into the image with `LICENSE.md` under `/usr/share/doc/oliviadb`).
* The base and the added packages (`ca-certificates`, `openssl`, `curl`, `tini`): Debian
  main only, so free software by Debian's guidelines; sources at sources.debian.org.
  `docker/packages.txt` lists every package the image may hold with the licences its
  copyright file names; `tools/docker-test.sh` fails when the image holds a package that
  is not listed. No models, no reference data.

## The console

`GET /console` (any server: `oliviadb-server`, `oliviadb-agent-server`, HA nodes): a static page and
script that hold no data and load nothing else (content security policy `default-src
'none'`, script and style from the server itself). The key typed in stays in the tab's
session storage. It reads through the authenticated routes, so it sees exactly what the
key's identity may see (agent PSB: tables, fields, rows, masks):

* the catalog (`/v1/data/catalog`) and memory's entities;
* browsing by path (`/v1/path`): lists with paging, a segment with its fields decoded by
  the layout and its child types; **as of** a UTC time (the source time of the replica);
* statistics (`GET /v1/admin/stats`) and the integrity check (`GET /v1/admin/check`, the
  same report as `oliviadb check`: in the core image over the server's own storage trees,
  in the enterprise image over the DL/I replica), admin profile only.

Read-only: the page calls no route that writes.

## The demo bank

`oliviadb demo --out DIR [--customers N] [--days N] [--seed N]` (`open/crates/oliviadb-ops/src/demo.rs`):
a synthetic retail bank from a seed (invented names, tax ids and amounts; the same seed
gives the same bank). `BANKDB` (HIDAM): `CUST` (customer number, name, branch, tax id,
customer since, segment) → `ACCT` (account number, kind, status, balance in cents,
opened) → `TXN` (number, amount in cents, code, memo). It is built as a change stream in
source-time order: day 0 (2026-01-01) opens every customer's accounts with a deposit,
each later day adds transactions (a unit of work each: the transaction and the account's
new balance), now and then an account is paid out and closed. So reads as of a day show
the bank on that day. Agent PSBs: `teller.psb` (everything, the tax id masked),
`branch.psb` (the caller's branch, from the `branch` attribute, no tax id).

What holds by construction and is tested from the data read back
(`oliviadb-ops/tests/demo.rs`): every balance is the sum of the account's transactions, at the
latest time and as of an earlier day; a closed account holds nothing.

## Tests

* `tools/docker-test.sh` builds the image and checks it from outside, on a Docker network:
  healthy, uid 10001, TLS only (plain HTTP refused), the console page and its policy,
  agent memory (no key: 401; remember, then recall finds the fact), MCP `tools/list`, SQL
  with the `postgres:16` image's `psql` over TLS (customer count; no account whose balance
  differs from the sum of its transactions), memory and data kept across a restart, and the
  package list.
* `oliviadb-server/tests/mcp_http.rs`: MCP over HTTP, the console's files, report refusals.

Open: one identity configured by the entrypoint;
the console is checked by its HTTP behaviour and script syntax, not yet in a browser by
a test.
