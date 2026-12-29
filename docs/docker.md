<!-- SPDX-License-Identifier: Apache-2.0 -->
# The container image

One container that runs OliviaDB with nothing else to install: the network API, the native
protocol, MCP for agents and the web console (`oliviadb-server`), and the SQL projection
(`oliviadb-sql-server`), as a non-root user, with everything kept in one volume. Use it to try
OliviaDB in a minute, and in production when you run containers anyway (Kubernetes, Nomad,
Docker on a VM). Images: `ghcr.io/oliviadb/oliviadb` and Docker Hub, Linux `amd64` and
`arm64`, tagged by release (`0.6`, `0.7.1`).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/docker.svg"

<figcaption>The entrypoint writes both configurations from the environment at every start; everything the servers keep is in /data</figcaption>
</figure>

## Quick start

```sh
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 -p 127.0.0.1:5432:5432 \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_ADMIN_KEY=1 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
# the keys and the certificate are written at the first start: wait for it
until [ "$(docker inspect -f '{{.State.Health.Status}}' oliviadb)" = healthy ]; do sleep 1; done
docker exec oliviadb cat /data/api-key > api-key          # the application's key
docker exec oliviadb cat /data/admin-key > admin-key      # the operator's key
docker cp oliviadb:/data/tls/server.pem server.pem         # the self-signed certificate
curl -fsS --cacert server.pem https://localhost:8443/readyz
```

It prints `{"status":"ok"}`. Then:

* the console: `https://localhost:8443/console`, enter the key;
* the API: `curl --cacert server.pem -H "Authorization: Bearer $(cat admin-key)" https://localhost:8443/v1/admin/stats`;
* SQL on the demo bank: `docker exec oliviadb cat /data/sql-password`, then
  `psql "host=localhost user=oliviadb dbname=oliviadb sslmode=require" -c 'SELECT * FROM bankdb.cust LIMIT 5'`;
* MCP clients: `https://localhost:8443/mcp` with `Authorization: Bearer <key>`
  ([MCP server](mcp.md)).

The generated API key has the `read` and `write` scope: it is the application's key and
cannot reach the operator routes (`/v1/admin/...`, `/metrics`). `OLIVIADB_ADMIN_KEY=1` adds a
second key with the `read` and `admin` scopes for operators; leave it out where nobody
operates through the API. For production give each application its own key and profile
(below, "Your own configuration"). Images up to 0.1.3 made one key with all three scopes.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write a docker compose file for OliviaDB: the image
    ghcr.io/oliviadb/oliviadb:0.7, a named volume for /data, our certificate mounted at
    /data/tls, OLIVIADB_NATIVE=1, no demo bank, and a healthcheck. Start it and show that
    /readyz answers, that the admin key from the volume reads /v1/admin/stats and that the
    API key is refused there (403).
    ```

## Ports and the volume

| Port | What | Turn off |
|---|---|---|
| 8443 | HTTPS: the network API, `/console`, `/mcp`, `/healthz`, `/readyz`, `/metrics` (admin) | always on |
| 7655 | the native protocol over TLS (client libraries, DL/I programs) | off unless `OLIVIADB_NATIVE=1` |
| 5432 | the SQL projection over the PostgreSQL protocol, TLS | `OLIVIADB_SQL=0`; without the demo, off unless configured |

| Path in `/data` | What | Back up |
|---|---|---|
| `state/` | the server's data directory: agent memory, agent state, native aggregates, the per-tenant keys (`state/memory/keys`) and the master key (`state/master.key`, made at the first start) | yes ([operations](operations.md#back-up-and-restore)) |
| `tls/server.pem`, `tls/server.key` | the certificate chain and key (PEM), self-signed at the first start when either is missing | yes, or keep them where you issue them |
| `api-key`, `admin-key`, `sql-password` | generated secrets (mode 0600), when the environment does not give them (`admin-key` only with `OLIVIADB_ADMIN_KEY=1`) | yes, with the secrets |
| `demo/` | the demo bank: `library/` (DBD, PSB), `psb/` (agent PSBs), `replica/` (the store), made at the first start | no: it is made again from its seed |
| `server.json`, `sql.json` | configurations from the environment; `sql.json` is written only when SQL runs separately | no |

**Your own certificate**: put `server.pem` (the chain) and `server.key` into `tls/` before
the first start, or mount them: `-v /etc/oliviadb/tls:/data/tls:ro`. They serve HTTPS, the
native protocol and SQL. The server reads them at start: after you replace them, restart
the container.

## Unauthenticated connections behind a published port

The server shares the places of connections that have not authenticated yet ([limits](limits.md))
between client addresses. Behind a published port (`-p 8443:8443` with Docker's proxy, a
Kubernetes Service that rewrites the source, a load balancer or a TCP proxy) every client may
arrive with one address, and then one host that opens connections and never logs in can take the
places of the others. To keep addresses apart:

- let the client address through: `--network host`, a Service with
  `externalTrafficPolicy: Local`, or a load balancer that preserves the source address. The
  server does not read the PROXY protocol;
- or bound the clients before they reach the server: limit connections per source at the proxy or
  firewall;
- `OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS` bounds one address. Behind a single gateway address
  it bounds all clients together, so set it only where the server sees client addresses.

## Every variable

A switch takes `1` or `0` (`OLIVIADB_HTTP_LIMITS` also `off`, in any case), a number must be in its range, and a
name or path takes no quote, backslash or control character. Any other value stops the container at its start with a message that names the variable.

| Variable | Default | Effect | Turn off |
|---|---|---|---|
| `OLIVIADB_AUTH` | `generated` | `external`: no generated key, password or certificate; identities from `OLIVIADB_AUTH_FILE`, TLS from `/data/tls`, SQL verifier from `OLIVIADB_SQL_VERIFIER_FILE`; waits, logging why, until they exist ([credentials by reference](#credentials-by-reference)) | |
| `OLIVIADB_API_KEY` | generated into `/data/api-key` | the application's key (scopes `read`, `write`; no `admin`) | give your own configuration instead (below) |
| `OLIVIADB_TENANT`, `OLIVIADB_PRINCIPAL` | `demo`, `operator` | that key's tenant and principal; the principal names its profile in a schema | |
| `OLIVIADB_ADMIN_KEY` | none: no operator key | an operator key (scopes `read`, `admin`) beside the API key: `1` generates one into `/data/admin-key`, any other value is the key itself; it must differ from the API key. `0`, `false`, `no`, `off` or empty: no operator key (`true`, `yes`, `on` are refused) | unset |
| `OLIVIADB_ADMIN_PRINCIPAL` | `admin` | the operator key's principal, in the same tenant | |
| `OLIVIADB_NATIVE` | `0` | `1`: the native protocol on port 7655, TLS with the same certificate | `0` |
| `OLIVIADB_SCHEMA` | none | a schema file (a path in the container, mounted): its aggregates are served under its access profiles ([schemas](schemas.md)) | unset |
| `OLIVIADB_CROSS_TXN` | `1` | `0` sets `cross_txn: false`: refuse startup with a service or agent profile that declares `txn scope cross` | `0` |
| `OLIVIADB_MCP_DATA` | `1` | `0` sets `mcp_data: false`: remove aggregate and DL/I tools from MCP, leaving memory, state and the other protocols available | `0` |
| `OLIVIADB_MCP_TOOLS` | all groups | comma-separated MCP tool groups for `mcp_tools` (`memory`, `memory-core`, `state`, `swarm`; [MCP tool groups](mcp.md#tool-groups)) | unset |
| `OLIVIADB_TXN_DEFAULT_RECORDS` | `100` | `txn_limits.default_records`: records allowed for `txn scope cross` without `max N records`; not set, it is the smaller of 100 and `OLIVIADB_TXN_MAX_RECORDS` | |
| `OLIVIADB_TXN_MAX_RECORDS` | `256` | `txn_limits.max_records`: server ceiling for records written in one aggregate transaction | |
| `OLIVIADB_TXN_MAX_BYTES` | `4194304` (4 MiB) | `txn_limits.max_bytes`: buffered write bytes per aggregate transaction, not the incoming body size ([limits](limits.md)) | |
| `OLIVIADB_CHANGE_INTERVAL_MS` | `250` | `change_interval_ms`: how often an open change stream looks for new changes, 10 to 60000 ([Network API](network-api.md#native-aggregates)) | |
| `OLIVIADB_UPGRADE_FORMAT` | `0` | `1`: the first start on a volume of an earlier version takes the pre-upgrade backup and raises its format mark (without it the server refuses such a volume, untouched, and names the commands) | unset |
| `OLIVIADB_CACHE_MB` | none: 64 MiB per tree | one block cache of that many MiB for every tree | unset |
| `OLIVIADB_MEMTABLE_MB` | none: each tree flushes at its own size | one memtable budget of that many MiB for every tree | unset |
| `OLIVIADB_TABLE_COMPRESSION` | `none` | `compression`: how data blocks of tables are stored, `none` or `lz4` (about 3 times smaller on bank-like data, [benchmarks](benchmarks.md)); a value that is no codec (`zstd` is reserved) stops the start, and the start log names the codec in effect. **One way:** once a tree holds a format 4 table, 0.6.0 and earlier cannot open it ([upgrade notes](upgrade-0.6.md#rolling-back-from-061-with-lz4-tables)) | unset |
| `OLIVIADB_RECALL_INDEX_MB` | 256 | the agent memory's recall index budget in MiB | |
| `OLIVIADB_HTTP_LIMITS` | on | `off` (or `0`) removes the HTTP listener's request-rate limits ([limits](limits.md)); for measuring behind Docker's one gateway address | |
| `OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS` | `0` (no limit) | `max_unauthenticated_per_address` of the Redis, native and SQL listeners: connections from one client address that have not authenticated yet ([behind a published port or a proxy](#unauthenticated-connections-behind-a-published-port)) | unset |
| `OLIVIADB_MODELS` | none: the lexical embedder, no model | the directory in the container with the built-in models' weights (a volume filled by `tools/fetch-models.sh --server`) ([built-in models](models.md)) | unset |
| `OLIVIADB_MODELS_EMBEDDER` | `bge-small-en-v1.5` | with `OLIVIADB_MODELS`: `bge-small-en-v1.5`, `all-MiniLM-L6-v2` or `lexical` | `lexical` |
| `OLIVIADB_MODELS_RERANKER`, `OLIVIADB_MODELS_GUARD`, `OLIVIADB_MODELS_MASKER` | `1` | with `OLIVIADB_MODELS`: the reranker, the prompt-injection guard, the personal-data masker | `0` each |
| `OLIVIADB_MODELS_BLOCK` | none | the whole `models` block as JSON, for models behind a service; their keys in the variables its `api_key_env` names, given with `-e` ([your own models](models.md#your-own-models-openai-compatible-litellm-bedrock)); not together with `OLIVIADB_MODELS` | unset |
| `OLIVIADB_SQL` | on with the demo or with all three custom SQL paths | the SQL projection on port 5432; set `1` to require it | `0` |
| `OLIVIADB_SQL_WRITES` | `0` | `1`: the SQL projection runs inside the network server beside the DL/I engine that holds the store (`dli` and `sql` sections of `/data/server.json`) and takes `INSERT`, `UPDATE`, `DELETE` as DL/I calls for a profile PSB (`OLIVIADB_AGENT_PSB`) whose `PROCOPT` allows them ([writes as DL/I calls](sql.md#writes-as-dli-calls)); the demo's teller PSB only reads | `0` |
| `OLIVIADB_SQL_USER`, `OLIVIADB_SQL_PASSWORD` | `oliviadb`, generated into `/data/sql-password` | the SQL user (stored as a SCRAM-SHA-256 verifier) | |
| `OLIVIADB_REPLICA`, `OLIVIADB_LIBRARY`, `OLIVIADB_AGENT_PSB` | the demo's | the store, DBD and PSB library and agent PSB the SQL projection serves (paths under `/data`) | |
| `OLIVIADB_DEMO` | `1` | the demo bank, made at the first start | `0` |
| `OLIVIADB_DEMO_CUSTOMERS`, `OLIVIADB_DEMO_DAYS`, `OLIVIADB_DEMO_SEED` | `200`, `60`, `1` | the demo's size and seed (1 to 100000 customers, 1 to 364 days) | |
| `OLIVIADB_AUDIT_LOG` | none: no audit log | `stdout`, or a file (a relative path is under `/data`): one JSON line for each request of the network API ([the audit log](operations.md#the-audit-log)). The SQL server that runs beside it (`oliviadb-sql-server`) writes no audit log; `OLIVIADB_SQL=0` turns it off | unset |
| `OLIVIADB_AUDIT_FAIL` | `open` | `closed`: refuse requests while the audit log cannot be written (needs `OLIVIADB_AUDIT_LOG`) | `open` |
| `OLIVIADB_TLS_NAME` | `localhost` | the name in the self-signed certificate | mount your own |
| `OLIVIADB_DLI_STORE` | none | a DL/I store served by the server (with `OLIVIADB_DLI_LIBRARY`, and `OLIVIADB_DLI_PSB` or `OLIVIADB_DLI_PROGRAMS`); the server holds it while it runs ([DL/I programs](network-api.md#dli-programs)); the SQL projection of a DL/I store holds a store the same way, so one store is served by one of them, not both (the second start answers `store ... is open in process N`) | unset |
| `OLIVIADB_DLI_LIBRARY` | none | the DBD and PSB sources | |
| `OLIVIADB_DLI_PSB` | none | the view PSB of `OLIVIADB_PRINCIPAL` for reads (`GET /v1/dli/...`) | unset |
| `OLIVIADB_DLI_PROGRAMS` | none | the PSBs `OLIVIADB_PRINCIPAL` may schedule, separated by spaces or commas; programs connect over the native protocol (`OLIVIADB_NATIVE=1`) | unset |
| `OLIVIADB_DLI_TENANT` | none: the view and the grant name no tenant | the tenant that `OLIVIADB_DLI_PSB` and `OLIVIADB_DLI_PROGRAMS` are for, or several separated by spaces or commas; each gets the same ([tenants](#dli-and-api-keys-of-several-tenants)) | unset |
| `OLIVIADB_DLI_SOCKET` | none | also serve DL/I programs on this Unix socket (a path under a mounted directory) | unset |
| `OLIVIADB_DLI_LOCK_TIMEOUT` | none: wait until granted or a deadlock | seconds a DL/I call may wait for a lock before its program ends with U3310 | unset |
| `OLIVIADB_DLI_DATABASES` | none | databases kept in stores of their own, `DBD=directory,...` | |
| `OLIVIADB_DLI_RUNTIME` | `ebcdic` | the DL/I data's representation: `ebcdic`, `ascii-be` or `ascii-le` | |
| `OLIVIADB_DLI_RANDOMIZERS` | none: an HDAM or PHDAM database is refused, naming its module | the installation's randomizing modules, `MODULE=VALUE,...`: `MODULE` the DBD's `RMNAME=` module name, or `*` for every module not named; `VALUE` `OLVHASH1` (OliviaDB's own order of roots) or the path in the container of a shared library that exports `oliviadb_randomizer` ([HDAM and PHDAM root order](integration.md#hdam-and-phdam-root-order-your-own-randomizing-routine)) | unset |

A key or password you give yourself should be random and at least 16 characters long
(`openssl rand -hex 24`). The image refuses to start with a shorter `OLIVIADB_API_KEY` or
`OLIVIADB_ADMIN_KEY` (since 0.7.0), or with a blank before or after either, which HTTP would trim
from the header; it starts with a shorter `OLIVIADB_SQL_PASSWORD` and warns about it. Since 0.7.1
the same holds for a key you write into `/data/api-key` or `/data/admin-key` yourself.

The `OLIVIADB_TXN_*` limits take positive decimal integers without leading zeros. Unset
or empty values keep the server defaults independently; the effective default record count
must not exceed the effective maximum record count.

With `OLIVIADB_DEMO=0`, omit the port 5432 mapping unless you set all three of
`OLIVIADB_REPLICA`, `OLIVIADB_LIBRARY` and `OLIVIADB_AGENT_PSB`. The image does not use a
leftover demo on the volume. Its health check requires HTTPS `/readyz` and, when SQL is
configured, a TCP connection to the SQL listener. If SQL fails to bind, check the container
logs for the startup error.

A value the entrypoint cannot use stops the container with a message naming the variable
(for example `OLIVIADB_DLI_STORE needs OLIVIADB_DLI_LIBRARY`); `docker logs oliviadb` shows it.

## DL/I and API keys of several tenants

A DL/I view and a program grant are for a tenant and a principal. Without
`OLIVIADB_DLI_TENANT` the image writes them for the principal only, and the server takes them
for the one tenant your keys name. When the keys name several tenants they are then for
nobody: every request answers 403 and the start log has a `names no tenant` line. Name the
tenant:

```sh
-e OLIVIADB_DLI_PSB=/dli/view.psb -e OLIVIADB_DLI_TENANT=acme
```

The keys of `acme` with the principal `OLIVIADB_PRINCIPAL` read the view; keys of every other
tenant get 403. `OLIVIADB_DLI_TENANT=acme,globex` gives both tenants the same view and the same
PSBs, on the same store. For a different PSB per tenant or principal, write the `dli` section
yourself ([your own configuration](#your-own-configuration)). `OLIVIADB_TENANT` is another
thing: the tenant of the key the image generates.

## DL/I programs with HDAM databases

An HDAM or PHDAM database places its roots with the randomizing module its DBD names
(`RMNAME=`). The image does not guess one: until you name it, the server stops at start
with `randomizing module DFSHDC40 is not registered` (with your DBD's module name).
`OLIVIADB_DLI_RANDOMIZERS` names it, here OliviaDB's own order of roots for IBM's
`DFSHDC40`:

```sh
docker run -d --name oliviadb -v oliviadb-data:/data -v "$PWD/dli:/dli:ro" -p 127.0.0.1:7655:7655 \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_DLI_STORE=/data/dli -e OLIVIADB_DLI_LIBRARY=/dli/lib \
  -e OLIVIADB_DLI_PROGRAMS=HPSB -e OLIVIADB_DLI_SOCKET=/data/dli.sock \
  -e OLIVIADB_DLI_RANDOMIZERS=DFSHDC40=OLVHASH1 ghcr.io/oliviadb/oliviadb:0.7
```

* `DFSHDC40=OLVHASH1`: the module the DBD names, and what serves it. `*=OLVHASH1` serves every
  module you do not name. With your installation's own routine, built as a shared library
  for Linux, mount it and give its path: `DFSHDC40=/dli/librand.so`.
* A program reaches the server with `OLIVIADB_DLI_SERVER=unix:/data/dli.sock` (a container
  that mounts the same volume) or `host:7655` (TLS), and `OLIVIADB_DLI_KEY_FILE`
  ([run it through a server](dli-quickstart.md#4-run-it-through-a-server)).
* `tools/docker-test.sh` runs this with a C program on `liboliviadb_dli`
  (`tools/docker-dli`): refused without the variable, served with it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, run our DL/I programs against the OliviaDB container:
    our DBDs and PSBs mounted read-only as the library, OLIVIADB_DLI_RANDOMIZERS naming the
    RMNAME= module of each HDAM DBD, the programs connecting over the Unix socket on the data
    volume; show that the container refuses to start without the variable and that each
    program's statuses match its in-process run.
    ```

## Rotate the audit file

For a file (`OLIVIADB_AUDIT_LOG=audit.jsonl`), rename it and send `SIGHUP`, which opens the
path again ([the audit log](operations.md#the-audit-log)):

```sh
docker exec oliviadb mv /data/audit.jsonl /data/audit.jsonl.1
docker kill --signal=HUP oliviadb
```

With `stdout`, the lines are part of `docker logs`, and the logging driver rotates them.

## Your own configuration

The variables cover one identity, and the audit log is one of them
(`-e OLIVIADB_AUDIT_LOG=stdout` sends it to `docker logs`; a file such as
`-e OLIVIADB_AUDIT_LOG=audit.jsonl` is kept on the volume). For several keys or JWT issuers, a
`public_url`, or limits, write `oliviadb-server`'s configuration yourself, mount it, and run
the server with it instead of the entrypoint (arguments after the image name run one of the image's
programs, `oliviadb`, `oliviadb-server`, `oliviadb-sql-server` or `oliviadb-mcp`, in place of the
start from the variables, as in `docker run --rm IMAGE oliviadb --version`; any other argument ends
the container with exit 2):

The `oliviadb-mcp` image is different: its entry point starts `oliviadb-mcp` and passes every
argument to it, so `docker run --rm ghcr.io/oliviadb/oliviadb-mcp:0.7 oliviadb --version` prints
the version of `oliviadb-mcp`, not of the program named.

```sh
docker run --rm -v "$PWD/conf:/etc/oliviadb:ro" -v oliviadb-data:/data \
  --entrypoint /usr/bin/tini ghcr.io/oliviadb/oliviadb:0.7 -- \
  oliviadb-server --config /etc/oliviadb/server.json
```

Its keys are described in the [network API](network-api.md) and on [run the server](run.md).
Two things the entrypoint does for you are yours to do now:

* **Relative paths resolve against the configuration file's directory**, not the working
  directory and not `/data`. With the file mounted read-only at `/etc/oliviadb`, `"dir":
  "state"` means `/etc/oliviadb/state` and the server stops with `key store:
  /etc/oliviadb/state: Read-only file system`. Give absolute paths into the volume:
  `"dir": "/data/state"`, `"tls": {"cert": "/data/tls/server.pem", "key":
  "/data/tls/server.key"}`.
* **The SQL projection (`oliviadb-sql-server`, port 5432) is not started**; only the
  entrypoint starts it. To have it, start a second container or process with
  `oliviadb-sql-server --config sql.json` (the file is described in
  [SQL](sql.md)), or use the entrypoint with variables.

## Credentials by reference

The quick start generates an API key into `/data` at the first start. That suits a laptop. Where
a container must hold no generated secret and no password, use `OLIVIADB_AUTH=external`, the mode
the [Helm chart](kubernetes.md) uses:

```sh
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -v oliviadb-data:/data \
  -v "$PWD/tls:/data/tls:ro" -v "$PWD/auth:/etc/oliviadb/auth:ro" \
  -e OLIVIADB_AUTH=external ghcr.io/oliviadb/oliviadb:0.7
```

* **No generated secret and no default credential.** `/data/api-key`, `admin-key` and
  `sql-password` are not made, the demo bank is off (it needs a generated SQL password), and no
  self-signed certificate is made: the certificate and key come from `/data/tls`
  (`server.pem`, `server.key`; a Kubernetes Secret of type `kubernetes.io/tls`).
* **Identities from a file.** `auth.json` (`OLIVIADB_AUTH_FILE`, default
  `/etc/oliviadb/auth/auth.json`) is a JSON object with the `jwt` block (your OIDC issuer,
  [identity and access](identity-access.md)) and/or `api_keys` (SHA-256 hashes, never the keys).
  Its members count as members of `server.json`, which names the file (`identities_file`) and
  holds no copy of it. Prefer `jwt`: a token from your identity provider is not a password the
  container checks against a stored value.
* **A reload reads the file again.** Change `api_keys` and send `SIGHUP` (or
  `POST /v1/admin/reload`): a key taken out is refused from the next request on. A file that does
  not load is reported and the keys stay as they were. Everything else is read at start only; a
  reload that finds a section changed (`jwt`, say) names it in `"restart_needed"`. Mount the directory that
  holds the file, as above: a single mounted file keeps showing the old content after the host
  file is replaced. A mounted Kubernetes Secret is updated in place (not with `subPath`). The
  SQL verifier is read at start only.
* **Until the Secret exists the container does not serve.** It logs
  `oliviadb: no credential configured, not serving; waiting for: <files>` every 10 seconds, `/readyz`
  does not answer (the pod is not ready), and it starts when the files appear.
* **Nothing secret in the environment.** `OLIVIADB_API_KEY`, `OLIVIADB_ADMIN_KEY` and
  `OLIVIADB_SQL_PASSWORD` stop the start with a message; `OLIVIADB_DEMO=1` too.
* **SQL** is off unless you give `OLIVIADB_SQL=1`, the three store variables and
  `OLIVIADB_SQL_VERIFIER_FILE`, a file with the SCRAM-SHA-256 verifier
  (`oliviadb-sql-server --scram` makes one from a password you keep outside the container). A
  SQL user is password-based.

`tools/image-secret-scan.sh IMAGE` (run by `tools/docker-test.sh`) exports the image and fails on
a private key block, a generated-secret file or a credential variable in the image.

**Not available yet.** Mutual TLS as the way a client authenticates to the HTTP API or the native
protocol: the server checks the client's token or key, not a client certificate
(the SQL projection's client-certificate and trust authentication are issues 491 and 492; the pair's
node-to-node TLS is mutual, [high availability](ha.md)).

## Which image to choose

| Image | Base | Choose it when |
|---|---|---|
| `oliviadb` (Debian) | `debian:trixie-slim` | you try OliviaDB, run it on Docker or a VM, or want a shell in the container |
| `oliviadb-minimal` | distroless `cc-debian13` | you run on Kubernetes and want the smallest image with the fewest tools; the chart's default |
| `oliviadb-ubi` | Red Hat UBI 10 | you run on OpenShift, or your policy asks for a Red Hat base |

The three run the same server. The minimal and UBI images start with no credential and wait for
a mounted one ([credentials by reference](#credentials-by-reference)); the chart selects one with
`image.variant` ([Kubernetes and OpenShift](kubernetes.md)).

## The minimal image

`oliviadb-minimal` (`ghcr.io/oliviadb/oliviadb-minimal`, `docker/minimal.Dockerfile`) is the same
server on `gcr.io/distroless/cc-debian13:nonroot` (Debian 13: glibc, libgcc, CA certificates,
no package manager) instead of `debian:trixie-slim`. It is the image of the
[Kubernetes chart](kubernetes.md). What differs from the core image:

* **It runs only in `OLIVIADB_AUTH=external`** ([credentials by reference](#credentials-by-reference)):
  there is no `openssl`, so it never makes a certificate, and it has no demo bank. `OLIVIADB_AUTH`,
  `OLIVIADB_DEMO=0` and `OLIVIADB_SQL=0` are its defaults.
* **A shell, and why.** The entrypoint is a shell script, so the image holds `dash` and the
  programs the script calls (`od`, `tr`, `sed`, `cut`, `sha256sum`, `head`, `cat`, `paste`,
  `sleep`, `rm`, `mkdir`, `mv`, from Debian's coreutils and sed) and the static `tini`; nothing
  else. There is no busybox, so no `wget`, `nc` or other network applet (an earlier build
  used busybox and had them; `tools/docker-minimal-test.sh` now fails on them). Rewriting the
  entrypoint as a program would remove the shell too; that is not done.
* **Arbitrary user id.** It starts as user 65532 in group 0, and works under any other user id of
  group 0 (OpenShift's `restricted-v2` assigns one): `/data` is mode 0775 of group 0, and the
  server writes only there and to `/tmp`.
* **Weighed**: the core image stays on Debian slim because its entrypoint makes a self-signed
  certificate with `openssl` and the demo needs the SQL password tools.

## The Red Hat UBI image

`oliviadb-ubi` (`docker/ubi.Dockerfile`) is the image on Red Hat UBI 10, for OpenShift or a policy
that asks for a Red Hat base: Universal Base Image 10 (`ubi10/ubi-minimal`), the server compiled on `ubi10/ubi` so that it needs only
that image's glibc, `microdnf upgrade` at build time, user `65532:0`, the labels `name`, `maintainer`,
`vendor`, `version`, `release`, `summary` and `description`, and the licence texts in `/licenses`.
Like the minimal image it runs only in
`OLIVIADB_AUTH=external`. UBI minimal keeps its package manager (`microdnf`) and `bash`; the
image holds no `curl`, `wget`, `nc` or `openssl`. Select it in the chart with `--set image.variant=ubi`.
`tools/docker-minimal-test.sh` runs the same checks on it (`OLIVIADB_DOCKERFILE=docker/ubi.Dockerfile`)
plus the labels and `/licenses`, and the release gate scans it like the others.

Measured on 2026-12-20 with Trivy 0.77.0: the 0.6.1 core image has 55 HIGH or CRITICAL findings in
23 Debian packages (`util-linux`, `libsqlite3-0`, `ncurses`, `perl-base`, `passwd` and others), of which 5
have a fixed version (`libc6`, `libzstd1`, `passwd`: a build that runs `apt-get upgrade`, as the core and MCP
Dockerfiles now do, has none); the minimal image has 0 either way, and its `Cargo.lock` has 0. `tools/docker-minimal-test.sh`
runs it as user 1000620000, group 0, with a read-only root file system and no capabilities: it
waits and logs without credentials, serves HTTPS with a mounted certificate and identity file
(401 without a key, 403 for the application's key on `/v1/admin`), holds no secret and passes the
scan below.

## Vulnerability scan and VEX

`tools/image-scan.sh IMAGE` is the gate: [Trivy](https://trivy.dev) (the scanner of record,
version pinned in the script) scans the operating system packages of the image and the crates of
`Cargo.lock`, and fails on any `HIGH` or `CRITICAL` finding **that has a fixed version** and is not
covered by a statement in `security/vex/openvex.json` (Trivy `--ignore-unfixed`). Findings no distribution
has fixed yet are printed in a last, non-blocking pass: they cannot be removed by an update, and
the next build picks the fix up. The release workflow runs it on every image (core, MCP, minimal, UBI) by
digest before `image-merge` makes a tag, so a release cannot publish an image with a fixable
finding. The Debian based images run `apt-get upgrade` in their build to take the fixes published since
the pinned base image was made.

**Read the VEX file.** It is an [OpenVEX](https://openvex.dev) document. Each statement names a
vulnerability (`CVE-...`), the product (the package URL Trivy prints for the package) and a
status: `not_affected` with a `justification` (for instance `vulnerable_code_not_in_execute_path`
with an `impact_statement` that says why), `fixed`, or `affected` (it does not suppress). An
empty `statements` list means every finding fails the gate. Adding a statement is a decision of
a person and goes through review like code; a finding is never suppressed by lowering the
severity.

## Run it hardened

The image runs as uid and gid 10001 with no setuid or setgid file in it, needs no capability and
no writable place but `/data` (and a small `/tmp`), holds no `curl`, `wget`, compiler or `ssh`,
and checks its own health without any of them. In production, tell Docker so, and the container
can do no more than the server needs ([Docker's runtime privilege and capability
options](https://docs.docker.com/engine/containers/run/#runtime-privilege-and-linux-capabilities)):

```sh
# the profile ships in the image (it is Docker's own default, see below); the daemon reads it from the host
docker run --rm --entrypoint cat ghcr.io/oliviadb/oliviadb:0.7 /usr/share/oliviadb/seccomp-default.json > seccomp-default.json
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 -p 127.0.0.1:5432:5432 \
  --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  --cap-drop ALL --security-opt no-new-privileges --security-opt seccomp=seccomp-default.json \
  -e OLIVIADB_NATIVE=1 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
```

| Flag | What it takes away | Turn off |
|---|---|---|
| `--read-only` (with `--tmpfs /tmp`) | writing anywhere but the `/data` volume and a small `/tmp` | leave it out (nothing in the image needs it) |
| `--cap-drop ALL` | every Linux capability (the server binds ports above 1024 and needs none) | leave it out |
| `--security-opt no-new-privileges` | gaining privileges through any executable | leave it out |
| `--security-opt seccomp=seccomp-default.json` | the system calls Docker's default profile does not allow ([seccomp in Docker](https://docs.docker.com/engine/security/seccomp/)) | `--security-opt seccomp=unconfined`: do not |

Docker applies its default seccomp profile when no flag is given, but not on every host: a daemon
that runs with `seccomp=unconfined` as its default (Docker Desktop was seen so) gives the container
no filter at all, and `/proc/1/status` says `Seccomp: 0`. The flag above names the filter, so
the container has it whatever the daemon's default is. `docker/seccomp-default.json` is a copy of
Docker's own default profile (moby, `profiles/seccomp/default.json`, Apache-2.0, see `NOTICE`), shipped
with the image at `/usr/share/oliviadb/seccomp-default.json`; `tools/docker-test.sh` runs the image
with it and checks `Seccomp: 2` (filter mode, proc(5)).

The server needs nothing beyond that profile; do not run it with `seccomp=unconfined`. To tighten it
further, give your own profile, starting from this one and removing calls, and run `tools/docker-test.sh`
(`OLIVIADB_IMAGE=your-image`) against it: the server's own calls are those of a Rust program using
sockets, files, threads and `mmap`.

The same in a compose file:

```yaml
services:
  oliviadb:
    image: ghcr.io/oliviadb/oliviadb:0.7
    ports: ["127.0.0.1:8443:8443", "127.0.0.1:7655:7655", "127.0.0.1:5432:5432"]
    environment:
      OLIVIADB_NATIVE: "1"
    volumes: ["oliviadb-data:/data"]
    read_only: true
    tmpfs: ["/tmp:rw,noexec,nosuid,size=64m"]
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true", "seccomp=./seccomp-default.json"]
volumes:
  oliviadb-data: {}
```

**What the flags did, from inside.** `/proc/1/status` of the server's container shows it
(proc(5)): `CapEff` and `CapPrm` all zeros, `NoNewPrivs: 1`, `Seccomp: 2` (filter mode):

```sh
docker exec oliviadb grep -E 'CapEff|CapPrm|NoNewPrivs|Seccomp:' /proc/1/status
```

**Health check without `curl`.** The image's `HEALTHCHECK` runs `oliviadb-server --health`
(through the entrypoint, which adds the SQL port when it is on): `GET /readyz` over TLS on the
loopback interface of the container, exit status 0 when it answers 200. The certificate is not
verified (it is the container's own, asked on its own loopback; any other address is refused).
Use the same command as your orchestrator's probe, for example Kubernetes `exec`:
`["oliviadb-server", "--health", "127.0.0.1:8443"]`, or `docker exec NAME oliviadb-server --health`. With `--remote` the probe asks another host: give it as `HOST:PORT` or `https://HOST:PORT`.

**What is left in the image.** A shell: the entrypoint (`docker/entrypoint.sh`) is a shell
script that writes the configuration from the environment, makes the first key and the
self-signed certificate (`openssl`), and starts the servers. The server itself needs none of
it: when you run `oliviadb-server --config FILE` with your own configuration ([above](#your-own-configuration)),
the shell is not in the path. A distroless final stage needs the entrypoint's work moved into
the binary; it is not done (open, below).

**Keys without a restart.** With your own configuration mounted (or with
[credentials by reference](#credentials-by-reference)), change `api_keys` and send `SIGHUP`: `docker kill --signal=HUP oliviadb` (`tini` forwards it). The server reads the keys again
and logs one line naming the keys added and removed by `id`
([rotate keys](operations.md#rotate-keys-and-certificates)).

`tools/docker-test.sh` runs every check of the image under these flags, and checks the effects
listed above, the health probe, that the image holds no `curl` and that a `SIGHUP` replaces a key
in a running container. Behind them, keep the other layers: a real certificate (above), the ports
reachable only from the networks that need them, and the operator key (`OLIVIADB_ADMIN_KEY`) only
where someone operates.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, run the OliviaDB image hardened (read-only root, tmpfs /tmp,
    --cap-drop ALL, no-new-privileges, default seccomp), then show from /proc/1/status that no
    capability is left and that a seccomp filter is on, and that `docker inspect` reports the
    container healthy without curl in the image.
    ```

## Verify an image

Each image says what it was built from. The labels give the source repository and the commit
(`-dirty` when the tree had changes; `unknown` when the build was not told, as for images up
to 0.1.3), and `/etc/oliviadb-revision` in the image holds the same commit:

```sh
docker inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' ghcr.io/oliviadb/oliviadb:0.7
docker inspect --format '{{ index .Config.Labels "org.opencontainers.image.source" }}' ghcr.io/oliviadb/oliviadb:0.7
```

Release images also carry a build provenance (SLSA, with every build parameter) and an SPDX
SBOM as attestations next to the image in the registry (OCI image index with attestation
manifests: [BuildKit attestations](https://docs.docker.com/build/metadata/attestations/)):

```sh
docker buildx imagetools inspect ghcr.io/oliviadb/oliviadb:0.7 --format '{{ json .Provenance }}'
docker buildx imagetools inspect ghcr.io/oliviadb/oliviadb:0.7 --format '{{ json .SBOM }}'
```

**Which SBOM covers what.** The image's SBOM attestation is made by BuildKit's scanner from the
image's layers: it lists the operating-system packages of the base image (Debian or UBI) and not
the Rust crates compiled into the OliviaDB binaries. Because the container images are built with
`--features oliviadb-server/models,oliviadb-mcp/models` (bringing in the built-in model crates
such as `candle-core`, `tokenizers` and `safetensors`), while the binary archives are not, each
GitHub Release ships two SPDX 2.3 crate SBOMs built by `tools/release-sbom.py` (with registry
checksums): `oliviadb-v<version>-image.spdx.json` for the container images' crates on
`x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`, and `oliviadb-v<version>.spdx.json`
for the release archives. A scanner of the image alone reports OS packages only; for the image's
Rust crates scan `oliviadb-v<version>-image.spdx.json` too.

The release also signs each image tag's manifest digest keylessly
with Sigstore (`cosign`), as it signs `SHA256SUMS` of the binary archives, and the signature is
stored in the registry next to the image ([OCI distribution
specification](https://github.com/opencontainers/distribution-spec/blob/main/spec.md), referrers
and tags). Verify it with cosign 3 or later (cosign 2 answers `no signatures found`), with the release's
workflow identity, not with a key you have to find:

```sh
cosign verify ghcr.io/oliviadb/oliviadb:0.7 \
  --certificate-identity-regexp '^https://github\.com/OliviaDB/oliviadb/\.github/workflows/release\.yml@refs/tags/v' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

A keyless verification needs one identity flag (`--certificate-identity` for a fixed identity,
`--certificate-identity-regexp` for a Go RE2 expression, as here, matched against the whole
certificate identity of the tag's workflow run) and the OIDC issuer
([cosign verify](https://github.com/sigstore/cosign/blob/main/doc/cosign_verify.md),
checked December 2026).

Images of releases before the repository was public have the attestations only, no signature.

Check that the revision is a commit of the release's tag (`git rev-list -n 1 v0.7.1` in a
clone), and, to rebuild it yourself, check that commit out and build with
`--build-arg OLIVIADB_REVISION=<commit>` (above).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, check the OliviaDB image we run: read its revision and
    source labels, compare the revision with the release tag in the repository, and print its
    provenance and SBOM attestations. Then run it with --read-only, --tmpfs /tmp, --cap-drop
    ALL and no-new-privileges, and show that /readyz answers.
    ```

## Upgrades

1. Back up `/data/state` ([operations](operations.md#back-up-and-restore)).
2. Pull the new image and start a container with the same volume:

    ```sh
    docker pull ghcr.io/oliviadb/oliviadb:0.7
    docker stop oliviadb && docker rm oliviadb
    docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 -p 127.0.0.1:5432:5432 \
      -e OLIVIADB_NATIVE=1 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
    ```

   A volume written by an earlier version is not upgraded by starting on it: the server refuses and
   names the command (`oliviadb upgrade --server-dir /data --backup ...`, or a start with
   `OLIVIADB_UPGRADE_FORMAT=1`; [upgrading to 0.5](upgrade-0.5.md)).

3. Check: `/readyz` answers, and `GET /v1/admin/check` reports `"result":"clean"`.

A tag such as `0.6` moves to the newest 0.6 release; pin `0.7.1` to choose when you move.
When a release needs a step of its own (for example a recall index rebuilt after a change of
embedder), the server refuses to start and names the command; run it with the container's
binaries, with the server stopped: `docker run --rm --entrypoint oliviadb-server -v
oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7 memory-index reindex --config
/data/server.json`.

## Commands that write files into your directories

The image runs as its own user (uid 10001). On Linux, a file that a command in the container
writes into a mounted directory belongs to that user, and you cannot change or remove it without
root. Run such a command as yourself with `--user`, for example to
[generate a typed client](typed-clients.md):

```sh
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/work" -w /work \
  --entrypoint oliviadb ghcr.io/oliviadb/oliviadb:0.7 \
  codegen schema.olv --lang python --profile app --api 2 --out .
```

Leave `--user` out for commands on the `/data` volume: they must run as the image's user.

## The image

| | |
|---|---|
| Build | multi-stage: `rust:1.100-trixie` builds `oliviadb-server`, `oliviadb`, `oliviadb-sql-server` and the stdio MCP server `oliviadb-mcp` (`--locked`); the runtime stage is `debian:trixie-slim` |
| User | `oliviadb`, uid and gid 10001, login shell `nologin`; `/data` is its home and the only writable place (with `--read-only`, plus `/tmp` as tmpfs) |
| Health | `HEALTHCHECK` every 10 s: `oliviadb-server --health` on `https://127.0.0.1:8443/readyz` (and the SQL port when it is on); no `curl` in the image |
| Init | `tini` (signals, zombies), then `docker/entrypoint.sh`, which starts `oliviadb-sql-server` and then `exec oliviadb-server` |
| Labels | `org.opencontainers.image.source`, `.revision` (the commit), `.version`, `.licenses` (above, "Verify an image"); `.created`, `.url`, `.documentation`, `.vendor` and the `io.artifacthub.package.*` labels ([Artifact Hub](#artifact-hub)) |
| Setuid, setgid | none: the bits are removed from every file at build time |
| Build it yourself | `docker build -f docker/Dockerfile --build-arg OLIVIADB_REVISION="$(git rev-parse HEAD)" -t oliviadb:dev .` |

## Artifact Hub

The image carries the labels [Artifact Hub](https://artifacthub.io/docs/topics/repositories/container-images/)
reads for a container image: the required `io.artifacthub.package.readme-url` (the raw Markdown
`README.md` of the commit built), `org.opencontainers.image.created` (the build date, RFC 3339) and
`org.opencontainers.image.description`, and `.title`, `.url`, `.documentation`, `.vendor`,
`io.artifacthub.package.category` (`database`), `.keywords`, `.license` and `.maintainers`. The
release passes the date and the readme URL as build arguments (`OLIVIADB_CREATED`,
`OLIVIADB_README_URL`); a build without them gets the epoch and the readme of `main`.

```sh
docker inspect --format '{{ json .Config.Labels }}' ghcr.io/oliviadb/oliviadb:0.7
```

The repository metadata file (`docker/artifacthub-repo.yml`: the owners, and the repository ID
that Artifact Hub gives when the repository is added) is pushed to the registry under the tag
`artifacthub.io`, as the page says, by `tools/artifacthub-push.sh REPOSITORY REPOSITORY_ID`
(the `oras` client from a pinned container image). The release job runs it for each registry
repository when the repository variable `OLIVIADB_ARTIFACTHUB_REPOSITORY_ID` is set; without it
nothing is pushed. The tracked tags (at most ten, each mutable or immutable) are chosen on
Artifact Hub, not in the image. Tested: the labels are built into an image and read back, and the
push script against a local registry (`tools/artifacthub_test.py` checks the labels, the release
step and the file).

## Licences of what goes into the image

* OliviaDB's binaries: the crates of `Cargo.lock`, checked by `tools/licenses.py` and listed in
  `THIRD_PARTY.md` (copied into the image with `LICENSE.md` under `/usr/share/doc/oliviadb`).
* The licence texts and copyright notices of what is linked into the binaries:
  `THIRD_PARTY_LICENSES.txt` and `COPYRIGHT-rust-std.html`, beside `THIRD_PARTY.md` (the UBI image
  has all of these under `/licenses`).
* The base and the added packages (`ca-certificates`, `openssl`, `tini`): Debian main. Their
  copyright files are in the image. `docker/packages.txt` lists every package the image may hold
  with the licences its copyright file names; `tools/docker-test.sh` fails when the image holds a
  package that is not listed. No models, no reference data.
* Sources of the GPL and LGPL packages: `SOURCES.txt` in the same directory lists each package of
  the image with its exact version and where its source is. Each release also publishes those
  sources next to the images: `ghcr.io/oliviadb/oliviadb-sources:<version>-debian` and `-ubi`
  (copy them out with `docker create` and `docker cp`, directory `/sources`).

## The console

`GET /console` (any server: `oliviadb-server`, `oliviadb-agent-server`, HA nodes): a static page and
script that hold no data and load nothing else (content security policy `default-src
'none'`, script and style from the server itself). The key typed in stays in the tab's
session storage. It reads through the authenticated routes, so it sees exactly what the
key's identity may see (agent PSB: tables, fields, rows, masks):

* the catalog (`/v1/data/catalog`) and memory's entities. On a server whose schema declares
  native aggregates (an `.olv` file) the catalog lists the aggregates the key's profile reads
  (a `get`, `list` or `range` grant) with their types (each with its current `layout` id), the
  schema served as `schema: {name, version}` (a typed client compares them with the code it was
  generated from), and the console browses them through
  `/v1/aggregates` under that profile: the roots as a listing, a node with its fields, and the
  child listings by the child types the catalog shows. **As of** is for the DL/I and agent data
  only; for an aggregate the page says so. A server with no DL/I or agent data shows the aggregates
  alone;
* browsing by path (`/v1/path`): lists with paging, a segment with its fields decoded by
  the layout and its child types; **as of** a UTC time (the source time of the replica);
* statistics (`GET /v1/admin/stats`) and the integrity check (`GET /v1/admin/check`, the
  same report as `oliviadb check`: in the core image over the server's own storage trees,
  in the enterprise image over the DL/I replica), admin scope only.

* the **Layouts** tab: every registered layout of the native aggregates and of the served DL/I
  databases (`GET /v1/admin/layouts` and `/v1/admin/layouts/{id}`, admin scope).

Read-only: the page calls no route that writes. Its files are the page, `app.js` and `app.css`
(`GET` or `HEAD`, no key; any other path under `/console/` is 404), and every answer of the server
carries `x-content-type-options: nosniff`.

## The demo bank

`oliviadb demo --out DIR [--customers N] [--days N] [--seed N]` (`open/crates/oliviadb-ops/src/demo.rs`;
at most 100000 customers and 364 days):
a synthetic retail bank from a seed (invented names, tax ids and amounts; the same seed
gives the same bank). `BANKDB` (HIDAM): `CUST` (customer number, name, branch, tax id,
customer since, segment) → `ACCT` (account number, kind, status, balance in cents,
opened) → `TXN` (number, amount in cents, code, memo). It is built as a change stream in
source-time order: day 0 (2026-01-01) opens every customer's accounts with a deposit,
each later day adds transactions (a unit of work each: the transaction and the account's
new balance), now and then an account is paid out and closed. So reads as of a day show
the bank on that day. Agent PSBs: `teller.psb` (everything, the tax id masked),
`branch.psb` (the caller's branch, from the `branch` attribute, no tax id).

The store is made in `.replica.partial` in the output directory, synced once when it is whole
and renamed to `replica`: a generation that is stopped leaves no `replica`, and the next one
starts over. The image makes the demo only when `demo/replica` is not there, so a volume with a
half demo from a version up to 0.6.8 keeps it: remove `demo/` and start again.

What holds by construction and is tested from the data read back
(`oliviadb-ops/tests/demo.rs`): every balance is the sum of the account's transactions, at the
latest time and as of an earlier day; a closed account holds nothing.

## Tests

* `tools/docker-test.sh` builds the image and checks it from outside, on a Docker network:
  healthy, uid 10001, TLS only (plain HTTP refused), the console page and its policy,
  agent memory (no key: 401; remember, then recall finds the fact), MCP `tools/list`, SQL
  with the `postgres:16` image's `psql` over TLS (customer count; no account whose balance
  differs from the sum of its transactions), memory and data kept across a restart, the
  package list, the revision and source labels, no setuid or setgid file, all of it with the
  container read-only, without capabilities and with no-new-privileges, which it confirms
  from the container's `/proc/1/status` (no capability, `NoNewPrivs`, a seccomp filter); that
  the image holds no `curl`, `wget`, compiler or `ssh`; `oliviadb-server --health`; a `SIGHUP`
  that replaces an API key in a running container; a DL/I program in
  client mode through the server's socket on an HDAM database whose module
  `OLIVIADB_DLI_RANDOMIZERS` registers (refused without it, naming the module).
* `tools/monitoring-test.sh [IMAGE]` tests `deploy/monitoring/`, `docs/monitoring/*.md` and
  `docs/runbooks/monitoring.md` against the built image (default `oliviadb-allinone:test`):
  offline validation with `promtool`, `amtool` and `otelcol validate` on the configs extracted
  from the pages; a live OliviaDB container scraped over HTTPS by Prometheus with the shipped
  rules; Grafana provisioned with the shipped dashboard, checking every panel query against
  Prometheus; and an OpenTelemetry Collector forwarding a traced request and metrics to a
  second local receiver.
* `oliviadb-server/tests/mcp_http.rs`: MCP over HTTP, the console's files, report refusals.

Open: one identity configured by the entrypoint; the entrypoint is a shell script, so the image
still holds a shell (a distroless final stage needs the
entrypoint's work, the configuration and the first-start certificate, done by the binary);
the console is checked by its HTTP behaviour and script syntax, not yet in a browser by
a test.
