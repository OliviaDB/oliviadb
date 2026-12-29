# Changelog

All notable changes are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may break
compatibility; `spec/COMPATIBILITY.md` states the interface versions).

## [Unreleased]

## [0.7.1] - 2026-12-29

### Security

- [GHSA-fv2h-r4h4-98vg](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-fv2h-r4h4-98vg): `oliviadb codegen --lang ts` could write its file outside `--out`.
- [GHSA-xp5j-g7v7-7chx](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-xp5j-g7v7-7chx): error and health answers named file paths of the server.
- [GHSA-6gwv-r765-7qxv](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-6gwv-r765-7qxv): masks, field restrictions and unique indexes did not apply to records stored before a field was renamed.
- [GHSA-phpc-whm9-q6xv](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-phpc-whm9-q6xv): a request with an unreadable `OliviaDB-On-Behalf-Of` header was served with the service's own rights.
- [GHSA-4x3f-qxw2-qf2q](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-4x3f-qxw2-qf2q): `expires` on a field with a `backfill` removed records written before the field existed.
- [GHSA-9jxr-hf33-pjpx](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-9jxr-hf33-pjpx): after a rolled-back transaction, the first transaction that wrote another record type could lose fields of the record.

### Changed and fixed

- Unique indexes: where two records are listed as having one value (`index-conflict`), deleting,
  changing or expiring the one the index answers with gives the entry to the other in the same
  commit. Before, the value was free until the next maintenance pass, or, beyond the 100 listed
  pairs, until those were resolved. Refs OliviaDB/oliviadb#1201.
- JSON in layouts, schema lock files and native values: a `\u` escape with an unpaired surrogate, or without four hex
  digits, is refused; some were read as another character. Found by the scheduled fuzz run.
- Schema: a field written with a number that another field keeps without one is refused, with a
  free number in the message; `check --server-dir` reports a stored schema that has such a pair.
  Refs OliviaDB/oliviadb#634
- Docs: the rules of variant cases, reading a key from a `Ref`, the order of an index listing, the
  lock file in the schema change steps, and rejected requests in the error mapping of framework guides.
  Refs OliviaDB/oliviadb#332
- Docs: writing only if a node is unchanged since an earlier read (`ETag` / `If-Match`) with the
  `if_version` argument of the four SDKs, on the transactions pages and the framework guides.
  Refs OliviaDB/oliviadb#332
### The documentation teaches API 2

The guides, tutorials, client examples and skills use your classes as the model or
`codegen --api 2`; `tools/check_public_text.py` fails on a page that uses API 1 outside the pages
that document it. An operation added after the transaction was sent is refused by every client
library, with `TxnClosedError` in Python and TypeScript, as in API 1. Refs OliviaDB/oliviadb#975

- Docs: documented in `docs/ha.md` and `docs/typed-clients.md` that once a copy of a write got
  504 `outcome-unknown` or no answer, retries that give up after subsequent refusals (such as
  503) or transport failures end as outcome unknown with the last refusal in the error text across
  all four clients. Refs OliviaDB/oliviadb#1230.
- Docs: `docs/ha.md` ("What applications see") now states that watches (`POST /v1/watches`, MCP
  `memory_watch`) live in memory on one node, are not replicated, and end on every takeover,
  restart, rolling update, or drain (`404 no such watch` on the new primary), and describes
  recreating the watch after `503`/`404` and reading missed changes from `/v1/changes?path=MEMORY`
  with `Last-Event-ID`. Refs OliviaDB/oliviadb-enterprise#53.
- Docs: `docs/sql.md` ("Where it runs") now states that the two nodes of an HA pair
  (`oliviadb-ha-node --sql`) hold independent DL/I replicas kept equal by the operator, and gives
  the steps to update both copies one at a time. Refs OliviaDB/oliviadb-enterprise#13.
- `oliviadb-sql-server` names every unknown configuration key (at the top level and in `users`,
  never its value) in a warning on standard error at start, noting that unknown keys are refused
  from 0.7.2; it still starts in 0.7.1. Refs OliviaDB/oliviadb#1238.
- Portable change file (`oliviadb apply --format ims-changes`): an out-of-range `time` message
  now names the upper limit (`9223372036854775807`, `2^63 - 1`), and `docs/sql.md` states that
  `SHOW oliviadb.lag_ms`, `AS OF SOURCE` and `AS OF TIMESTAMP` read source times in store-clock
  (STCK) units. Refs OliviaDB/oliviadb#1237.
- A data key that cannot be created because the disk is full no longer hides: the failure is
  logged once a minute with the file and the cause, `GET /healthz` (`frozen`), `/readyz` (503),
  `oliviadb_storage_frozen` and `GET /v1/admin/check` (`key-write-failing`) show it and end
  without a restart when the directory takes a write again (probed every five seconds), and
  the answer to the caller says that the disk is full without any path of the server.
  Refs OliviaDB/oliviadb#1235.
- `OliviaDB-On-Behalf-Of` must be one readable token: anything else in the header is a 401.
  Refs OliviaDB/oliviadb#332.
- HTTP listener & shared server helpers: enforce `header_timeout` (10 s default) from connection
  start before the first request arrives (even if no byte is sent after TLS handshake), share
  `Config::table_compression_line()` for the startup table-compression log across binaries, add
  `App::without_native_aggregates()` for `/v1/capabilities`, and add `oliviadb_mcp::Server::with_server_name()`.
  Refs OliviaDB/oliviadb-enterprise#48, OliviaDB/oliviadb-enterprise#49, OliviaDB/oliviadb-enterprise#51.
- HA listener: `HaListener::tls` exposes `oliviadb_tls_cert_expires_in_seconds` (and expiry
  timestamp gauges) on a standby's `/metrics` as on the primary. Refs OliviaDB/oliviadb-enterprise#34.
- C ABI 24: `oliviadb_apply_capture_log2` reports the count of changes that found the copy
  different (`*mismatches`) alongside `*pending`, `oliviadb_sync` and `oliviadb_backout` clear
  `oliviadb_last_error()`, `memory_browse` returns uniform `not found` for paths outside the
  caller's PSB, WAL recovery excludes preallocated zero-filled space ahead of damaged tail bytes
  from `bytes_cut`, damaged unload segment names print as `x:` hex, `App::add_sql_reload` hooks
  external SQL user reloads into `reload_api_keys` (naming changed `sql.<key>` subkeys instead of
  bare `sql`), and `docs/enterprise.md` and `docs/agent-data.md` document capture log library
  calls and `--scopes read,write`. Refs OliviaDB/oliviadb-enterprise#26, OliviaDB/oliviadb-enterprise#28,
  OliviaDB/oliviadb-enterprise#45, OliviaDB/oliviadb-enterprise#46.
- Agent PSBs: `MASK ... HOW=(PARTIAL,n)` that leaves nothing masked (`n >=` the field's display
  length) is now refused at start naming the field, length, and value; an unknown `HOW=` names
  the accepted values (`REDACT`, `TOKEN`, `(PARTIAL,n)`) instead of Rust debug text. Refs OliviaDB/oliviadb-enterprise#13.
- Docs: removed the remaining private Enterprise test path from `docs/ha.md` and extended
  `tools/check_public_text.py` to catch globbed test paths and private crate paths. Refs OliviaDB/oliviadb-enterprise#5.
- DL/I: the refusal when a Fast Path or HALDB database is opened without its extension now states
  that Fast Path and HALDB databases are served in process only, and `docker/entrypoint.sh`
  comments and tests confirm generated `server.json` uses `scopes`. Refs OliviaDB/oliviadb-enterprise#46.
- Agent memory: erasing a person no longer reads the whole tenant under the write lock. It works in
  steps between which other writers get in, and refuses writes about that person until it ends.
  After a restart in the middle the server opens its ports once nothing of the person can be read,
  and removes the rest while it serves; `/readyz` answers `503` with the reason until then. An
  erasure that failed late can be repeated. Refs OliviaDB/oliviadb#1234.
- `oliviadb apply` (`System::apply_changes`) refuses a change whose `ckey` is longer than the
  parents' keys or non-empty for a root segment, naming the segment and both lengths, without
  applying its unit of work (exit 1). Refs OliviaDB/oliviadb#1217.
- `oliviadb load --format ims-unload`, `System::import_database*`, `System::load_chunk` and
  `System::replace_records` now share `oliviadb apply`'s segment-length rule: fixed-length segments
  are held to `BYTES=`, and variable-length segments to their size field up to `BYTES=` and
  reaching the sequence field, before anything is written (naming the segment number, name and both
  lengths; exit 3 on `oliviadb load`). Refs OliviaDB/oliviadb#1216.
- Agent memory: a similar name joins an existing entity only if that entity has a record the writer
  can read, or the same call made it. The exact name works as before. Refs OliviaDB/oliviadb#424.
- SQL over DL/I: a damaged entry in a database record that the view's `ROWS` rule on the root
  segment hides is passed over with the record, so that the record answers as an absent one.
- The image applies the rules of `OLIVIADB_API_KEY` and `OLIVIADB_ADMIN_KEY` to a key written into
  `/data/api-key` or `/data/admin-key`: a short one, or one with a blank around it, stops the start
  with exit status 2.
- `oliviadb pitr begin`, `archive` and `end` refuse a data directory written by a newer version, or whose format
  mark cannot be read.
- `oliviadb schema export` names on standard error the fields whose FIELD statement has no TYPE=
  and that it writes as characters.
- A page cursor of the clients' model and API 2 listings belongs to its listing (parent, node, index,
  bounds, order, condition) and is checked before anything is sent; the pages of the model say what a
  cursor holds and how to sign it. Refs OliviaDB/oliviadb#637, #353.
- Docs: a Java order example on one page; where a grant's path ends, by verb; own classes on the
  embedded database; `retry-for` and `timeout` of the Spring Boot starter; how long an idempotency key
  is remembered. Refs OliviaDB/oliviadb#975.
- Docs: every framework adapter has its own page (install, a tested example, every option, errors,
  limits, versions). Refs OliviaDB/oliviadb#975.
- `oliviadb dev` with a schema that has its own profile for the service `dev` says that this profile is
  what the key may do, not that the key may do everything. Refs OliviaDB/oliviadb#975.
### Code generator: v1 compatibility deprecations

- Generated Rust API 1 allows `deprecated` on its own re-exports so generated crates stay
  warning-free while callers of `Db` get the lint. `oliviadb codegen` prints one deprecation line on
  standard error for API 1 in Python, TypeScript and Rust, and notes it in `--help`. Java API 1 is not
  deprecated: with Spring Data repositories, `AggregateTemplate` and `@Transactional` use the
  generated `*Db` classes. Refs OliviaDB/oliviadb#975.
- OpenAPI (`spec/oliviadb-api.openapi.json`), MCP, CLI and server configuration deprecation marks:
  `POST /v1/aggregates:batch-get`, `state_put.expected_version`, `memory_read.before`/`after` and
  MCP `profile` carry `"deprecated": true`; `oliviadb-mcp --profiles` and scope `memory` print a
  deprecation line on standard error and `--help` notes the aliases; `oliviadb-server` logs a
  deprecation line at start when `api_keys` uses scope `"memory"`. Refs OliviaDB/oliviadb#975.
- Generated TypeScript API 1 (`oliviadb codegen --lang ts`) marks its `export * from "@olivia-db/client/dsl"`
  re-export `@deprecated` and `@internal` while keeping it for 0.7 compatibility; import runtime
  types (`Db`, `Decimal`, `Instant`, `PlainDate`, `Ref`, errors) from `@olivia-db/client/dsl`.
- Generated Java API 1 (`oliviadb codegen --lang java`) marks `<Schema>Db.LAYOUTS` (and
  `<Schema>HttpDb.LAYOUTS`, `<Schema>NativeDb.LAYOUTS`) `@Deprecated(since = "0.7.1")` as internal
  to the Spring Boot starter's startup schema check while keeping it public for 0.7 compatibility;
  application code should use `OliviaDbClient.catalog()` (`GET /v1/data/catalog`) or the typed `Db`
  methods. Refs OliviaDB/oliviadb#358.

### Code generator: clear runtime mismatch message in API 2 TypeScript and Java

- Generated TypeScript API 2 (`oliviadb codegen --lang ts --api 2`) and Java API 2 (`--lang java --api 2`)
  check the installed client library at load time and fail with one error naming both the generator
  version and the installed library version plus the command to update the library or regenerate
  the code, matching Python v2 and Java v1. The TypeScript check does no file access and uses no
  `import.meta`, so generated code compiles and runs as both CommonJS and ES modules and lets
  bundlers drop unused exports from `@olivia-db/client/v2`. The Java check uses direct class
  literals inside `try`/`catch (NoClassDefFoundError)` rather than `Class.forName` reflection, so it
  needs no extra GraalVM native-image reflection metadata. Code generated by 0.7.0 keeps working on
  the 0.7.1 libraries, and 0.7.1 generated code works on the 0.7.0 libraries as well. Refs OliviaDB/oliviadb#1140.
- Docs: a page of its own for the Flyway module, with a runnable example of schema versions, a backfill
  and a refused breaking change. Refs OliviaDB/oliviadb#975.
### Monitoring container test and guide fixes

- Added `tools/monitoring-test.sh` (run in CI alongside `tools/docker-test.sh` and in
  `./check.sh --docker`) to validate `deploy/monitoring/`, `docs/monitoring/*.md` and
  `docs/runbooks/monitoring.md` in containers on every run: `promtool`, `amtool` and
  `otelcol validate` on the configs extracted from the guides, a live OliviaDB container
  scraped over HTTPS by Prometheus, Grafana provisioned with the single-node dashboard with
  every panel query checked against Prometheus, and an OpenTelemetry Collector forwarding a
  traced request and metrics to a second local receiver. Fixed stale claims in the Grafana
  dashboard and monitoring runbook that HTTP request latency was not exposed as a histogram
  (`oliviadb_http_request_duration_seconds`), and removed negative untested-account wording
  from `docs/monitoring/splunk.md`. Refs OliviaDB/oliviadb#936.

### Changed: old records follow the deployed layout

- A record stored before a field was renamed is answered under the new name, with the deployed
  layout's id, and can be changed, looked up, filtered and ordered by that name. A removed field is
  no longer answered for records that still hold it. The change stream keeps the names a version
  was written with. Indexes over a renamed field are built again at the first start and answer 503
  `index-building` until then: [upgrading to 0.7.1](docs/upgrade-0.7.1.md#records-stored-before-a-field-was-renamed-or-removed).
  Refs OliviaDB/oliviadb#1201.
- Docs: pages of their own for LangChain4j and Spring AI: installation, runnable chat memory, sessions,
  vector store and agent memory, every option, errors, limits and versions. Their examples run in CI. Refs OliviaDB/oliviadb#975.
### Framework guides

- New guides for Micronaut (4.10.28, JDK 21) and plain Java. The Kotlin guide builds a web service.
  The other guides now show their settings, the change stream with a kept position, request counts and
  the caller's `traceparent`; the axum and Actix guides also authenticate the caller, stop on SIGTERM
  and test the use cases. Their profiles grant `watch`. CI runs every framework guide.
  Refs OliviaDB/oliviadb#975
### Fixed

- A record layout that a transaction registers is cached only once it is committed, so an
  aborted transaction leaves nothing behind under its layout number.
- A request that panics while it holds key locks releases them; before, later writes of those
  keys answered `busy` until a restart.
- A listing or SQL query `as_of` a version older than a type's listing index answered without
  the nodes (`200` with an empty list) once the index was built; it reads the nodes. Since 0.1.0.
- `oliviadb check` and `extract` run inside a program that starts other programs are no longer refused with
  "is open in another process" for the instant in which a starting program still holds a copy of the lock.
- State error messages and docs (`oliviadb-memory`, `oliviadb-memory-model`, `docs/mcp.md`,
  `skills/oliviadb-develop`) now consistently name `expected_revision` (rather than the deprecated
  alias `expected_version`) on shared-item 403 refusals and model conflict formatting (the server
  409 detail already used `expected_revision`). Refs OliviaDB/oliviadb#359.
- Docs: clarify in `docs/spring.md` that `oliviadb.client.token` is a fixed bearer token for the
  process lifetime and point to `oliviadb.client.oauth2-registration-id` or an
  `OliviaDbTokenSupplier` bean for renewing tokens. Refs OliviaDB/oliviadb#1153.
- Added `glama.json` at the repository root and `OLIVIADB_MCP_TOOLS` in the container image
  entrypoint (`docker/entrypoint.sh`, `docs/docker.md`) to set `mcp_tools` from a comma-separated
  list of tool groups (`memory`, `memory-core`, `state`, `swarm`). Refs OliviaDB/oliviadb#1195.
- Docs: document multi-node `oliviadb.client.url` (comma-separated string or YAML list) in
  `docs/spring.md` and add Spring Boot to the HA pair client table in `docs/ha.md`.
  Refs OliviaDB/oliviadb#1164.
- Helm chart (`deploy/helm/oliviadb`): `values.schema.json` now refuses `ingress.enabled=true`
  with an empty `ingress.hosts` list and validates `persistence.size` as a positive Kubernetes
  quantity; `docs/kubernetes.md` notes that `persistence.size` is read only at the first install.
  Refs OliviaDB/oliviadb#950.
- `oliviadb codegen`, `oliviadb schema client`, and `oliviadb profile check` with an unknown
  `--profile` name exit `2` (changed from `3` in 0.7.0) and list the schema's declared profiles;
  `oliviadb codegen` accepts repeated `--profile` flags again (`oliviadb schema client` and
  `oliviadb profile check` still refuse a repeated `--profile`). Refs OliviaDB/oliviadb#1163.
- `oliviadb dev` no longer writes into the data directory before the server starts: a restart more
  than two seconds after a stop warned that "files of the data directory changed after the last
  orderly stop" although nothing else had run. `oliviadb schema lock --against` only reads the store too.
  Refs OliviaDB/oliviadb#1203.
- Offline commands that write a server's data directory compare it with its last orderly stop first,
  as a start does, and refuse with the same message when a log or manifest holds less: `schema apply`,
  `migrate`, `load`, `apply`, `serve`, `check --remove-bad-paths`, `pitr`, `backup`, `upgrade`,
  `oliviadb-server memory-index` and `oliviadb-mcp`
  ([operations](docs/operations.md#damaged-after-stop)). `oliviadb backup` refuses such a stopped
  directory and names the way on (a plain file copy for rescue, or backing up a copy without the
  marker), and `oliviadb check --server-dir --online` reports the finding instead of clean.
- A record written before a field existed reads the field's `backfill` once the field is required, as a
  record written while it was optional does: in every reader, in `check`, `rows` and `add`, and in the
  value the next write stores. The backfill is found by field number, so it also holds beside a rename.
  Indexes that hold such a field are built again at the first start, when a backfill changes, and when a
  field that was required becomes optional and older records lack it
  ([upgrade](docs/upgrade-0.7.1.md)).
- `oliviadb schema plan` says what a changed or removed `backfill` does, and which indexes it builds again.
- `expires`: a field of exactly `1970-01-01T00:00:00Z`, the empty value of a timestamp, expires nothing.
- The `index-building` answer names the index and no longer a number of records.
- `oliviadb codegen --lang ts` names its file like the other languages do when a schema or profile name in
  backquotes is not a file name; other names give the file they gave before. Generated files of every
  language are written below `--out`.
- A DL/I bulk load that asks for EBCDIC key order sets it with the first batch that is accepted. A
  batch that is refused, for its rights, its records or the key positions of its DBD, leaves the
  database without it.
- The embedded database keeps a `master.key` that was in the directory before a creation that is
  refused.
- A search of agent state by vector no longer fails because of a stored vector of more than 4096
  components: the vector is left out and its namespace is named in `skipped_namespaces`. Such a vector
  is still accepted by `state_put`, also one stored by 0.7.0. Refs OliviaDB/oliviadb#1200.

- An expired item no longer counts for the vector length of its namespace, in a write or in a
  search. A search whose vector fits the namespace is no longer refused because of the length of
  another principal's item there: that item is left out and the namespace is named in
  `skipped_namespaces`.
- Docs: pages of their own for LangChain4j and Spring AI: installation, runnable chat memory, sessions,
  vector store and agent memory, every option, errors, limits and versions. Their examples run in CI. Refs OliviaDB/oliviadb#975.

- Docs: the Spring Boot guide with classes as the model covers transaction propagation, custom query
  methods and paging, auditing fields, value types and two databases, with tests of each. Refs
  OliviaDB/oliviadb#975.

- Docs: one page for upgrading the client libraries to 0.7.1: the changed public names, what behaves
  differently, API 1 and API 2 names, and the features by language and release. Refs
  OliviaDB/oliviadb#975.
### A window around an episode holds that episode

- `memory_read` (and `POST /v1/memory/read`) with `around` could fill the budget with earlier
  episodes and leave out the one asked for. It is now always in the answer (cut and marked
  `truncated` when it alone is over the budget); earlier ones are left out first and `cut` says
  so. Refs OliviaDB/oliviadb#1195

### MCP: tool groups

- New setting `mcp_tools` of the server and `--tools` of `oliviadb-mcp`: offer only the
  `memory`, `memory-core` (seven tools), `state` or `swarm` groups over MCP. All without it;
  an unknown name stops the start. Refs OliviaDB/oliviadb#1195

### MCP: texts for the caller's tools

- Tool descriptions, parameter texts, the server instructions and the `dossier` prompt name only
  tools the caller is offered. The instructions and `memory_recall` no longer ask for recall,
  search and feedback at every task: memory is consulted when an earlier decision could change
  the answer. Descriptions are rewritten and `tools/list` is smaller. `memory_watch` is listed
  only with both `write` and `read`; a call without `read` is refused as before.
  `server/discover` is now `cacheScope: private`. Refs OliviaDB/oliviadb#1195

### MCP: tool annotations and output schemas say what happens

- `state_put`, `state_update` and `memory_consolidate` are marked destructive; `state_put` and
  `swarm_heartbeat` are no longer marked idempotent. A host that repeats a call by itself on that
  hint stops doing so for them.
- The output schemas of `memory_recall`, `memory_list_facts` and `memory_list_episodes` allow the
  ids and record times as the decimal strings they are sent as (above 2^53 - 1); a client that
  checked the answer against the schema refused it. Refs OliviaDB/oliviadb#1195

### Every option of the client libraries is documented

- Rows for the options that had none (native connections, transactions, test servers, Spring
  properties), and a check in CI that fails for an option without one. The Rust model page says how
  to use `rust_decimal`, `chrono` and `time` types. `oliviadb.randomizers.<module>` takes the module
  name of `RMNAME=`, not a DBD name. Refs OliviaDB/oliviadb#975

### Search results of the documentation site

- Every page has a description of its own, and the pages titled "Overview" or with a step number
  name their section in the browser's title. Refs OliviaDB/oliviadb#882

### Get started, testing and COBOL Check pages

- "Your first write" explains the lock-file warning and gives the two calls against `oliviadb dev`;
  the testing page names Rust 1.99 for the in-process mode; the COBOL Check page says how the jar is
  built and with which revision; the skills install from the release's tag. Refs OliviaDB/oliviadb#1188
### Generated code with names that collide

- `codegen` wrote code that did not compile, or lost a method, for two child types that are
  singular and plural of each other, for a child type named like a name the code imports or uses
  (`New`, `Patch`, `String`, `Value`, `Record`, `None`), and for derived names of two types that are
  one. Such a schema is now refused, naming the types; Java's overload of `Entry` and `Entries`
  compiles and is warned of. Refs OliviaDB/oliviadb#922
- Generated Rust did not compile for a node type with more than twelve children and fields in its
  path, and warned `non_snake_case` for names that are not snake case. Refs OliviaDB/oliviadb#922,
  OliviaDB/oliviadb#1189
### Monitoring runbook: JWKS metrics by source

- `docs/runbooks/monitoring.md` now lists `oliviadb_jwks_reloads_total{result="ok"|"refused"}`
  (present with `jwt.jwks_file`) alongside the `jwt.jwks_url` series
  (`oliviadb_jwks_expired`, `oliviadb_jwks_age_seconds`, `oliviadb_jwks_fetches_total{result}`,
  `oliviadb_jwks_keys`) and names which source emits each. Refs OliviaDB/oliviadb#950

### DL/I `unit-not-backed-out` warnings and check details

- `oliviadb check` now populates `database` and names the store, affected database(s), record
  count and other stores of the system in `unit-not-backed-out` findings (decoded from the kept
  `xsk:` undo marker). `oliviadb serve` and `oliviadb-server` also log a warning at start for
  each `unit-not-backed-out` marker across the system store and mapped stores.
  Refs OliviaDB/oliviadb#1042

### Release SBOM for container images

- Releases also ship `oliviadb-<tag>-image.spdx.json` (`tools/release-sbom.py --image`), an
  SPDX 2.3 SBOM of the Rust crates compiled into the Linux container images with
  `--features oliviadb-server/models,oliviadb-mcp/models` (`candle-*`, `tokenizers`,
  `safetensors`), validated with `pyspdxtools` alongside the archive SBOM.
  Refs OliviaDB/oliviadb#1098

### Server limits

- `oliviadb-server` warns at start when `stream_limits.max_per_principal` is above
  `stream_limits.max_total` (the per-principal limit can never be reached); the server still
  starts. Refs OliviaDB/oliviadb#1100

### SQL reflection (`sqlacodegen`) and pgJDBC 42.7.4

- SQLAlchemy 2 schema reflection and `sqlacodegen` generate declarative classes for the tables
  of a schema (primary keys, foreign keys and relationships): added `text[]` (`_text`, OID 1009),
  `array_agg(... ORDER BY ...)`, `pg_opclass`, `pg_enum`, `pg_tablespace`,
  `default_table_access_method`, system-catalog `::regclass`, and SQLAlchemy's constraint and
  index reflection queries. The `pgjdbc_metadata_calls_answer` driver test also runs against
  pgJDBC 42.7.4 alongside the newest driver. Refs OliviaDB/oliviadb#1109
### DL/I: messages and pages of codegen, `gcobol` and layouts

- A line of a DBD or PSB cut at column 71 says to shorten or continue it; three refusals of a DBD
  named line 0; a refused call layout repeated `layout:` and `invalid:`; `EXEC DLI` without a
  `USING` list names `--pcb-from-library`.
- `dli-codegen.md`: which number items become `long` (binary of 8 bytes is `BigDecimal`).
  `dli-run.md`: the file variables and literal `CALL` arguments of `gcobol`.
  Refs OliviaDB/oliviadb#1176

### docs: an empty key set of a `jwks_url` issuer revokes nothing

- The operations and identity pages say that such a set is not applied, also not by a reload, and
  how to revoke: a set with other keys, or a restart. Refs OliviaDB/oliviadb#1178

### `schema`, `codegen`, `check` and `restore`: what was ignored or misleading is said

- `schema check`, `fmt`, `json`, `export`, `plan`, `lock`, `codegen` and `profile check` warn of an
  option of another command, which they ignore (`schema fmt --out` wrote nothing and said
  nothing); 0.8.0 will refuse it.
- `oliviadb --help` lists `schema import-ddl` and `schema lock`.
- `oliviadb check --server-dir` warns of a data directory without its format mark, which the
  server does not start on.
- A restore of a backup with a missing file says to use an older backup.
- docs: what `--version` prints in the `oliviadb-mcp` image; `--set-string` for numbers in the
  chart's `env`.

Refs OliviaDB/oliviadb#1179

### Helm chart: settings the image refuses are refused at render time

- `audit.fail=closed` without `audit.log`, and the other values and combinations of `audit` and
  `env` that the image refuses at its start, stop `helm template`, `install` and `upgrade` with the
  reason; the pod crash-looped before. Refs OliviaDB/oliviadb#1177

### `schema import-ddl`: a note proposed syntax that does not exist

- The note on an owning foreign key without cascade no longer proposes
  `child ... on delete restrict`, which `schema check` refuses. Refs OliviaDB/oliviadb#880

### The start line says that DL/I versions are kept

- The server's start line says `dli all (not released)`; it said `dli 30d` while every version of a
  DL/I database is kept. A `dli` window in `history` gets a warning at start, and 0.8.0 will refuse
  it. The operations page says how to recover the space, and what `oliviadb reorg` does after history
  was released. Refs OliviaDB/oliviadb#1008

### Replacing an output file is said out loud

- `bulk convert`, `export` and `layouts copybook` (and `layouts show`) still replace an `--out` file
  that exists, and now warn that they did; `--force` replaces without the warning, and 0.8.0 will
  refuse an existing file without it. A copybook is replaced only when the new one is whole.
  Refs OliviaDB/oliviadb#1114
### Offline server check `--json` finding codes

- `oliviadb check --server-dir DIR --json` emitted every warning twice (`storage` and
  `state-too-deep`) and did not tag unique-index conflicts as `index-conflict`. Each warning now
  appears once with its finding code (`index-conflict`, `state-too-deep` or `storage`), matching
  `GET /v1/admin/check`. Refs OliviaDB/oliviadb#991

### `oliviadb-dlipp` column 72 hint on truncated `END-EXEC`

- When `END-EXEC` itself runs past column 72, `oliviadb-dlipp` and `oliviadb-cobc` now name the
  line and note that columns 73-80 are ignored, as they already do for syntax errors inside the
  command. Refs OliviaDB/oliviadb#999

### SQL `RESET` and `DISCARD` command tags

- `RESET` (`RESET ALL`, `RESET TIME ZONE`, `RESET <param>`) now answers the command tag `RESET`
  (was `SET`), and `DISCARD PLANS`, `DISCARD SEQUENCES`, and `DISCARD TEMP`/`TEMPORARY` answer
  `DISCARD PLANS`, `DISCARD SEQUENCES`, and `DISCARD TEMP` (were `DISCARD`), matching PostgreSQL 16.
  Refs OliviaDB/oliviadb#999
### `state_delete`: optional `visibility`, says when a tenant document remains

- `state_delete` of one key takes `visibility` (`private` or `tenant`) and then touches only that
  document. The answer has `tenant_document_remains: true` when your tenant document of the key is
  left, and `expired_removed: 1` when the private document removed had expired. The tool is no
  longer annotated idempotent. Without `visibility` it deletes what it deleted before.
  Refs OliviaDB/oliviadb#1195

### Offline DL/I commands take the randomizing module and name what they did not read

- `check`, `extract`, `load`, `apply`, `layouts` and `restore --lib` take `--randomizer NAME=LIB`
  and `OLIVIADB_DLI_RANDOMIZERS`. `check --remove-bad-paths` (dry run and `--out`) passed over a
  database it could not open and ended with exit 0; it now names each database it did not read,
  says the counts of those it read and ends with exit 3, as does `check` for a database whose DBD
  is in none of the libraries. A module that does not place the roots where the store holds them
  is refused and nothing is changed. Refs OliviaDB/oliviadb#1174
### `returning` writes values as a read does

- The `values` of `returning` on an `insert`, `update` or `put` echoed the form of the request: an
  integer above 2^53 - 1 sent as a number came back as a number. They are now written from what is
  stored, as a read writes them. Refs OliviaDB/oliviadb#856

### Small items of the server API

- The message that refuses a `check` rule or `condition` for its size says to split it or to group
  a long chain of `and`/`or`; the limits and what counts are on the schema language page.
- A 413 `txn-too-large` of a `copy` or `move` says how to do it in parts. It still names the limit
  and no count.
- A lookup of an idempotency key by a key without the read scope has an empty `values`, as a replay.
- A new data directory answers 410 `gone` to `as_of` before its creation from the first request.
  Refs OliviaDB/oliviadb#1175

### A hashed database is compared with its randomizing module when it is opened

- An HDAM, PHDAM or DEDB database whose first 1,000 roots the registered module places elsewhere
  than the store holds them is refused by name, nothing written: it is not the module that wrote it,
  or the DBD's `RMNAME=` parameters changed. Before, it opened, and a `GU` by key missed the old
  roots. `oliviadb check` says `empty, nothing to compare` for a hashed database without segments.
  Refs OliviaDB/oliviadb#1174
  is in none of the libraries. A missing randomizing module or a module that does not place the
  roots where the store holds them is refused (exit 3, `extract` creates no output file) and
  nothing is changed. Refs OliviaDB/oliviadb#1174

### A damaged mapped store is refused when it is mapped

- `oliviadb_map_database` (`map_database`, `mapDatabase`, the `dli.databases` setting of the server)
  refuses a directory that holds a store's files but no `CURRENT`, naming the directory, as `open`
  does for the system store; before, the first PSB that used the database was refused. A directory
  that does not exist is still a new, empty database. Refs OliviaDB/oliviadb#1053
### Dependency updates

- `socket2` 0.6.7, the UBI base images of the `-ubi` container, and the documentation and CI tools
  (`mkdocs-material` 9.8.3, CodeQL action 4.39.7).

### SDK 2.0 documentation

- New pages "Your classes are the model": overview and, for Python, a ten-minute start, the model,
  repositories and queries, transactions, errors, testing, connecting, schema changes and moving from
  the generated client; the same pages for TypeScript, Java and Rust; coming from an ORM; any other language; the Spring properties and test slices for the model; CI runs one application per language; changes, history and agent memory per language; guides for Spring Boot, Quarkus, Kotlin, axum, Actix Web, FastAPI, Django, Flask, Next.js, NestJS, Express, Fastify
  and serverless functions. Refs OliviaDB/oliviadb#975

### What a key may read and write, before the first call

- `GET /v1/data/catalog` says for each node type the fields the key's profile reads (`fields`,
  `masked`, `partial`) and writes (`writable`), whether `rows` rules apply (`rows`), and whether
  idempotency keys are kept (`idempotency_keep`); capability `catalog.fields`.
  Refs OliviaDB/oliviadb#626
- The native protocol has the data catalog: route `0x16 CATALOG` answers what `GET /v1/data/catalog`
  answers, so a client over it can check its classes before the first read; capability
  `catalog.native`. A server without it answers the route `P04`. Refs OliviaDB/oliviadb#626
- The catalog now lists an aggregate and a type that a profile only writes, and no longer lists
  a type that none of its grants covers. The web console shows what the key reads.
- The 422 for an idempotency key from a profile without `idempotency keep` has `reason`
  `idempotency-not-kept`.

### Embedded database on disk

- The embedded database can keep its data: `open_at(dir, schema, mode)` in Rust and
  `oliviadb_embedded_open_at` in C (and in the Python, Java and JavaScript packages), with create, open, or open or create. The directory is a
  server's data directory, synced as the server syncs it; `oliviadb check`, backup and restore
  work on it. An administrator's handle erases data subjects, backs up and releases history.
  Refs OliviaDB/oliviadb#980
- The embedded libraries are larger, because they now hold every route: on macOS arm64,
  `liboliviadb_embedded_ffi` 11.9 MB to 18.0 MB and `_jni` 12.1 MB to 18.2 MB (x86_64: 13.8 to
  20.7 MB and 14.0 to 20.9 MB). Refs OliviaDB/oliviadb#980
- The embedded C ABI is version 2: it gained the functions of the database on disk; those of
  version 1 are unchanged. A binding made for version 1 refuses the new library.
  Refs OliviaDB/oliviadb#980
- The embedded engine, temporary or on disk, now answers every route that answers once: agent
  memory, agent state, watches and the change stream (as a batch), where it answered 404 before.
  A forked child process is refused. Refs OliviaDB/oliviadb#980
- A server or embedded database that was killed while it created its data directory starts
  again: it no longer reports the unfinished tree as a loss, and `master.key` is written whole
  or not at all.
### A page of a memory listing reads only its own records

- A page of `memory_list_facts`, `memory_list_episodes`, `memory_export` and the HTTP list routes
  starts at its cursor and reads about as many records as it returns, where it read every memory
  record of the tenant; order, filters and cursors are unchanged. The first listing of a tenant
  after a start still reads them all. The order is kept in memory within `recall_index_mb` (5 %,
  taken from the vectors' share, now 50 %): about 24 bytes a record. A tenant that does not fit
  is scanned by every page, as before. Nothing changes on disk. Refs OliviaDB/oliviadb#1168

### DL/I client mode: a connection per program

- `liboliviadb_dli` bound to a DL/I server opens a connection for each scheduled program (two
  with read-ahead) instead of one for the system handle, and keeps up to 8 for later programs.
  Count them against the server's `native_limits.max_connections` and
  `max_connections_per_address`; at the limit the library gives up read-ahead, shares a
  connection within a thread, or waits (`schedule_timeout_ms`).
- C ABI 24: `oliviadb_program_outcome(sys, program_id)` says whether a program's last commit
  point committed. `oliviadb_outcome` answers for the calling thread's and returns -1 rather
  than choose between programs.
- No server upgrade is needed. See [Client mode](docs/integration.md). For users of the crate:
  `remote::Hub` is new and `Remote::takes_online` is not public any more.

### EBCDIC key order for ASCII programs

- A HIDAM, HDAM, HISAM or SHISAM database of an `ascii-be` or `ascii-le` system can keep its
  keys in the order of code page 037, so that key sequence and SSA ranges answer as on IMS:
  `--key-order ebcdic` on `load` and `bulk load`, into an empty database. A store with such a
  database is refused by earlier versions. See [Keep the EBCDIC
  order](docs/mainframe/target.md#keep-the-ebcdic-order). Refs OliviaDB/oliviadb#1085
- For users of the internal crates (no stability guarantee): `oliviadb_sql::value::Val::Char`
  has a second field, `oliviadb_engine_dli`'s `Dbd` and `ssa::Cond` a new field, and
  `view::IdxKind::Secondary` a second member. Refs OliviaDB/oliviadb#1085

### Converting DL/I data between EBCDIC and ASCII

- `bulk convert` and `bulk load` decide between text and bytes by the `FIELD` statement, not by
  the value of each field. A `TYPE=C` field with a packed, binary or `X` field inside it is
  converted around it, and a field filled to its length with letters outside ASCII is recoded.
  Control characters, and HIGH-VALUES unless `--high-values keep` is said, stop the conversion,
  which names every field concerned. Packed values keep their sign code. See [the upgrade
  check](docs/mainframe/data.md#files-converted-by-an-earlier-version) for files converted
  before. Refs OliviaDB/oliviadb#1085

### Tree reads

- A tree read is the state at one version while a writer rewrites the subtree: the specification
  says so (native protocol 4.8), and tests hold it over HTTP, BATCH_GET, the native protocol's rows,
  MCP and DL/I paths. Refs OliviaDB/oliviadb#1023

### Metrics

- `/metrics` says how far each asynchronous and vector index is behind:
  `oliviadb_index_lag_commits`, `oliviadb_index_lag_seconds` and `oliviadb_index_building`, with a
  Grafana panel and the alert rule `OliviaDBAsyncIndexBehind`. Refs OliviaDB/oliviadb#1022
- `/metrics` says what the engine writes per byte and why it stalls: bytes flushed, compaction
  bytes read and written by level, write amplification, stall time by reason, readers' waits for a
  tree's lock and long holds of it, which also write a line to standard error
  (`OLIVIADB_LOCK_HOLD_WARN_MS`). Refs OliviaDB/oliviadb#1027

### Agent memory

- A retraction makes the claims the retracted one had ended hold again. Refs OliviaDB/oliviadb#1020
- A search with `alternatives` puts the more specific scope first among equal scores.
  Refs OliviaDB/oliviadb#1005
- `memory_recall` with `alternatives` says whose each value is where one attribute has values in
  more than one scope; facts carry `holds_for_you`. Refs OliviaDB/oliviadb#1006

### Answers that changed

- `oliviadb check --server-dir` lists the `unique` index conflicts that `GET /v1/admin/check`
  reports (`index-conflict`, a warning): such a directory now exits 1, not 0. Resolve a conflict
  by changing or deleting one of the two records. Refs OliviaDB/oliviadb#991
- `"returning": true` answers an absent optional field as `null`, as a read does, instead of
  leaving it out. Refs OliviaDB/oliviadb#626
- `DISCARD ALL` answers the command tag `DISCARD ALL`, not `SET`, and a numeric value that does
  not fit its column is refused with the storage in words. Refs OliviaDB/oliviadb#999

### Fixed

- The change stream marks the removal of an expired node with `"expired": true` also when the
  removal is committed in the same millisecond as the node's expiry. Refs OliviaDB/oliviadb#442
- A recall with `known_at` shows one value per reader as a recall without it does (the most
  specific scope's), unless `alternatives` is asked for; 0.7.0 listed every scope's value without
  saying whose it is. Refs OliviaDB/oliviadb#1006.
- Answers for an unreadable key file, and every other server fault (HTTP and MCP, the binary,
  RESP and PostgreSQL protocols), name no file and no path. The log and `GET /v1/admin/check` do. While writes are
  frozen, `GET /healthz` and `GET /readyz` say why and which store (memory, aggregates and state,
  DL/I); `"status":"frozen"` is unchanged.
- Export and erasure of a person say in `not_reached` how many episodes still have the name in
  their text without being about the person, and that no personal-data detector is running when
  none is. A subject that is only named in text is still not found; the answer says how many
  episodes name it. Refs OliviaDB/oliviadb#1182.
- A replayed `remember` whose episode is gone answers `"erased": true`; a 403 to a token that
  grants no scope of this server names the scope form (and the log says it once); the refusal of a
  watch on data paths says what it needs; "1 component". Refs OliviaDB/oliviadb#1183.
- `"default_tenant": null` in `jwt` is accepted and means no default tenant; the configuration
  blocks of the runbooks are now run or checked in CI. Refs OliviaDB/oliviadb#1181.
- The release SBOM (`oliviadb-<tag>.spdx.json`) passes the SPDX validator: the files of an archive
  are listed as packages it contains. Before, packages that are not analyzed contained files, which
  SPDX 2.3 does not allow (that of 0.7.0 is refused). The release now validates the document.
  Refs OliviaDB/oliviadb#1123.
- DL/I: the Q command code reserves segments, and DEQ releases them, for online programs
  (`oliviadb_set_online`) and BMPs (`oliviadb_set_bmp`); before, Q was accepted and reserved
  nothing. Hosts that already make either call now get the reservations, and U0779 past a PSB's
  MAXQ; a PSB without MAXQ reserves and is warned about (IMS would end it). Batch programs
  ignore Q as before. A DL/I server's clients say `oliviadb_set_online`. EXEC DLI DEQ is
  translated. A Q without a lock class is GL (was AJ) on full function where Q is honoured; a
  batch program, which ignores Q, gets AJ as before. New public items: `psb::Psb::maxq`,
  `ssa::Ssa::q`, `ssa::SsaSchema::dedb`, `lock::QLocks`, `Program::set_honour_q`,
  `System::maxq_warned`; `oliviadb_region::Api::set_online`. Refs OliviaDB/oliviadb#1170.

### The documentation's example runner

- A run that executes no example of a named group fails, so does a full run with a group that
  nothing runs; every directory under `docs/` is scanned; the number of examples run is printed per
  page. Refs OliviaDB/oliviadb#975
- Docs: the Kubernetes example of the DL/I files keeps the view PSB out of the library, so the server
  starts (the image test now starts it with the page's values); the upgrade page names the `Txn`
  lifetime of the Rust client and the TypeScript changes of `Decimal` and `Txn2`. Refs
  OliviaDB/oliviadb#1190, OliviaDB/oliviadb#1192
- The 0.7.0 notes have their headings in four groups (Security, Changed behaviour, Added, Fixed), the
  interleaved, empty and flattened parts repaired, and every issue reference of the release notes
  page is a link. The upgrade page has what only the notes had. Refs OliviaDB/oliviadb#987,
  OliviaDB/oliviadb#1185, OliviaDB/oliviadb#1186
- The `jwt` example of the install runbook starts: it had `"default_tenant": null`, which 0.7.0
  refuses. Refs OliviaDB/oliviadb#1181

### Changed

- A start with another `history` than before says per kind what will be released and from when (a
  shorter window), or that nothing comes back (a longer one); `GET /v1/admin/stats` has a `history`
  member. The defaults, the 24 hour wait and what is released are unchanged. Refs OliviaDB/oliviadb#983
- Small items in operations, the CLI and `oliviadb-lsp`: the `-minimal`, `-ubi` and `-mcp` images
  hold `/etc/oliviadb-revision` as the core image does; `oliviadb pitr begin` writes the baseline's
  manifest before it turns WAL retention on, so a `begin` that is killed leaves nothing retaining WAL
  without a baseline `pitr end` takes; "WAL retention is already enabled" names `pitr end`, and a
  baseline directory without its manifest is called incomplete; a reload of a TLS certificate that
  drops a name of the one before warns in the log (it is still accepted); the statistics and
  `/metrics` no longer count the index build's marks as an index (`kind 9`), they are the class
  `index_marks`; `oliviadb-lsp` marks a quoted member whole. The Kubernetes page tells the two cases
  of missing Secrets apart, and the freeze pages say how much room clearing a freeze needs.
  Refs OliviaDB/oliviadb#1163
- A transaction of a `txn scope cross` profile without `max` may write 100 records (it was 16; 20
  products in one order were refused). `txn_limits.default_records` not written is the smaller of 100
  and `max_records`, so a configuration with a lower `max_records` alone starts. The 413 says how to
  raise the bound, in the schema and in the configuration.

## [0.7.0] - 2026-12-25
<!-- status: **Minor**: agent memory on every surface and for more frameworks, erasure of a person, watches, operations and access; security fixes -->

Read the [upgrade notes](https://docs.olivia-db.com/latest/upgrade-0.7/) before you upgrade: some
requests and schemas that 0.6 accepted are refused now.

### Security

#### Published advisories

- [GHSA-wfqp-w3c4-xgh2](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-wfqp-w3c4-xgh2): A slow model call for one tenant holds up agent memory of other tenants.
- [GHSA-cwgf-ppcw-c795](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-cwgf-ppcw-c795): A repeated request returns to a key without the read scope what another key read.
- [GHSA-ccq7-vf8x-34fx](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-ccq7-vf8x-34fx): Agent memory writes match names against entities the writer may not read.
- [GHSA-rc24-mp7q-ch6m](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-rc24-mp7q-ch6m): A replay with an idempotency key returns results for a record that the caller's rows rule hides.
- [GHSA-97v8-6jc3-2g2j](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-97v8-6jc3-2g2j): The memory change stream delivers the text of a retracted episode to other principals.
- [GHSA-46vv-h6rg-vwxv](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-46vv-h6rg-vwxv): Erasure of a person can report success and leave data about them. Erasures made before 0.7.0 need [a repeat](https://docs.olivia-db.com/latest/upgrade-0.7/#erasures-made-before-070), which does not remove everything.
- [GHSA-gv54-663f-q9wp](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-gv54-663f-q9wp): A `ROWS` rule of an agent PSB with `OP=NE` shows rows that it cannot judge.
- [GHSA-jpfp-pvrc-px5p](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-jpfp-pvrc-px5p): A `ROWS` line longer than 71 columns is cut without a message.
- [GHSA-2cjw-3rg7-v9cc](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-2cjw-3rg7-v9cc) (Enterprise HA pair): One large agent memory write gets other tenants' writes refused for seconds and can make the primary lose its role.
- [GHSA-wf54-m2rg-wm34](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-wf54-m2rg-wm34): A JWT with a malformed `nbf` or `act` claim is accepted.
- [GHSA-2fh3-66fp-x773](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-2fh3-66fp-x773): Several answers tell a caller about records or fields that its profile hides.
- [GHSA-grxh-j22j-4qw7](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-grxh-j22j-4qw7): Behind a default LoadBalancer Service all clients share one address for the back-off after wrong credentials.
- [GHSA-h5p4-4m4m-8gc4](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-h5p4-4m4m-8gc4): `oliviadb backup` writes most files 0644.
- [GHSA-x78g-jmwh-6v49](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-x78g-jmwh-6v49): Command line tools trust files, directories and sockets of other local accounts.
- [GHSA-wgwq-899m-qj43](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-wgwq-899m-qj43): Codegen writes type names from the schema into code without checking them.
- [GHSA-mf5h-5pph-qf8x](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-mf5h-5pph-qf8x): Flagged agent memory content is returned without a mark, and some adapters recall across threads.
- [GHSA-6hg3-7f7p-9rqc](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-6hg3-7f7p-9rqc): Missing limits before authentication and behind a published container port.
- [GHSA-j769-755p-gw6c](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-j769-755p-gw6c): Failed logins are not slowed down or audited on every listener.
- [GHSA-f47q-x9pg-528q](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-f47q-x9pg-528q): The core image accepts a short value as an API or admin key with only a warning.
- [GHSA-c77v-8xwm-j6v3](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-c77v-8xwm-j6v3): The SQL listener reveals which user names exist.
- [GHSA-6j63-4f34-g3cv](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-6j63-4f34-g3cv) (Enterprise HA pair): Acknowledged writes can be lost when a node loses the end of its log.
- [GHSA-g46v-qqph-mgf4](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-g46v-qqph-mgf4) (Enterprise HA pair): The guide's steps to start a new pair on Kubernetes can destroy the surviving copy.

#### Row rules with NE

- A `ROWS` rule of an agent PSB with `OP=NE` no longer shows a segment whose field it cannot
  judge: a variable-length segment too short for the field, bytes that are no value of it, or a
  `$USER.` attribute the user does not have. Segments above the guarded one stay visible.

#### Lines past column 71

- An agent PSB with a line that column 71 would cut is refused, with file and line, instead of
  being read as far as the column. A DBD or a program's PSB is read as before, with a warning.

#### Stored answers, and writes with models

- A stored answer (a replay of an idempotency key or a transaction handle, and a lookup of one)
  gives a key without the read scope only the values its own request gave; a lookup gives it the
  operations and their counts.
- No model (embedder, reranker, injection guard, masker, detector) is asked while the memory holds
  a lock: a slow one makes its own request wait and not the writes and recalls of others, and the
  injection guard is served in the order asked. `recall` answers as of the moment it asked: a record
  erased meanwhile is not in the answer, and a write of memory or agent state (Mem0 adds too) that
  waited for a model while a subject was erased stores nothing (409). A Mem0 add, update or delete
  is one commit with its history and event: all of it or none. Erasing and exporting a subject
  include the Mem0 feedback on their memories. A recall query is at most 8 KiB (413), and a reranker is
  asked about at most 100 records for one.
  What one `remember` or assert sends to the models is bounded in texts and bytes (413; with a
  guard or a masker that is about 100 facts a call, send the rest in further calls).
- A name is created only with an accepted write: not while the models are asked, not after a model
  failed, and not by a refused assert.

#### Limits before and around authentication

- Before `AUTH_OK` a native-protocol frame is at most 16 KiB.
- A Redis `MULTI` queue and `WATCH` keys are held within `txn_limits` while they fill, and a key
  without the write scope queues nothing.
- The container image takes `OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS`; the docs say what a
  published port or a proxy does to the places of unauthenticated connections.
- A length read from a damaged file or a stored entry no longer decides how much memory is
  taken before the bytes are checked.
- SQL `EXPLAIN ANALYZE` of a statement that reads a table under a row rule of the user leaves out
  the entries examined, the storage reads and bytes and the phase times.

#### What a profile does not show is not named

Upgrade note: for a field the profile does not show, type descriptors of the native protocol and
`GET /v1/layouts/{id}` now give an empty name (number, type and place as before; an enum without
its members, a reference without its target), child types the profile reads nowhere have an empty
name, and the layout of a type the profile reads nowhere is 404. `GET /v1/data/catalog` needs the
read scope and leaves out checks and conditions that name a hidden field (`rules_omitted`).
Vector search `examined` counts only candidates the caller may see.

#### What the tools take from other accounts and from others' files

- `oliviadb dev` refuses a directory that another account owns or can write, and a `schema.olv`,
  `config.json`, `api-key` or schema lock in it that is a link or not a regular file.
- `oliviadb-cobc` makes a temporary directory of its own (random name, 0700) and never uses one that
  is already there.
- `stats`, `indexes advise`, `reorg`, `bulk` and `pitr begin` over a native socket check the user of
  the server before they send anything: another account's server is refused when a directory on the
  way to the socket is writable by every account, sticky or not.
- A randomizing library that other accounts can write, or that another account owns (not for root),
  is not loaded; a name that is not a file is no longer looked up in the system's library path.
- `oliviadb-server --hash-key -` reads the key from standard input. The documentation uses that form;
  `--hash-key KEY` still works.
- `OLIVIADB_SQL_LOG` is `1` or `0`; `0` used to turn the log on, and another value is now refused at
  start. A statement or message is one line of the log.
- `pitr ship` and `fetch` refuse a plain `http://` `--s3-endpoint` on another host unless
  `--s3-allow-http` is given.
- The server's `pitr_archive.s3.endpoint` follows the same rule: it needs
  `pitr_archive.s3.allow_http`, at start and at a reload.
- A randomizing library is not loaded from a directory other accounts can write, or one of another
  account.
- `serve --local` removes only the slot files and the socket a server left, `pitr ship` does not
  follow a link at `.ship.lock`, and `demo` removes `.replica.partial` only when it is what a
  stopped `demo` leaves.
- The 413 of a transaction stopped while it runs names the bound that stopped it (sixteen times
  `txn_limits.max_bytes`), in the text and in `limit`. Values answered (`returning`) are named as
  answered, and a refusal while the operations run carries `op_index`. Refs OliviaDB/oliviadb#1112
- Every file of a backup, a restored directory, a point-in-time archive and what `demo` writes is
  0600 and every directory 0700, whatever the umask, `BACKUP.json` included.
- An embedded engine's 413 names the bound itself, not `txn_limits` of a server it does not have.
  Refs OliviaDB/oliviadb#1112
- A start refused for its configuration, schema, TLS or port after it opened the data directory
  ends as an orderly stop: the next start no longer reports a recovery. Refs OliviaDB/oliviadb#1044

#### What a key without `read` is answered

- **Security, a change of behaviour:** without the read scope, `as`, a condition on a stored value
  (`where`, `after`, `require`, `check`, `If-Match` with an entity tag), `returning` of a field the
  request did not give, watches, the data catalog and the DL/I library are 403, and a unique
  conflict does not name the other record ([upgrading](docs/upgrade-0.7.md)).
- **Security, a change of behaviour:** `unchanged` and `if_version` compare the versions committed
  before the transaction: a write of the same value is a change, and the transaction's own writes
  play no part.
- **Security, a change of behaviour:** `oliviadb-server` holds its DL/I programs to the profiles
  `for program` of its `schema`, as `oliviadb serve` does.
- A native `GET` of a record that the profile hides sends the same frames as one of an absent record.
- A record that `rows` hides answers a write as one that is not there: `delete` with `if_exists`
  (also Redis `DEL`) answers `deleted: 0`, a reference to it is refused (422), and a `copy` or `move`
  onto it is 404.
- The stored answer of an idempotency key is given again only to a caller whose `rows` rules show
  what it names (404 otherwise).

#### Other security fixes

- `codegen` writes the text of a schema in each language's own escape form (Java and Python got Rust's `\u{2028}`) and keeps it inside its comment or docstring; a field of non-ASCII letters only has an identifier (it was empty in Java). A name with no form in the language is refused with its schema line. Refs OliviaDB/oliviadb#1092.
- A DL/I server gives a program only the PSBs of its grant and the DBDs they use, not its whole library; the client library loads a directory that holds more, and scheduling a PSB that is not given says `PSB X is not on the server or not granted to this user`. A 0.6 client fails at load in that setup (docs/upgrade-0.7.md).
- `schema check` warns when a check rule joins a field a profile does not see with one it may update: the refusals give the hidden value away.
- `codegen` for DL/I keeps a segment or DBD name inside its comment (a name with `*/` ended it), and a DBD named by a reserved word of Java gets a package that compiles.

- A chain of `derived_from` records that name each other many times no longer makes one search
  run for seconds while writes wait: each source record is looked at once, at most 1,000 for one
  object, and an id listed twice is stored once. A mark that did not look at every source says so
  (`unchecked_sources`).
- A `check` or `condition` expression has a size: at most 4,000 words, values and signs, 64
  operators one inside another. A longer one is a schema error; before, `oliviadb schema check` of a very deep one ended
  with a stack overflow.
- The baseline that `POST /v1/admin/pitr/begin` writes is readable by its owner only, as the
  offline `pitr begin` makes it.
- A refused write (403, 409, 422) no longer names a node that the request did not name and the
  caller may not read: the text says "a node you may not read", and `target`, `existing` or
  `cycle` that named it is left out.
- Docs: the network API page and the native protocol specification say when a refusal leaves out
  `existing`, `target` and `cycle`, and how retry code tells its own write apart; the limits pages
  say what happens to a connection that finds 128 newcomers waiting. Refs OliviaDB/oliviadb#1063,
  OliviaDB/oliviadb#1065.
- **A proposal no longer names a record to an approver who may not read it.** `applies.error`,
  the stored `error` and the 409 of an approval quoted the refusal as the author sees it.

- **The removal of expired nodes no longer copies the whole store into memory.** A pass held up
  to 5,000 values of any type every second once the schema had one type with `expires`. It now
  reads only nodes of types that expire, one at a time, at most 8 MiB a pass.

- **A delete no longer removes records the profile's `rows` rules hide.** A delete of a visible
  record took its hidden descendants, and hidden records reached by `on delete cascade`. It is
  now refused with 403 and nothing is written
  ([upgrade notes](docs/upgrade-0.7.md#a-delete-that-takes-hidden-records-is-refused)).
- **A `move` with `rewrite_refs` no longer rewrites records the profile's `rows` rules hide.**
  It is now refused with 403 and nothing is written.
- **A text search under a `rows` rule no longer holds the index lock while it reads documents.**
  One such search delayed every other search of the server.

- **A mask is not written back as the value.** A write of exactly the mask a caller is shown,
  over another stored value, and a `PUT` that leaves out a masked field that has a value, are
  refused with 422 `masked-value` ([upgrade notes](docs/upgrade-0.7.md#a-mask-is-not-written-back-as-the-value)).

- **`add` is refused (403) on a field the caller does not see in clear.** Its range check gave
  the value of a masked or hidden number away, without writing it.

- **`PUT` no longer tells whether a guess of a hidden or masked field is right.** A field the
  caller does not see in clear now counts as changed whenever it is sent, so the `update` grant
  must cover it, also when it has the stored value.

- **The native protocol no longer returns expired nodes.** Where the answer was sent as rows
  (get, listing, tree, lookup, search, changes), a node past its `expires` time was returned
  until the sweep removed it, and one whose removal a delete rule blocks was returned for good.
  HTTP already answered 404.

- SQL: a statement with `AS OF TIMESTAMP $1` can be described before it is bound (pgJDBC
  `getMetaData`, pg8000); before, it failed with `08P01`. Refs OliviaDB/oliviadb#325.
- SQL: a date or time that does not exist in `AS OF TIMESTAMP` or `oliviadb.as_of`
  (February 30, hour 25) is refused with `22008`; before, it was read as another moment.
  Refs OliviaDB/oliviadb#341.
- `POST /mcp` answers 400 (`-32600`) to a body that is no JSON-RPC message; it answered 202.

### Changed behaviour

- Dependencies brought up to date (Cargo lock file, the MCP and server manifests, the release smoke test's toolchain packages); dependency pull requests are titled as the title check wants.
- **Type change.** DL/I copybooks: a number with `SIGN ... SEPARATE` is mapped as a number, not as text: the server answers `-123.45`, SQL has `numeric`, generated code has a numeric type, and writes are checked. Generate such mappings and code again, after upgrading the server ([upgrade notes](docs/upgrade-0.7.md)). Refs OliviaDB/oliviadb#965
- Hexadecimal text (bytes values and key parts, `sha256` of an API key in the configuration) takes hexadecimal digits only; a `+` sign among them, accepted before, is refused.
- Agent state vector length checks with an external embedder (`oliviadb-memory`, `oliviadb-mcp`): `state_put` / `put_many` now check the target namespace's vector length *before* calling the embedder and explain when the namespace holds vectors the caller supplied; `state_search` over a wider prefix (`namespace_prefix`) skips sub-namespaces whose stored vectors have another length and reports them in `skipped_namespaces` instead of failing with 422. Refs OliviaDB/oliviadb#549
- Operations polish (`oliviadb-server`, `oliviadb-ops`, `oliviadb-core`, `oliviadb-memory`, Helm chart): `pitr_archive.out` and `pitr_archive.baseline` now also refuse directories that contain `dir`; Helm `values.schema.json` refuses `route.enabled: true` when `platform` is not `openshift`; `oliviadb bulk` reports when the server closed the connection and that re-running resumes from the checkpoint; write-freeze 503 responses set `retryable: false`; `POST /v1/admin/reload` refusals return only the config filename and parse position in HTTP `detail` (leaving the full path in the server log); added `oliviadb_jwks_reloads_total{result="ok"|"refused"}` for `jwks_file` reloads. Refs OliviaDB/oliviadb#950
- OpenTelemetry HTTP server spans (`oliviadb-observe`, `oliviadb-server`), Datadog guide (`docs/monitoring/datadog.md`), and Grafana dashboard (`deploy/monitoring/grafana/dashboards/oliviadb-node.json`): HTTP server spans now follow OpenTelemetry HTTP semantic conventions (`http.request.method`, `http.response.status_code`, `http.route`, `url.scheme`, `server.address`; 4xx leaves span status `Unset` and only 5xx sets `Error` with `error.type`), exclude `/healthz`, `/livez`, `/readyz`, and `/metrics` by default (`OLIVIADB_TRACE_HEALTH=1` re-enables them); Datadog guide uses `raw_metric_prefix: "oliviadb_"` + `metrics: [".+"]`, documents `site` and container `DD_*` env vars; Grafana dashboard fixes neutral `"none expires"` / `"n/a"` stats, `0..100%` hit ratio axis, `min: 0` without fake maximums on rate/count charts, and `${datasource}` on panels 33–42. Refs OliviaDB/oliviadb#936
- Pre-1.0 network API compatibility wording (`spec/COMPATIBILITY.md`, `docs/support-policy.md`): aligned both documents in the same words (before 1.0 a minor release may change the v1 API with every change listed in that release's upgrade guide; patch releases never do; no promise of N-1 before 1.0). Refs OliviaDB/oliviadb#701
- Docs (`docs/testing.md`, `docs/migrations.md`, `docs/sdks.md`, `skills/oliviadb-develop/SKILL.md`): fixed Java `db.cli` container example (use `schema check` on a running container; note store lock for `--against /data/store`), Python `unittest`/`OliviaDbServer` examples (`import unittest`, `with` context managers, inclusive `port_range`), Python `mypy --strict` `t.check(a.node(), Account.Where(...))`, `ReconnectingNativeClient` in `docs/sdks.md`, and `closed` vs `is_closed()` in `oliviadb-develop` skill. Refs OliviaDB/oliviadb#947, OliviaDB/oliviadb#942
- Server configuration diagnostics and HTTP 405 responses: `api_keys` errors now name the entry's index and `id` (`api_keys[N] (id "...")`), unknown scope errors include `memory`, missing schema file errors are prefixed with `schema:`, `pitr_archive.baseline` errors no longer double-prefix `pitr_archive:`, and 405 responses (including `DELETE /v1/txn`) emit the RFC 9110 `Allow` header. Refs OliviaDB/oliviadb#916
- Agent memory, agent state, proposals, and MCP data tools validation: `memory_assert` refuses empty `entity`/`attr`/`value` (422); `memory_assert` and `state_put` refuse negative `expected_version`/`expected_revision` (422); `memory_query` refuses `max_rows` above 1000 (422); `memory_read` cursors are now sealed per caller, thread, and direction (another principal's cursor is 422 `invalid cursor`); `memory_remember` refuses unknown `durability`, and `memory_remember` and `memory_assert` refuse explicit `visibility: null` (422; leave the member out for `private`); `state_put` unknown fields in `items[]` (such as `expected_version`) answer 422 instead of 409; `POST /v1/proposals` (and approve/reject/withdraw) refuse unknown body fields (422); MCP `explain` validation answers 422 with MCP tool names instead of HTTP wording. Refs OliviaDB/oliviadb#929
- `Idempotency-Key` on single-node aggregate routes (`POST`/`PUT`/`PATCH`/`DELETE /v1/aggregates/...`, HTTP and native `0x05 WRITE`): `POST` with `returning` now includes `values` in the answer and replay, `POST /v1/memory/remember` refuses a `step_id`/`Idempotency-Key` mismatch (422), and every route that cannot honour `Idempotency-Key` (or the native parameter `idempotency-key`) now answers 400 naming `Idempotency-Key` instead of silently ignoring it. Refs OliviaDB/oliviadb#322
- Command line: an option that takes one value, given twice (`--port`, `--dir`, `--store`, `--config` ...), is refused by name with exit code 2 by `oliviadb`, `oliviadb-server`, `oliviadb-sql-server`, `oliviadb-mcp`, `oliviadb-dlirun` and `oliviadb-dlipp`. **Behaviour change**: until 0.6.8 one of the two values was dropped without a word. Options that repeat by design (`--lib`, `--map`, `--psb`, `--rollback` ...) are unchanged.
- Docs: the CardDemo walkthrough (`docs/carddemo-ims.md`) shows the programs that run unchanged and no longer has the purge program's section; the DJ rule it showed is in the DL/I coverage page.
- Mem0-compatible routes: filters on `created_at` and `updated_at` compare times, not text; a value
  that is not a date or an RFC 3339 date-time is 400 naming the filter. `start_date` and `end_date`
  take years before 1970. Refs OliviaDB/oliviadb#1000.
- SQL: read-only transactions are honoured in every form PostgreSQL has (`BEGIN`, `START TRANSACTION`, `SET TRANSACTION`, `SET SESSION CHARACTERISTICS`, `default_transaction_read_only`, the `options` of a connection): a write is 25006. `ROLLBACK TO SAVEPOINT` is refused where it would have to undo a write. **Behaviour change** from 0.6.8, which warned: a stronger isolation level and settings that ask for what is not there are refused (0A000), an unknown parameter is 42704 (docs/sql.md, "Settings and transaction modes"; docs/upgrade-0.7.md). `to_regtype()` is there, so SQLAlchemy connects without `use_native_hstore=False`; `set_config()` says why `pg_dump` does not work. `LIKE ... ESCAPE` is taken, so Hibernate's `like` runs.
- `codegen --api 2`: a write compiles only for what the profile grants (`spec/sdk-dsl.md` 3): generated
  keys carry `insert`, `update`, `delete` and `put`, and the SDK's write calls ask for them (all four languages; a Java
  write takes `Keys.of(..)`, a Rust one a tuple; code generated earlier is generated again). Refs OliviaDB/oliviadb#355
- MCP data tools (`aggregate_read`, `aggregate_batch_get`, `aggregate_lookup`, `aggregate_find`,
  `aggregate_search`, `aggregate_vector_search`, `dli_read`) leave the node's `layout` id out of
  their answers: an agent cannot use it and paid for it in tokens (a listing of five small nodes,
  373 tokens before and 178 after, o200k). `"include": ["layout"]` asks for it; the network API is
  unchanged. Refs OliviaDB/oliviadb#932
- Docs and CLI polish:
    - Kubernetes pages (`docs/kubernetes*.md`): use `"scopes"` instead of deprecated `"profiles"`; `docs/upgrade-0.6.md` retitled "Upgrading within 0.6"; `docs/platforms.md` aligned on macOS x86_64 ("built"); `docs/proposals.md` fixed broken anchor to `schema-language.md#grants`; `mkdocs.yml` added `spec/sdk-dsl.md` and `spec/conformance/README.md` to Reference nav (linked from `typed-clients.md` and `network-api.md`) and excluded `design/multiple-hierarchies.md`; `docs/dli-run.md` notes Homebrew does not install `oliviadb-dlirun`/`oliviadb-cobc`/`oliviadb-dlipp`. Refs OliviaDB/oliviadb#935
    - `tools/check_skills.py`: validate fenced `.olv` schema blocks in `skills/*/SKILL.md` (static `except` field check plus `oliviadb schema check` and `oliviadb profile check` when an `oliviadb` binary is present). Refs OliviaDB/oliviadb#919
    - `oliviadb-server`: when `auth.json` (or `config.json`) uses deprecated `"profiles"` on an API key entry, log one deprecation warning at startup naming the file and `"scopes"`; `docker/entrypoint.sh` now writes `"scopes"`. Refs OliviaDB/oliviadb#935
    - `oliviadb-mcp`: stdio mode no longer exposes `memory_erase_subject` (there is no confirmation route on stdio, so `oliviadb.invalid` can never reach a user) and refuses `--scopes memory_audit` (exit 2) with a message naming `oliviadb-server`; `docs/mcp.md` and `server.json` updated to 14 (`read`), 29 (`read,write`), and 34 (`read,write,admin`) stdio tools. Refs OliviaDB/oliviadb#930
    - **Behaviour change**, unified CLI exit codes across all OliviaDB binaries: `0` done, `1` failure (I/O, server unreachable, runtime error, `check` warnings, `status` write-frozen), `2` wrong usage or unknown name on the command line (including unknown `--profile` in both `profile check` and `codegen`, and unknown flags in `oliviadb-lsp`), `3` refused by a check (a `--store` that is missing or holds no store, invalid/breaking schema or plan, `--fail-on-lost-access`, `schema export`/`import-ddl` refusal, `load`/`import` data refusal, `check`/`restore`/`pitr verify` integrity error or diff, `dev` in production), `4` as documented (`migrate` step boundary, `apply` mismatches). Refs OliviaDB/oliviadb#921
    - `oliviadb` `--json`, plan text, spans, `schema apply`, orderly-stop marker, and `oliviadb-lsp`: added `--json` to `schema check` and `profile check`; fixed `schema plan --json` (includes `profiles` and `--fail-on-lost-access` inside the single JSON document), `schema apply --json` (one JSON document on stdout, no trailing text), and `migrate --json` (refused steps and `--rollback` emit one JSON array on stdout); fixed plan text for `unique` indexes, profile-only plans (no `no changes`), unchanged profiles against a deployed store, and enum diffs (schema syntax and `"enum members reordered"`); fixed error spans for `decimal(p,s)` and native `ref` statements; `schema apply` on an empty or missing directory no longer creates `memory/`; offline `migrate --store` and `schema apply --store` refresh `clean-shutdown` on cleanly stopped or new server stores; `oliviadb-lsp` now publishes `profile check` errors and schema/profile warnings, hovers on `schema`, and returns JSON-RPC `-32601` for unsupported `textDocument/` methods. Refs OliviaDB/oliviadb#921
    - `oliviadb` CLI help/messages and docs: list `--fail-on-lost-access`, `schema apply --json`, `migrate --materialize`/`--rollback`, `--port`/`--no-start` descriptions, and exit code 4 in `USAGE`; `oliviadb dev` banner example now lists `/v1/aggregates/<Type>?limit=10`; `schema apply` empty-store error mentions starting `oliviadb-server` for the first deploy; removed duplicate backfill section in `docs/design-pitfalls.md`, documented `as_of allowed` for `oliviadb export` in `docs/operations.md`, and updated `docs/editors.md` completion note. Refs OliviaDB/oliviadb#921
    - `docs/code-first.md`: document exact per-language type inference across Java, Rust, Python, and TypeScript. Refs OliviaDB/oliviadb#923
- Contributor `check.sh` and parity tools (`tools/api_parity.py`, `tools/sdk_parity.py`, `tools/check_integrations.py`, `tools/release-smoke/{local-stage.sh,packages.py}`): resolve sibling client repositories by their public `oliviadb-*` names (defaulting to the checkout's parent directory instead of a machine-local path), skip language columns cleanly when client clones are absent unless `OLIVIADB_REQUIRE_CLIENTS=1`, document the parity environment variables in `CONTRIBUTING.md`, fix `tools/check_docs_site.py --help`, and refresh `docs/sdk-parity.md`. Refs OliviaDB/oliviadb#934
- `check.sh`: fail on git-tracked files above 2 MiB (`tools/check_large_files.py`, with a short `ALLOW` list and unit test `tools/check_large_files_test.py`).
- The diagnostics test treats `set_read_timeout` errors (`EINVAL` on macOS after an immediate peer reset on a raced loopback port) in the readiness probe as not-ready instead of panicking.
- Docs: what two models did with outdated marks, and without them (`tools/stale_eval.py`, `--hard`): no effect for Claude Haiku, decisive for a 1.7B model, which still answered the old value in 3 of 40 with marks. Refs OliviaDB/oliviadb#439
- Docs: the integrations page shows every library, adapter and tool as a tile with two sentences on what it does, its install command and links to our guide and to its package or listing, with the embedded database as a group of its own; `tools/check_integrations.py --links` asks every external link in CI. It is the first card of the docs home page; a page for the n8n community node (tested with n8n 2.50.17). Refs OliviaDB/oliviadb#733
- Docs: an [Integrations](docs/integrations.md) page with every library, adapter, plugin and tool; `tools/check_integrations.py` fails when a package of the client repositories is not on it.
- Docs: one table of the errors of the four typed libraries; 413 has a class of its own in all four, 429 where there are classes. Refs OliviaDB/oliviadb#326
- SDKs: a transaction function refused with a 412 waits a random 1 ms to min(20 * 2^(k-1), 200) ms before its k-th further run, in all four libraries. Refs OliviaDB/oliviadb#351
- SDKs: a 401 is an error of its own in the four libraries (`AuthenticationError`, `AuthenticationException`, `ErrorKind::Unauthenticated`); Python's `json_default` keeps a variant's case; the development skill says which client reconnects by itself. Refs OliviaDB/oliviadb#262
- `GET /metrics` shows what the DL/I store's trees run with (`oliviadb_tree_block_size_bytes{tree="dli"}`, `dli/<directory>` for a database mapped to its own store, and the other option gauges), beside the memory trees. Refs OliviaDB/oliviadb#472
- Typed clients (Rust, Java, TypeScript, Python): declared conditions as generated values with `require` and a way to match the refusal back, `IndexName` constants, a field of another node in a condition, and the `conflicts` of a 409. Update the client and regenerate the code together. Refs OliviaDB/oliviadb#321, OliviaDB/oliviadb#326
- **Behaviour change**, listings with `where`: `limit` is now the most matches a page holds, so a filtered page returns up to `limit` matches (before, `limit` was the number of nodes examined). A page examines at most 1000 nodes, so it can still be short or empty with a `next`: only a null `next` is the end. A `next` after a node the profile hides is an opaque `!` cursor, not the node's key. Counts, sums and groups are unchanged. See [Queries](docs/queries.md). Refs OliviaDB/oliviadb#340
- A sealed `next` (a listing or index lookup stopped after a node the caller may not see) is now read by every server of the store: after a restart and on the other node of a pair. Before, it was good only in the process that made it and answered 422 elsewhere, which ended a paging loop. The key is derived from the master key and never leaves the server. Refs OliviaDB/oliviadb#340
- A 409 `exists` or `unique-index` of a transaction no longer stops at the first conflict: the problem has `conflicts`, every one of them (at most 32). Its other members are the first one's, as before. Capability `errors.conflicts`. Spec native-protocol.md 4.11. Refs OliviaDB/oliviadb#326
- Conditions on a write can name a field of another node: `{"field": "currency", "of": "Customer/C2/Account/A9"}` in `where` or `after`, so a transfer compares two accounts in one request. Capability `txn.condition-of`. Refs OliviaDB/oliviadb#321
- Engine: a lookup of a key that does not exist now reads only the filter of a table, about 360 bytes instead of about 4,000 with 4 KiB blocks and about 270 instead of about 16,000 with 16 KiB blocks. Dropping a retired table from the block cache no longer grows with the size of the cache (under 2 µs up to 8 GiB), and a file that is already open is found in the table file cache in about 55 ns (150 ns with four threads) without waiting for other files being opened. Refs OliviaDB/oliviadb#473, OliviaDB/oliviadb#470, OliviaDB/oliviadb#469
- Typed clients: `XPath.from_text` / `fromText` in generated code makes the typed path from the text a refusal or a lookup hit gives, and refuses a path of another type. Refs OliviaDB/oliviadb#356
- Shared detached WAL barriers for group commit and replication, with separate progress after reopen. Refs OliviaDB/oliviadb#478
- One-node writes of the four typed clients take an idempotency key and are sent again under it when the answer did not come, as keyed transactions are. See [Typed clients](docs/typed-clients.md). Refs OliviaDB/oliviadb#322
- Generated code: the examples in its doc comments compile in all four languages (several named variables, fields and calls that did not exist), and a test compiles them for the bank example. Rust: the generated crate has a `prelude` with its types, `Db` and the value types, so `use <crate>::prelude::*;` brings none of the SDK's internal names; `pub use oliviadb::dsl::*` stays for programs that use it, hidden from docs and completion, as are the SDK's internal items. Java: generated model `TYPE` is now package-private and `*Db.RUNTIME_ABI` is private, so application code outside the generated package cannot depend on internal decoders or ABI constants. Refs OliviaDB/oliviadb#358.
- **Behaviour change**, typed code: a model that carries a path it was not read with (another record's path, or a model the program built) is not written to that record. `oliviadb codegen` of Python, Java and Rust checks the path against the one the model was read with (TypeScript did since 0.6.1); regenerate the code and update the client together. Exceptions to "0.6.5 programs keep working", with examples, in [Upgrading to 0.7.0](docs/upgrade-0.7.md). Refs OliviaDB/oliviadb#557
- SDK transactions in the four clients: the function of `txn` / `run_txn` runs again after a 412 only when the run read the refused version itself (`t.read`, `update_checked`, `t.get`). A stale version the caller gave is refused at once, so the function's side effects do not happen twice; a `txn_result` on a server before 0.7 is a not-supported error. See "Upgrading to 0.7.0". Refs OliviaDB/oliviadb#351
- `schema lock FILE` writes the lock without rewriting the file (`--against STORE` is optional), and `schema export` and `import-ddl` write their drafts without field numbers. Refs OliviaDB/oliviadb#877
- Schemas need no field numbers: `name: type` is enough, and a generated `<schema>.lock` file, committed with the schema, keeps the numbers (assigned once, never reused, kept over `renamed from`). Files with numbers stay valid and nothing stored changes; `oliviadb schema fmt --write` moves a file to the new form, `oliviadb schema lock --against STORE` writes a lock from a store. A change that removes one field and adds another to the same type is refused unless it says which it is (`renamed from`, `removed`). Refs OliviaDB/oliviadb#877
- One change stream in the four client libraries, on both transports (Refs OliviaDB/oliviadb#333, #354, [Change streams](docs/typed-clients.md#change-streams), spec `sdk-dsl.md` 8): credit-controlled by the reader's pace, with a position, resumed by the library, `position-expired` named. Server: `CANCEL` frees the stream's event-stream slot before the next request of the connection; the 410 of `GET /v1/changes` has `reason` `position-expired`, `position` and `oldest_position`.
- Typed clients: the version 2 handle reads by batch, index, text and vector search in all four languages (the network API parity page is regenerated); `string(n chars)` limits are checked in characters. Refs OliviaDB/oliviadb#647
- Docs: typed clients describe the 0.7.0 client features (`as_of`, idempotency keys and resend, refused conditions, grouping in all four). Refs OliviaDB/oliviadb#322, #324, #325
- Docs: verifying an image or the Helm chart signature needs cosign 3 or later; `SHA256SUMS` of the archives verifies with cosign 2.5 too. Refs OliviaDB/oliviadb#1142
- Docs: the Fast Path page gives the layout of the field search arguments of a FLD call and their status bytes. Refs OliviaDB/oliviadb#1126
- Docs: corrections from the content review after 0.6.5. The mainframe assessment page, its diagram and the DL/I coverage page no longer say `EXEC DLI` is not served (`oliviadb-cobc` translates it since 0.6.4); the README gives the in-process and through-the-server DL/I ratios separately; `oliviadb generate` and `oliviadb unload` (no such commands) are `codegen` and `extract`; the develop skill's schema example has the field its profile excludes.
- Docs: the pitfalls diagram said a tree read over 1000 nodes is refused with 422; a native one returns 1000 nodes below the root and cuts (only the DL/I tree read is refused).
- HTTP API consistency (Refs OliviaDB/oliviadb#259): the conventions are written down in `docs/network-api.md`, "Conventions" (route styles, the 400 and 422 rule with RFC 9110 and 9457, unknown members, the `text` member), the older route spellings and the `v1` collection names are marked deprecated and keep working; the OpenAPI document names the five answers of a node read (`NativeNode`, `NativeAncestors`, `NativeDescendants`, `NativePage`, `NativeCount`) and lists `/v1/admin/stats`, `/v1/admin/check`, `/metrics` and `/mcp`. Already shipped in 0.6.0 and checked again: `shape=v2`, `ETag` and `If-Match`, 422 for unknown body members. Nothing was removed. Open: an `ETag` that is the node's last change instead of a hash of its value, a per-schema OpenAPI with typed `fields`.
- SQL projection, NULL and enums pinned by tests from the PostgreSQL 16 manual (Refs OliviaDB/oliviadb#148): an optional field without a value is NULL (`IS NULL`, `count(col)`, `coalesce`, `NULLS FIRST/LAST`, `GROUP BY`; the empty text stays a value) and an enum column shows its stored code. Both were already fixed in 0.5.0 to 0.6.x; no code change. Open from the issue: a loader that reads relational tables and follows the aggregate mapping (`schema import-ddl` and `oliviadb import` cover the model and the NDJSON load).
- `schema check` refuses what the server would only fail at run time (Refs OliviaDB/oliviadb#258): a `ref` field into an aggregate that is not served natively, any other aggregate the server's own check refuses, and a grant that scans without `scan` (the grants `profile check` fails). `schema plan` refuses one the deployed schema does not already have. A server does not refuse: it starts a schema that an earlier release served, serves it as before, and names each such grant or aggregate in its log and in `/v1/admin/check`. A `history` shorter than another aggregate's or than a day is a warning. Already refused or warned before this change, with tests: `ref` statements, a second profile for one principal, residency, placement, partition, tier, `group` on a native aggregate, `mask` on a key, `list` above the cap, `unique async`. `backfill` on a field that was never optional stays accepted: the check of one file cannot tell, and `schema plan` refuses it against the deployed schema.
- docs/typed-clients.md: writes of API 2 through the handle (`put`, `insert_auto`, `returning` on inserts) (OliviaDB/oliviadb#565).
- `--api 2` Java and Rust keys have `TYPE`, TypeScript keys `tpath` and `names`, Python keys `NAMES` (their part names), for `insert_auto` and typed `returning` on inserts, whose key comes from the answer's path (OliviaDB/oliviadb#565).
- Generated Rust models list their key parts (`const KEY`), so `Written::get` of a `returning` update can read the typed model (OliviaDB/oliviadb#320).
- `--api 2` code has a database handle in every language (OliviaDB/oliviadb#565): `oliviadb.v2.Db`, `Db2`, `V2Db` and `v2::db::Db` send keys, drafts, patches and finds (`get`, `insert`, `update` with `where`/`after`/`if_version`/`returning`, `delete`, `transaction` with an idempotency key, `find`); a generated key has `TPATH`. `--api 2 --spring` is refused with a message instead of ignored. Generated keys carry their node type (`TPATH`, `at()`, `NodeKey`). A generated v2 patch has `add_<field>` for numeric fields, sent as `add` of the update (Python and Rust `add_balance`, TypeScript and Java `addBalance`). Typed conditions: a generated `XCond` has the fields the profile shows, each a value or a `Cmp` (`eq`, `ne`, `gt`, `ge`, `lt`, `le`). A node is named by the keys of its levels, root first. Open on #565: `put`/auto-key inserts and Spring.
- Byte-level test vectors for the native protocol: `spec/conformance/native-frames.json` (specification repository, pinned here) holds varints, frame headers and flags, refused headers (P01, P03, P08), cut frames and one message of each kind: HELLO to ERROR, DESCRIBE (also with a presence section), UNDESCRIBE, ROWS (first and last frames, lists, masks, cuts, SEARCH and LOOKUP forms), CHANGE (insert, replace, erased), STARTED, CAUGHT_UP and the DL/I frames (schedule, call, result, abend result, end, outcome, call-ahead, results, settle, take back, call group, group result, library, members), each as typed entries in byte order. The bytes come from `spec/conformance/native_frame_vectors.py`, an encoder written from `native-protocol.md` and `dli-programs.md` with `struct`, not from a client or the server (`--check` is in `check.sh`); the server's frame codec and field readers read them; each client runs them from its own tests. Not covered: compact frames, grouped frames with a commit point, independent reads, call-site layouts, compression. Refs OliviaDB/oliviadb#437
- Optional fields, the rest of the 0.5.1 review (the `add` and 412 messages were done in 0.6.x): `POST /v1/admin/reload`, `POST /v1/watches` and `GET /v1/admin/stats/types` refuse an unknown query parameter by name with the `parameter` member and the list of what they take, as the other routes do (they ignored it; the type statistics answered without the member and the list; `GET /metrics` continues to accept unknown query parameters so Prometheus scrapers keep working); `oliviadb schema plan` warns that a `backfill` on a field that was required and stays required (or was optional and stays optional) has no effect; the language server answers a hover on a field type (`string`, `decimal`, ... ; it answered null); the docs say what a masked optional field with no value shows (`""`, so `IS NULL` finds nothing under the mask). Open from #280: psql 17 `sslnegotiation=direct`; typed `Where` for null in the generated Python, TypeScript and Rust code (SDK repositories). Refs OliviaDB/oliviadb#280
- DL/I server, REPL and DLET in a call group (spec `dli-programs.md` 3.7): the test now also covers a DLET refused without a get hold before it (status DJ, Messages and Codes Volume 4, GC19-4243-03): its own status is the group's only result and the GHN after it does not run, as for a refused REPL. The rest of the issue was delivered earlier (the group of REPL or DLET and the next hold call, a REPL carried across a hold walk's read-ahead, the group closed by a commit point, the opt-in `defer_repl`); a DLET is not carried across a read-ahead because it changes the sequence ahead of it (3.6). Refs OliviaDB/oliviadb#201
- The options of the memory trees are in one place, `oliviadb_memory::tuning::tree_options` (4 KiB point-read blocks, the shared `cache_mb` node, no tree sync, zero-filled log space on the synced trees), which `Memory::open` and `StateStore::open` call, so that a replica node of the distributed engine can open its trees with the same options (it used `Options::default()`: 16 KiB blocks and a 64 MiB cache per tree, the standalone tuning silently not applying; the Enterprise change follows with its next core pin). `Memory::tree_options()` and the metrics `oliviadb_tree_block_size_bytes`, `oliviadb_tree_cache_bytes`, `oliviadb_tree_memtable_limit_bytes`, `oliviadb_tree_log_prealloc_bytes`, `oliviadb_tree_sync` and `oliviadb_tree_lz4` (per tree) show what each tree runs with. Open from #472: an A/B of 4 KiB against 16 KiB on new SSTs for scans (benchmarks.md already shows 4 KiB losing there). Refs OliviaDB/oliviadb#472
- Agent memory (#694, follow-up of #599): a claim written under a joined name (a name that matching or `memory_add_alias` joined to an entity) records the name's pseudonym (`ClaimRec::via`; an optional field, claims written before 0.7.0 have none and need no migration: they stay where they are). `memory_remove_alias` (`POST /v1/admin/memory/aliases/remove`) now moves the claims written under the removed name to the entity of that name (made then, as a later write would make it), with the same ids, evidence and times and the value sealed under the new subject's key, and the claim of the old entity each had replaced holds again (John Smyth's Lyon after Jane's Paris is moved to `J. Smyth`). The MCP answer has `moved_claims` and says how many moved. The tool description and answer schema in `spec/oliviadb-api.openapi.json` say so (hdb-spec has the same change). Refs OliviaDB/oliviadb#694
- `oliviadb serve --local SOCKET` opens no TCP port unless `--listen` is given as well. Before,
  it also listened on a random port of 127.0.0.1.

#### Operations and access

- The `dli-access` warning and finding suggest the key's scopes plus `read` and `write`, and name a key that lacks either. Refs OliviaDB/oliviadb#1145
- A program without an access profile on a production server is refused with the next step in the text. Refs OliviaDB/oliviadb#1146
- A watch is made only with the `read` scope (403), over HTTP and MCP. Refs OliviaDB/oliviadb#1147
- `native_socket_group` and `dli.programs.unix_group` let a group use the sockets; a refused connection of the tool names the socket's mode and owner. Refs OliviaDB/oliviadb#1149
- The image runs a program named as argument and refuses other arguments (exit 2); a restore into an existing directory says what may have left it; runbooks: the audit log's mode, `umask 077`. Refs OliviaDB/oliviadb#1148, OliviaDB/oliviadb#1150
- Token claims of a wrong type are refused; one string is accepted for the teams claim and `scp`.

#### A refused memory or state call names the missing scope

- The 403 of `/v1/state/*`, `/v1/memory/*`, the swarm routes and the Mem0 routes for a key without the
  scope says `<tool> needs the read|write|admin scope (oliviadb.…)`, as the other refusals do; MCP's
  `Unknown tool` for such a tool says it too. It said `<tool> is not granted to this caller`.
  Refs OliviaDB/oliviadb#1160

#### Tool errors over MCP

- Every failed tool call carries `<status> <kind>: <detail>` and the problem document, also the
  memory, state and swarm tools of a server without a schema and of `oliviadb-mcp`, and an
  argument refused before the call. A fact's 409 has `expected_version` and `actual_version`, over
  HTTP too, and a memory write or a claim for a team the caller is not in is 403 (it was 422). Refs OliviaDB/oliviadb#417

#### Helm chart: publishing the server

- A `LoadBalancer` or `NodePort` Service needs `service.loadBalancerSourceRanges` or
  `networkPolicy.allowFrom`: the chart stops with a message otherwise, and the ranges are admitted
  by the NetworkPolicy, so the documented steps give an endpoint. `helm test` passes with an
  `allowFrom` list of your own. Refs OliviaDB/oliviadb#1132
- New values `service.externalTrafficPolicy` (`Local` by default for `LoadBalancer`) and
  `service.loadBalancerClass`; the pages say which client address the server sees. Refs
  OliviaDB/oliviadb#1133
- A value the chart does not have is refused; `global` values and a parent chart's condition pass.
  Refs OliviaDB/oliviadb#950
- `oliviadb-server --health --remote` takes `https://HOST:PORT` too, and names the form otherwise;
  the Kubernetes pages cover a Route you make yourself, MicroShift, an ingress controller, AKS,
  EKS load balancer annotations and GKE Autopilot resources; `NOTES.txt` warns of
  `platform=kubernetes` on a cluster with OpenShift Routes. Refs OliviaDB/oliviadb#1134,
  OliviaDB/oliviadb#935

#### Call-site layouts are stored for programs that can write

- A server keeps a DL/I program's call-site layout only for a PCB that can change data and a key
  with the write scope, and at most 4096 per database
  ([upgrading](docs/upgrade-0.7.md#call-site-layouts-of-dli-programs)).

#### Without an injection guard, facts are marked unchecked too

The notice above a recall pack covers its facts, and facts carry `"trust": "unchecked"` in packs
and search hits and `"unchecked": true` in listings, exports and `memory_browse`, as episodes do.

#### A state search names no guard

The injection guard scores episodes and facts, not agent state documents or the entries of the
Mem0 routes (which are state documents). `state_search` no longer names a guard model in its
`models`, and the model and Mem0 pages say what is not checked.

#### The issuer's keys are fetched at start

- With `jwt.jwks_url` the issuer's key set is fetched when the server starts (on the standby of
  a pair too), not with the first token. While no set was ever fetched a token is answered 503,
  retryable, instead of 401, and a fetch that ran out of time says "timed out"
  (OliviaDB/oliviadb-enterprise#23).
- A reload (`SIGHUP`, `POST /v1/admin/reload`, a takeover) of an identities file with a `jwt`
  block and no `api_keys` was refused (`api_keys: an array is required, not null`). It is an
  empty list of keys, and a changed `jwt` block is logged as waiting for a restart
  (OliviaDB/oliviadb#1151, OliviaDB/oliviadb-enterprise#24).

#### Transactions: what `read` guards

- `read` in a transaction guards the node it returns, not what is under it. The documentation said
  "or anything under it", which was not so. New: `unchanged_since_aggregate` (the node and everything under it; refused
  under `rows` rules and above 100,000 nodes).
- API 2, inside a transaction: the read the commit does not check is `peek` (it was `get` before the
  release). `read` is checked. The same word no longer means opposite things in two APIs; API 1 keeps
  `get`, unchecked, as released.

#### The DL/I view refuses what it does not use

- `GET /v1/dli/<path>` and the native protocol's DL/I read accepted `as_of` and answered with the
  current data, and ignored `limit` and `after` on a single segment and `tree` on a listing. Each
  is now 422. `as_of` leaves the OpenAPI document of this route. Refs OliviaDB/oliviadb#1095

#### A request nested too deeply says so

- A state write of 127 levels or more was refused with 400 "recursion limit exceeded"; it is now
  the same 422 as at 101 levels, and the 422 carries `limit: 100`. On `/mcp` and over stdio such a
  request is JSON-RPC error `-32602` under its `id` (was a parse error with `id: null`), and the
  Mem0-compatible routes name the limit (was "the body must be a JSON object").
  Refs OliviaDB/oliviadb#1064

#### A 403 for hidden dependents says so in `reason`

- The refusal of a delete or key change over a node the profile's rows hide carries `reason`
  `dependents-hidden`. Refs OliviaDB/oliviadb#326

#### The memory change stream pages inside a commit

- A batch ends at `limit` records, also inside a commit (positions
  `mem_<version>_<ordinal>`); the erasure of a large subject comes in parts, not in one answer.
  Refs OliviaDB/oliviadb#1121
- The changes of a retracted claim or episode carry no text except for its author and an
  administrator.
- The deletes of an erasure go to the callers that could read the record
  ([upgrading](docs/upgrade-0.7.md#the-memory-change-stream-batches-and-deletes)).

#### A command takes its own options only

- `check`, `backup`, `restore`, `upgrade`, `extract`, `load`, `apply`, `serve`, `demo`, `stats`,
  `status`, `unfreeze` and `layouts` refuse an option of another command (exit 2, naming both);
  before, it was accepted and ignored. Scripts that pass one, such as `extract --ascii`, must
  drop it ([upgrading](docs/upgrade-0.7.md#options-that-did-nothing-are-refused)).
- `restore --ascii` without `--lib`, and `restore --verify-only` with `--lib` or `--ascii`, are
  refused (exit 2); they did nothing, and `--verify-only` checks no database.

#### `oliviadb load --format`: no option is dropped

- `--unsorted` and `--sorted` now reach the reader of `--format ims-unload`; before, `--unsorted`
  was ignored, so a file out of key order (an EBCDIC unload converted to ASCII) could not be
  loaded offline. Refs OliviaDB/oliviadb#1088.
- With `--format ims-unload`, `--replace`, `--allow-empty`, `--lrecl`, `--overflow` and
  `--overflow-lrecl` are refused (exit 2) instead of ignored.
- With the text format, `--dbd`, `--lrecl`, `--overflow`, `--overflow-lrecl`, and
  `--allow-empty` without `--replace`, are refused (exit 2) instead of ignored.
- A load that the data refuses under `--format` exits 3, as with the text format.

#### Restore without `--lib`

- `oliviadb restore` of a store that holds DL/I databases, without `--lib`, says that they were not
  checked; the exit code stays 0. Refs OliviaDB/oliviadb#1077

#### Logins

- The SQL listeners take TLS 1.2 with ECDHE and authenticated encryption only, and TLS 1.3.
  `require_tls13` makes them take TLS 1.3 only (docs/sql.md).
- The native protocol's `READY` names the server without its version; `GET /v1/capabilities` has it.
- A failed SQL login is answered after the same growing pause as on the other listeners; on the
  native protocol's Unix socket the pause grows per user id of the peer.
- The SQL listeners' SCRAM exchange takes its salt from the user's verifier or from the name asked for.
- A failed native `AUTH` is a line of the audit log.
- `SIGHUP` and `POST /v1/admin/reload` read `sql.users` again.
- `POST /v1/admin/reload` reads what `SIGHUP` reads, the TLS certificate included, so it can be
  replaced where no signal can be sent (a Kubernetes pod). Its answer names the parts read
  again; when a file does not load, keys, certificate and SQL users all stay as they were.
  Refs OliviaDB/oliviadb#1106.

#### `mask` and `except` on a key part

- `schema check` and `schema plan` refuse a new `mask` or `except` that names a key part: the key is
  in every path, so it hid nothing. A server still opens a deployed schema that has one and warns.

#### Refusal texts (OliviaDB/oliviadb#1113)

* Where a refusal leaves out the name of a node that the caller may not read, the colon after it
  stays: `a node you may not read: unique index ...`.

#### A refused move or copy names the right that is missing

- A `move` refused because of a node below the one named said "does not grant read", also when
  `delete` was the missing right, and wrote the path twice, once in an internal form. It now names
  the right (`delete` or `get` at the source, `insert` at the destination) and one path; to a
  caller that may not `get` the node below, it says "a node of the subtree that you may not read".

#### Transaction limits

- `txn_limits.max_records` and `max_bytes` are applied while a transaction's operations run, not after all of
  them: a transaction over a limit is refused at the operation that passes it, and a `copy`, `move` or
  `delete` of a subtree that cannot fit is refused before the subtree is read. The 413 names the limit (`limit`) and
  the operation at which the transaction was refused (`op_index`).
- The work of all operations counts, not only what is left to commit: as in 0.6.12, all writes, also
  those a later operation replaces, may be at most sixteen times `max_bytes`, the values a transaction
  answers (`read`, `returning`, `add`) sixteen times, counted apart; and the `move` and `copy`
  operations of one transaction rewrite at most 200000 nodes together.
- A transaction looks up a path with `**` once for all the operations that use it, and its different `**`
  paths together examine at most 100000 nodes (422 past that).

#### DL/I programs and scopes

- A PSB that can change data (PROCOPT `A`, `I`, `R`, `D` or `L`) needs the `write` scope besides the
  grant; a key or token with only `read` is refused with 403. The start and `GET /v1/admin/check`
  name the API keys concerned ([upgrading](docs/upgrade-0.7.md)).

#### Texts

- `memory_query` and SQL: the refusal of a statement over `statement_memory_bytes` says that built values count too, not only rows (`SQLSTATE 53200` unchanged) (Refs OliviaDB/oliviadb#1068).
- Error texts, MCP messages and API descriptions that said a call needs the `admin`, `read` or `memory_audit` "profile" now name the key's **scope** (a profile is the schema's access profile; codes and members are unchanged). `POST /v1/search` over more than the scan limit (100,000 nodes or 64 MiB) no longer says a text index "is not built yet": text indexes exist since 0.6.0, and the 501 now names the way out (declare one, `POST /v1/text-search/{index}`).

#### DL/I programs

- A `dli_session` name belongs to the principal and tenant that use it: `DLI_OUTCOME` answers only for
  commit points of the caller, and a control connection replaces only one of the same caller.

#### DL/I views

- `/v1/dli` names a segment whose key field the principal's view masks by a sealed name in `path`, `key`
  and `next`; the key is no address there. A view that only leaves the key out of `SENFLD` is answered as
  before: a key left out of `SENFLD` still stands in the node's path, as DL/I returns it in the key feedback area; to withhold it, `MASK` it
  ([IMS 15.3 Application Programming](https://www.ibm.com/docs/en/SSEPH2_15.3.0/pdf/IMS_15.3_Application_Programming.pdf), "Key Feedback Area"; [Database Administration](https://www.ibm.com/docs/en/SSEPH2_15.3.0/pdf/IMS_15.3_Database_Administration.pdf), "Retrieving segments using field-level sensitivity")
  ([upgrade notes](docs/upgrade-0.7.md#a-dli-view-that-masks-a-key-field-gives-sealed-names)).

#### DL/I server: the operator's requests

- `oliviadb serve` takes `unfreeze`, `pitr_begin` and a statistics reset only from its own user on
  the local socket (`--server unix:SOCKET`), and makes baselines only below `--pitr-dir`.
  `--tcp-admin` takes them over TCP until 0.8.0
  ([upgrade notes](docs/upgrade-0.7.md#command-line)).

#### Container image

- **The image no longer starts with an API or operator key under 16 characters** (0.6.x warned), or with
  a blank before or after one ([upgrade notes](docs/upgrade-0.7.md#a-short-api-or-operator-key-is-refused)).
  A refused `OLIVIADB_CROSS_TXN`, `OLIVIADB_MCP_DATA`, `OLIVIADB_SQL` or `OLIVIADB_SQL_WRITES` value is
  quoted as the others are, and `OLIVIADB_HTTP_LIMITS` takes `off` in any case (Refs OliviaDB/oliviadb#915).

#### Generated code

- The doc comment of the generated field handles (Rust, Java) no longer offers `sum` for every one: it
  takes integer and decimal fields only (Refs OliviaDB/oliviadb#358).

#### Old versions are released

- A server releases replaced versions of agent state, aggregates and agent memory older than the
  `history` setting of its configuration (30 days by default, `all` keeps everything); the first
  7 days after an upgrade release nothing. Up to 0.6 agent state without an aggregate schema kept
  every version. Refs OliviaDB/oliviadb#1008

#### Inputs that were ignored

- Every route refuses a query parameter that `/v1/openapi.json` does not list for it (`400`,
  naming it; `traceparent` and `profile` are taken everywhere, `/healthz`, `/readyz` and
  `/metrics` ignore the query). An `index` of a state write of another shape, a `request_state`
  that is not a string and an unknown member of `POST /v1/watches` are refused with `422`. The API
  description now lists the parameters some routes took without saying so.

#### SQL functions and operators on columns

- A function or operator applied to a column of a type PostgreSQL does not take there answers
  SQLSTATE 42883 (before: NULL, false, the value's text or another error). A query that used a
  number or date column as text needs a cast (`n::text`). `replace` takes a `character` column,
  `concat` and `octet_length` count its blanks, and `substr`, `||`, `LIKE` and `string_agg` work on
  the bytes of a `bytea` column.

#### Damaged or incomplete data directories

- The `clean-shutdown` marker of an orderly stop is written whole or not at all. One that cannot be
  read (empty, as a full disk left it; damaged) refuses the start and is an error of `check`
  (before: taken for the stop of an old version, and a cut log lost records without a word).
  Refs OliviaDB/oliviadb#960.
- A lost or damaged data key file: every request that needs it answers 503 with `retryable: false`,
  also reads of native records (was 500) and a child insert (was 409); missing thread keys and keys
  of native records are named at the start and by `/v1/admin/check`; `oliviadb check` names missing
  tenant, thread and state keys. Refs OliviaDB/oliviadb#1045.
- A start checks every tree, and the DL/I store, before it writes to any of them; a lost state
  tree is refused also where `memory/TREES` is missing and keys of agent state are there; a missing
  `CURRENT` is named with the files left, in the start message and in `check`.
  Refs OliviaDB/oliviadb#1044.
- Opening a DL/I store that cuts an incomplete record off a log says so on standard error, with the
  log and the bytes. A server data directory whose tree lost its `CURRENT` is reported as that, also
  by `check --json`. Refs OliviaDB/oliviadb#960, OliviaDB/oliviadb#881.
- DL/I stores (server and embedded) record what they held at an orderly close (`CLOSED`): a log or
  manifest cut or removed since then refuses the open and is an error of `check` and `backup`,
  instead of losing whole units of work silently. Refs OliviaDB/oliviadb#960.
- A backup whose list of files was removed, or names a file twice, is refused and said to be so
  (before: restored as a backup of 0.6.7, or "missing"). A server backup of 0.6.8 is recognised;
  a store backup of 0.6.8 without its list cannot be told from one of 0.6.7. Refs OliviaDB/oliviadb#1019.
- A missing or unreadable table is named with its level, entries and newest version (its key range
  only with `check --show-keys`);
  `check --json` gives a JSON report for a failure too; the start of the server no longer says
  "unavailable, retry" of a store it cannot open. Refs OliviaDB/oliviadb#881.
- Upgrade note: `oliviadb serve` now stops on SIGTERM and SIGINT, writes the record of its stores
  and exits 0 (before: killed by the signal). Refs OliviaDB/oliviadb#960.
- Messages of `check` and `load` no longer carry keys or field values: they say where the record is
  (segment, table and block, or the segment or line number in the input) and `--show-keys` shows
  them. The `key` field of a `check --json` finding is `null` without it.
- Upgrade note: exit codes changed since 0.6: an unknown command or profile name and a missing option
  exit 2 (before: 3), a schema with an error makes `schema check` exit 3 (before: 2)
  ([upgrade notes](docs/upgrade-0.7.md#command-line)).
- Upgrade note: `restore --accept-incomplete` exits 5, not 0, when it restored something that
  differs from what was backed up. Refs OliviaDB/oliviadb#1019.
- While a key file cannot be read at all (permissions, a file system error), a recall of what it
  protects answers 503 with `retryable: true` and a listing of entity names says so in place of
  the name; no restart is needed once the file is readable again (Refs OliviaDB/oliviadb#995).

### Added

- Docs: which Liquibase versions `oliviadb-liquibase` works with, the advisory GHSA-gwgq-2w5j-4vrf and the licence of each line.
- Datadog: an integration package in the layout of Datadog's community integrations repository
  (`deploy/monitoring/datadog/oliviadb/`: check, metric descriptions, service check, one
  dashboard, monitors with runbook links), and two metrics relative to now,
  `oliviadb_tls_cert_expires_in_seconds` and `oliviadb_backup_last_success_age_seconds`.
  Refs OliviaDB/oliviadb#1038
- Spans of a request that read one collection name it (`db.collection.name`) and give a
  low-cardinality `db.query.summary`; failed native, MCP and DL/I spans have
  `db.response.status_code` and `error.type`. Refs OliviaDB/oliviadb#1038
- The Mem0-compatible routes are in the API description (`GET /v1/openapi.json`), so a client can
  tell the ones that read from the ones that write. Refs OliviaDB/oliviadb#1011.
- `oliviadb-dlirun --randomizer MODULE=OLVHASH1|LIBRARY` (and `OLIVIADB_DLI_RANDOMIZERS`) registers an HDAM or PHDAM randomizing module; before, the runner could not run such a database. Refs OliviaDB/oliviadb#962
- DL/I: `oliviadb-cobc --pcb-from-library` builds an `EXEC DLI` program that has no PCB list (`--not-pcb PREFIX`
  for a test harness's own `USING` items), and the C library gives it PCB n: `oliviadb_program_pcb` and
  `oliviadb_set_pcb_list`, C ABI version 22.
- Typed client API 2: transactions that read (`peek`, `read`, `unchanged_since`, `update_checked`, `check`, bound values, and the form that runs the function again after a 412) in the Rust, Java, TypeScript and Python SDKs, the same behaviour in all four. Refs OliviaDB/oliviadb#351
- DL/I programs built by GCC COBOL (`gcobol`) run unchanged: the library exports `cbltdli`, `ceetdli`, `asmtdli`,
  `plitdli` and `aibtdli` and takes the argument count of a `gcobol` `CALL`, and `oliviadb-dlirun` runs a
  `gcobol -shared` module ([Run a DL/I program](docs/dli-run.md)). A status code is no longer left in such a
  program's `RETURN-CODE`.
- `examples/carddemo/start.sh`: AWS CardDemo's IMS batch programs built with your COBOL compiler and run on
  OliviaDB in three commands ([CardDemo](docs/carddemo-ims.md#three-commands)).
- API 2 (`codegen --api 2`): watching with typed changes in Rust, Python, TypeScript and Java: a `watch_..`/`watch..` function for every `watch` grant, taken by `changes` of the handle (spec `sdk-dsl.md` 3.8). Refs OliviaDB/oliviadb#335
- API 2: `txn_result(key)` (TypeScript and Java `txnResult`) on the typed handle: the stored result of the transaction sent under an idempotency key, or nothing when none has committed, without writing. Refs OliviaDB/oliviadb#351
- API 2: `include` for listings in the four languages: `db.include(page, AccountInclude.owner)` reads the records a page's `ref` field names (spec sdk-dsl 3.7). Refs OliviaDB/oliviadb#335
- Monitoring out of the box (`deploy/monitoring/`): single-node Grafana dashboard JSON, 18 Prometheus alert rules (including disk space, TLS leaf/chain certificate expiry, and server-run backup failures) linked to runbook sections and verified with `promtool test rules`, a local Docker Compose stack (OliviaDB, Prometheus, Grafana), nine product setup guides under `docs/monitoring/` (Datadog, Elastic, New Relic, Dynatrace, Honeycomb, Splunk Observability, Amazon CloudWatch, Google Cloud Monitoring, and PagerDuty via Alertmanager) with matching Observability tiles in `docs/integrations.md`, and live-server metric validation. Refs OliviaDB/oliviadb#936
- `/metrics` and OTLP metric parity: added `oliviadb_http_request_duration_seconds` (same buckets as native, by route template), `oliviadb_disk_{free,total}_bytes`, standard `process_{resident_memory_bytes,open_fds,max_fds,cpu_seconds_total}`, `oliviadb_tls_cert_expiry_timestamp_seconds` and `oliviadb_tls_chain_next_expiry_timestamp_seconds` (updated on `SIGHUP` reload), `oliviadb_backup_last_{timestamp_seconds,duration_seconds,result}` for server-run backups (with a `node_exporter` textfile collector recipe in `docs/observability.md` for offline `oliviadb backup`), `oliviadb_recall_index_{resident,budget}_bytes`, `oliviadb_sql_{queries_total,errors_total,query_duration_seconds}`, `oliviadb_dli_{calls_total,errors_total,call_duration_seconds}`, and `oliviadb_mcp_tool_{calls,errors}_total{tool}`, and aligned OTLP metric export with the full `/metrics` set. Refs OliviaDB/oliviadb#936
- **API 2 totals** (`spec/sdk-dsl.md` 3.5): `count`, `sum`, `min`, `max`, `avg` and `group_by` over a
  listing, exact, folded page by page in one state unless the listing says `snapshot(any)`. Refs
  OliviaDB/oliviadb#335
- **API 2 reads give the version** (`spec/sdk-dsl.md` 3.4): `get_versioned` (`getVersioned`) of the
  version 2 handle returns the node and its version, which `if_version` of a write takes. Refs OliviaDB/oliviadb#335
- **API 2 listings** (`spec/sdk-dsl.md` 3.2): generated `list..` functions in Rust, Python, TypeScript and Java give a
  listing with typed `from`/`to`, `after(cursor)`, `limit`, `descending`, `where` and `as_of`; the handle reads one
  page, the next one or all. Refs OliviaDB/oliviadb#353
- Typed clients, API 2: a node with what is under it. Code generated for a profile with `get .../**` has a
  subtree type per node, `get_tree` reads it from one state, `each` keeps the first children of every listing,
  and `rest` goes on with a cut listing. Refs OliviaDB/oliviadb#353
- **One state or a sign** (`spec/sdk-dsl.md` 3.3): a page and a finished iteration say whether everything read came
  from one state, and `snapshot="required"` refuses a profile without `as_of allowed` instead of reading on. In
  Rust `Page` has the new field `one_state`, in Java the record `Page` has the new component `oneState`. Refs
  OliviaDB/oliviadb#324
- **A masked value is not mistaken for the value (API 2).** Code of `codegen --api 2` types a masked
  field as `Masked`: it prints and serialises as the text the server sent and fits no draft, patch,
  condition or lookup. API 1 output is unchanged; `codegen` now prints which fields of a profile are
  masked. Refs OliviaDB/oliviadb#357.
- **Typed clients: several profiles in one unit.** `oliviadb codegen ... --profile app --profile
  report` writes one unit for a program that holds several keys, in Rust, Java, TypeScript and
  Python: a module per profile with its paths, `Db` and grants, and one type for each read model the
  profiles see alike, so that a function which takes a `Customer` serves them all. Masked or missing
  fields keep the types apart, and the generator says why. One `--profile` generates what it did.
  Refs OliviaDB/oliviadb#355.
- `oliviadb_memory::format::{has_data, pending_with, open_with}` and `oliviadb_ops::upgrade::{require_asked_in, prepare_with}`: share the single-server upgrade guard and pre-upgrade backup check with other layouts (such as HA nodes). Refs OliviaDB/oliviadb#225
- Typed code: a node of a child without a unique key gives its stable identity (`twin_id()`, Java `twinId()`, TypeScript `Note.twinId(x)`), and so does the answer of the insert that made it; the path step and the insert position take it, so a program names the node without the ordinal's text or a path string (generate the code again). Refs OliviaDB/oliviadb#352.
- Typed code: conditions (`check`, a listing's `where`) can ask that an optional field has no value or has one: Rust `x_is_none()` / `x_is_some()`, Java `xIsNull()` / `xIsNotNull()`, TypeScript `{ x: null }` / `{ x: { ne: null } }`, Python `{"x": None}` / `{"x": PRESENT}` (generate the code again). In Python, `check` with `None` on an optional field was refused before and is now the condition "has no value"; on a required field it is still refused. Refs OliviaDB/oliviadb#280.
- SDK transactions in the four clients: `t.read(node)` is a read the commit checks, and `txn_result(key)` asks what became of an idempotency key. Refs OliviaDB/oliviadb#351, OliviaDB/oliviadb#322
- Partial tree reads: `GET /v1/aggregates/<node>?fetch=Account.Posting(desc,limit=20)` reads the node and only the children named, at one version; a type not named is absent, a named and empty one is `[]`. Capability `read.fetch` (spec/native-protocol.md 4.14). Refs OliviaDB/oliviadb#324
- Named conditions: a node type declares `condition NAME: [after] EXPRESSION`, and `update`, `put` and `delete` (in a transaction or as a one-node HTTP write) take `"require": ["NAME"]`; the 412 `condition-failed` names the condition. Capability `txn.require` (spec/schema.md 4.21). Refs OliviaDB/oliviadb#321
- `@olivia-db/dli` for Node.js (repository `oliviadb-js`, unpublished until the release): DL/I calls over the same C ABI as the Python and Java libraries, through the N-API addon `liboliviadb_dli_node` (`open/crates/oliviadb-dli-node`), which ships with the other native libraries. A column in [DL/I API by language](docs/dli-api-by-language.md). Refs OliviaDB/oliviadb#878
- `oliviadb codegen typescript`: segment types and PSB classes for Node.js on `@olivia-db/dli`, the same mapping as Java, Python and Rust. One docs page for the four languages ([Typed DL/I code](docs/dli-codegen.md)). Refs OliviaDB/oliviadb#878
- `oliviadb codegen rust`: the same as `codegen python` for Rust: a struct per segment (`oliviadb::v2::Decimal`, `Option` for REDEFINES variants) and a type per PSB on the `oliviadb-dli` crate with only the calls its PROCOPT allows. Refs OliviaDB/oliviadb#878
- `oliviadb codegen python`: from the same DBDs, PSBs and copybooks as `codegen java`, a dataclass per segment (exact `Decimal`, REDEFINES variants, 88-level values) and a class per PSB on `oliviadb-dli` with only the calls its PROCOPT allows. Refs OliviaDB/oliviadb#878
- `tools/stale_eval.py`: the model-judged test of a corrected fact with the old summaries kept: 40 scenarios from a fixed seed, pass criteria judged by code, and a run without a model in CI. Refs OliviaDB/oliviadb#439
- Starter templates (`templates/`): FastAPI, Spring Boot and Next.js applications with a schema, a typed client, one transaction, searchable notes, tests and a compose file with the released image, built and tested by CI (`templates/check.sh`). Refs OliviaDB/oliviadb#736
- Read-only named views (Refs OliviaDB/oliviadb#454, [Views](docs/schema-language.md#views-a-stable-name-for-moving-data), spec 4.19): `view commitment { from Project/Commit  part_no = part, project_no = ../pno, qty = qty }` is a table of the SQL projection (`public.commitment`), so a query keeps its text when the data moves to another aggregate; grants, masks, row rules and hidden fields are those of the base data, `EXPLAIN` names it, `schema plan` refuses to drop a view or a column. Open: the native and HTTP API and generated clients, fields of ancestors (joins), filters, writes.
- A node addressed by its type (Refs OliviaDB/oliviadb#452, [Naming a node by its type](docs/schema-language.md#naming-a-node-by-its-type), spec 4.18): `**` before a type name leaves out the levels between, in grants (`get Customer/{c}/**/Account/{a}`, which is the grant on the full path with any key at the levels left out) and in `GET`, `PATCH`, `DELETE`, transactions and the native protocol's GET. The server finds the node the caller may act on and runs the request on its full path (409 `ambiguous-path` with the candidates, 404, at most 1000 nodes examined). Programs and rights then survive a level put between. Open: generated and typed clients build full paths (regenerate after a tree change), a listing across several parents, a proposal path.
- Network API parity check (`tools/network_api_parity.py`, allowlist `tools/network-api-parity-allow.txt`, tests `tools/network_api_parity_test.py`, in `check.sh`): compares every operation in `spec/oliviadb-api.openapi.json` and every request route in `spec/native-protocol.md` (section 4) against the public methods of each typed SDK's v2 handle (`v2::db::Db` in Rust, `V2Db` in Java, `Db2` in TypeScript, `v2.Db` in Python, read via `git show` at `origin/next-070`), fails on missing operations, unmapped public methods or stale exception entries, skips the SDK columns with a message when `OLIVIADB_PARITY_OFFLINE=1` or when client repositories are absent (failing under `OLIVIADB_REQUIRE_CLIENTS=1`), and generates `docs/network-api-by-language.md`. Open gaps on the v2 handles: `aggregate_delete` on Rust `v2::db::Db` (plus non-returning `insert` and `update`), and `aggregate_batch_get`, `aggregate_lookup`, `aggregate_search`, `aggregate_vector_search` and `changes` across all four SDKs. Refs OliviaDB/oliviadb#369
- Plugin package `oliviadb` for Claude Code, OpenAI Codex, GitHub Copilot and Cursor (`plugins/oliviadb`, marketplace files at the repository root: the three skills, a setup command and the `oliviadb-memory` MCP server) and a Docker MCP catalogue entry (`deploy/docker-mcp-catalog`), generated by `tools/build_plugins.py`. Install commands: `docs/guide-coding-agent.md`. Refs OliviaDB/oliviadb#731
- String lengths in characters (Refs OliviaDB/oliviadb#647, [String lengths in characters](docs/schema-language.md#string-lengths-in-characters), spec 4.17): `string(80 chars)` limits a value in Unicode scalar values, as PostgreSQL `varchar(n)`, JSON Schema `maxLength` and the length annotations of the languages do; `string(n)` stays bytes. Stored in `4n` bytes; 422 names the count; key parts get the same check; imported SQL `VARCHAR(n)` is in characters; `schema plan` reports `string(n)` to `string(m chars)` (m at least n) as a widening. Open: the client runtimes (Java `FieldType.stringChars`, the Python, TypeScript and Rust limit parsers) have to read `string(n chars)`; code-first derivation of `chars` from annotations lives there too; the byte check beside the annotations of a byte limit.
- Helm chart OCI release publishing (`.github/workflows/release.yml`, job `chart` after `image-merge`): checks that `deploy/helm/oliviadb/Chart.yaml` `version` and `appVersion` match the release tag, packages the chart, pushes it to `oci://ghcr.io/oliviadb/charts`, signs the pushed digest keylessly with Sigstore (`cosign`, public repositories only), and pushes Artifact Hub chart repository metadata (`deploy/helm/artifacthub-repo.yml` to `ghcr.io/oliviadb/charts/oliviadb:artifacthub.io` when `OLIVIADB_ARTIFACTHUB_CHART_REPOSITORY_ID` is set; Artifact Hub annotations added to `Chart.yaml`). `tools/chart-release-check.sh` runs the version check and dry-run package in `check.sh` (tested by `tools/chart-release-check-test.sh` and `tools/artifacthub_test.py`); `docs/kubernetes.md` shows the OCI registry install (from 0.7.0) first and the source-tree install second, and `RELEASING.md` adds the chart version bump and verification steps. Open: the first publish runs with the 0.7.0 tag; Artifact Hub registration is left to the owner. Refs OliviaDB/oliviadb#858
- A `ref` that holds the value of a unique index instead of the path (Refs OliviaDB/oliviadb#453, [A reference by the value of an index](docs/schema-language.md#a-reference-by-the-value-of-an-index), spec 4.16): `1 account: ref Customer/Account by account_by_iban on delete restrict`. Checked through the index on write (422 for a value no node has), `restrict`, `cascade` and `keep` through the reference entries, the target may move to another parent (a `move` is no longer refused for references by index or by key part, whose entries follow the node), the indexed value does not change while it is referred to (409), generated clients take it as text. Open: `include` and typed clients do not follow it, a node that gets a dangling value later is not re-attached, composite indexes, and rewriting the references when the value changes.
- Docs: Framework adapters page and Agent memory table: Pydantic AI (`oliviadb-pydantic-ai`), Haystack (`oliviadb-haystack`), Strands Agents (`oliviadb-strands`), Claude Agent SDK (`oliviadb-claude-agent-sdk`), Agno (`oliviadb-agno`), AG2 (`oliviadb-ag2`). Refs OliviaDB/oliviadb#732
- Change the key of a record together with the references to it (Refs OliviaDB/oliviadb#460, [Changing the key of a record that is referred to](docs/schema-language.md#changing-the-key-of-a-record-that-is-referred-to), spec 4.9): `move` with `rewrite_refs: true` renames a node (same parent) and rewrites the `ref` values that lead to it or below it in the same transaction, through the reference entries, with their index and listing entries; readers see the old state or the new one, also `as_of`; the profile needs `update` of the referring fields; the answer has `rewritten`. Open: a rename with more referring records than the transaction limit (413, no steps with an alias yet), a record referred to by a key part refuses it, the change stream shows deletes, inserts and updates, not one rename.
- A `ref` as a key part (Refs OliviaDB/oliviadb#457, [A reference as a key part](docs/schema-language.md#a-reference-as-a-key-part), spec 4.15): `child Uses [part: ref Part on delete restrict]` makes a child a link between two aggregates; the part number is stored once, in the key, as the target's key (same bytes and order as a `string(n)` part). The target is checked on insert (422), `on delete` restrict, cascade and keep work through the reference entries, SQL joins on the column, generated clients take `Ref<Part>`. Open: targets that are children or have other keys, a subtree with such keys is not relocated, `schema plan` reports string to ref as a key change, no foreign key in the SQL catalogs.
- Optional protection against cycles in references (Refs OliviaDB/oliviadb#462, [Acyclic references](docs/schema-language.md#acyclic-references), spec 4.14): `acyclic` after a `ref` field that leads to its own type, for a bill of materials. A write that closes a cycle is refused with 409, `reason: "cycle"` and the cycle in the answer; a self reference too; two writes that close one from two sides cannot both commit (the walk is in the transaction's reads); a walk is at most 1000 hops and refuses at the limit (`acyclic-limit`). Measured in a debug build over loopback: about 5 ms for a write 10 levels deep, 15 ms at 1000. Open: cycles through several types, and a reading that reports a cycle (bounded traversal, #195).
- Declarative `check` rules (Refs OliviaDB/oliviadb#450, #655, [Check rules](docs/schema-language.md#check-rules), spec 4.13): `check NAME: EXPRESSION` in a node type, over the node's fields and key parts, with `and`, `or`, `not`, `implies`, comparisons, `+ - *`, `is null`, `coalesce`, enum members by name and `part(ref, n)` for rules between two references (`part(acct, 1) = cust`). The grammar is specified in the spec; null is as in SQL (a rule fails only when it is false; PostgreSQL 16, 5.5.1 and 9.1, 9.2). A write that breaks a rule is refused on every write path with 422, `reason: "check-failed"` and the member `rule`, nothing written. `schema check` refuses a rule that names no field or does not fit its types; `schema plan` warns that stored nodes are not checked; the catalog lists the rules. Open: rules about a change (`before(x)`, transitions), over a subtree (sums, counts), `else <error>` names, `immutable`, `max` of children, a command that lists stored nodes that break a rule, rules in generated code (the schema JSON carries them).
- `schema check` hints that a child may be an aggregate of its own (Refs OliviaDB/oliviadb#463, [docs/design-pitfalls.md](docs/design-pitfalls.md)): a warning on a child type that a `ref` of another aggregate points to, with the consequence (copies, a rename reaching one, no part without a project, deletion with the parent). `owned "reason"` in the child silences it for that type (spec 4.12). Silent on every schema of the specification and the documentation (80 checked). Open: the data-based version (the same child key under many parents with the same values), a separate command that samples; a hint from descriptive fields next to an identifier-like key, which was left out because it would be wrong too often.
- Expiry of nodes, declared in the schema (Refs OliviaDB/oliviadb#442, [Expiry](docs/schema-language.md#expiry), spec 4.12): `expires at FIELD` or `expires DURATION after FIELD` on a root or child type. From the instant on every read hides the node and its subtree (HTTP, listings, counts, trees, search, lookups, SQL), a write sees it as absent (an insert replaces it, a unique index value it held is free), and a read as of a past version still shows it. The maintenance pass removes expired nodes in bounded commits as ordinary deletes (indexes, references and `on delete` rules apply); the change stream marks such a delete `"expired": true`. Metrics `oliviadb_expiry_nodes_total{aggregate,state}`, `oliviadb_expiry_scanned_nodes_total`, `oliviadb_expiry_blocked_nodes`. `schema check` refuses a non-timestamp field, an `on delete restrict` reference to an expiring type and `expires` on a DL/I aggregate; `schema plan` lists a change. Followed from DynamoDB TTL: a missing attribute never expires, removal is marked in the stream; unlike it, an expired item is not returned. Open: a flag for it in the binary change frame, no scan-free index of expiry times (a pass examines the nodes in key order), DL/I segments.
- Agent memory, the rest of #438 (Refs OliviaDB/oliviadb#438): a watch reports `change: "outdated"` for an episode whose declared source was superseded or retracted; `Config::mark_by_text` (default off) marks an episode without sources whose text holds a superseded fact's old value verbatim with the entity's name. Open: events and the text fallback for state documents (no entity link), an event for an erased source.
- An OliviaDB method for the CoMem memory-control benchmark (Refs OliviaDB/oliviadb#440, `tools/bench/comem/`): adapter, runner and offline test that import the benchmark from a local checkout (it has no licence, none of it is copied here); the first scenes of Compare240 run for Full History, Record Control and OliviaDB on one endpoint. The adapter acts on DELETE (source retracted, derived artifacts marked); INVALIDATE, SUPERSEDE and ISOLATE use the benchmark's record rules and are reported as not cleaned up. No results yet: the free models were rate-limited when it was written.
- Outdated marks on derived summaries, plans and agent state (Refs OliviaDB/oliviadb#438, #439, [docs/agent-memory.md](docs/agent-memory.md)): `derived_from` (ids of facts and episodes) on `memory_remember`, `state_put` and `state_append`; when a source is superseded, retracted or erased, the object is marked `outdated` (the current facts, a retracted or erased source) in recall packs, `memory_search`, `memory_read`, `memory_expand` and `state_get`/`state_get_many`/`state_list`, and its text is never rewritten. Open: a change event for agent state, the LangGraph store, a text-match fallback for objects without links.
- Test-only fault hooks per tenant (OliviaDB/oliviadb#651, [docs/test-hooks.md](docs/test-hooks.md)): `POST /v1/admin/test/faults` makes the next commit of one tenant `lose-answer` (done, answered 504 `outcome-unknown`), `conflict-next-commit` (412 `precondition-failed`, nothing written), run a transaction `before-commit`, answer 503 `unreachable` for `ms`, or `stop-delivery-after-commit` (the change stream pauses); `DELETE /v1/admin/test/faults?tenant=` clears and `GET /v1/admin/test/requests?tenant=` counts round trips and commits per tenant, on both transports. Firings are in the audit log and in `oliviadb_test_faults_fired_total`. Only a build with the cargo feature `test-hooks` (not the images or release binaries) started with `--test-hooks` on an ephemeral store has them; any other start with the flag is refused, and without it the routes are 404. `follower-lag` is refused (501) until follower reads exist (#648). Refs OliviaDB/oliviadb#651
- Refusals of a write name their node: 404 `node-missing` and `parent-missing`, 409 `exists` and 409 `unique-index` have the member `path` (the missing node, the node written), `exists` also `existing`, so a client tells which side of a transfer was missing without reading `detail`. Spec native-protocol.md 4.11. Open from #326: one 409 listing all conflicts of a transaction; a class per refusal in the Java, TypeScript and Python SDKs; generated index and condition constants. Refs OliviaDB/oliviadb#326
- A test of erasure after a join was red on next-070 since #694: after `memory_remove_alias` the removed name is an entity of its own (its claim moved to it), so erasing it is 202 with a confirmation, not 404; the test now says so. Refs OliviaDB/oliviadb#694
- `group_by` takes `year(F)`, `month(F)` and `day(F)` of a date or timestamp field (the value cut to the first day of its year, month or day, as a date; PostgreSQL's `date_trunc`): the totals of a month per kind are one request. Spec native-protocol.md 4.7, docs/queries.md, OpenAPI and MCP descriptions. Typed SDK surface for it is open under #324. Refs OliviaDB/oliviadb#324
- `oliviadb schema plan` lists a type that gains or loses `auto per_parent` on its last key part or `auto commit_time` on a field (non-breaking lines: the server assigns from the next insert, stored nodes keep their values); it printed "no changes" before. Refs OliviaDB/oliviadb#323
- Codegen honours `auto per_parent` and `auto commit_time` (all four languages, `--api 1` and `--api 2`): the new-node type (`New`, `NewFields`, `NewX`, draft) has neither the server-assigned last key part nor the commit-time fields, `ModelType` says `auto_key` / `autoKey` and the typed insert goes to `.../+`; no `put`, bound insert or Spring repository save for such a type. Clients: Python, TypeScript and Java runtimes (their `next-070`); the Rust runtime needed no change. Open from #560: the Rust runtime has no test of its own for `+`; the v2 Rust/Java/TS/Python runtimes send nothing yet (#565). Refs OliviaDB/oliviadb#560
- `returning` on an insert (also at `+`): the answer's `values` shows what the node was written with, so a field `auto commit_time` is answered at the insert (one time for the whole transaction) and the assigned key part is in `path`; no second read; `GET /v1/capabilities` lists `keys.auto`. Refs OliviaDB/oliviadb#323

#### Who holds a DL/I lock

- In-process DL/I: a host can ask which programs keep a call that returned -3 waiting, at any time:
  `oliviadb_program_id` and `oliviadb_waiting_for` (C ABI 23), `Program::waiting_for` in Rust,
  `LockWaitError.holders` and `waiting_for()` in the Python, Node and Java packages. A host can see
  a deadlock that goes through its own locks. A program that makes another call instead of repeating
  a refused one now gives up its place in the lock queue; one that neither calls again nor ends
  keeps it, so later calls still wait behind it, and it is named as a holder. Refs OliviaDB/oliviadb#1078

#### API 2 Rust code: a reference from a typed key

- `oliviadb codegen --lang rust --api 2` marks each key with the read type a `ref` field of it names, so that the SDK builds the reference: `Ref::<Customer>::to((&key,))`; another type does not compile. Needs the Rust client of this release. Refs OliviaDB/oliviadb#335

#### Build identity

- `--version` of the programs, the servers' start lines and `GET /v1/capabilities` (`server`) say
  version, commit and build profile (`oliviadb 0.7.0 (commit 0123456789ab, release build)`); a
  build outside a checkout says `unknown`. A script that takes the last word of `--version` as the
  version must take the second.

#### Licences

- Release archives and container images carry the licence texts and copyright notices of the
  software linked into them (`THIRD_PARTY_LICENSES.txt`, `COPYRIGHT-rust-std.html`); the archives
  also have one list per library for the SDK packages. The images list in `SOURCES.txt` their GPL and LGPL
  packages with the exact version and the address of its source, made while the image is built, and each release publishes those
  sources as `ghcr.io/oliviadb/oliviadb-sources:<version>-debian` and `-ubi`. Refs OliviaDB/oliviadb#1010

### Fixed

- A DL/I store without a record of its last orderly close (one last written by 0.6) gets one from
  the first run that opens it for writing and closes it in order, also when nothing was changed.
  **Upgrade note**: start and stop the server once after the upgrade. Refs OliviaDB/oliviadb#1042.
- `check`, `extract` and `backup` of a store that lost `CURRENT` say so and name the files left,
  where they said the directory holds no store. A sync point of several stores that one of them
  refuses names that store and says that the unit of work was backed out. Refs
  OliviaDB/oliviadb#1042.
- `oliviadb restore` reads the backup's `FORMAT` only as a regular file, and `bulk load` takes from
  an export's manifest only names of regular files in the export directory.
- `oliviadb pitr fetch` ends with an error on a broken, oversized or endless answer of the object
  store, where it ran out of memory, looped or stopped with a panic.
- `oliviadb load` refuses a segment `length` outside 0 to the DBD's `BYTES` and a variable-length
  segment whose size field is not the length of its data; `check` reports such a segment as
  `bad-length`. **Upgrade note**: `check` can now report segments an earlier `load` stored.
- `oliviadb import` refuses a broken, short or oversized answer of the server, writes control
  characters of its texts out, and encodes the record's path when a resumed run reads it back.
- A subject under legal hold gives a normal reader nothing: no superseded fact in history, no
  episode or name in listings; the hold applies from when it is set.
- The text-matching fallback of the outdated marks (`mark_by_text`) compares only with values the
  reader may read.
- Name matching joins a write only to an entity the writer sees something of, and a name joined to
  an entity leads there only for who sees it: another writer of that name gets an entity of his
  own, and the matched name of an entity he cannot see is no longer shown to him.
- `oliviadb check --server-dir` no longer reports the marker of an orderly stop of the agent server as
  damaged: it records the database replica beside the memory trees.
- `oliviadb load --format`: input a format reader refuses exits `3` (it exited `1`), and an unknown
  format exits `2`.
- `oliviadb schema plan --fail-on-lost-access`: a plan refused for lost access no longer prints `plan accepted` above the refusal. Refs OliviaDB/oliviadb#921
- If a DL/I view masks a segment's key field (`MASK`) or leaves it out of `SENFLD`, `/v1/dli`, MCP
  `dli_read` and the native protocol answer 403 for that segment and the segments below it, and refuse a
  tree read that reaches it: paths and `key` objects hold the key in clear. The server still starts and
  warns, naming the view and the segment.

- `RELEASING.md` has the step that regenerates the language parity pages from the released clients. Refs OliviaDB/oliviadb#934
- MCP `memory_erase_subject`: an answer that is there but has no action `accept`, `decline` or `cancel` is refused as that, not as "no answer was given"; the MCP page says how long the request state lives after a refused answer. Refs OliviaDB/oliviadb#993
- SQL over DL/I: a condition on the second column of a key (the DBD's FIELD name beside the
  copybook item over it) reads by key, so a value the code page cannot hold is refused with
  22P05 in SELECT, UPDATE and DELETE; it answered no rows. Refs OliviaDB/oliviadb#938.
- The start message about a lost data key file gives its advice once. Refs
  OliviaDB/oliviadb#995.
- Documentation: the members `expected_revision` and `actual_revision` of a state write's 409 are decimal strings (now said in the OpenAPI document and on the agent memory page); the SDKs' conflict errors give them as integers. Refs OliviaDB/oliviadb#984
- `oliviadb-dlipp` names an option that has no value (`--not-pcb needs a value`), not only the usage line.
- Samples: `STOCKDEM.cbl` and the COBOL Check `DRIVER.cbl` no longer concatenate literals with `&`, which GCC COBOL rejects; the zero-terminated names are two `FILLER` items.
- The SDK parity page names the source file of each behaviour, not a line number, so it no longer goes stale with every client commit, `check.sh` checks it, and it has a row for the typed field handle of `update_as`. Refs OliviaDB/oliviadb#262
- DL/I copybooks: under a level-01 `SYNCHRONIZED` record a binary item of more than 9 digits is on a fullword boundary, as Enterprise COBOL lays it out (before: a doubleword, neither compiler's layout). Generate such mappings and code again ([upgrade notes](docs/upgrade-0.7.md)). Refs OliviaDB/oliviadb#895
- DL/I copybooks: a literal as the last operand of `COPY ... REPLACING` (`'AB' BY 'ABCDE'.`) is accepted, as GnuCOBOL accepts it; before, the statement was refused as not understood. Refs OliviaDB/oliviadb#964
- Documentation: `valid_from` of a remembered fact is described with all the time forms the server takes, not only ms since 1970. Refs OliviaDB/oliviadb#1003
- Documentation: punctuation in the "What can go wrong" table of the GKE page (a full stop was missing after StorageClass). Refs OliviaDB/oliviadb#989
- Helm chart: the NOTES print `curl --cacert server.pem`, the file the Kubernetes pages create. Refs OliviaDB/oliviadb#988
- Documentation: the issue references of the release notes page are links to the issues, as on the GitHub release pages. Refs OliviaDB/oliviadb#987
- `oliviadb-dlipp`, `oliviadb-cobc`: an `EXEC DLI` command that fails to translate and has code past column 72 on one of its lines (not a sequence or identification field) says that the line runs past column 72 and that columns 73-80 are ignored, not only "unbalanced parentheses". Refs OliviaDB/oliviadb#985
- Documentation: the usage of `oliviadb layouts show` and `layouts copybook` says `--out FILE|-` (`-` writes to standard output). Refs OliviaDB/oliviadb#986
- Change stream: a position of another stream on the memory stream is told what the memory stream takes (`start`, `now`, `mem_`), without repeating the word. Refs OliviaDB/oliviadb#1007
- `state_search`: an empty operator object (`{"kind": {}}`) is refused with 422 naming the field; it kept every document. Refs OliviaDB/oliviadb#1004
- Documentation: the log lines of the index check are quoted as the server writes them (members in alphabetical order, a `note` in the first line of a `unique` index). Refs OliviaDB/oliviadb#990
- The start of the server over a new `unique` index with duplicates says what to do: start with the previous schema file, change or delete one of the two records, then deploy again. Refs OliviaDB/oliviadb#992
- Agent memory: a time of day without `Z` or an offset (`2024-07-03T00:00:00`) is refused with 422 naming the member, as the documentation says; it was read as UTC. `T` and `Z` may be lowercase (RFC 3339 5.6). Refs OliviaDB/oliviadb#1001, OliviaDB/oliviadb#1002
- DL/I in client mode (`OLIVIADB_DLI_SERVER`, `oliviadb serve --local`): a call no longer stores into arguments
  it only reads. `CALL 'CBLTDLI' USING 'CHKP' IO-PCB 'CHKP0001'`, whose ID is a literal in read-only storage,
  ended the program with a signal; so did ISRT, REPL and the other calls with a constant I/O area. In every mode
  the checkpoint ID is read as 8 bytes (CHKP) or 14 (XRST) and no more, and the I/O area length of the symbolic
  forms, which IMS no longer uses, is not taken as a length.
- DL/I: a symbolic CHKP or XRST that names no save areas (`XRST io-pcb length io-area`) takes the ID from the I/O
  area. The length was taken for it, and an XRST ended the program with U0102.
- The refusal of `replaceRecords` for a key that appears twice names the key. The Java codegen page gives the byte order of `COMP` by runtime and the GnuCOBOL option behind `ascii-le`, the clash of `Path` and `Runtime` with the Java classes, and how to rewrite a server's databases. Refs OliviaDB/oliviadb#966
- Native protocol: a frame of a result is no longer than the `max_frame` announced where the first frame's base path or the last frame's head (next page, tokens, cut listings) used to push it over. Refs OliviaDB/oliviadb#968
- `oliviadb-server`: the `sql` section takes `max_connections`, `max_connections_per_address`, `auth_timeout_ms`, `idle_timeout_ms` and a user's `scan_rows` and `timeout_ms`, as documented; they were refused as unknown keys.
- DL/I over HTTP, MCP and the native protocol showed a character field holding a letter such
  as `é` or `¢` as `x:` and hexadecimal (the key field included). It is now text; a character
  field of n bytes is `string(2n)` in the segment's layout. Refs OliviaDB/oliviadb#996.
- A DL/I listing resumed after a segment that had been deleted answered an empty page with
  `next` null, so the rest of the listing was silently missing. It now goes on with the
  segments that follow; for twins with ordinals `next` is now an opaque continuation that a
  delete does not move. An `after` the data's code page or the sequence field cannot hold is
  refused (422). Refs OliviaDB/oliviadb#994, OliviaDB/oliviadb#938.
- Agent state: a very large `ttl_ms` (near 2^64) was answered 200 and the document was expired at once:
  the expiry time wrapped. `ttl_ms` now has a maximum of 100 years (3153600000000 ms); a larger one is
  422 and nothing is written (HTTP, MCP, `oliviadb-mcp` and the embedded engine). A token whose `exp` or
  `nbf` is at the end of the number range is compared as written. Refs OliviaDB/oliviadb#927
- DL/I: `ROLB`, `SETS` and `ROLS` in a BMP back out instead of answering `AL`, which is the status of a batch
  program without dynamic backout; a database call without an I/O area answers `AB` instead of running.
- A damaged region in the last record of a log no longer makes the open take long: the search for
  records behind the damage reads the log once, whatever its bytes look like. Refs OliviaDB/oliviadb#998.
- The refusal of a damaged manifest names the file.
- `oliviadb schema plan`: the refusal of a renamed or removed field that a deployed profile grants names the profile and the grant and says how to get there in two versions; the schema and migration pages give the two-step recipe without `--allow-breaking`. Refs OliviaDB/oliviadb#920
- SQL projection: a `regclass` literal is read as SQL identifiers, so `'customer."order"'::regclass`
  finds the table (quoted parts keep their case, unquoted ones fold to lower case), and
  `'customer.customer'::regclass::oid` is the relation's object id (42P01 for an unknown name); they
  answered 42P01 and 22P02. Refs OliviaDB/oliviadb#619
- `codegen --profile` of a schema with a `variant`: a profile that shows every case field now gives
  one set of case types for reads and inserts (before, two, and the Spring repository was read-only
  and Python `update_checked` refused the model); a case field every read shows is no longer
  nullable. Where the cases do differ, `codegen` names the field and what to change. Refs OliviaDB/oliviadb#925
- `codegen`: a schema whose names would give two members of the generated code one name no longer
  writes code that does not compile (Python silently lost the field): a field named like the list of a
  child type (`notes`, `child Note`), two child types with one plural, two fields such as `key` and
  `key_`, enum members that differ in case only and a type named like a generated class are refused,
  naming both; `schema check` warns of the first. A field named like a generated member keeps its name
  and the generated member gets `_` (`a_cmp`, `add_list`). Python fields named `str`, `list`, `field`,
  `of`, `any` and the like, a Java field `any` and, in API 2, fields such as `from_wire` or `to_fields`
  get a trailing `_` in the generated code. TypeScript code of a type that references itself compiles.
  Refs OliviaDB/oliviadb#922
- Storage diagnostics (`oliviadb-core`, `oliviadb-ops`): when one or more files named by a store's manifest (SST tables at any level, the manifest itself, or an active WAL log) are missing or unreadable, `Db::open` (server start), `oliviadb check` and `oliviadb backup` now list every missing or unreadable file across all levels/trees with the store path, level/role, a note that a power loss on a version before 0.6.6 can cause it, and restore-from-backup advice (`oliviadb restore`), instead of failing with a bare `i/o error: No such file or directory` on the first file. A tree with WAL retention whose log chain has a hole still says `gap in active WAL generations`, now with the names of the missing logs and the advice to take a new PITR baseline after the restore. Refs OliviaDB/oliviadb#881
- `oliviadb schema import-ddl`: owning foreign keys with `ON DELETE RESTRICT`, `ON DELETE NO ACTION`, or omitted `ON DELETE` (SQL default `NO ACTION`, PostgreSQL 17 §5.5.5) now emit a note in both `.olv` text and the new `--json` machine-readable output (`schema`, `olv`, `notes`, `refused`), explaining that deleting a parent now deletes its contained children and how to keep the refusal. Refs OliviaDB/oliviadb#880
- `COPY REPLACING` in the copybook reader compares COBOL text words: nothing is replaced inside a literal or a PICTURE string's punctuation, the pairs are applied in one pass, pseudo-text is found across lines and around parentheses and commas, and a `LEADING`/`TRAILING` operand of several text words or a lone comma or semicolon is refused by name. Refs OliviaDB/oliviadb#895
- DL/I copybook mapping: the mapping records `record_bytes` for every segment with a copybook, and `GET /v1/admin/check` has an `info` finding (`mapping`) for one whose copybook is shorter than the segment. Refs OliviaDB/oliviadb#895
- DL/I copybook mapping: a `SYNCHRONIZED` table of a group whose occurrences need padding is mapped instead of refused. Where IBM and GnuCOBOL place the items differently, the copybook map says which (`"slack": "ibm"` or `"gnucobol"`). A group with `USAGE BINARY` under `SYNCHRONIZED` is no longer moved to a boundary itself. Refs OliviaDB/oliviadb#895
- DL/I copybook mapping: a copybook shorter than its segment's `BYTES=` stops `oliviadb codegen` unless the copybook map says `"shorter": true`, as announced in 0.6.7. Refs OliviaDB/oliviadb#895
- DL/I copybook mapping: `SIGN IS LEADING` without `SEPARATE` is supported: the sign is read and written in the first byte by the server (HTTP, SQL), the Java mapping (`@Field(signLeading = true)`) and the generated Python, Rust and TypeScript; the mapping file says `"sign_leading": true`. 0.6.7 refused the clause; mappings made before are read as before, so generate them again. Refs OliviaDB/oliviadb#893
- DL/I copybook mapping: `COMP-5` is read and written in the machine's byte order, little-endian also in `ascii-be`, as GnuCOBOL stores it (mapping member `"native": true`, `@Field(nativeOrder = true)`). Mappings made before are read as before, so generate them again. Refs OliviaDB/oliviadb#894
- `GET /metrics` keeps accepting unknown query parameters (as in 0.6.5) so Prometheus scrapers that attach query parameters keep working after upgrading to 0.7.0, and [Upgrading to 0.7.0](docs/upgrade-0.7.md) lists every 0.7.0 refusal and behaviour change a deployed 0.6.5 schema, configuration, CLI script or client can meet. Refs OliviaDB/oliviadb#280
- `oliviadb codegen rust` and `typescript` over a DBD without segments (GSAM), or a segment of packed and binary fields only, wrote unused imports and names: a warning in Rust, an error under `noUnusedLocals` in TypeScript. Refs OliviaDB/oliviadb#878
- Typed code from `oliviadb codegen` in the ASCII runtimes: zoned decimal fields (`PIC 9(n)`, `S9(n)`) are read and written as GnuCOBOL stores them (digits `X'3n'`, a negative sign `X'7n'` in the last byte); before, they were refused with "invalid zone" (Python, Rust, TypeScript; Java in `oliviadb-java`). The server's copybook mapping reads and writes the negative sign too. Found by `tools/carddemo-ims/codegen.sh`, which reads CardDemo's authorization database in all four languages and compares every field with what CardDemo's unload program wrote. Refs OliviaDB/oliviadb#878
- CI `pr.yml` workflow: switched from `pull_request_target` (which GitHub restricts on public repositories by default, causing `startup_failure`) to `pull_request` (labelling skipped on fork PRs), replaced `amannn/action-semantic-pull-request` with an inline shell check reading `PR_TITLE` from `env`, and added `tools/check_workflow_uses.py` to workflow lint so every `uses:` stays within the owners already used by the public repository.
- `as_of` on `/v1/lookup` and `/v1/find` was accepted and ignored (the newest state was answered): both now read the index as of that version, with the profile's `as_of` right; an `async` index refuses it (422). A read below the versions kept is 410 with `oldest_version` and `oldest_time`; SQL `AS OF TIMESTAMP` takes RFC 3339; `GET /v1/capabilities` says `limits.history_ms`. Refs OliviaDB/oliviadb#325
- Docs site: the pages of the development build (`/dev/`) ask search engines not to index them; `tools/check_docs_site.py` fails if a release build (`/latest/`) does. Refs OliviaDB/oliviadb#882
- Idempotency keys (Refs OliviaDB/oliviadb#322, [Idempotency keys](docs/schema-language.md#idempotency-keys), spec 6.4): a replay is answered only once the first request's writes are durable (it answered 200 while they were unsynced or unconfirmed by the standby); `Idempotency-Key` on `POST`/`PUT`/`PATCH`/`DELETE` of one node is honoured (it was ignored over HTTP and refused over the native protocol); a request that names nodes by type replays after it deleted them; a key stored by an earlier release still matches its request after an upgrade; erasing a subject removes the erased values from stored results (they were replayed); expired records are removed. New: `"lookup": true` asks for a key's stored result (404 `not-found`, 409 `in-progress`; capability `txn.idempotency-lookup`), and the MCP tool `aggregate_txn` lists `idempotency_key`. A custom `native::store::Store` must implement `confirm`. Open: the `idempotent` clause of a unique index.
- **Upgrade note: some deletes that succeeded in 0.6 are now refused.** An `on delete restrict` reference held by another record refuses a delete although a cascade of the same delete would remove that record too; before, the answer depended on the names of the records. The 409 names the record that refers, the field and the target. Delete the referring records first in the same transaction, or declare the reference `cascade` or `keep` ([A delete that removes several records](docs/schema-language.md#a-delete-that-removes-several-records), spec 4.20). `schema import-ddl` notes the foreign keys where this can differ from the source database. Refs OliviaDB/oliviadb#453
- `on delete` of a `ref` by index beside a second `ref` of the same record to the same node: the rule of the by-index field was ignored when the other field was declared later, so a `restrict` could be passed over. Both rules are applied now, the strictest first. Refs OliviaDB/oliviadb#453
- Docs: leftover items from the 0.6.0 documentation checks: Mastra tested versions updated to `@mastra/core` 1.91.0 / `@mastra/memory` 1.45.0; embedded aggregates page adds Java snippet imports, `npm install @olivia-db/embedded @olivia-db/client`, and memory/state 404s in the Python section; MCP page names `oliviadb-server/src/mcp.rs`; `upgrade-0.6.md` fixes the 0.5.5 `codegen --spring` skip message, the section reference for `ref.keyParts`, and notes #556 fixed in 0.6.1; `spring.md` fixes the `@DataOliviaDbTest` image tag and Actuator status (#573 fixed in 0.6.4), and `/spring-aggregates/` redirects to `/spring/`. Refs OliviaDB/oliviadb#543, OliviaDB/oliviadb#554, OliviaDB/oliviadb#576, OliviaDB/oliviadb#578
- Release smoke test: a `codegen` step builds what `oliviadb codegen` of the release emits, in all four languages, from the public registries. Refs OliviaDB/oliviadb#860
- Docs: Mem0 OSS and Memori adapters on the framework adapters page (packages `oliviadb-mem0`, `oliviadb-memori` of oliviadb-python); Letta: a Letta Code mod for archival memory (`@olivia-db/letta-code` of oliviadb-js); the Python Letta server has no pluggable archival store. Refs OliviaDB/oliviadb#735
- Release smoke test: the macOS notarisation check asks Apple for the ticket (`codesign --check-notarization`); it reported notarised libraries as not notarised. Refs OliviaDB/oliviadb#860
- JSON numbers on the wire (Refs OliviaDB/oliviadb#855, #856, spec 4.13): a float64 round trips bit for bit (`float_roundtrip` in every `serde_json`; it was off by one digit in about one value in five), a stored document is returned as written (a double that is exactly a float32 was printed with the float32's digits), an integer in a result above 2^53 - 1 in absolute value is a decimal string in both signs (negative ones were numbers), and an integer in a request beyond int64 and uint64 is 422 naming the member (it was stored as a lossy float).
- While such an index is built, a write that sets a `ref ... by` it to a value it does not hold yet is
  answered 503 `index-building`, not "no node has it" (refs OliviaDB/oliviadb#887).
- DL/I copybook mapping of the server, ASCII runtimes: a negative zoned decimal (`PIC S9(n)`, stored by GnuCOBOL with `X'7n'` in the last byte) was answered as hex (`x:...`) over HTTP and as NULL in SQL, and an SQL write of a negative value was refused. Refs OliviaDB/oliviadb#878
- Agent state, memory, native aggregates and DL/I: a refusal decided on committed but not yet durable data (such as `state_put` / `StateTx::put` / `append` / `put_many` `409 Conflict` with `expected_revision`, `memory_assert` `expected_version` conflicts, `memory_remember` `step_id` conflicts, native aggregate `409`/`412` refusals for `exists`, `unique-index`, `if_version`, `If-Match`, `where` and `after` across HTTP, native protocol and MCP, and DL/I group-commit duplicate-key `ISRT` `II`) now waits without holding the tree lock until the conflicting commit is durable and readable, so a read starting after the refusal observes at least the reported revision or state. A failed log sync now surfaces as a failed-write error rather than a conflict about a commit that may not survive.
- `oliviadb codegen` applies a group's `USAGE` and `SIGN` clauses to the items under it (see the upgrade note above). Refs OliviaDB/oliviadb#891
- Files and directories the server, `oliviadb serve` and the offline commands make for stored data
  are 0600 and 0700 whatever the umask, as are exports and the change feed's files (before, a DL/I store and files below an existing data
  directory followed it), and so are a new audit log and the server's Unix sockets. A data
  directory that others can open is named in a warning at start; no mode of an existing file is
  changed. The server no longer removes a file that is not a socket at the path of a socket.
- Contributors: `tools/docs-snippets.py` refuses a `target/` directory with Java jars of several
  versions, or none; it took the lowest version, so an example could pass on a stale jar.
- Contributors: the stop-signal test of `oliviadb serve` sets SIGINT back to default for its server;
  a test run started in the background of a shell inherits it ignored, and the test never ended.
- Semantic catalog (`oliviadb-catalog`, record layouts read from programs): a group's `USAGE` and `SIGN` clauses now apply to the items under it, so a `COMP-3`, `COMP-5` or `SIGN LEADING` item under such a group is no longer read as plain zoned characters. Copybook mappings were already correct. Refs OliviaDB/oliviadb#891, OliviaDB/oliviadb#893, OliviaDB/oliviadb#894
- `GET /v1/watches/{id}` and its event stream need the read scope, as the MCP resource of a watch
  does; without it they answer 403. **Upgrade note**: a key that reads watches and has only the write
  scope needs `read` as well.
- Text search needs every indexed field to be shown by the caller's `get` grants (`fields`, `except`),
  as [documented](docs/full-text-search.md): 403 otherwise. A `where` on a field that the profile
  hides is refused (403) by text and vector search, as by a listing. Refs OliviaDB/oliviadb#1098.
- A write answers a key without the read scope only the values that the request gave: `returning` of
  another field is 403, and the result of `add` is left out. **Upgrade note**: a client that uses the
  answer of `add` or `returning` needs a key with `read` and `write`. A write without them is
  unchanged.

#### Windows

- A damaged manifest is named with one kind of separator.
- The documentation says that `oliviadb bulk` and the disk and process metrics are not available
  on Windows.

#### Watches

- The pages say that a watch ends with the server process (a restart or a takeover), and how to
  go on from the change stream. Refs OliviaDB/oliviadb#1166

#### Applying captured changes

- A captured insert whose parent segment is not in the copy refuses its unit of work, naming
  both segments (it was stored as an orphan that `oliviadb check` reported). So does a
  variable-length image that ends before its sequence field. A child of a segment with a
  non-unique sequence field is applied when one occurrence has that key. Refs
  OliviaDB/oliviadb#1129

#### Large writes of new names

- A write that brings many new names tells the copy of the keys once, not once for each name. On a high
  availability pair a write with 1,000 new names could hold up the primary's lease renewal.

#### A key from macOS' openssl, data sets from Rust and Java

- An EC key with explicit curve parameters, which LibreSSL's `openssl` (macOS) writes, is refused
  with the cause and the remedy, and the documented `openssl` commands name the curve
  (`ec_param_enc:named_curve`). Refs OliviaDB/oliviadb#1162
- The Java DL/I binding's native library sets a DD and writes and reads data sets. Refs
  OliviaDB/oliviadb#1162
- The data set calls refused against a server say where the data sets are and how a program loads
  and reads them, and `oliviadb-dlirun --out` is refused there before the program runs (it failed
  after the commit). Refs OliviaDB/oliviadb#1162

#### GSAM and restart

- `XRST` repositions GSAM data sets: the input goes on at the record after the symbolic `CHKP`,
  the output is cut to the records written at it. Where that cannot be done (a data set that does
  not fit, a checkpoint made by 0.6) the program ends U0273 with the reason. Before, `XRST` answered
  a blank status and the program read its input from record 1 again and wrote its output anew.
  Refs OliviaDB/oliviadb#1161
- After `ROLB` or `ROLS` the next GSAM `ISRT` writes in the place of the records backed out. Before,
  it left a gap, at which a later `GN` ended `GB`. Refs OliviaDB/oliviadb#1161

#### Erasure of a person

- Fixed: a stop of the server during an erasure left the erasure half done, and the next start
  did not finish it or say so: claims, episodes and the name of a person in agent memory, or
  the key and the proposals of a native data subject, stayed until the erasure was repeated.
  An erasure (`memory_erase_subject`, `POST /v1/admin/aggregates/erase`) is now recorded when
  it begins. A server that starts with one recorded completes it before it serves, also after
  a restore or on the node that takes over, and says so in its log; one that cannot complete
  it keeps the record and warns. The answer has a new member `finished_interrupted`. Refs
  OliviaDB/oliviadb#1052

#### A damaged block, a flagged fact, the start of `oliviadb-mcp`

- A block of agent memory or data that fails its checksum answers 500 `data-damaged` on every route,
  native and MCP; agent memory answered 422 `invalid-request`. Refs OliviaDB/oliviadb#1050
- The answer of `memory_assert` and `POST /v1/memory/facts` has `flagged`, and says so in its text,
  when the injection guard flags the fact. Refs OliviaDB/oliviadb#1157
- `oliviadb-mcp` creates a new `--dir` for its user alone (0700), and every error of its start is one
  line, `oliviadb-mcp: cannot open DIR: ...`, with exit code 1: no panic. Refs OliviaDB/oliviadb#1051,
  OliviaDB/oliviadb#1159
- Docs: through the API the newest fact decides (no dispute); the CrewAI adapter needs a Python below
  3.14. Refs OliviaDB/oliviadb#1158, OliviaDB/oliviadb#1159

#### Backup of an HA pair

- `oliviadb backup` and `check --server-dir` on the directory of an HA node said only that it is not a
  server's data directory; they now say what to do, and the HA guide has a section on backing up and
  restoring a pair. Refs OliviaDB/oliviadb#1119

#### `oliviadb-cobc --version`

- It names the OliviaDB release before GnuCOBOL's version; it printed GnuCOBOL's only.
  `oliviadb-dlirun` and `oliviadb-dlipp` answer `--version` too. Refs OliviaDB/oliviadb#1124

#### Image and Helm chart

- The audit log can be turned on: `OLIVIADB_AUDIT_LOG` (`stdout` or a file) and
  `OLIVIADB_AUDIT_FAIL` in the image, `audit.log` and `audit.fail` in the chart; `"audit_log":
  "stdout"` in the server's configuration writes to standard output. The chart takes a whole
  configuration (`config.existingConfigMap`) and further volumes (`extraVolumes`,
  `extraVolumeMounts`). Refs OliviaDB/oliviadb#1097, OliviaDB/oliviadb#1107
- With the SQL server running beside the network API, `SIGHUP` (key reload, audit log rotation)
  reaches the server; before, it ended the container. Refs OliviaDB/oliviadb#1097
- `oliviadb-cobc -x --psb` on macOS: the programs of further sources on the line can be `CALL`ed;
  the linker's dead stripping removed them. Refs OliviaDB/oliviadb#1116
- `oliviadb-embedded` re-exports `Problem`, the refusal of a request, and it is a `std::error::Error` (`status kind: detail`), so a test uses `?`. Refs OliviaDB/oliviadb#1144
- `oliviadb-sql-server` and `oliviadb-ha-node` name the way to write when they refuse the login of a user whose PSB has an update PROCOPT, and the MCP read of a watch says `a watch needs the read scope (oliviadb.read)`, as the HTTP routes do. The pages say that a profile `for program` does not apply to SQL writes, and how a client renews a token. Refs OliviaDB/oliviadb#1154, OliviaDB/oliviadb#1153
- The parse service of the semantic catalog (`OLIVIADB_COBOL_PARSER`) is waited for `OLIVIADB_COBOL_PARSER_TIMEOUT` seconds (120) a program; a service that is silent, announces more than it sends or breaks the protocol is stopped and started again for the next program, and no memory is reserved for an announced length. Before, the command waited for ever. `oliviadb-catalog` now exits with 1 when no program could be analysed or the service cannot be started, 3 for a directory that is not there, and has `--help`. See [Semantic catalog](docs/semantic-catalog.md).
- The image builds no longer download Rust components from static.rust-lang.org: the build stages name the toolchain of their base image.
- `oliviadb-cobc -x --psb` with a GnuCOBOL older than 3.2 is refused before the compiler runs, with the words of `oliviadb-dlirun`; the C compiler printed pages of errors. Refs OliviaDB/oliviadb#1143
- The musl `oliviadb-cobc` says that `-x --psb` needs a glibc or macOS archive, and refuses their
  libraries. Refs OliviaDB/oliviadb#1117
- `--out` of `oliviadb-dlirun` and `OLIVIADB_DLI_OUT`: an unknown data set and a file that cannot
  be written are refused before the program runs. `--library` and `OLIVIADB_DLI_LIB` may name the
  directory. `oliviadb-cobc` without arguments lists its options. Refs OliviaDB/oliviadb#1118
- `bulk convert` writes `--out` only when the conversion succeeded: a failed one leaves no file, or
  the old one whole. Refs OliviaDB/oliviadb#1114
- `dli`: an API key whose principal is named for other tenants only is told (`info`, at the start
  and in `admin check`). Refs OliviaDB/oliviadb#1065
- `pitr ship --out` says what to do about a file beside its archive and why a plain file is
  refused, refuses a directory inside the baseline or the server directory, and two ships into a
  new directory both succeed; `serve --local` names a directory that is not there; `restore --at`
  warns of an empty restore; `demo --out` refuses a file by name. Refs OliviaDB/oliviadb#1115
- A release name of 44 characters or more now creates its pod: the chart's resource names have at
  most 52 characters. Refs OliviaDB/oliviadb#1104
- `helm test` passes where the network policy admits a new pod only after a few seconds (k3s): the
  test pod tries again. Refs OliviaDB/oliviadb#1105
- The warning about a DL/I view or grant that names no tenant also names `OLIVIADB_DLI_TENANT`.
  Refs OliviaDB/oliviadb#1107
- The examples publish the ports on 127.0.0.1. Refs OliviaDB/oliviadb#1098
- A release is built only from a tag of a commit on main, also when it is run by hand.
- Release files: the SBOM names the tool that wrote it with a version; `SECURITY.md` and the VEX file
  name RUSTSEC-2026-0543 (`chrono` is unmaintained). The image scan's Trivy and the UBI build's
  rustup-init are pinned by hash. Refs OliviaDB/oliviadb#1098
- `bulk export` makes its `--out` directory when the server has accepted the export: a refused one
  leaves no empty directory. Refs OliviaDB/oliviadb#1098

#### Helm chart: OIDC settings

- Helm chart: a `helm upgrade` that changes `oidc.*` replaces the pod (before, the server kept the old
  issuer, audience and claims until some later restart); `oidc.jwksUrl` must be `https://`. Refs
  OliviaDB/oliviadb#1151
- Helm chart: an OIDC issuer with a certificate of a private CA can be used (`oidc.caSecret` or
  `oidc.caConfigMap`), and every key of `auth.existingSecret` is mounted, so that `jwt.jwks_file` and
  `jwt.jwks_ca_file` can name one. The pages no longer describe an inline `jwt.jwks`, which the server
  refuses. Refs OliviaDB/oliviadb#1152
- A `jwt.jwks_file` that cannot be read is named with its setting in the message at start. Refs
  OliviaDB/oliviadb-enterprise#20

#### `apply` stored images of the wrong length

- `oliviadb apply` refuses a unit of work with an ISRT or REPL that is shorter or longer than the
  segment, naming both lengths; it stored it, and `check` then reported `bad-length`.
  Refs OliviaDB/oliviadb#1129

#### A secondary index with equal keys gave only the first segment of each

- A secondary index with equal keys gives every entry: reading through `PROCSEQ=`, and the index
  database itself, returned only the first segment of each key and then went on to the next key.
  Refs OliviaDB/oliviadb#1125
- A `PSINDEX` DBD with `(SEQ,M)` is refused when it is defined: IMS requires unique keys there.
  See [upgrading](docs/upgrade-0.7.md#psindex-seq-m) if you have such a DBD.
  Refs OliviaDB/oliviadb#1125

#### Event stream limit, DL/I grants, `statement_timeout`

- The 429 of the event stream limit says `retryable: true` and carries `Retry-After`, as
  `spec/server-limits.md` says. The HTTP/2 limit of 200 streams a connection is documented.
  Refs OliviaDB/oliviadb#1100
- **Changed:** DBD system-related fields: `FIELD NAME=/SX..` no longer needs `BYTES=`; a `/CK`
  field named other than `/CK` alone (`/CK1`) is read from the concatenated key (before: from the
  segment's data, so such an index held wrong keys; rebuild it); programs cannot name `/CK` or
  `/SX` fields, and uses that were accepted and ignored are refused; see the upgrade guide.
- `load --format ims-unload` counts the roots it loaded (it printed 0).
- **Changed (Enterprise `oliviadb-migrate load`):** an input without a segment no longer empties
  a database unless `--replace --allow-empty` is given, and an HD unload record of another length
  than the DBD's or a HISAM pointer inside a logical record is refused; see the upgrade guide.
- A BMP that takes its commit point with `oliviadb_sync` is no longer ended U1008 for Fast Path
  calls before it, ROLB releases them too, and `oliviadb_last_error` is the last call's, not an
  earlier one's.
- `check`, `extract` and the other commands of `oliviadb-migrate` read DEDB, MSDB and HALDB
  databases; the refusal of the open command names what reads them.
- **Changed:** `dli.programs.grants` naming a PSB that is not in the library stops the server at
  start; see the upgrade guide. Refs OliviaDB/oliviadb#1101
- **Changed:** SQL `SHOW statement_timeout` answers the limit in force (never above the user's
  `timeout_ms`), with a unit as PostgreSQL does; `SET statement_timeout = -1` is refused naming
  `-1`, not `- 1`. Refs OliviaDB/oliviadb#1099

#### Docs (high availability)

- The pair guide and its runbook say that a write sent before the primary notices a stopped standby is answered 504, that a primary waiting for its standby reports `standby` on `/healthz`, and when `--initial` counts.

#### `check` names who wrote a too-deep shared document

- `oliviadb check` and `GET /v1/admin/check` name the principal that wrote a tenant or team document
  that is nested too deeply to be read. Only that principal deletes it; the docs say what to do
  when its key is gone. Refs OliviaDB/oliviadb#1067

#### Restore and --json

- `oliviadb restore --json` is refused (exit 2): restore prints no JSON report, and the option was
  ignored. Refs OliviaDB/oliviadb#1077

#### Going back to 0.6 after aliases or `derived_from`

- The memory directory's format mark names `alias links and derived_from` from the first record
  that carries such a link, so 0.6 refuses the directory instead of dropping the link when it
  rewrites the record. Each feature is also a record in the trees, so a standby, a snapshot and a
  restore get the mark, also for `multi-valued attributes`, which a standby did not have. Refs
  OliviaDB/oliviadb#154

#### Embedded stores: the directory of a new store

- Opening an embedded store takes the first free name `oliviadb-embedded-<pid>-<n>` in the temporary directory; processes
  that have the same process id and share one temporary directory no longer need a `TMPDIR` each.

#### SBOM

- The release SBOM had Cargo's " (*)" mark in some licence expressions. Every `licenseDeclared` is now
  checked to be an SPDX expression when the document is built. Refs OliviaDB/oliviadb#1093.

#### Memory feedback

- `memory_feedback` (`POST /v1/memory/feedback`, MCP): a call whose refs are all outside the pack no longer
  uses up the pack's one feedback. It applies nothing, so the corrected call counts. Refs OliviaDB/oliviadb#1093.

#### Small items of the server, OliviaDB/oliviadb#1098

- A Mem0 delete of many with a key that may not delete answers 403 also when nothing matches.
- A view PSB found in `dli.library` is refused naming the cause.
- `oliviadb serve` answers a request line that is not valid JSON before it closes the connection.
- A `plain:` password of an SQL user is documented as for tests, and `oliviadb-server` warns of it
  unless `environment` is `staging`.

#### A tenant typo and an ignored section were silent

- A `dli.views` or `dli.programs.grants` entry for a tenant that no API key and no
  `jwt.default_tenant` names is told at start and in `GET /v1/admin/check` (`dli-access`).
- **Changed:** the `GET /v1/admin/check` finding that 0.6.11 to 0.6.13 named `dli-tenant` is named
  `dli-access`; change a script that looks for the old name.
- A reload names every changed section that is read at start only in `restart_needed`, not only
  `jwt`. Refs OliviaDB/oliviadb#1065.

#### Certificate reload on the SQL listener

- `SIGHUP` replaces the certificate of the SQL listener of `oliviadb-server` too; it kept the one
  read at start. Refs OliviaDB/oliviadb#1074.

#### A deleted or renamed audit log

- A delete or a rename of the `audit_log` file is a write failure: it is counted, and under
  `audit_fail: "closed"` requests are refused until the log can be written. `SIGHUP` opens the path
  again. **A logrotate rule that renames the file must now send it** (`postrotate`; example in
  `docs/upgrade-0.7.md`); until then records go into the renamed file, none is lost.
  `copytruncate` needs nothing. Refs
  OliviaDB/oliviadb#1073.

#### Agent state reads beside each other

- Reading agent state (one item, a listing, a search, the namespaces) no longer takes the state
  tree alone: one long listing does not hold up other reads. A long search or list of namespaces
  takes the tree for a few hundred records at a time, so writes get in between, and still answers
  from one version. In the library, `TxDb::lock` is now `TxDb::lock_exclusive`. Refs
  OliviaDB/oliviadb#1025

#### Damaged DL/I data, OliviaDB/oliviadb#1077

- `/v1/dli`, MCP `dli_read`, the native protocol and SQL no longer answer without the segments of a
  record damaged by `bad-path-key`: a read that meets one is refused (`data-damaged`, SQLSTATE `XX001`),
  as a DL/I call answers `AO`.
- A server warns at its start when the last `oliviadb check` of its DL/I store found such damage.
- `oliviadb restore --lib` of a backup of damaged data exits `5` (done, but something needs you) and names
  the database and the number of damaged entries; the restored store stays in place.

#### Command line messages (OliviaDB/oliviadb#1075)

- `oliviadb serve --listen` without a port (`localhost`, `127.0.0.1`) says that `ADDR:PORT` is
  needed, as wrong usage (exit 2).
- `oliviadb bulk load` names the line of the file a bad NDJSON row is on; it named line 1.
- `oliviadb bulk export` into a finished `--out` says that the export is complete as of its
  version and that a new directory takes a new snapshot (member `note` of the report).

#### Release builds, OliviaDB/oliviadb#1066

- **The Linux glibc programs of a release keep their symbol tables**, so panic backtraces and
  profilers show function names. They had none: the linker of the release build stripped everything.

#### Configuration and SQL messages

- `sql.statement_memory_bytes` and `sql.sql_memory_bytes` have one message for every value that is
  not a number of bytes; the server warns at its start when the first is above the second; the
  53200 errors give the limit in binary units beside the bytes.
- A member the `identities_file` does not take is refused and named. Refs OliviaDB/oliviadb#916
- A configuration with the key `ha`, `peer_url` or `witness` is refused with a line that says high
  availability is part of OliviaDB Enterprise, not only that the key is unknown. Refs
  OliviaDB/oliviadb#1108
- pgJDBC older than 42.7.15 (Spring Boot 3.5 brings 42.7.11): `getTypeInfo` and, before 42.7.5,
  `getImportedKeys` no longer fail on `generate_series() in FROM`, and `getBestRowIdentifier` answers
  the key columns of the table asked for, not of every table. Other uses of `generate_series` in
  `FROM` are still refused. Refs OliviaDB/oliviadb#1109
- `pg_catalog.pg_sequence` exists, with PostgreSQL's columns and no rows, and `pg_collation` has
  `collnamespace`. SQLAlchemy reflection (`sqlacodegen`) is not supported yet; Core and ORM with declared models work.
  Refs OliviaDB/oliviadb#1109

#### Restore of a server's tree, OliviaDB/oliviadb#1046

- `oliviadb backup --store` of a tree of a server's memory directory keeps the directory's
  format mark, and `oliviadb restore --store` into `.../memory/TREE` writes it, so that a
  server does not take the restored data for an earlier version's.

#### Change-stream positions, OliviaDB/oliviadb#1008

- A position of a change stream is refused (410 `position-expired`) only when a change after
  it is gone. A stream that had nothing to give no longer hands out a position that expires as
  soon as older versions are released.
- The memory change stream (`mem_` positions) refuses such a position too, with the oldest
  one kept. In 0.6.x it skipped silently: after consolidation was run (`POST
  /v1/memory/consolidate`, or `memory_consolidate`), which releases what is older than 30 days,
  a reader of that stream more than 30 days behind went on from what was left, with no error.

#### Tracing

- **A span of an MCP call to a data tool is named after the tool** (`mcp tools/call aggregate_read`), as
  memory tools already were; before, it read `mcp tools/call` (Refs OliviaDB/oliviadb#1038).

#### SQL projection: results that differed from PostgreSQL; [upgrade notes](docs/upgrade-0.7.md#some-results-differ-compare-reports-that-depend-on-them)

- `array_to_string` returns the elements themselves, not their array-literal form, leaves NULLs out or writes
  the third argument for them, and keeps the blanks of `character(n)` elements; `any` and `all` over an array
  with a NULL answer NULL where PostgreSQL does (Refs OliviaDB/oliviadb#1057).
- Casts to `character(n)`, `varchar(n)` and `numeric(p,s)` apply the length or the scale; `LIKE` and `~` see the
  blanks of a `character(n)` value (Refs OliviaDB/oliviadb#1058).
- A `numeric` quotient and `avg` have PostgreSQL's scale (at most 30 places), and `round` takes a negative
  number of places (Refs OliviaDB/oliviadb#1060).
- The 53200 error for a value over the size limit says what to do, and no longer names
  `statement_memory_bytes` when the limit is the fixed 1 GiB (Refs OliviaDB/oliviadb#1059).

#### `check --remove-bad-paths` (OliviaDB/oliviadb#1076)

- `--dry-run` with `--out`, and `--json`, are refused as wrong usage.
- An `--out` that exists (a file or a directory) is refused before the plan is printed, with
  `FILE exists; give a new file name`.
- The runbook says what each entry of `removed.jsonl` holds when a call left several segments.

#### The demo bank, OliviaDB/oliviadb#1047

- A large demo bank is whole: above about 11,500 customers transactions were left out
  without a word, and above about 40,000 `oliviadb demo` failed. The demo takes at most
  100,000 customers and 364 days, and refuses more before it starts.

#### A musl archive says why the library is not found

- `oliviadb-cobc -x` from a musl release archive now says that the musl archives carry no
  libraries and that the glibc archive has them.

## [0.6.13] - 2026-12-25
<!-- status: **Patch**: security fixes: scopes and program profiles for DL/I, keys without read, text search, file modes, limits of agent memory -->

Security fixes. No conversion of data. Some requests that 0.6.12 answered are refused now: read the
[upgrade notes](https://docs.olivia-db.com/latest/upgrade-0.6/) before you upgrade, above all if you
run DL/I programs or have API keys without the read scope.

### Security

- [GHSA-929g-39g5-xqcp](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-929g-39g5-xqcp): DL/I programs through the server do not check the scopes of the key.
- [GHSA-jr93-x5gq-mjrm](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-jr93-x5gq-mjrm): A schema profile for a DL/I program is not enforced by oliviadb-server.
- [GHSA-p4q5-m8g3-j47q](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-p4q5-m8g3-j47q): Keys without the read scope can read data through watches and write answers.
- [GHSA-q3cv-3f4x-m6wv](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-q3cv-3f4x-m6wv): Text search matches words of a field that the caller's profile hides.
- [GHSA-4xjg-j9qp-xg8q](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-4xjg-j9qp-xg8q): `add` tells a caller without a get grant the value of the field.
- [GHSA-hrx4-fp6r-93fv](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-hrx4-fp6r-93fv): One `remember` request with many entities can block agent memory writes for all tenants.
- [GHSA-jj8g-7x84-hfjc](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-jj8g-7x84-hfjc): One Mem0 `add` request with many messages can fill the disk.
- [GHSA-vw6p-9hh6-7q2j](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-vw6p-9hh6-7q2j): `oliviadb serve --local` keeps an unauthenticated TCP listener open.
- [GHSA-3pf6-f5hm-495m](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-3pf6-f5hm-495m): Files of the server, its sockets and the audit log follow the umask and can be readable by other local accounts.

Fixed earlier, in 0.5.4, and published now:

- [GHSA-g5xp-6g3p-w4cw](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-g5xp-6g3p-w4cw): Expired API keys and JWTs keep working on connections opened before expiry.
- [GHSA-mj4q-53c5-c22m](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-mj4q-53c5-c22m): Memory facts are not checked by the prompt-injection guard.

### Changed

- **Security, a change of behaviour:** `oliviadb-server` holds its DL/I programs to the profiles
  `for program` of its `schema`, as `oliviadb serve` does: a call past a profile gets the status of a
  PSB without the grant (AM and others), and once the schema has such a profile a production server
  schedules no program without one ([upgrading](docs/upgrade-0.6.md)).
- A DL/I program needs a scope besides the grant of its PSB: `read`, and `write` as well when the PSB
  can change data (PROCOPT `A`, `I`, `R`, `D` or `L`); otherwise `DLI_SCHEDULE` answers 403. The start
  and `GET /v1/admin/check` name the API keys concerned ([upgrading](docs/upgrade-0.6.md)).
- `GET /v1/watches/{id}` and its event stream need the read scope, as the MCP resource of a watch
  does; without it they answer 403.
- A write answers a key without the read scope only the values that the request gave: `returning` of
  another field is 403, and the result of `add` is left out.
- **Security, a change of behaviour:** `as` (a value of `add` bound into a later path) needs the read
  scope: 403 otherwise, before anything is written. A client that allocates ids by a counter needs a
  key with `read`, or makes its own ids (UUIDv7).

### Fixed

- Text search needs every indexed field to be shown by the caller's `get` grants (`fields`, `except`),
  as [documented](docs/full-text-search.md): 403 otherwise. A `where` on a field that the profile
  hides is refused (403) by text and vector search, as by a listing. Refs OliviaDB/oliviadb#1098.
- `DLI_LIBRARY` and `GET /v1/data/catalog` need the read scope.
- A refused write (a sum or a stored value that the field does not hold) names the field and no number
  to a caller that does not read that field: no `get` grant, or no read scope.
- A native `GET` of a record that the profile hides sends the same frames as one of an absent record.
- `oliviadb serve --local SOCKET` opens no TCP port unless `--listen` is given as well. Before,
  it also listened on a random port of 127.0.0.1.
- What the running server and `oliviadb serve` write is their user's alone: files 0600 and
  directories 0700 whatever the umask (before, a DL/I store and files below an existing data
  directory followed it), and so are a new audit log and the server's Unix sockets, and the DL/I
  stores that `load` and `demo` create. A data directory that others can open is named in a warning
  at start; no mode of an existing file is changed. The `clean-shutdown` marker, which holds times
  and file names and no data, still follows the umask. The server no longer removes a file that is
  not a socket at the path of a socket.
- **Not covered:** what `backup`, `restore` and `demo` write otherwise, and exported files, follow
  the umask; a backup's directories, `master.key` and key files are its owner's alone. Run these
  commands with `umask 077`
  ([backup and restore](docs/runbooks/backup-restore.md)).
- From 0.6.11: who followed the hardening page, which said that the data backups do not hold
  `master.key`, should check who can read the existing backups: every backup holds it.
- One `remember` with very many names no longer keeps other writers waiting: the keys of new names
  are written before the locks are taken (1,000 new names held every tenant's writes for seconds),
  and a new name is compared only with entities that have a compatible word at each of its words'
  places, at most 200 of them, not with every entity that shares a family name. One call takes at
  most 1,000 entities and 1,000 facts and refuses more; send the rest in further calls.
- The Mem0-compatible add keeps the list of messages of a call once, not in the history of every
  memory it makes. The history answers as before, also for what earlier versions wrote. (An
  earlier 0.6 version answers an empty `input` for memories added with several messages by this
  one.) One add takes at most 1,000 messages.

## [0.6.12] - 2026-12-24
<!-- status: **Patch**: security fixes: rows rules in deletes and refusals, limits of copy and move, the memory change stream, DL/I views, pitr ship -->

Security fixes, and `oliviadb-cobc -x` for DL/I programs. No conversion of data. Some answers change:
read the [upgrade notes](https://docs.olivia-db.com/latest/upgrade-0.6/) before you upgrade.

### Security

- [GHSA-p4jj-4ff9-8w58](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-p4jj-4ff9-8w58): A delete also removes records that the caller's rows rules hide.
- [GHSA-3xcg-vw32-62fc](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-3xcg-vw32-62fc): Refusals of a write tell a caller about data that it may not read.
- [GHSA-h5qw-x7fc-5chq](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-h5qw-x7fc-5chq): A small transaction of copy or move operations can exhaust the server's memory.
- [GHSA-xw22-j4qw-9gmv](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-xw22-j4qw-9gmv): The memory change stream shows a team's superseded and retracted records to principals outside the team.
- [GHSA-wp6m-77wg-3jg2](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-wp6m-77wg-3jg2): A DL/I view shows the key that it masks.
- [GHSA-rqw2-3q7h-442x](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-rqw2-3q7h-442x): `oliviadb pitr ship` deletes files that are not its own.

### Added

- `oliviadb-cobc -x --psb PSB` builds a DL/I program into an executable that does the work of
  `oliviadb-dlirun` itself: it opens the store, schedules the PSB, calls the program and commits or backs
  out ([Run a DL/I program](docs/dli-run.md#an-executable-oliviadb-cobc-x)). The release archives
  get `liboliviadb_dli_region.a`, which it links. `-x` without `--psb` is unchanged. Refs
  OliviaDB/oliviadb#1018. It needs a Linux glibc or macOS archive: the musl (Alpine) archives carry
  no libraries.

### Fixed

- `oliviadb restore --at` no longer removes a directory that lies beside its destination and is
  named like it with the extension `.cut` (`data.cut` for `--store data.new` or `--server-dir data.new`).
- `oliviadb serve --local PATH` removes what is at `PATH` only when it is a socket, and `PATH.slots`
  only when it holds nothing but its own files. **Upgrade note**: a plain file left at `PATH` now
  stops the start; remove or move it. A socket left by a stopped server is replaced as before.
- `oliviadb bulk convert` refuses `--out` naming the `--in` file (also through a link), which it
  emptied before reading it.
- `oliviadb demo` and `oliviadb dev` refuse to overwrite files in the directory given that they did
  not write. A directory of their own works as before.
- The container image can say which tenant `OLIVIADB_DLI_PSB` and `OLIVIADB_DLI_PROGRAMS` are for:
  `OLIVIADB_DLI_TENANT`, one tenant or several. Since 0.6.11, an image with API keys of several
  tenants answered 403 to all of them. Unset, the configuration is as before. Refs
  OliviaDB/oliviadb#1072.
- A refused write (403, 409) no longer names a node that the request did not name and the
  caller may not read: the text says "a node you may not read", and `target` or `existing` that
  named it is left out.
- If a DL/I view masks a segment's key field (`MASK`), `/v1/dli`, MCP `dli_read` and the native
  protocol answer 403 for that segment and the segments below it, and refuse a tree read that reaches
  it: paths and `key` objects hold the key in clear. The server still starts and warns, naming the view
  and the segment. A view that only leaves the key out of `SENFLD` is answered as before, and the server
  says so at its start: a key left out of `SENFLD` still stands in the node's path, as DL/I returns it in the key feedback area; to withhold it, `MASK` it
  ([IMS 15.3 Application Programming](https://www.ibm.com/docs/en/SSEPH2_15.3.0/pdf/IMS_15.3_Application_Programming.pdf), "Key Feedback Area"; [Database Administration](https://www.ibm.com/docs/en/SSEPH2_15.3.0/pdf/IMS_15.3_Database_Administration.pdf), "Retrieving segments using field-level sensitivity").
- A DL/I call pattern that states a length near 2^64 is refused as over the limit; a build with overflow
  checks stopped on it.
- What one transaction costs while it runs is bounded, not only what is left to commit: all its writes, also
  those a later operation replaces, may be at most sixteen times `txn_limits.max_bytes` (64 MiB by default), the
  node values it answers (`read`, `returning`, `add`) sixteen times (64 MiB), and its `move` and `copy`
  operations rewrite at most 200000 nodes together. A transaction over `max_records` is refused at the operation
  that passes it, and a `copy`, `move` or `delete` that cannot fit is refused before the subtree is read. One
  `copy` of a large subtree works as before.
- `oliviadb-dlirun` finds a program whose `PROGRAM-ID` has a hyphen. Refs OliviaDB/oliviadb#1018.
- The memory change stream follows a record's visibility in every status.
- **A delete under `rows` rules no longer removes records the rules hide** (below the deleted
  node, or through `on delete cascade`). The whole delete is now refused with 403.
- `oliviadb pitr ship` takes as `--out` only a new or empty directory or an archive of its own: a
  baseline, a backup, a store or a directory with other files is refused and nothing in it is
  changed. It removes only pieces an interrupted ship left, and says how many. **Upgrade note**: an
  archive that holds files of yours (other than hidden ones) is refused until they are moved out;
  archives written by 0.6 go on as they are.
- A text search under a `rows` rule no longer holds the index lock while it reads documents; one
  such search delayed every other search of the server.
- `add` is refused (403) on a field that the caller's `get` grant masks or leaves out: its range
  check gave the value of such a field away, without writing it.

## [0.6.11] - 2026-12-24
<!-- status: **Patch**: DL/I path inserts, DL/I grants by tenant, nesting of agent state, limits of oliviadb serve -->

**If programs of yours insert several DL/I segments with one `ISRT` (command code `D`), check your
databases.** In every release up to 0.6.10, a path insert over three or more levels with `D` on the
first SSA only (or not on every level below the first `D`, or with a level without an SSA) answered
blank, stored the last segment marked and not marked levels only, and never stored the call's last
segment. 0.6.11 stops the damage from happening; it does not repair what is already stored.

```sh
# check (a server's data directory: --server-dir DIR; a running server: GET /v1/admin/check)
oliviadb check --store DIR --lib DIR...
# repair (offline, with --store): see what would be removed, then write the repaired copy
oliviadb check --store DIR --lib DIR... --remove-bad-paths --dry-run
oliviadb check --store DIR --lib DIR... --remove-bad-paths --out FILE
```

Damage shows as `bad-path-key`. Insert what was lost again from your source. Full steps:
[a DL/I database damaged by a path insert](https://docs.olivia-db.com/latest/runbooks/incidents/#a-dli-database-damaged-by-a-path-insert).

**Change the configuration** if you have a `dli` section and more than one tenant (grants and views name
the tenant), or run `oliviadb serve` on a listen address off loopback:
[upgrading from 0.6.10](https://docs.olivia-db.com/latest/upgrade-0.6/#from-0610-to-0611).

### Security

- [GHSA-vcqc-4372-xm2r](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-vcqc-4372-xm2r): A deeply nested agent state document can end the server and block reads of a namespace.
- [GHSA-7v37-vh5x-46mp](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-7v37-vh5x-46mp): DL/I grants and views apply to a principal name in every tenant.
- [GHSA-rw69-rg5w-964j](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-rw69-rg5w-964j): `oliviadb serve` accepts connections without authentication on any address.
- [GHSA-jp8v-8r6w-364m](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-jp8v-8r6w-364m): A 409 answer to a write names records that the caller may not read.

### Changed

- An agent state document nests at most 100 levels of objects and arrays, a `state_update` path and
  its value counted together; a write that would go beyond is refused with 422.
- `oliviadb serve` listens off loopback only with `--allow-remote-unauthenticated`, and limits the
  request line (4 MiB), the open connections (1024) and the time to a first request (60 s).
- An entry of `dli.views` and `dli.programs.grants` names the tenant; without one it grants only when
  the configuration names exactly one tenant.

### Fixed

- DL/I: a path insert inserts every level from the first `D` down; a level below it without an
  unqualified SSA gets `AJ`. No segment can be stored under a parent of the wrong type.
- A 409 of a write (`unique-index`, `referenced`) names another node only to a caller that may
  read it.
- `oliviadb check --remove-bad-paths` (offline; `--dry-run` lists) removes the segments such a path
  insert stored under the wrong parent, after writing them to the file of `--out`.
- A deeply nested agent state document stored earlier is listed as `unreadable`, can be written again
  or deleted, and `oliviadb check` names it.

## [0.6.10] - 2026-12-24
<!-- status: **Patch**: limits of SQL statement memory and of connections that have not authenticated -->

### Security

- [GHSA-53mf-hqg9-jvcr](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-53mf-hqg9-jvcr): One small SQL statement can take all memory through values built by functions.
- [GHSA-q6f7-542x-pf5v](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-q6f7-542x-pf5v): One client address without credentials can block all new SQL and Redis-protocol connections.

### Changed

- Values that SQL expressions build count against `statement_memory_bytes`; one value is at most a
  quarter of it and under 1 GiB (SQLSTATE 53200).
- The native, Redis-protocol and SQL listeners share the places of connections that have not
  authenticated yet fairly: with all of them taken, a newcomer waits for one to free itself; after 1 s
  one from an address that holds fewer takes the oldest place of the address that holds the most (at
  once if 128 newcomers already wait), and a newcomer is refused after 2 s. A limit per address is an
  option (`max_unauthenticated_per_address`, default 0: none); metric
  `oliviadb_unauthenticated_refusals_total`.

### Fixed

- SQL: `replace()` on a `character(n)` value answered NULL.
- SQL: a client that asks for TLS and is over a connection limit gets SQLSTATE 53300 after its
  start-up message; it got an SSL error. Refs OliviaDB/oliviadb#1043


## [0.6.9] - 2026-12-23
<!-- status: **Patch**: security fixes; a damaged or incomplete data directory is refused and left as it is; a DL/I unit of work over several stores is completed or undone -->

### Security

- [GHSA-qfgc-v3pj-rcww](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-qfgc-v3pj-rcww): A reload keeps a removed API key valid with OLIVIADB_AUTH=external.
- [GHSA-9433-rjvh-rpmq](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-9433-rjvh-rpmq): A damaged manifest or a missing CURRENT file could lose acknowledged data without an error.
- [GHSA-qpp7-33rg-vrjx](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-qpp7-33rg-vrjx): DL/I databases in several stores: a refused unit of work can stay half applied, and later writes can be lost.
- [GHSA-m8f6-4mr7-f638](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-m8f6-4mr7-f638): One small SQL statement can make the server allocate gigabytes of memory.
- [GHSA-frc3-fh7v-xwqw](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-frc3-fh7v-xwqw): The Redis-protocol listener reads without a bound before authentication.
- [GHSA-5h89-hjpj-qqxg](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-5h89-hjpj-qqxg): Erasing a data subject left values in the stored results of idempotency keys.
- [GHSA-3w9r-j7ch-vhv4](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-3w9r-j7ch-vhv4): audit_fail: "closed" did not stop the Redis and SQL listeners.
- [GHSA-q9hw-vfj2-22cj](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-q9hw-vfj2-22cj): Paged listings revealed keys and counts of records that a rows rule hides.
- [GHSA-vv5m-4q83-7vq9](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-vv5m-4q83-7vq9): The change stream did not require the read scope.
- [GHSA-j7ww-4x6c-4vvf](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-j7ww-4x6c-4vvf): Backup directories were readable by other local accounts.
- [GHSA-3p65-59jq-x2jf](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-3p65-59jq-x2jf): A data subject with a long key could not be erased.
- [GHSA-g6xv-v23p-843c](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-g6xv-v23p-843c): Subject erasure over MCP ran although the client answered decline or cancel.
- [GHSA-8p29-g7r9-9c7f](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-8p29-g7r9-9c7f): A rows rule with != admitted records, for reading and writing, when the compared value was absent.

### Added

- A memory limit for SQL statements (`statement_memory_bytes`, `sql_memory_bytes`; SQLSTATE 53200).
  Upgrade note: a statement that needs more than 512 MiB, or statements that together need more
  than 1 GiB, were run before and are now refused; raise the two keys where such statements are meant to run.

### Changed (damaged or incomplete data directories)

- An open verifies that the logs and tables the manifest names are there before it writes anything,
  and refuses, naming the file, when one is not.
- No new store is made in a directory that holds a store's files but no `CURRENT`.
- A server does not make a tree of its memory directory anew when one it held is missing or empty
  (`memory/TREES`); it refuses to start and names it.
- `check`, `extract`, `layouts`, `schema plan` and `check --server-dir` write nothing to the
  directory they look at.
- A bulk load starts a new write-ahead log, as a flush does.
- Retired write-ahead logs found without `RETAIN-WAL` are kept and reported; `pitr end` removes
  them.
- `pitr archive` and `pitr ship` take the records of a finished log that ends in preallocated zeros.
- The start message about a cut log end names the log and no longer says the bytes were never
  acknowledged.
- A failed log sync stays failed on the log a bulk load under log retention starts.
- `upgrade --server-dir` on a directory that does not exist exits 3.
- A data key file that is missing without a record of its erasure is now an error that names the
  file: reads of what it protects fail, a write does not make a new key in its place, and the start
  reports missing tenant and subject keys and key files that do not open. Until now such records
  could be left out or read as erased. Erased subjects read as before.
- A missing `master.key` is not created anew next to existing data.
- An erasure records itself before it removes the key file, and the next start finishes an
  interrupted one. Erasure works for every id length (ids of more than 122 bytes failed).
- A listing over a damaged block of agent memory fails instead of answering with fewer records.
- Erasing a subject works when the key of its native record is lost.
- A request refused because of a lost or damaged data key answers 503 with `retryable: false`
  (it was marked retryable, or answered 422), so clients do not send it again on their own.
- A server started on a tree of a server's data directory that was restored alone (`restore --store`) says
  where its keys go; the operations guide describes it.

### Fixed (security)

- **With `OLIVIADB_AUTH=external`, a reload reads the identities file again.** The image copied
  `auth.json` into `server.json` at start, so `SIGHUP` and `POST /v1/admin/reload` answered
  success while a key removed from the file stayed valid until the next restart. `server.json`
  now names the file (`identities_file`). If you removed a key that way, restart the server.

### Fixed

- SQL: a Bind, Parse or parameter description with more than 32,767 parameters is read and written
  with its counts unsigned, as the PostgreSQL protocol has them; a Bind whose value count is not that
  of the statement is refused with SQLSTATE 08P01. Refs OliviaDB/oliviadb#997.
- A container stopped while it made the demo bank no longer leaves half a demo that the next start
  serves: the replica is made in a directory of its own and renamed to `demo/replica` when it is
  whole. A half demo that an earlier version left is not detected: remove `demo/` from the volume
  and start again.
- The demo bank is synced once at the end of its generation, not at every unit of work, so the
  first start of the image no longer takes minutes on a disk with slow syncs.
- **A refused SQL connection gets its answer.** The listener closed with the client's start-up
  message unread, which resets the connection: the client could get a broken connection instead
  of SQLSTATE 53300 (seen on Windows and on Linux). The server now reads what the client sends,
  for at most a second, before it closes.
  The Redis-protocol listener does the same before it closes after an error reply.

### Added

- `identities_file` in the server configuration: a file with `api_keys` and/or `jwt`, read at
  start and at every reload. A member given both there and in the configuration is refused.
- A reload that finds a changed `jwt` block answers `"restart_needed": ["jwt"]`.

### Changed

- Subject erasure over MCP 2026-07-28 runs only when the repeated request answers the elicitation with
  `accept`: a `decline`, a `cancel` or no answer erases nothing. The native aggregates' erase refuses a repeat
  with `confirm: false` or `inputResponses`. Refs OliviaDB/oliviadb#993.
- The Redis listener closes a connection that has not authenticated within `handshake_timeout_ms`, takes at
  most 100 such connections, small commands before authentication and at most 64 KiB a line and 8 MiB a
  command after it, and answers a refused credential after the same growing wait as HTTP.
- The stored results of an idempotency key are sealed under the keys of the data subjects the transaction
  touched. After an erasure a repeat under the key still answers 200 (the request was committed and is not
  run again), with `"erased": true`, `"results_omitted": true`, `"request_compared": false` and results without
  values. Answers stored by earlier versions lose their values at the next
  erasure, and expired records are deleted by maintenance.
- `audit_fail: "closed"` holds for the Redis and SQL listeners as it does for HTTP.
- The change stream (`/v1/changes`, both protocols) requires the `read` scope.
- Backup directories and the DL/I PITR baseline are created with mode 0700, whatever the umask.
- Under a `rows` rule, `next`, `count`, `scanned`, `limit` and `each` go by the nodes the rule admits.
- A `rows` rule with `!=` admits no node when the field or the caller's attribute is absent.

### Fixed

- DL/I: after a failed write during a commit that spans several stores, `oliviadb unfreeze` now
  completes or undoes the unit of work in every store before it lifts the freeze, and reads show
  the data as before the unit until then. Grouped segments stay in place across a reopen.
- DL/I: recovery of a unit of work of several stores no longer puts old values back over records
  written after it; `oliviadb check` reports the unit (`unit-not-backed-out`).
- DL/I: a commit point is no longer answered "backed out" when a restart could show it committed.
  A failed log sync at the commit is answered "outcome unknown" (504 `outcome-unknown`, SQLSTATE
  40003; the C ABI's sync and term answer LOST), and a failure after the commit is durable answers
  success.
- Change stream of agent memory: every record has its own position (`mem_V_I` inside a commit
  of several records), so resuming after any record gives the rest; with replication the
  position waits for what the standby does not hold yet. Positions of earlier releases are
  still accepted.
- Change stream over server-sent events: a reader that is behind gets the next batch at once
  instead of at the next write or keep-alive.
- A write of agent memory, agent state or native data waits for, and reports when the standby
  does not confirm it, its own version, not that of a write that committed just after it.

## [0.6.8] - 2026-12-23
<!-- status: **Patch**: an acknowledged DL/I commit could be lost in a power cut; security fixes; input that was accepted and lost data is refused; restore verifies a backup -->

Upgrade recommended for everybody.
It fixes a durability defect, security defects and inputs that were accepted and lost data.
[Upgrade notes](https://docs.olivia-db.com/latest/upgrade-0.6/#from-067-to-068).

### Fixed (durability)

- A power loss could lose an acknowledged commit. **Who is affected:** DL/I programs that commit through the
  DL/I library or the DL/I server (group commit), on 0.2.0 to 0.6.7: the first such commit after a start,
  when that commit itself filled the memtable. A process kill lost nothing; a power cut could. The
  write-ahead log is now synced before the next log starts. A log that a start refuses for a hole names its
  file and the page of the operations guide with the way on. **What to do:** upgrade; there is nothing to
  convert.

### Fixed (inputs that were accepted and lost data)

- Erasure: a file system error while looking for the key file was taken as "there is no key". The erasure
  now fails with the error.
- State delete with `prefix: true` and no `namespace` deleted every document of the caller. It is refused
  now; `[]` says "everything of mine". A state call without a `namespace` stays a call on the root
  namespace, and the published schemas say so (optional, default `[]`).
- State delete with `prefix: true` and a `key` dropped the key and deleted the whole subtree. Refused now.
- `POST /v1/txn` ignored a member it does not take, so a misspelled `idempotency_key` was dropped and a
  repeat wrote again. The member is refused by name and nothing is written.
- A confirmed subject erasure ran although the call said `confirm: false`.
- See [requests that are refused now](docs/upgrade-0.6.md#068-requests-that-are-refused-now).

### Changed (container image credentials)

- `OLIVIADB_ADMIN_KEY=false`, `no` or `off` (in any spelling) means no operator key, as `0` and an empty
  value do; the start says so. `true`, `yes` and `on` stay refused.
- A key or SQL password shorter than 16 characters starts with a warning. 0.7.0 refuses short API and
  operator keys.

### Changed (proposals)

- Proposals follow the row rules of the user: listing, reading, withdrawing, approving and rejecting a
  proposal judge the records it touches as a read of them would, and answer 404 for one that is hidden.

### Fixed (documentation examples)

- Documentation examples no longer pipe an `oliviadb` command into another one (`restore ... | tail -1`):
  under `sh -eu` the pipe hid a failing exit status. The documentation's test refuses such a line.

### Fixed (embedded: stores opened at the same time)

- Opening embedded stores in parallel (threads, or test processes side by side) could fail with an error
  about `FORMAT`: the cleanup of left-behind temporary stores took a store that was being created. It now
  removes only a store whose owner is gone. A directory left by 0.6.3 or older that is not empty stays in
  the temporary directory. In 0.6.4 to 0.6.7, in the Rust crate and the Python, JavaScript and Java
  embedded packages.

### Fixed (malformed input)

- Text with characters outside ASCII where a timestamp, hexadecimal bytes, an API key's `sha256` or an SQL `AS OF`
  time is expected is refused like any other malformed text.
- A Mem0 `timestamp` outside the years 1 to 9999 is refused.
- A reload of the API keys or of the TLS certificate that fails does not stop later reloads.

### Security

- SQL (the listener and `memory_query`): limits on joins and tables of one statement (128, SQLSTATE 54001), on the columns of a result (32767, what the protocol counts; 54011) and on parameters (65535, 54000).
- SQL: the statement time (`timeout_ms`, `statement_timeout`) also covers evaluation, and is one time for the statement and its subqueries.
- The SQL nesting repair listed under 0.6.7 (a statement nested deeper than 128 levels is refused) is the
  fix of [GHSA-8vg9-gxcm-32mr](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-8vg9-gxcm-32mr).
- Advisories for this release:
  - [GHSA-xh3v-428f-jhx3](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-xh3v-428f-jhx3): a long list of joins can end the server.
  - [GHSA-6p8h-h82h-2cmf](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-6p8h-h82h-2cmf): the statement time limit does not cover expression evaluation.
  - [GHSA-77mc-q3xq-8hvg](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-77mc-q3xq-8hvg): proposals did not follow the row rules between users of one agent.
  - [GHSA-gc6f-8277-mmrx](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-gc6f-8277-mmrx): malformed text with multi-byte characters, and a removed API key after a failed reload.
  - [GHSA-72p6-x3rp-w893](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-72p6-x3rp-w893): an acknowledged DL/I commit can be lost in a power cut.

### Fixed (SQL: settings of oliviadb-server)

- `oliviadb-server` refused `max_connections`, `max_connections_per_address`, `auth_timeout_ms` and
  `idle_timeout_ms` in its `sql` section, and `scan_rows` and `timeout_ms` of a user, as unknown keys,
  and did not start; the SQL page documents them. They are accepted; the page also describes `profile`.
  Refs OliviaDB/oliviadb#963

### Fixed (high-availability listener)

- A node of a pair could answer reads with old data after the other node had taken over (it lost its witness and kept its lease's last state). The listener of a pair now asks its node before an answer leaves, before each event of a change stream and after a SQL read, and refuses (`503`; `504 outcome-unknown` for a request that may have written; the connection is closed). The single server is not changed. The rule and its limits: docs/ha.md, "When a node answers". Needs the matching OliviaDB Enterprise HA node.
- The standby's `503` closes its connection, so that the next try can reach the other node behind a balancer.

### Fixed (restore, damaged files, paths and deletes)

- `restore` now verifies a backup before it writes: `BACKUP.json` lists every file with length and SHA-256, a difference is exit 3 and leaves no target; each restored store's last version and entry count are compared with the backup's; a master key other than the backup's is named by fingerprint. Point-in-time baselines list their files the same way. New: `restore --verify-only`, `--accept-incomplete`. Upgrade note: a restore that 0.6.7 accepted may now be refused; backups made by 0.6.7 or earlier cannot be verified fully (docs/operations.md, "Backups made by 0.6.7 or earlier").
- A log or manifest cut or damaged after an orderly stop was taken for a torn write: `check` said clean and the server started without the data. The stop now records what the trees hold; `check --server-dir` and the start refuse and name the file. A manifest with no complete record is refused by every open. See docs/operations.md, "A log or manifest damaged after an orderly stop" Upgrade note: a store that was damaged unnoticed before may be refused at the first start that follows an orderly stop of this version; the message names the file and the ways on (restore, or open what is left). (Refs OliviaDB/oliviadb#960).
- An aggregate path with an empty segment was trimmed, so `DELETE /v1/aggregates/Customer/c1/` (an empty child id) deleted the customer and its records. It is now 422 on every aggregate route, in transactions, Redis keys and native-protocol paths. Upgrade note: remove trailing and doubled slashes your client adds; one leading slash is still accepted, as before.
- Mem0 route `DELETE /v1/memories/`: an unknown filter (`run_idx`) was ignored and all of the user's memories were deleted. It is now 400. Upgrade note: only `user_id`, `agent_id`, `app_id`, `run_id`, `org_id` and `project_id` are accepted.
- `oliviadb load --replace` with an extract holding no segment emptied the database with exit 0. It now exits 3; upgrade note: add `--allow-empty` where emptying is meant.
- After a failed fsync, a restart or `unfreeze` no longer trusts what it reads back: `CURRENT`, the manifest, the replayed logs and the newest segment of the HA log are written anew before they are used. Before, a later power loss could leave the store refusing to open, or without files the manifest still named. A master key whose first write could not be synced is removed, and a change-capture file is cut back after a failed sync. See docs/operations.md, "What a restart may trust". Note for this upgrade: opening a store now needs free space for one copy of its largest log or manifest; on a full disk the server does not start and names the file and the bytes (earlier versions of the same patch line started there). Free the space and start again.

### Changed (SQL: read-only transactions)

- SQL: read-only transactions are honoured in every form PostgreSQL has (`BEGIN`, `START TRANSACTION`, `SET TRANSACTION`, `SET SESSION CHARACTERISTICS`, `default_transaction_read_only`, the `options` of a connection): a write is 25006. `ROLLBACK TO SAVEPOINT` is refused where it would have to undo a write. What is not provided (a stronger isolation level, an unknown parameter) is taken with a WARNING and will be refused in 0.7.0 (docs/sql.md, "Settings and transaction modes"; docs/upgrade-0.6.md).

### Fixed (keys)

- A new master key or subject key could be lost, with everything sealed under it, by a power loss before its directory reached the disk; and a key file that could not be read for a moment was replaced by a new key. Key names are now synced in their directories before the key is used, and only a missing key is created (OliviaDB/oliviadb#881).

### Fixed (typed code: a model with a changed key)

- Rust code generated by `oliviadb codegen` wrote to the record `path` names after a key field of the
  model had been changed; Python, Java and TypeScript already refused that. `node()` now gives a
  handle that refuses every request and names the path and the key (with the Rust client 0.6.8). A
  `path` that the program takes from another record with the same last key is not noticed (0.7.0
  refuses it). Refs OliviaDB/oliviadb#557

### Fixed (licence files in packages)

- Every crate carries `LICENSE` and `NOTICE`. Refs OliviaDB/oliviadb#953

### Fixed (minimum versions in the docs)

- The docs name the minimum versions of the clients as the packages declare them: Node.js 22.18 and
  Rust 1.88. Refs OliviaDB/oliviadb#955

### Upgrade note: `migrate --allow-breaking` refuses changes that stored data does not follow

A step with a changed key or type, a removed node type or another data change is now refused (exit code 2,
nothing recorded) where the store holds nodes of what it changes; releases up to 0.6.7 recorded it and the
server then did not start. A removed or renamed field that a profile grants is still applied. **A script
that ran such a step with `--allow-breaking` now stops at it**: write the step so that stored nodes keep
their keys, types and node types (add the new field, copy with a data step, remove the old one later;
docs/migrations.md).

### Fixed (durability of new files)

- A power loss right after `oliviadb pitr ship --out NEW` or `bulk export --out NEW` could lose the whole
  new directory, and `bulk convert` reported its output complete without syncing it. The parent directory
  and the file are now synced, and a failed directory sync is an error. The clean-shutdown marker is
  synced when written and when removed, so a crash is not taken for an orderly stop. No store data was at
  risk. Refs OliviaDB/oliviadb#868

- `pitr begin` (and a baseline taken online) did not sync the format mark it copies into the baseline, so a power loss could leave it empty (OliviaDB/oliviadb#881).

### Fixed (install docs)

- cosign 2.5 and slsa-verifier 2.7 are the oldest versions that verify a release, Homebrew 7 needs
  `brew trust` for the tap's formula, and the Docker quick start waits for the first start before it
  reads the keys. Refs OliviaDB/oliviadb#948

### Fixed (audit log)

- A request with an ordinary OIDC token (`client_id` or `azp` plus `sub`) was logged with `"user": null`:
  the log named the application and not the user. `user` is now the token's `sub` whenever it differs
  from the principal. Access is unchanged. Refs OliviaDB/oliviadb#949

### Fixed (change stream)

- `GET /v1/changes` and the native protocol: an unknown name and an `agg_`/`mem_` position newer than
  the newest committed version answered an empty stream or an unrelated error. Both are refused now
  (422 naming what is streamed; 400 `position-ahead` naming the newest position). **On upgrade:** a
  consumer whose stored position is ahead of the server (after a restore) gets an error instead of
  silence. Refs OliviaDB/oliviadb#914

### Fixed (DL/I text)

- A key or search value with a character the data's code page cannot hold (IBM037 and ISO-8859-1
  hold U+0000 to U+00FF) answered "not found" or no rows over HTTP and SQL, and a write was refused
  without saying which character. Reads by key and writes are now refused naming field, character
  and code page (HTTP 422, SQLSTATE 22P05). The server never replaced a character. **An
  application that sent such text gets an error where it got "not found" or no rows**: check the
  input before the call, or keep such text in data that is not in the DL/I code page. Refs
  OliviaDB/oliviadb#938

### Fixed (schema fmt)

- `oliviadb schema fmt --write` removed every `//` comment of the file without a word. It now
  refuses such a file (exit code 2, naming the line), as the language server does; without
  `--write` it says on standard error that comments are not shown. Keeping comments is planned for
  0.7.0. Refs OliviaDB/oliviadb#918

### Fixed (container image variables)

- The image took `OLIVIADB_NATIVE=true` as off and `OLIVIADB_HTTP_LIMITS=0` as the default limits
  without a word, and `OLIVIADB_DEMO=false` as on; other refusals named configuration members. Every
  switch and number is now checked and a refusal names the variable; `OLIVIADB_HTTP_LIMITS=0` turns
  the limits off and `OLIVIADB_ADMIN_KEY=0` makes no key (it made the key `0`). A string variable with a
  quote, a backslash or a control character was copied into `server.json` as it is and could add members
  to the key's entry: it is refused. **A container with such a value now stops at its start.** Refs OliviaDB/oliviadb#915

### Fixed (arguments of another type)

- Agent state and memory: an argument of another type or out of its declared range was taken as
  not given: a `ttl_ms` given as text kept the document for ever, `ttl_ms: 0` wrote it expired, an
  `expected_version` that was no number made the write unconditional, a `limit` as text gave the
  default. HTTP and MCP now refuse it (422, naming the member), and so do the Mem0-compatible
  routes (400). **A client that sent such a value gets an error where it got a 200**: send numbers
  as numbers and booleans as booleans. Refs OliviaDB/oliviadb#927

### Fixed (state search filters)

- `state_search` with an unknown filter operator, an operand of the wrong type or a mixed operator
  object answered 200 with no items. It is now refused (422) naming the operator, and the operators
  are documented (docs/mcp.md, "Searching agent state"). **A client that sent such a filter gets an
  error where it got an empty result.** Refs OliviaDB/oliviadb#928

### Fixed (shared facts)

- Agent memory: a private value of an attribute took the team's or the tenant's value out of
  `memory.facts` (SQL). The view now has one row per scope, told apart by `visibility`, so counts
  over it change. `memory_search` keeps showing the most specific value and takes `alternatives`,
  as recall does. Refs OliviaDB/oliviadb#931

### Fixed (schema steps and schema plan)

- A schema step recorded with `migrate --allow-breaking` left the server unable to start with any schema
  file. The server, `migrate`, `schema plan` and `schema apply` now make one judgement against the same
  deployed schema; a store already in that state starts again (docs/migrations.md). `schema plan --against`
  refuses a version older than the deployed one. Refs OliviaDB/oliviadb#917.
- `schema plan --against STORE` said "plan accepted" for an index that becomes `unique` over records that
  share a value, and the server then refused to start. The plan reads the values and refuses, naming the two
  records; a plan against a schema file says that it did not check.

### Upgrade note: a request with a time the server did not understand is now refused

Releases up to 0.6.7 answered some of these with the present state, or with nothing, and a 200:
a `valid_at` or `known_at` of recall that was not a number; a `known_at` in milliseconds or as a
date on search, query and read; a `valid_from` of a fact that was not a number (the fact was
written as holding from now); a date or other text as `min_ts`; a day the calendar does not have
(`2026-02-31`, read as 3 March). Now a time is read as such or the request is 422 naming the
member (the Mem0-compatible routes: 400 for a `timestamp`, `expiration_date`, `start_date` or
`end_date` of another type or form). **If an application stored facts with a `valid_from` given
as text, their valid time is the moment they were written: look for it and write them again.**

### Fixed (DL/I data and copybooks)

- SQL over DL/I data: two columns over the same bytes (a DBD `FIELD` over a copybook item) no longer lose a value without a word: different values are refused (`22000`), one of the two is enough for `INSERT`, and `SET` of a key column to the value it has is accepted. Refs OliviaDB/oliviadb#961
- Docs: the upgrade page says that zoned keys the Java mapping of 0.6.6 and earlier wrote in an ASCII runtime are not found until rewritten, and that this rewrite comes before the one for binary numbers. Refs OliviaDB/oliviadb#891
- DL/I copybooks: a number with `SIGN ... SEPARATE` is still mapped as text, and a warning now names it. Refs OliviaDB/oliviadb#965
- DL/I copybooks: `SIGN LEADING` on a group or the record is refused only where a signed DISPLAY item is under it, and the message says what to do. Refs OliviaDB/oliviadb#893
- DL/I copybooks: `SYNCHRONIZED` on the level-01 record is named in a warning with the items it moves (the mapping lays them out as Enterprise COBOL does; GnuCOBOL ignores the clause there), and no longer adds slack bytes before a group. The warning on 8-byte `SYNCHRONIZED` binary names the item; a record longer than `BYTES=` is refused with its warnings; a level-77 entry before the record is not taken for a second record. Refs OliviaDB/oliviadb#895
- DL/I copybooks: `COPY ... REPLACING` with several operands is one pass over the member's text, as in COBOL: what one operand put there is not replaced again, and nothing matches inside a literal. Before, the layout could differ from the program's without an error. Refs OliviaDB/oliviadb#964

### Fixed (agent memory: times)

- Agent memory: `valid_at` and `known_at` of recall take the same forms as those of search (ms,
  `2026-05-08`, `2026-05-08T14:30:00Z`), and a `known_at` in ms or as a date is read as the
  transaction time of that moment on recall, search, query and read; before, recall ignored a date
  and answered the present, and search and query answered nothing. `valid_from` of a fact takes
  the same forms. Anything else is refused. A time may carry a fraction of a second and an offset (RFC 3339), as `toISOString`
  writes it. Refs OliviaDB/oliviadb#926

### Fixed (Linux: the oldest glibc)

- The Linux glibc archives, and the Java and Python libraries made from them, need glibc 2.28 instead of
  2.38: the server, `oliviadb-mcp`, `oliviadb-sql-server`, the embedded engine and the JNI libraries did not
  load on RHEL 9, Ubuntu 22.04, Debian 12 or Amazon Linux 2023. A release checks every file of the archives
  and runs them on these four before it publishes. Refs OliviaDB/oliviadb#943

### Changed (high availability)

- High availability: a node that is primary and does not serve yet says why in the 503 of a request and of `/readyz`, instead of "this node is not the primary". The HA guide says what to do when a node is lost.

## [0.6.7] - 2026-12-22
<!-- status: **Patch**: a DL/I call that left SSAs out could change another database record; a deeply nested SQL statement could end the server; new indexes cover existing data -->

### Upgrade note: DL/I calls that could reach another database record, check your data

**A program that never uses command code `U` or `V` is affected only by a call that leaves out the SSAs
of two or more levels from the root down (its first SSA is for a segment on level 3 or lower) while the
current position reached only part of those levels** (the root only, or another branch under it). Releases
up to 0.6.6 then searched from the start of the database: an `ISRT` could put the segment into another
database record, and a Get could return a segment of another record, which a following `DLET` or `REPL`
changed. No status code. This holds for CALL and `EXEC DLI` programs, in process and through the server,
and for every release from 0.1.0 up to and including 0.6.6.

**How to find out whether your program is concerned.** In the source, look for `ISRT` and Get calls whose
SSA list starts on the third level or lower: a `CALL 'CBLTDLI'` whose first SSA names neither the root nor
a child of the root, or an `EXEC DLI` whose first `SEGMENT` does. Such a call is concerned when, at that
point, the position reaches the root but not the whole path above that first segment. For a database
`CUSTOMER > ACCOUNT > TXN > NOTE`:

```cobol
*    Concerned: only the customer is positioned; CUSTOMER and ACCOUNT are left out.
     CALL 'CBLTDLI' USING GU   DB-PCB IO-AREA CUSTOMER-SSA.
     CALL 'CBLTDLI' USING ISRT DB-PCB IO-AREA TXN-SSA NOTE-SSA.

*    Workaround, on every release: an SSA for every level from the root.
     CALL 'CBLTDLI' USING ISRT DB-PCB IO-AREA CUSTOMER-SSA ACCOUNT-SSA
                                               TXN-SSA NOTE-SSA.
```

`CUSTOMER-SSA` qualifies on the customer's key; `ACCOUNT-SSA` and `TXN-SSA` are unqualified or qualified
as the program means them.

With `U` or `V`, releases up to 0.6.6 also did the following, all without a status (each was run on 0.6.5
and 0.6.6):

1. **A Get (GU, GN and their hold forms) with a qualified SSA naming another segment than the position is
   on, and `U` or `V` on a lower level**, returned a segment under the position, not under the segment
   named. A `GHU` followed by `DLET` or `REPL` changed or deleted a segment of another database record.
2. An `ISRT` with `U` on a level that had no position threw away the positions of the levels above it: the
   segment went into another record. Refs OliviaDB/oliviadb#911
3. `U` together with `F` or `L` on a parent SSA kept the position, although IMS disregards `U` there: an
   `ISRT` or a Get used that occurrence instead of the first or the last.

**What to do:** check the segments that such calls inserted, replaced or deleted. Until the upgrade, give
an SSA for every level from the root and use no `U` or `V`; for an insert you can also read down to the
parent (`GU`, `GNP`) and then `ISRT` with the segment's own SSA alone.

### Upgrade note: generate every mapping and code made from copybooks again

**Everybody who generated a mapping file or code with `oliviadb codegen` from copybooks: generate it
again with 0.6.7 and compare with what you have (`git diff` of the generated files shows whether an
offset or a length changed). If one changed, data written through the old mapping or code is suspect:
check it.** What was wrong before: a `USAGE` or `SIGN` clause on a group was not applied to the items
under it; `SYNCHRONIZED` on a level-01 group was ignored; a tab in a copybook counted as one column; a
word continued on the next line got a blank inside it; `COPY REPLACING ==...==` with other blanks than the
copybook's replaced nothing; a free-format copybook starting at `01` in column 1 could be read under a
second `01`; `PICTURE P` was ignored in the value; `SIGN LEADING` without `SEPARATE` was treated as a
trailing sign.

**Announced for 0.7.0:** a copybook shorter than its segment's `BYTES=` fails `oliviadb codegen` unless
its entry in the copybook map says `"shorter": true`. In 0.6.7 it is a warning.

### Upgrade note: binary numbers written by the Java mapping in `ascii-le`

With the Java mapping in `Runtime.ASCII_LE` on `COMP`, `COMP-4` or `BINARY` fields: releases up to
0.6.6 wrote them big-endian, and from 0.6.7 they are read little-endian. Rewrite the records Java
wrote, once ([how](docs/upgrade-0.6.md)). Refs OliviaDB/oliviadb#891

### Security

Advisory: [GHSA-8vg9-gxcm-32mr](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-8vg9-gxcm-32mr)
(a deeply nested SQL statement can end the server).

- SQL (listener and `memory_query`): a statement nested deeper than 128 levels (a subquery counts four),
  or with more than 1,000 operators other than `AND` and `OR` chained in one expression, is refused with
  SQLSTATE `54001`.
  Before, such a statement could overflow the stack and end the server. Long `AND`, `OR` and `IN` lists
  are not limited, and an `OR` list on one column is read in linear time.
- SQL: `- - - 1` and `1 + 1 + 1 ...` no longer take twice the time with every further operator.

### Fixed

- Kubernetes, GKE, EKS and OpenShift pages: the resources of the documented install are named `oliviadb`,
  `oliviadb-0` and `data-oliviadb-0`; the pages said `oliviadb-oliviadb`, so their commands after the
  install failed. The chart is unchanged. Refs OliviaDB/oliviadb#937
- `check`, `extract`, `backup`, `layouts` and `schema plan` refuse a `--store` that does not exist or
  holds no store (exit 3, the path named) and create nothing; they made an empty store that passed the
  check or extracted no segment. `schema apply` no longer leaves `memory/` in an empty directory it
  refuses, `migrate --dry-run` creates no store, and a directory that cannot be made says that it does not
  exist. `extract --out -` and `layouts ... --out -` write to standard output. Refs OliviaDB/oliviadb#912
- Agent PSBs: the example on the agent data access page compiles (its `ROWS` line ran into column 72), and
  a parse error names column 72 and the line that continues. Refs OliviaDB/oliviadb#913
- DL/I: each level of a call keeps the position it has; a level without one no longer drops the positions
  of the levels above it (`ISRT` and `GU` with SSAs left out, `ISRT` with `U`), `U` and `V` have no effect
  under a qualification that names another segment, and `U` is disregarded with `F` or `L` (see the upgrade
  note above). One result changes where nothing was lost before: a `GU` with an unqualified SSA without a
  command code above a `U` level that has no position now starts at the first segment, as an unqualified SSA
  does; it stayed on the record of the position. The changed cases follow the IMS 15.5 manuals ("U command
  code", "V command code", "ISRT call", "GU/GHU call"). Refs OliviaDB/oliviadb#911
- An index that a new schema version added to an aggregate with data held only what was written afterwards: lookups missed the older records, and a `unique` index accepted a value an older record had (ordinary and `unique` indexes, releases up to 0.6.6). It is now built from the stored records, and a new `unique` index is refused over duplicates, naming the two records. On upgrade the server checks existing indexes in the background and adds what is missing; two records that already share a value of a `unique` index take no lookup away and are reported by `/v1/admin/check`, `/v1/admin/stats` and the log until you resolve them. [How to tell whether your store was affected](docs/indexes.md#an-index-added-by-an-earlier-release). Refs OliviaDB/oliviadb#887
- An index redefined under the same name (also `async`), or removed (not `async`) and added back, kept its old entries (releases up to 0.6.6): lookups returned records that do not match, and a `unique` index refused a free value with 409. On upgrade the server removes them in the background, and an entry whose record no longer has the value refuses no write meanwhile. [Which stores, and what to check](docs/upgrade-0.6.md#067-secondary-indexes-of-a-schema-you-changed). Refs OliviaDB/oliviadb#887
- An `index: "async"` index with nothing to build (no stored node of its type), or one with no writes for longer than the history window, is not built again, so its lookups do not answer 503 `index-building`. Refs OliviaDB/oliviadb#887
- Benchmark range queries (`oliviadb-bench` and `oliviadb-server`'s `probe_dossier_stages`) no longer append a twin ordinal (`~ffffffff`) to `Txn`'s `after` cursor now that `bench/bench.olv` declares `Txn` as `unique`. Refs OliviaDB/oliviadb#247
- Storage readers: opening a table file refuses a footer block count or index-partition block span that exceeds what can fit in the file or partition before reserving memory, and WAL and manifest decoders check record op and edit counts against the payload length before reserving memory.
- DL/I copybook mapping of the server, ASCII runtimes: a negative zoned decimal (`PIC S9(n)`, stored by GnuCOBOL with `X'7n'` in the last byte) was answered as hex (`x:...`) over HTTP and as NULL in SQL, and an SQL write of a negative value was refused. Refs OliviaDB/oliviadb#891
- Agent state, memory and native aggregates: on a tree filled by a snapshot or a bulk load (a standby
  seeded and then promoted), a refused write could wait for ever, using a processor, instead of answering.
  The wait now ends; a log sync that cannot cover what a caller waits for is an error, which a client
  sees as a retryable failure or an unknown outcome, never as a conflict. No released version has the
  waiting that looped.
- Storage engine: the sync handle that group commit takes follows the new log after a bulk load under
  WAL retention. No released path was affected.
- Agent state, memory, native aggregates and DL/I: a refusal decided on committed but not yet durable data (such as `state_put` / `StateTx::put` / `append` / `put_many` `409 Conflict` with `expected_revision`, `memory_assert` `expected_version` conflicts, `memory_remember` `step_id` conflicts, native aggregate `409`/`412` refusals for `exists`, `unique-index`, `if_version`, `If-Match`, `where` and `after` across HTTP, native protocol and MCP, and DL/I group-commit duplicate-key `ISRT` `II`) now waits without holding the tree lock until the conflicting commit is durable and readable, so a read starting after the refusal observes at least the reported revision or state. A failed log sync now surfaces as a failed-write error rather than a conflict about a commit that may not survive. Refs OliviaDB/oliviadb#888
- `oliviadb codegen` refuses a copybook item with `SIGN IS LEADING` without `SEPARATE`, naming it: the mapping would write its sign in the last byte, which COBOL reads as another number. Mapping files made earlier are served as before; see the DL/I codegen page. Refs OliviaDB/oliviadb#893, OliviaDB/oliviadb#894
- `oliviadb codegen` compares the copybook record with the segment's `BYTES=`: longer is an error; shorter is a warning with both numbers (`"shorter": true` in the copybook map says it is intended; an error from 0.7.0). The server warns at start for a mapping made from a shorter copybook. Refs OliviaDB/oliviadb#895
- `oliviadb codegen` names what it did not honour: it refuses `PROCEDURE-POINTER`, `PICTURE P` in a numeric item, anything after an `OCCURS DEPENDING ON` table, `REPLACING` pseudo-text that spans lines, and `JUSTIFIED` in a segment a PCB may write; it warns of what compilers lay out differently (pointers, `COMP-5` of 1 or 2 digits, `SYNCHRONIZED` 8-byte binary) and of `BLANK WHEN ZERO` on numeric items. It applies a level-01 group's `SYNCHRONIZED`, expands tabs, joins a continued word without a blank and matches pseudo-text whatever its blanks. Layouts are checked against GnuCOBOL's (`tools/copybook_oracle.py`). Refs OliviaDB/oliviadb#895
- `oliviadb codegen` applies a group's `USAGE` and `SIGN` clauses to the items under it (see the upgrade note above). Refs OliviaDB/oliviadb#895

## [0.6.6] - 2026-12-22

A patch release.

**Everybody should upgrade.** In every version up to and including 0.6.5, a power loss or an
operating-system crash (not a crash or a kill of the server process alone) can leave a store that no
longer opens: it fails with `No such file or directory`. Upgrading prevents this; it does not repair
a store already damaged this way, which must be restored from a backup. Also fixed: after a killed
process, records recovered from the log were served before they were synced, so a later power loss
could take back what a client had read.

**If you have DL/I programs that `ISRT` with command code `U` or `V`**, check your data: when the
current parent was not the first one of its type, the segment could be inserted under the first one,
without an error. This too affects every version up to and including 0.6.5: `U` or `V` on a parent's
SSA, also with a qualified higher level (what `EXEC DLI ... CURRENT` below a `WHERE` produces), `V`
on the inserted segment itself, and a position held only on the upper levels. Check where those
segments are; upgrading does not move them.

**If you have `EXEC DLI` programs** translated by `oliviadb-cobc` or `oliviadb-dlipp`, rebuild them
after upgrading: a program ended by an error status kept its changes.

**On macOS**, `oliviadb-dlirun` of the 0.6.5 archive could not run a COBOL module.

The storage format does not change ([upgrading from 0.6.5](docs/upgrade-0.6.md#from-065-to-066)).
The durability fix has no measurable cost: in 12 paired runs on a busy machine the median was 49.5
commits/s before and 51.0 after, p99 49.9 ms and 49.1 ms. The client libraries are released as
0.6.6 with no functional change.

### Known problems

- **An index added to existing data misses the older records.** An ordinary or `unique` index that a new schema version adds to an aggregate with data holds only what is written afterwards: a lookup does not find the older records, and a `unique` index accepts a value an older record has. An index that is in the schema from the start is complete; a non-unique one added later can be declared `async`, which is built from the existing data. **A redefined or re-added index returns wrong records:** an index whose definition changes under the same name (also from `async` to `async`, so `async` does not help here), and an ordinary or `unique` index removed in one schema version and added back in a later one, keep the old entries. A lookup returns records that no longer match and misses records that do, and a `unique` index refuses a free value. Workaround: give the new definition a new index name. Fixed in 0.6.7. [#887](https://github.com/OliviaDB/oliviadb/issues/887)
- **Agent state: a read right after a revision conflict can return an older revision** than the conflict names, for some milliseconds. No written data is lost and no write is accepted that should be refused: wait a little, longer each time, before the next try after a 409. [#888](https://github.com/OliviaDB/oliviadb/issues/888)
- **DL/I copybook mapping: `USAGE` or `SIGN` written on a group item is not applied to its items.** Offsets in the generated mapping and code are wrong, so reads return wrong values and writes change the wrong bytes, without an error. Until then, write the clause on each elementary item. Fixed in 0.6.7. [#895](https://github.com/OliviaDB/oliviadb/issues/895)
- **DL/I copybook mapping: zoned decimal fields fail in the ASCII runtimes** (`ASCII_BE`, `ASCII_LE`) in the Java library and the server mapping; in `ASCII_LE` the Java mapping also reads and writes binary fields in the wrong byte order. EBCDIC runtimes are not affected. Fixed in 0.6.7. [#891](https://github.com/OliviaDB/oliviadb/issues/891)
- **DL/I copybook mapping: `SIGN IS LEADING` without `SEPARATE` is taken as trailing**, and writes through the numeric mapping store another value. 0.6.7 refuses such a copybook with a message; support is planned for 0.7.0. [#893](https://github.com/OliviaDB/oliviadb/issues/893)
- **DL/I: a call can reach another database record, without a status code.** Check your data. Affected: every release from 0.1.0 up to and including 0.6.6; fixed in 0.6.7 ([#911](https://github.com/OliviaDB/oliviadb/issues/911)).
  - **Programs that use no command code `U` or `V`** are affected only by an `ISRT` or Get whose SSAs leave out two or more levels from the root down (the first SSA is for a segment on level 3 or lower) while the position reaches only part of those levels. Such a call searches from the start of the database: an `ISRT` can put the segment into another record, and a `GHU` with a following `DLET` or `REPL` can change a segment of another record. Look in the source for calls whose first SSA names neither the root nor a child of the root (in `EXEC DLI`: the first `SEGMENT`). With `CUSTOMER > ACCOUNT > TXN > NOTE`, after `GU` of a customer:
    ```cobol
    *    Concerned: CUSTOMER and ACCOUNT are left out.
         CALL 'CBLTDLI' USING ISRT DB-PCB IO-AREA TXN-SSA NOTE-SSA.
    *    Workaround: an SSA for every level from the root.
         CALL 'CBLTDLI' USING ISRT DB-PCB IO-AREA CUSTOMER-SSA ACCOUNT-SSA
                                                   TXN-SSA NOTE-SSA.
    ```
  - **With `U` or `V`** the same happens also: on a Get with a qualified SSA naming another segment than the position is on and `U` or `V` below it (then `DLET` or `REPL` changes another record); on an `ISRT` with `U` on a level that has no position; and with `U` next to `F` or `L` on a parent. Workaround: give an SSA for every level from the root and use no `U` or `V`.

### Fixed

- DL/I: ISRT with command code `U` or `V` on a parent's SSA inserts under the segment the position is on; it inserted, without an error, under the first segment of that type (under the first of several parents without a unique sequence field). This also holds when a higher level is qualified (`EXEC DLI ... CURRENT` below a `WHERE`), when `V` is on the inserted segment, and when only the upper levels have a position. A level without a position, and a position on another database record than a qualification names, are not errors: the first occurrence is taken. Silent; affected: every release up to and including 0.6.5.
- A `pitr_archive` directory written with `..` after directories that do not exist yet could be accepted although it lies inside the server directory; on Windows the same held for any `..` path. It is now refused at start.
- **Data loss after a power loss or a kernel crash** (not after a crash of the server process alone, where the operating system still holds the writes). Affected: every release up to and including 0.6.5 (checked against the 0.6.5 code). Files the engine had synced were not all synced in their directory, and a file's sync does not make its name durable ("an explicit fsync() on a file descriptor for the directory is also needed", [fsync(2)](https://man7.org/linux/man-pages/man2/fsync.2.html)). If the power went before the file system wrote the directory on its own, a store could **no longer open** (`i/o error: No such file or directory`), after: a flush done in the background (the default), a compaction, or a bulk load, whose new tables the manifest named and whose logs or input tables were then removed; a manifest rotation or the creation of a store, where `CURRENT` could reach the disk before the files it names; a bulk load under WAL retention (`gap in active WAL generations`). Commits acknowledged in a **new** store, or a new Raft log, could be lost with its directory, which was not synced in its parent; a finished checkpoint, a backup, a restored directory or a downloaded point-in-time archive could be incomplete, and key files or the change-feed position could be lost the same way. Which file systems persist the name with the file's sync anyway was not established; POSIX gives no guarantee, so treat every Unix file system as affected. All these paths now sync the directories, in order; an open syncs the store's directory before it removes anything, and makes durable what it recovered from the logs and the manifest before it serves it (a killed process leaves writes unsynced, which a later power loss took back after a client had read them). No format change. A store already damaged this way is not repaired by the upgrade: restore it from a backup. The storage simulator now undoes at a crash what no directory sync covered, and the crash tests cut the power at every step of each path. Refs OliviaDB/oliviadb#868
- macOS: `oliviadb-dlirun` of the released archive could not load a COBOL module (hardened runtime). `oliviadb-dlirun`, `oliviadb-server` and `oliviadb`, which load libraries you build, now carry the library-validation entitlement, and the runner and the server load them by absolute path (dyld refuses a relative one). The runner makes `COB_LIBRARY_PATH` absolute, so a module can `CALL` another. The release checks every macOS binary's entitlements. Refs OliviaDB/oliviadb#869
- `EXEC DLI`: a program ended by an error status (for example `DJ`) or a failed call now has its changes since the last commit point backed out. The translated program returned with 1041, which `oliviadb-dlirun` committed as a normal end; it now issues `ROLL` first. Rebuild translated programs with `oliviadb-cobc` or `oliviadb-dlipp`. The CardDemo CI check and `docs/carddemo-ims.md` now run `CBPAUP0C` unmodified: its summary `DLET` after a `GNP` gets `DJ`, as IMS requires. Refs OliviaDB/oliviadb#870
- Docs say what OliviaDB runs on and how to install it: the guides name where they were tested, and `tools/check_public_text.py` keeps project paperwork out of documentation and release notes.
- Docs site: the root page has a title, a description and a canonical link instead of "Redirecting", and every page has a description, so search engines can index them. Refs OliviaDB/oliviadb#882

## [0.6.5] - 2026-12-21

### Added

- `docs/support-policy.md`: the release support policy. Each minor line is supported until the next minor release plus 3 months; one long-term support release a year, supported for 2 years (Enterprise); backports are security and data-loss fixes only; the storage format upgrades from any supported release, the server serves network API versions N and N-1, the C ABI follows semantic versioning. The Enterprise page links it. Refs OliviaDB/oliviadb#853
- **Helm chart** `deploy/helm/oliviadb` for Kubernetes and OpenShift: a StatefulSet with a volume on `/data`, Service, probes on `/readyz` and `/healthz`, a drain on stop, optional Ingress or OpenShift Route, PodDisruptionBudget and NetworkPolicy, credentials and TLS only by reference to Secrets, an OIDC option, `values.schema.json`, `helm test`, and a deployer image for Google Kubernetes (`deploy/gcp`, `tools/gcp-deployer-build.sh`). It runs under the `restricted` Pod Security Standard and OpenShift's `restricted-v2` SCC (arbitrary user id in group 0); `tools/helm-test.sh kind` runs install, write, restart, backup, restore, upgrade and uninstall in CI. **Images**: three variants chosen with `image.variant`: Debian (`oliviadb`), `oliviadb-minimal` (distroless, no shell tools beyond what the entrypoint needs, no busybox) and `oliviadb-ubi` (Red Hat UBI 10 with Red Hat's labels and `/licenses`), all published for amd64 and arm64. **Scan gate**: every image blocks on a HIGH or CRITICAL finding that has a fix (Trivy `--ignore-unfixed`, OpenVEX in `security/vex`); unfixed findings are reported; the core and MCP images run `apt-get upgrade`. **Auth defaults**: `OLIVIADB_AUTH=external` makes the container generate no API key, SQL password or certificate and keep no secret in the environment; identities come from a mounted file (OIDC `jwt` block and/or API-key hashes), TLS from a mounted certificate, and `tools/image-secret-scan.sh` fails an image that holds a private key, a key file or a credential-like variable. `oliviadb-server --health --remote HOST:PORT` probes another host (the chart's test). **Guides** for Google Kubernetes Engine, Amazon EKS and OpenShift with diagrams, and a restore pod manifest. `tools/helm-test.sh existing` runs the chart on any cluster of the current kubeconfig. Tested on MicroShift with OpenShift's `restricted-v2` security context and Route (the minimal and the UBI image install, serve through the Route, survive a replaced pod and uninstall); this found that the kubelet's group write on the volume made the server refuse its master key, fixed with `fsGroupChangePolicy: OnRootMismatch`. Refs OliviaDB/oliviadb#697 Refs OliviaDB/oliviadb#699 Refs OliviaDB/oliviadb#700 Refs OliviaDB/oliviadb#705

### Changed

- CI's `upgrade` job is a matrix over the oldest published release of every supported line (`tools/supported_lines.py` derives the lines from the dates in `CHANGELOG.md`, each until the next minor's release plus 3 months; today 0.6.0; plus 0.5.0 as an explicit pre-policy entry while 0.5 stores exist, to be removed when 0.7 ships; 0.4.0 is no longer started from). `docs/support-policy.md` says the policy applies to release lines from 0.6 on, earlier lines being pre-releases and not supported, as `docs/support-policy.md` promises that a store written by a supported release upgrades in place. `tools/upgrade-test/upgrade.sh` knows a release that writes the build's format level (0.5.0 and later: level 2): the new build starts on its directory as it is, no upgrade step and no backup, and the way back is the backup taken before; it failed from 0.5.0 and 0.6.0 before, because it expected an upgrade step at every release. Tests `tools/supported_lines_test.py`, upgrade runs from 0.4.0, 0.5.0 and 0.6.0. Refs #853

## [0.6.4] - 2026-12-21

0.6.4 is the release of 0.6.2, 0.6.3 and 0.6.4 together: their changes are listed below.

### Added

- The three agent skills (`skills/oliviadb-develop`, `-migrate`, `-operate`) are brought up to date for 0.6.4 and put on a line budget (300, 200 and 200 lines; they were 604, 253 and 294): the PSB runner and `oliviadb-cobc` / `oliviadb-dlirun` / `oliviadb-dlipp` (`EXEC DLI`), copybook field names and masks (`dli.mapping`, `oliviadb codegen java`), SQL columns from the copybook, SQL writes as DL/I calls, Spring Boot 3.5, swarm and batch MCP tools, agent state namespaces as lists, API key and TLS reload without restart, and `oliviadb pitr ship`; what had become untrue is gone (restart needed to rotate keys, EXEC DLI not available, a hand-written host program). `tools/check_skills.py` (in `check.sh`, tests `tools/check_skills_test.py`) fails a skill over its budget or naming a CLI command or flag, a program, an MCP tool, a configuration key, an environment variable or a docs page that does not exist; `RELEASING.md` has the review of the skills as a release step.
- The JNI library has `Native.exportDatabase`, `importDatabase` and `loadHdUnload` (`oliviadb_export`, `oliviadb_import`, `oliviadb_load_hd_unload`), which the Java `oliviadb-dli` binding wraps as `OliviaDbSystem.exportDatabase`, `importDatabase` and `loadHdUnload` (the allowlist lines "java ... not wrapped yet" are gone). Tests: `oliviadb-dli-jni/tests/records.rs` (`RecordsJ`: export, import into a second store, refusals, the HD unload without the extension names its call) and `ReplaceRecordsTest` in the Java repository. Refs OliviaDB/oliviadb#670
- COBOL Check 0.2.19 on a real DL/I database: `docs/cobol-check.md` and `samples/cobol-check` (MIT; the run script restores the `CALL 'CBLTDLI'` statements COBOL Check turns into `CONTINUE`, `DRIVER` schedules the PSB, `AFTER EACH` resets), and C ABI 21: `oliviadb_test_schedule` (opens the store once, ends the earlier test program, schedules the PSB, makes it current), `oliviadb_test_reset` (backout and PCB positions to the start between test cases, nothing committed) and `oliviadb_test_end`, which replace a hand-written C helper. Tests: `a_reset_between_test_cases_backs_out_the_unit_of_work` (`crates/oliviadb-dli-ffi/tests/test_hooks.rs`), `cobol_check_sample` (`crates/oliviadb-dlirun/tests/samples.rs`; needs `COBOL_CHECK_JAR` and skips without it; with the reset replaced by `CONTINUE`, two of its five expectations fail). Refs OliviaDB/oliviadb#672
- `samples/gnucobol-dli` and `docs/dli-gnucobol.md`: a GnuCOBOL DL/I sample (DBD with primary index, PSB, one program that opens the store, schedules the PSB and makes GU, GN, ISRT, REPL and DLET calls with `CALL` only, `runtime.cfg`, the expected output) built three ways, and how `CALL 'CBLTDLI'` is resolved under GnuCOBOL: libcob preloading `liboliviadb_dli` (`pre_load` / `COB_PRE_LOAD`, `COB_LIBRARY_PATH`), static `CALL`s (`cobc -K`, `-l`), a module run by `oliviadb-dlirun`; what the library gives the program. MIT licensed. Test: `gnucobol_dli_sample` (`crates/oliviadb-dlirun/tests/samples.rs`; needs `cobc`, skips without it). Refs OliviaDB/oliviadb#671
- `samples/ims-quickstart` and `docs/dli-sample.md`: an IMS estate for conversion tools and as a smoke test: a HIDAM database (root and child, primary index), PSB, a load and a report program with `CALL 'CBLTDLI'`, test data, and the expected output derived by hand from DL/I semantics (not from a run). MIT licensed (`LICENSES/MIT.txt`, `REUSE.toml`). Test: `ims_quickstart_sample` (`crates/oliviadb-dlirun/tests/samples.rs`). Refs OliviaDB/oliviadb#675
- Docs: the AWS CardDemo page and `tools/carddemo-ims/run.sh` now use one realistic data set (22 accounts with limits, balances, merchants and declines; account 1 is the example), the server's default ports (8080, 5433), a masked MCP read of `PA-CARD-NUM`, and every output rerun from scratch. `docs/agent-data.md` and `docs/enterprise.md` state the split exactly: view PSBs, `dli_read`, `GET /v1/dli` and SQL users under a PSB are open core; search, watches, catalog navigation and as-of reads over an IMS replica, and `oliviadb-catalog`, are Enterprise.
- `oliviadb codegen java --copybooks` and the generation of `dli.mapping` read COBOL copybooks themselves: no `OLIVIADB_COBOL_PARSER` (an external parse service) is needed any more, so the CardDemo walkthrough runs from the release archive alone. The reader (`oliviadb-dli-view` `cobol::copybook`) takes level numbers 01-49, 66 (RENAMES) and 77 and 88 (VALUE, THRU), PICTURE (including P scaling and the editing symbols) and USAGE (DISPLAY, NATIONAL, BINARY, COMP-1 to COMP-5, PACKED-DECIMAL, INDEX, POINTER), SIGN SEPARATE, SYNCHRONIZED (slack bytes), OCCURS (also DEPENDING ON), REDEFINES (checked) and VALUE, in fixed and free reference format with floating comments, and `COPY ... REPLACING` (words, pseudo-text, LEADING and TRAILING). Any word or clause it does not know stops the run with the copybook, line and word. `CIPAUSMY` and `CIPAUDTY` of CardDemo give the same layouts as with the external parser. Only the semantic catalog's analysis of programs keeps the optional parser (OliviaDB/oliviadb#695).
- Field grants and masks for the copybook fields of a DBD/PSB store (`dli.mapping`): SENFLD in a view PSB or SQL user's PSB may name a field of the copybook (it had to be a DBD FIELD, and the DBD declares little more than the keys); MASK already took the copybook's names and now has a test on HTTP and SQL. A masked card number shows its last four characters on HTTP, MCP, native and SQL, and a DL/I program reads the stored bytes. Tests: `a_view_grants_mapped_fields_by_senfld` (failed before: `SENFLD ... not a field`) and `a_view_masks_a_mapped_field_and_a_program_reads_the_full_value` (`dli_mapping.rs`), `a_view_masks_and_grants_mapped_columns` (`sql_mapping.rs`). Docs: agent-data, network-api, sql, carddemo-ims. Refs OliviaDB/oliviadb#696
- Documentation site: a page of an older version (or of the development version) shows a notice at the top with a link to the same page in the latest version.
- `oliviadb codegen java --dbd DIR --psb DIR [--copybooks DIR] [--copybook-map FILE] [--target spring-boot-4|plain] [--package NAME] [--out DIR] [--emit-json FILE]`: Java records (`@Segment`, `@Field`, `@Key`, `@When`, `@Child`) per DBD segment, an `OliviaDbRepository` per root, a class per PSB with the operations its PCBs allow (PROCOPT `G`, `R`, `I`, `D`, `A`, `GO`, `L` and `P`; see `docs/dli-codegen-java.md`), and the mapping description `oliviadb-dli-mapping/1` (`--emit-json`, schema in `docs/dli-codegen-java.md`). Field layouts come from the DBD's FIELD statements and, with `--copybooks`, from each segment's COBOL copybook (PIC, USAGE, OCCURS, 88-level names, REDEFINES with a rule in the copybook map); what is not mapped fails naming the item; `spring-boot-3` is refused (the Java SDK supports Boot 4). Tests: `crates/oliviadb-ops/tests/codegen_dli.rs` (layouts by the COBOL storage rules, the checked-in Java and mapping, refusals; the copybook tests need `OLIVIADB_COBOL_PARSER`), the Java SDK's `DbdCodegenTest` (compiles the generated text and round-trips segments). Refs OliviaDB/oliviadb#678
- `oliviadb codegen java --target spring-boot-3` (it was refused: the Java SDK supported Spring Boot 4 only). The Java SDK now has Spring Boot 3.5 builds of the starter, its test support and Spring Data (`oliviadb-spring-boot3-starter`, `oliviadb-spring-boot3-starter-test`, `spring-data-oliviadb-boot3`, same sources and packages); the generated aggregates and repositories use only `com.oliviadb.data` and `com.oliviadb.dli.mapping`, so the output is the text of `spring-boot-4`, and the Java SDK compiles and runs it against Spring Boot 3.5 (`DbdCodegenTest` of `spring-data-oliviadb-boot3`). Tests: `spring_boot_3_target_writes_the_aggregates_of_spring_boot_4` and the target loop of `generated_java_and_mapping_are_the_checked_in_ones` (`crates/oliviadb-ops/tests/codegen_dli.rs`; the first fails on the old code, which refused the target). Docs: `docs/dli-codegen-java.md`, `docs/spring.md`. Refs OliviaDB/oliviadb#681
- `oliviadb codegen java --dbd DIR --psb DIR [--copybooks DIR] [--copybook-map FILE] [--target spring-boot-4|plain] [--package NAME] [--out DIR] [--emit-json FILE]`: Java records (`@Segment`, `@Field`, `@Key`, `@When`, `@Child`) per DBD segment, an `OliviaDbRepository` per root, a class per PSB with the operations its PCBs allow (PROCOPT `G`, `R`, `I`, `D`, `A`, `GO` as IMS Application Programming, "Preventing a program from updating data: processing options", gives them; `K`, `O`, `P`, `L` are kept and add none: open), and the mapping description `oliviadb-dli-mapping/1` (`--emit-json`, schema in `docs/dli-codegen-java.md`). Field layouts come from the DBD's FIELD statements and, with `--copybooks`, from each segment's COBOL copybook (PIC, USAGE, OCCURS, 88-level names, REDEFINES with a rule in the copybook map); what is not mapped fails naming the item. Tests: `crates/oliviadb-ops/tests/codegen_dli.rs` (layouts by the COBOL storage rules, the checked-in Java and mapping, refusals; the copybook tests need `OLIVIADB_COBOL_PARSER`), the Java SDK's `DbdCodegenTest` (compiles the generated text and round-trips segments). Refs OliviaDB/oliviadb#678
- The server's `dli.mapping` (a file written by `oliviadb codegen java --emit-json`): HTTP and native answers show every field of a mapped segment under the copybook's names (and the DBD's name for the same bytes), not only the DBD's FIELD statements, which in a typical DBD are the key; a mapping that is out of date with the DBD is refused at start. Tests: `crates/oliviadb-server/tests/dli_mapping.rs`, `dli_mapping_is_a_path` (config). `tools/carddemo-ims/run.sh` shows CardDemo's summary and detail fields by name. Refs OliviaDB/oliviadb#678
- The status page (`docs/status.md`) shows what works today by area and edition, the releases and the roadmap with each release's progress; `tools/status.py --update` regenerates it from `CHANGELOG.md` and the GitHub milestones at every release, and `check.sh` and the release workflow fail a release it was not regenerated for. The implementation detail moved to `docs/engineering-notes.md`.
- `oliviadb-cobc [--dbd DIR]... [cobc options] SOURCE.cbl...`: GnuCOBOL's `cobc` with the translation of `EXEC DLI` commands built in. A source with such commands is translated into a temporary file and compiled; other sources and all other arguments go to `cobc` as they are. Compiler messages carry the file and line of the original source (the translator now also reports which original line each output line comes from). In the release archives next to `oliviadb-dlipp`. The CardDemo walkthrough and `tools/carddemo-ims/run.sh` build with it and show no translation step; they no longer include the purge program (the flow uses only programs that run as AWS wrote them) and add a second load followed by a new unload. Tests: `oliviadb-dlipp/tests/cobc.rs`. Refs OliviaDB/oliviadb#691

### Changed

- Reference format: a literal that runs to column 72 keeps its trailing blanks when continued on the next line, and a continued word continues after a blank (a continued literal lost its blanks and a continued word was glued before); a `COPY` whose REPLACING phrase cannot be read is an error naming the line (it was skipped). COMP-2 items are 8 bytes (the syntax-tree path gave 4 as for COMP-1) (OliviaDB/oliviadb#695).
- The CardDemo page (`docs/carddemo-ims.md`) is rewritten as one flow on a single server: define the database from DBD, PSBs and copybooks, DL/I, HTTP, SQL and MCP on the same store, load through the server, an SQL `UPDATE` that the unload program writes out; `tools/carddemo-ims/run.sh` runs it. Refs OliviaDB/oliviadb#691
- `oliviadb-dlirun` commits when the program ends normally whatever its `RETURN-CODE` (it backed out on a nonzero one). IMS: "normal program termination is always a commit point" (IMS 15.2 Application programming, How IMS protects data integrity: commit points); the page names no return code. An abnormal end (a libcob runtime error, a fatal signal) is backed out and the exit code is nonzero, naming the cause on stderr; GnuCOBOL 3.2 or later is needed to tell a runtime error from `STOP RUN`. Tests: `a_normal_end_commits_whatever_the_return_code`, `a_runtime_error_backs_out_and_exits_nonzero`, `a_fatal_signal_backs_out_and_exits_nonzero` (`oliviadb-dlirun/tests/cli.rs`; the first fails on the old code). Refs OliviaDB/oliviadb#666
- `oliviadb-dlipp` issues the EXEC DLI Get commands GU, GN and GNP as the Get Hold calls GHU, GHN and GHNP: "Get commands are just like Get Hold calls" (IMS 9 Application Programming: EXEC DLI Commands for CICS and IMS, comparison of EXEC DLI commands and DL/I calls, note 1), so a later DLET or REPL as in the manual's examples (a GU, then DLET) no longer ends with DJ. CardDemo's `CBPAUP0C` runs with one edit (a GHU before its summary DLET, which follows a GNP that ended with GE) instead of three. Test: `get_commands_are_issued_as_get_hold_calls` (`oliviadb-dlipp/tests/translate.rs`). Refs OliviaDB/oliviadb#667
- The release archives carry `oliviadb-dlipp` (all platforms) and `oliviadb-dlirun` (Linux glibc and macOS; not musl, which cannot load the library and the program's module). `oliviadb-dlirun` needs GnuCOBOL's `libcob` at run time (installed with `gnucobol`, not bundled). Refs OliviaDB/oliviadb#668

### Fixed

- `oliviadb bulk load --format parquet` refused a Parquet file written by Apache Spark ("must have required UTF-8 columns path and fields") because it compared the whole column schema with its own: Spark annotates strings with the logical type `STRING` (and the converted type `UTF8`), this crate writes `UTF8` alone. The load now checks the columns that matter (names `path` and `fields` in that order, REQUIRED BINARY, UTF-8 text by either annotation) and still refuses nullable or other columns. Test: `parquet_with_string_logical_type_is_read` (failed before). Found by the Cobrix example. Refs OliviaDB/oliviadb#674
- Agent state: a `namespace` (also `namespace_prefix`, `prefix`, `suffix`) that is not a list of strings, or has an element that is not a string, is refused with 422 naming the member (it was read as the root namespace, or lost the element, so writes to `"tenant-a"` and `"tenant-b"` overwrote each other). A single string is not accepted as a one-element namespace. Test: `a_namespace_that_is_not_a_list_of_strings_is_refused` (`body_members.rs`; the issue's reproduction answered 200 before). Docs: `docs/guide-agent-memory.md`. Refs OliviaDB/oliviadb#688
- DL/I client: the `OLIVIADB_DLI_*` settings (`COMPACT`, `READ_AHEAD`, `RECORD_PREFETCH`, `PATTERN`, `DEFER_REPL`, `CA_FILE`, ...) fill every setting the connect options do not give, as the docs say; they were read only when `oliviadb_connect` got no options, and the Python binding always passes some. An option wins over its variable; `key` or `key_file` replaces both credential variables. Test: `environment_fills_what_the_options_do_not_give` (`oliviadb-dli-ffi`). Docs: `docs/integration.md`, `docs/dli-quickstart.md`. Refs OliviaDB/oliviadb#687
- A sorted bulk load (the default of `import_database` into a database whose DBD has no secondary index or logical relationship) into a database whose segments had been deleted in the same store answered the segment count and showed nothing: the deleted keys (tombstones in the write buffer) hid the loaded segments, and the disjointness check looked only at visible keys. The check now sees tombstones in the write buffers and refuses the load with an error that names them (an unsorted load works). Test: `streaming_load.rs` `a_load_into_a_cleared_database_is_visible_or_refused`, and `RecordsJ` through the JNI. Refs OliviaDB/oliviadb#670
- Docs, Kafka page: a tombstone can only be applied with a path template that uses `{key}`, `{key.a.b}` or `{topic}` (it has no value); the example builds the path from the key, and the page names the marker fields for value-based paths. The sink connector (Java repository) warns at start about a `{value...}` template with `oliviadb.delete.on.null`. Refs OliviaDB/oliviadb#686
- The SQL projection beside DL/I programs takes its columns from `dli.mapping` when the server has one: one column per elementary copybook field, `numeric(p,s)` with the scale the PICTURE gives (a packed `S9(7)V99` holding 25000.00 read as 2500000), and `INSERT`/`UPDATE` encode with the same layout; segments the mapping does not cover keep the DBD's FIELD statements. A DBD that declares only its keys can be used unmodified. Tests: `crates/oliviadb-server/tests/sql_mapping.rs` (they fail on the old code: the copybook columns did not exist). Docs: `docs/sql.md`, "Columns from the copybook". Refs OliviaDB/oliviadb#693
- `dli.mapping`: HTTP and native answers show the fields of the REDEFINES variant the copybook map's `when` rule selects for each record (the rule the Java records use); a record whose discriminator value no rule selects shows no variant field and says so (`unmatched_variant` over HTTP, a 422 `unmatched-variant` over the native protocol). Test: `the_variant_the_rule_selects_is_shown_and_a_value_no_rule_matches_says_so` (`oliviadb-server/tests/dli_mapping.rs`; the variant fields were absent before). Docs: `docs/dli-codegen-java.md`. Refs OliviaDB/oliviadb#683
- `dli.mapping`: HTTP and native answers show the fields of the REDEFINES variant the copybook map's `when` rule selects for each record (the rule the Java records use); a record whose discriminator value no rule selects shows no variant field and says so (`unmatched_variant` over HTTP, a 422 `unmatched-variant` over the native protocol). Test: `the_variant_the_rule_selects_is_shown_and_a_value_no_rule_matches_says_so` (`oliviadb-server/tests/dli_mapping.rs`; the variant fields were absent before). The native 422 is tested over a real connection (`an_unmatched_variant_is_refused_over_the_native_protocol`; the behaviour was already in place). Docs: `docs/dli-codegen-java.md`. Refs OliviaDB/oliviadb#683
- A view of the DL/I server read a segment only under PROCOPT `G`, `O`, `P` or `A`: a PSB with `R` or `D` (which include `G`) was refused, and `O` or `P` alone were allowed a read the DL/I engine does not give (a get under them ends AM). The server now follows the engine: `G`, `R`, `D`, `A`. Test: `a_views_read_follows_the_processing_options` (`oliviadb-server/tests/dli.rs`; the `R` and `D` rows failed before). Added: a per-letter test of the engine's PCB options (G, I, R, D, A, GP: AM for a call not allowed, path call needs P) and of a segment the PCB is not sensitive to (AC), `oliviadb-dli/tests/procopt_matrix.rs`; the list of checks is in `docs/dli-codegen-java.md`. Refs OliviaDB/oliviadb#684
- `oliviadb codegen java`: PROCOPT `L` allows insert and `P` is accepted (path calls); `K`, and `O` without `G`, stop the generator naming the letter and the segment instead of being kept with no operation. Tests: `procopt_tests` in `oliviadb-dli-view/src/mapping.rs`. Refs OliviaDB/oliviadb#682
- `oliviadb dev`: the generated profile grants `watch <Type>/**`, so `GET /v1/changes?path=<Type>` (the whole type) is allowed as it is under a hand-written `watch <Type>/**` (it was `<Type>/*/**`, which covers only `path=<Type>/*` and below); the refusal names the collection once since #597. Refs OliviaDB/oliviadb#582
- The upgrade notes and the LangGraph page say that a thread written by 0.6.0 cannot be forked with 0.6.1 (the fork is refused, `LegacyThreadForkError`), and the Spring Data and macOS library sizes under `docs/limits.md` are stated as of 0.6.1. Refs OliviaDB/oliviadb#545 and #274
- `GET /v1/admin/check` of a server with a `dli` section reports the DL/I databases (`databases`, with the record locality and the cross checks, their stores and findings merged with the trees'), as the notes and `docs/storage-layout.md` say; `oliviadb load --help` has a line for `--sorted` and `--unsorted` and the storage-layout page names the unload and `load --unsorted` that apply the locality advice. Refs OliviaDB/oliviadb#436
- `profile=stats` shows `storage.lock_hold` for native transactions, plain tree writes and DL/I calls too (it was timed only in agent memory's locks, so a write that waited three times showed a hold of 0). Refs OliviaDB/oliviadb#474
- The erase confirmation of `Name [value]` says it erases only that one of the N entities named Name ("1 names" is "1 name"), `GET /v1/path?p=ENTITY=Name [value]` of a value no entity has answers 404, and the confirmation of `memory_remove_alias` says the facts written while the name was joined stay with the entity (memory keeps no record of the name a claim came in under: retract them). Refs OliviaDB/oliviadb#599 and #600

- Table compression is a server configuration key, `compression` (`none` or `lz4`), as the 0.6.1 notes say; the environment variable is the fallback. A value that is no codec (`zstd` is reserved) now stops the start instead of meaning `none`, the start log names the codec in effect, and the Docker environment table, the operations and capacity pages and the upgrade notes (with the message a 0.6.0 server prints on a format 4 tree) have it. Refs OliviaDB/oliviadb#441

- Continuous acceptance of next-062: `docs/mcp.md` had a hand-written paragraph inside the generated tool-table markers (the test rewrote it away; it now sits after the end marker), `docs/dli-compat-matrix.md` was regenerated, and the output block of the `guide-mainframe/30-definitions` snippet follows the refusal text of `oliviadb load` (no `invalid:` prefix since a refusal exits 2).
- Release smoke of 0.6.1: `oliviadb migrate` / `schema apply` on a directory with nothing in it made their tree at the directory itself; a server that then started on the directory made its own tree (`memory/state`) beside it, and the next offline run opened that one, which knew none of the recorded steps (`V001: dry run`, the dry run stopped at V001 instead of V002). The first offline step now makes the server's tree and its format mark (a server refuses a tree with none). Test: `a_first_step_on_a_new_directory_makes_the_servers_tree` (`oliviadb-ops/tests/migrate_schema.rs`; failed before). Docs: `docs/migrations.md`. A store that already has a tree at its root keeps it.
- Docs, Spring guide: with the typed client and DL/I in one application an unqualified `@Transactional` is `aggregateTransactionManager` (OliviaDB/oliviadb#260, since 0.6.0); the page said the DL/I manager was the default, and its `Inventory` example failed (the lazy child list was read after its unit of work ended). The page now says so, and `Inventory` names `@Transactional(transactionManager = "transactionManager", readOnly = true)`.
- Release smoke (`tools/release-smoke`): `packages` skips the release workflow's manual single-module deploy (`-f "$MODULE/pom.xml"`); the bulk step waits for the first server to exit before the next one opens the same store; the adapters toolchain follows the adapters' pins (`@mastra/core` 1.89.0, `@mastra/memory` 1.44.0, `ai` 7.1.4; it had the 0.5 versions, below the adapters' peer ranges).
## [0.6.1] - 2026-12-20

### Changed

- Agent memory small items (#609): (1) entity matching folds the Vietnamese letters (`Nguyễn Văn An` joins `Nguyen Van An`: the Latin Extended Additional block U+1EA0 to U+1EF9, `ơ`, `ư`, `ĩ`, `ũ`) and drops a combining mark typed after its letter; a company form written with dots at the end of a name (`L.L.C.`, `S.A.`) is that form (`Initech, L.L.C.` is `Initech LLC`, `Soylent S.A.` joins `Soylent`). Not changed, and the page says so: a suffix after a person's name (`Alan Reed PhD`) is a word of the name, the nicknames outside the table of about 40 (`Teddy`, `Betsy`, `Sasha`) and an apposition between commas are not recognised (use `memory_add_alias`); (2) recall of an episode too large for the budget: at small budgets the part starts at the line that holds most query terms (it was the start of the piece, with no query word, at budgets just above the minimum), and an empty pack's `needs_budget` is the smallest budget at which a part is shown, not the cost of the whole episode (4,087 for a 130-token need); (3) `docs/mcp.md` says `explain` of `aggregate_txn` is `stats` only and the transaction is applied. Tests: `marks_of_vietnamese_and_decomposed_letters_and_dotted_company_forms` (`oliviadb-memory/src/names.rs`), `at_small_budgets_a_part_holds_the_matching_line_and_needs_budget_is_the_least_that_shows_one` (`tests/split_large.rs`), both fail on the old code; `reading_hot_counts_is_audited_by_route_on_mcp` (`oliviadb-server/tests/observability.rs`, the txn is applied). Refs OliviaDB/oliviadb#609
- Change streams (#577): the docs and the Java `watch(..).from(position)` Javadoc say a position is exclusive (the stream starts after the change at that position: spec `native-protocol.md` 4 says STARTED carries "the position the stream starts after"; the server skips every record up to the position). A server test fixes it (`from_a_position_starts_after_the_change_at_that_position`, `oliviadb-server/tests/native_credit.rs`) and so does a Java test against a live next-062 server (`LiveServerTest.fromAPositionStartsAfterTheChangeAtThatPosition`); the report that Java delivered the change at the position again was not reproduced on this tree (it came from 0.6.0). Refs OliviaDB/oliviadb#577
- `oliviadb load` (#613): a failure of the operating system while reading the input (an unreadable file, a disk error) in the text, `--replace` and unload-file readers is an I/O error (exit 3), as `oliviadb --help` defines it; it was reported as a refusal by the data (exit 2) because the reader turned every read error into `invalid`. A file that ends early or is not UTF-8 stays a refusal (exit 2). Test: `a_read_error_of_the_input_is_an_io_error_and_bad_text_is_a_refusal` (`oliviadb-ops/tests/load_refusal.rs`; failed on the old code with exit 2). With this the items of #613 are done; `native_index_refusal` has no caller outside its tests in 0.6.x (the indexes page says so). Refs OliviaDB/oliviadb#613
- Embedded (#623): `Embedded::open` no longer turns off fsync for the whole process. The store opens its files through `UnsyncedOsVfs` (`oliviadb_memory::Config::unsynced`, `StateStore::open_on`), so only its own files go unsynced; any other store of the process, opened through `OsVfs`, stays durable (before, `oliviadb_core::vfs::disable_sync` made every store of the process lose its syncs from the first `open`). Test: `opening_an_embedded_store_leaves_the_process_durable` (`oliviadb-embedded/tests/durability.rs`; fails on the old code). The server's ephemeral mode is a process-wide setting by design and is unchanged. Refs OliviaDB/oliviadb#623
- Embedded and generated Java (#623, #544): the generated Java `<Schema>Db` class has a `JsonTransport` constructor, so `new ShopDb(embeddedClient)` compiles and the page's "generated typed code runs unchanged" holds for it (the base class has had it); `oliviadb codegen --lang java` refuses a node type whose generated class is a class of the runtime (`Node` generates `NodePath`, which is `com.oliviadb.client.dsl.NodePath`: the code did not compile) with an error that names both; the embedded C ABI refuses text that is not UTF-8 in the schema, tenant, principal, method, path, body or NDJSON by name (`-1` and `the request body is not UTF-8`; it became an empty text, and the answer was `unexpected end`). Tests: `the_generated_java_db_takes_a_json_transport_and_a_clashing_type_is_refused` (`oliviadb-schema/tests/codegen_062.rs`), `text_that_is_not_utf8_is_refused_by_name` (`oliviadb-embedded-ffi/tests/abi.rs`), both fail on the old code. Refs OliviaDB/oliviadb#623, Refs OliviaDB/oliviadb#544
- Audit and operations small items (#598): (1) `audit_proposal_text: "redacted"` writes `reason_bytes` and `reason_hmac_sha256` (an HMAC-SHA-256 under a key derived from the data directory's `master.key`; the server binary derives it, an embedded `App` has `audit_digest_key`) in place of the unkeyed `reason_sha256` (a short text could be found by hashing guesses); the page says what it protects against; (2) `pitr_archive` skips a cycle when no tree committed anything since the last shipped cut (the log line says so once per idle stretch, `oliviadb_pitr_archive_runs_total{result="skipped"}` counts them, the lag gauge restarts), so an idle server no longer grows the archive; (3) `oliviadb migrate` of a rolled-back step refuses with `STEP: the step is in state rolled_back (migrate --rollback ran) and is not run again; to apply the change again, give it a new step name` (exit 3, as documented); (4) `proposal.*` and `txn` audit lines of a request that came over HTTP say `"protocol": "http"` (they said `native`); (5) `GET /v1/admin/stats` has `memtable.used_bytes` and `memtable.budget_bytes` and `memtable_bytes` per tree, `/metrics` has `oliviadb_memtable_used_bytes` and `oliviadb_memtable_budget_bytes`; (6) `oliviadb profile check` labels the profile lines `profile NAME: txn scope cross ...` and `profile NAME: approve proposals of ...` (they began `scope NAME:` and `approve NAME:`, which read as a scope called NAME); (7) `schema export --name` is the name of the schema written, as `--help` and the page now say (it did not choose a database: the flag text said it did); (8) the recovery line at start says when the data directory has no marker of an orderly stop (an unclean stop, or an older server version started on it and took the marker). Tests: `oliviadb-server/tests/proposals.rs`, `pitr_online.rs` (`an_idle_server_skips_the_archive_cycle`), `migrate_split.rs`, `oliviadb-ops/tests/schema.rs`. Refs OliviaDB/oliviadb#598
- Server small items (#597): the native CHANGES `limit` is the size of one read of the log, as the batch of `GET /v1/changes`, and does not end or bound the stream (`spec/native-protocol.md` 3 says so, `hdb-spec` has the same change); `GET /v1/capabilities` and READY list `txn.idempotency` (the spec said idempotency of a transaction was not offered); the refusal of a `watch` on the roots of an aggregate names `Pay`, not `Pay/Pay`. The pages state what was only observed: `shape` on a node read changes nothing, `group_by` counts without `count` or `aggregate`, `order=desc` with `to`, a comma in a find key part travels as `%252C`. Tests: `limit_is_the_size_of_a_read_and_does_not_bound_the_stream` (`oliviadb-server/tests/native_credit.rs`), `the_listing_of_roots_is_named_as_a_grant_names_it` (`oliviadb-schema`), `tests/http.rs` (capabilities). Refs OliviaDB/oliviadb#597
- SQL projection catalogs (#619): the owner holds SELECT and nothing else in `pg_class.relacl`, `pg_attribute.attacl` (`{oliviadb=r/oliviadb}`, PostgreSQL 16, 5.8) and `information_schema.column_privileges`, and `information_schema.table_privileges` exists (SELECT, not grantable), so ODBC's `SQLTablePrivileges` and `SQLColumnPrivileges` and pgJDBC's calls agree and do not show the read-only tables as writable; `pg_matviews`, `pg_available_extensions` (also as the function psql 19's `\dx` calls) and `information_schema.constraint_column_usage` exist; `interval(0) '...'` answers 0A000 naming the precision. Not done: `pg_tables` does not list the `pg_catalog` and `information_schema` tables (the page says so). Tests: `oliviadb-sql/tests/projection_619.rs`. Refs OliviaDB/oliviadb#619

- SQL projection: `extract(field FROM interval)` and `sum` of intervals work (PostgreSQL 16, 9.9.1 and 9.21; `quarter`, the weekday fields and `epoch` of an interval with months answer 0A000, the page gives no rule); `sum` of a `smallint` or `int` is a `bigint` (integer division follows it, 22003 past the range); `x::regclass` compared with a number is the relation's oid (42P01 for an unknown name); `agg(...) FILTER (WHERE ...)` and `ORDER BY` inside an aggregate call (`string_agg(x, ',' ORDER BY y)`) are read (4.2.7). Tests: `oliviadb-sql/tests/projection_619.rs` (all four failed before). Refs OliviaDB/oliviadb#619
- `state_delete` (MCP tool and `POST /v1/state/delete`) takes `all: true`: every document of exactly the named namespace, not those of the namespaces below it (what `prefix: true` also deletes), is deleted in one write, all or nothing, and the answer counts live documents as `deleted` and expired ones as `expired_removed`; `all` with `key` or `prefix` is refused. Clients use it for a session or store clear (`oliviadb-openai-agents` `clear_session` sent 1,001 requests for 1,000 items, now one); a client that meets a server without it gets 422 `unknown argument` and falls back to one request per document. `spec/oliviadb-api.openapi.json` (and its copy in the server crate) has the member; `hdb-spec` has the same change. Test: `a_namespace_is_deleted_without_the_namespaces_below_it` (`oliviadb-memory/tests/state.rs`; the method did not exist before) and the openapi test. Not done (needs a design decision, listed in the issues): a batch write of many documents or messages in one transaction (#550: the langchain adapter checks and cleans up on the client side instead). Refs OliviaDB/oliviadb#538, Refs OliviaDB/oliviadb#550
- DL/I `CBLTDLI` called from a COBOL `CALL` (GnuCOBOL) returns 0 for a status code instead of the two status characters as a number, which GnuCOBOL stored in `RETURN-CODE` (a program that ended after a GB ended with return code 18242). IMS's COBOL interface routine does not return the status as its result (IMS 15.1 Application Programming, chapter 11, C language example note 8, on `ctdli`); the status stays in the PCB. A C caller, or a call with a count set by `oliviadb_set_argc`, gets the status as before; `CEETDLI`, `ASMTDLI` and `AIBTDLI` are unchanged (what the manual says about their result is open). Test: `gnucobol_calls_need_no_argument_count`, variant `retcode` (`oliviadb-dli-lib/tests/c_abi.rs`; fails on the old code). Refs OliviaDB/oliviadb#665
- DL/I GSAM: `oliviadb_io_size` of a GSAM PCB is the data set's RECORD= bytes (it was 0, as a GSAM PCB has no segments), so a COBOL `CALL 'CBLTDLI'` that inserts into GSAM with the I/O area passed by address writes the record instead of blanks (IMS 15.5 Application Programming, "GSAM record formats"). Test: `a_gsam_isrt_by_address_writes_the_io_area` (`oliviadb-dli-ffi/tests/gsam_io_area.rs`; fails on the old code). Refs OliviaDB/oliviadb#664
- DL/I from GnuCOBOL: several units of work in one process, with no argument count on the `CALL`s, each ended by `oliviadb_backout` (MINI7: schedule, ISRT, backout through a COBOL `CALL` of a C function, ISRT) or by closing the store and scheduling again on a new one (the `olvcc-reschedule` case), are covered by a test (`gnucobol_calls_need_no_argument_count`, variants `backout` and `reschedule`). The reported fault (SIGSEGV, or status AC) does not occur on the 0.6.0 release library or on this tree: it was the library of before commit 470cbf97 (the library asks the COBOL run time for the count of each `CALL`), and the test dies with the signal when that lookup is switched off. Refs OliviaDB/oliviadb#663

- `state_put` (MCP tool and `POST /v1/state/put`) takes `items`: up to 1,000 documents of one namespace written in one transaction, all stored or none (`StateStore::put_many`, one optimistic transaction). An item is `{key?, value, ttl_ms?, index?, vector?}`; one without `key` is appended under a fresh increasing key as `state_append` does, after the namespace's last key and the keys of the call's earlier items; the answer is `items`, one `{key, version}` per item in the order given. `items` is refused with `key`, `value`, `ttl_ms`, `expected_revision`, `index` or `vector` at the top level (422); `visibility` and `shared` apply to every item. This is what `oliviadb-langchain` `add_texts` / `add_messages` now send (one request, one transaction); the clients have `state_put_many` / `statePutMany`, and a server of an earlier release answers 422 `unknown argument` (the adapter then keeps its client-side check and cleanup). The OpenAPI document has `items` (and `key`, `value` are no longer required by the schema: the server checks them when `items` is absent); `hdb-spec` has the same change. Tests: `state_put_items_is_one_transaction` (`oliviadb-server/tests/mcp_data.rs`) and `put_many_stores_all_or_none` (`oliviadb-memory/tests/state.rs`), both new methods and argument that did not exist before. Refs OliviaDB/oliviadb#550

- `state_delete` (MCP tool and `POST /v1/state/delete`) takes `all: true`: every document of exactly the named namespace, not those of the namespaces below it (what `prefix: true` also deletes), is deleted in one write, all or nothing, and the answer counts live documents as `deleted` and expired ones as `expired_removed`; `all` with `key` or `prefix` is refused. Clients use it for a session or store clear (`oliviadb-openai-agents` `clear_session` sent 1,001 requests for 1,000 items, now one); a client that meets a server without it gets 422 `unknown argument` and falls back to one request per document. `spec/oliviadb-api.openapi.json` (and its copy in the server crate) has the member; `hdb-spec` has the same change. Test: `a_namespace_is_deleted_without_the_namespaces_below_it` (`oliviadb-memory/tests/state.rs`; the method did not exist before) and the openapi test. A batch write is the entry above (#550). Refs OliviaDB/oliviadb#538, Refs OliviaDB/oliviadb#550

- Small items of the connectors, four tools and the image (all five of #553): (1) the 409 of a `state_put` compare-and-set says `version conflict: expected_revision 99, actual revision 1` (it named the deprecated `expected_version`, whichever name the call sent) and the problem document carries `expected_revision` and `actual_revision` as members (numbers as strings, as every `version`), so a client does not parse the text; (2) Redis `DEL` and `UNLINK` of a key that is not a path of a served aggregate answer the text of the reads (`ERR "foo" is not a path of a served aggregate: no aggregate foo`, they said `ERR no aggregate foo`); (3) `oliviadb-lsp` does not offer `schema` at the top level once the file has its schema line; (4) the MCP Registry entry (`server.json`) lists `OLIVIADB_SCOPES` with the 0.6 names (`read, write, admin, memory_audit`, default `read,write`), the image's entry point reads it and still accepts `OLIVIADB_PROFILES` as the alias; (5) `oliviadb-mcp` with a data directory it cannot write ends with one line that names the path, the cause and the uid the process runs as, and exit code 1, not a panic. Tests: `oliviadb-server/tests/mcp_data.rs`, `tests/resp.rs`, `oliviadb-lsp/tests/protocol.rs`, `oliviadb-mcp/tests/registry_manifest.rs`, `tests/cli.rs` (each asserts what the old code did not do). Refs OliviaDB/oliviadb#553

- OpenAPI (`spec/oliviadb-api.openapi.json`, `GET /v1/openapi.json`): the 11 array schemas that had no `items` now describe their elements, each checked against what the handler builds: `memory/recall` and `data/recall` items, `memory/facts/list` and `memory/episodes/list` records, a `memory/query` row, `state/list` and `state/search` items, a proposal's `records`, a watch's `events` (and the MCP tool output schemas they come from). Test: `every_array_schema_has_items` (`oliviadb-server/tests/openapi.rs`; the walk found 11 before). The other part of the issue (masked field in the per-profile schema) was fixed in 5f0adfb0. Refs OliviaDB/oliviadb#590

- `oliviadb schema plan --against STORE`, `schema apply` and `oliviadb migrate` accept the removal of a node type of which the store holds no node, and refuse one that has, by the check the server makes at start (`oliviadb_schema::plan::vacant_removed_types`, shared); a plan against a schema file keeps refusing every removal and now says that a store is needed to see it. Tests: `oliviadb-server/tests/native.rs` (`schema_plan_against_a_store_accepts_the_removal_of_an_empty_type`), `oliviadb-ops/tests/migrate_schema.rs`. Refs OliviaDB/oliviadb#591
- DL/I XDFLD `NULLVAL` is read as the IMS manual defines it (IMS Version 13 System Utilities, DBDGEN, XDFLD): `C'N'` suppresses `N` (it suppressed `C`), `X'40'` the byte 0x40 (it suppressed `X`), a decimal value or `B'...'` that byte; a malformed value (`X'ZZ'`, a number above 255, a bare letter) is refused with the statement's line instead of being accepted. `schema export` therefore writes `where REGION != "N"` for `C'N'`, and keeps a raw byte only in the `ims` member. The decimal and `B'` forms are as the manual lists; the value `ZERO` is the byte 0. Test: `nullval_self_defining_terms_are_read_as_the_manual_defines_them` (`oliviadb-dli/tests/sparse_index.rs`; fails on the old code). Refs OliviaDB/oliviadb#611
- `oliviadb load` (also `--replace`) refuses a text extract whose segment image has another length than the DBD's (BYTES; for a variable-length segment 2 to the maximum), before anything is written: `text extract line 108: segment CUST holds 29 bytes, the DBD says 24`; the store used to take it and then fail `oliviadb check` (`bad-length`). Test: `a_segment_image_of_the_wrong_length_is_refused_before_anything_is_written` (`oliviadb-dli/tests/streaming_load.rs`; fails on the old code). Refs OliviaDB/oliviadb#612
- Idempotency keys: the server counts the 1 to 255 characters as characters, as `spec/schema.md` 6.4, the docs and the Rust and Python client checks say (it counted UTF-8 bytes, so 128 two-byte characters were refused with a message that said characters). Test: `the_key_length_is_counted_in_characters` (`oliviadb-server/tests/idempotency.rs`; fails on the old code). Refs OliviaDB/oliviadb#570
- A read as of a time (or version) a few milliseconds ahead of the server's clock (a client's "now") waits for it, at most one second, and answers the newest state, on the native protocol as it did over HTTP through the clients' retry; a moment further ahead is 412 `not-yet-visible` after the wait. `spec/native-protocol.md` 4.10 and `docs/network-api.md` say so. Test: `as_of_a_moment_a_few_milliseconds_ahead_is_waited_for` (`oliviadb-server/tests/native_time_compare.rs`; fails on the old code). Refs OliviaDB/oliviadb#568

- `oliviadb codegen` (API 1, all four languages): each reference field of a type the generated code has gets a typed constructor of exactly the key levels the field stores: `Card.account_ref(number)` (Python, a static method typed `Ref[Account]`), `Card.accountRef(number)` (TypeScript, Java), `Card::account_ref(number)` (Rust). For `ref ../Account` it takes the account's own key (the reference text is `A1`); `Ref.to(path)` writes every level of the path, so it is right only for an absolute reference, and the docs say so. Test: `a_reference_field_has_a_typed_constructor_of_the_levels_it_stores` (`oliviadb-schema/tests/codegen_062.rs`; fails on the old code); the TypeScript output of `bank.olv` (which has `ref ../Account`) type-checks in `codegen_ts`. Not done: API 2 code (it has no `Ref.to`; `Ref(text)` is still the only way), and a type with twins or no key as the target. Refs OliviaDB/oliviadb#567

- `oliviadb codegen --api 2` with a profile: (1) the typed find is written also when the profile reads the root with the subtree grant `get X/{id}/**` (it was left out, silently, in all four languages; the same index with `--admin` or a plain `get` had it); (2) an optional field is optional in the insert draft (Rust `Option<T>`, Python `T | None = None`, TypeScript `field?: T`, Java `Optional<T>`) and left out of the body when absent, as it already was with `--admin` (the draft made it required); (3) the TypeScript output compiles under `exactOptionalPropertyTypes` (the `ordinal` of a twin key is `string | undefined`); (4) the server's refusal of a reference with the wrong number of levels names the type the reference points to (`ref ../Account`: Account, not Customer). Tests: `oliviadb-schema/tests/codegen_062.rs`, `oliviadb-server/tests/codegen_ts_v2.rs` (now checks with `exactOptionalPropertyTypes`; needs the built TypeScript SDK), `oliviadb-server/tests/ref_levels_message.rs`; the first three fail on the old code. Refs OliviaDB/oliviadb#562, Refs OliviaDB/oliviadb#563, Refs OliviaDB/oliviadb#564

- `oliviadb codegen --lang java --spring` binds the tree read: the mapping of a root whose profile has `get X/{id}/**` ends in `.withTree(X::key)`, so `findById(id, Fetch.tree())` returns the root with its tree instead of throwing; the Spring pages already said so. Test: `spring_mapping_inserts_the_children_the_model_holds` (`oliviadb-schema/tests/dsl_java_shape.rs`; fails on the old code). Not compiled against the Spring starter here. Refs OliviaDB/oliviadb#574

- `oliviadb codegen --package NAME` names the generated unit in every language, as `--help` says: the Cargo package name (Rust, both APIs), the package directory (Python; with `--api 2` the module `NAME.py`), the module file (TypeScript) as well as the Java package; a name the language cannot use is refused. The `--help` flag texts list `--api`, `--admin` and `openapi` as the usage line does. Test: `package_names_the_generated_unit_in_every_language` (`oliviadb-schema/tests/codegen_v2.rs`; it fails on the old code, which ignored the option). Refs OliviaDB/oliviadb#575

- Native GET listings and LOOKUP take `shape` (`v2`: `items`, a lookup entry's `root` as `node`) as FIND does: a request that gives it is answered as JSON in that shape instead of being refused as an unknown parameter; without it the answer is rows. `docs/network-api.md` and `spec/native-protocol.md` say so. Test: `lookup_and_get_listing_take_shape_v2_in_row_form` (`oliviadb-server/tests/wire.rs`; not run against the old code). Refs OliviaDB/oliviadb#586

- Docs (`docs/testing.md`): the port ranges of the `OliviaDbServer` test helpers include both bounds (the SDK helpers were fixed to match), the container ranges are half-open, and two parallel jobs need separate ranges. Refs OliviaDB/oliviadb#571

- Embedded aggregates (`oliviadb-embedded`, the C ABI, and so the Java, Python and JavaScript SDKs): a store that is not closed no longer stays in `TMPDIR`. The C library removes the directories of its open stores when the process exits (`atexit`), and `open` removes the `oliviadb-embedded-<pid>-<n>` directories of processes that are gone (a `kill -9` or a crash; decided by an owner lock the system releases at process death, so a store in use by a process in another container is kept). `docs/embedded-aggregates.md` says so. Tests: `oliviadb-embedded/tests/stale.rs`, `oliviadb-embedded-ffi/tests/exit.rs` (they fail before: the functions and the cleanup did not exist). Refs OliviaDB/oliviadb#622

- **Metric removed:** `/metrics` no longer exports `oliviadb_pitr_archive_version` (a version is above 2^53, which a Prometheus float64 sample rounds). Replaced by `oliviadb_pitr_archive_version_timestamp_seconds` (the cut's wall-clock time in seconds) and `oliviadb_pitr_archive_info{version="V"} 1` (the exact version in a label). A dashboard or alert that reads the old name must change. Refs OliviaDB/oliviadb#596
- The repository is REUSE 3.3 compliant (`REUSE.toml`, `LICENSES/`, a `reuse lint` step in `check.sh` and CI) and has a REUSE badge. Release provenance: SLSA Build Level 3 (`provenance` job, `oliviadb-<tag>.intoto.jsonl`; verification in docs/run.md).

- Docs: the Spring page said that the template's reads throw the client's `OliviaDbException`, which 0.6.0 no longer does outside a transaction; it, the 504 row of the exception table, and `upgrade-0.6.md` (the exception change of `AggregateTemplate`, and that a bean named `<type>Mapping` clashes with the generated mappings whatever scans exclude) now say what happens. Refs OliviaDB/oliviadb#558, Refs OliviaDB/oliviadb#559

### Added

- `oliviadb-dlirun` (`open/crates/oliviadb-dlirun`): runs a COBOL DL/I program built with GnuCOBOL (`cobc -m`) with its PSB as the IMS region controller does, `oliviadb-dlirun [--store DIR] [--lib DIR] [--module DIR] DLI|BMP,PROGRAM,PSB`: opens the store (or connects to the server named by `OLIVIADB_DLI_SERVER`), imports the DBDs and PSBs, schedules the PSB (a BMP gets the I/O PCB first; a DL/I batch region only with `CMPAT=YES`), calls the module with the PCB list, commits on a normal end, backs out on a nonzero `RETURN-CODE`, returns it, and copies GSAM output out (`--out`). It replaces the hand-written C host of the start page for COBOL programs. Docs: `docs/dli-run.md`. Refs OliviaDB/oliviadb#666
- `oliviadb-dlipp` (`open/crates/oliviadb-dlipp`): a source-to-source translator of `EXEC DLI` commands (GU, GN, GNP, GHU, GHN, GHNP, ISRT, REPL, DLET, CHKP; SEGMENT, WHERE, KEYS, FROM, INTO, SEGLENGTH, KEYFEEDBACK, command codes, paths) in fixed-format COBOL to `CALL 'CBLTDLI'` with the SSAs built and the DIB (`DIBSTAT` and the other fields) filled; every option it does not take (SCHD, TERM, the other commands, the DEDB subset pointer options, OFFSET) is an error naming it and the line. Tests: `oliviadb-dlipp/tests/translate.rs` (the output is compiled with `cobc -fsyntax-only` when GnuCOBOL is installed). Docs: `docs/dli-run.md`. Refs OliviaDB/oliviadb#667
- Docs: "AWS CardDemo's IMS module on OliviaDB" (`docs/carddemo-ims.md`): the IMS batch programs of CardDemo's authorization extension, fetched at a pinned commit, built with GnuCOBOL (`CBPAUP0C`, written with `EXEC DLI`, through `oliviadb-dlipp`, with the Get Hold change its DLETs need), run with `oliviadb-dlirun` on CardDemo's DBDs and PSBs and data written for the demo, their outputs checked against the data they were loaded from, and the loaded database read over HTTP from `oliviadb-server`; the CICS, MQ and Db2 programs are named as out of scope. `tools/carddemo-ims/run.sh` runs and checks it (CI job `carddemo-ims`), `tools/carddemo-ims/demo.sh` paces it for a recording. Refs OliviaDB/oliviadb#668
- `oliviadb check` (and `GET /v1/admin/check`) reports record locality per DL/I database: the stored bytes of a database record against the block size (mean, largest, classes by blocks needed, share needing more than one block), the segment types a record spans with the mean offset of their first occurrence, and the information finding `locality-order` where a child type sits behind a sibling that fills the record. `docs/storage-layout.md` has the schema advice (declare small, hot child types before unbounded ones) and how to confirm it with `stats.blocks`. Test: `oliviadb-dli/tests/locality.rs`. The native (non-DL/I) aggregates are not covered. Refs OliviaDB/oliviadb#436
- Diagnostics: `profile=stats` carries `phase_count` next to `phase_ns` and two new phases, `storage.lock_hold` (time a storage lock was held) and `storage.sync` (time in a log sync the request ran); `/metrics` has per-tree series (`oliviadb_tree_*{tree}`: level 0 tables, compaction debt, memtable, log, table and manifest bytes, stalls, flushes, compactions, block cache hits and misses) for the durable, session and state trees. `Db::diagnostics` returns the same for any tree. Replication-class costs, queue age, per-request retries and the native and DL/I trees are still open. Refs OliviaDB/oliviadb#474
- Data block compression: the engine option `compression` (`none`, the default, or `lz4`; the process default may be set with `OLIVIADB_TABLE_COMPRESSION`) stores data blocks LZ4-compressed in a new table format (4, `spec/storage-format.md`) with a codec byte in each block; the checksum covers the stored bytes, the declared size is bounded before allocation, codec `none` still writes format 3 byte for byte, tables of both formats are read and compaction converts. On 300,000 bank-like records (53 MiB) tables were 2.7x (4 KiB blocks), 3.3x (16 KiB) and 3.5x (32 KiB) smaller; point reads with a cache far below the data cost 2 to 15 us more and writes up to 2x the time, so `none` stays the default (a 0.6.0 build cannot read format 4: no downgrade once a tree holds it). Measurements in `docs/benchmarks.md`; bench `cargo bench -p oliviadb-core --bench compression`. ZSTD is not offered (no portable pure-Rust encoder; id 2 is reserved). Refs OliviaDB/oliviadb#441

### Changed

- Release: the Linux shared libraries (DL/I, embedded FFI, JNI, node) are stripped of their symbol table after the build (`strip --strip-unneeded`, the exported symbols are counted before and after): `liboliviadb_dli_jni.so` 5.8 to 4.7 MB, `liboliviadb_embedded_jni.so` 7.7 to 6.3 MB (measured on the 0.6.0 archive; the DL/I jar carries them). The release workflow fails a shared library that is not stripped. Programs keep their symbol names; sizes and the open Spring starter dependency are in `docs/limits.md`. Refs OliviaDB/oliviadb#274
- Subtree moves are about twice as fast and tree reads a little faster (`docs/benchmarks-trees.md`, "Profile and changes of 0.6.1"). A transaction whose reads cannot have changed (no commit since it began) no longer reads its ranges again at commit; a move or a delete no longer searches for referrers node by node when no type declares a reference to the aggregate; a range read with no write of the transaction in it is not merged through a map; the block decoder reads one-byte lengths inline. Durability and the conflict check are unchanged: a commit in between is still found (test `a_commit_between_the_reads_and_the_commit_is_a_conflict`). Refs OliviaDB/oliviadb#426

### Fixed

- A single `PATCH` with `add` and no `returning` answers `values` with the new value of the field added to, as the same `update` in `POST /v1/txn` does; `returning` on single `PATCH`/`PUT` was fixed under #556, and a test now holds both. Refs OliviaDB/oliviadb#583
- `memory_recall` refuses `thread_only` and `only_matches`, and `state_search` `lexical`, when the value is not a boolean (`"yes"` was read as true or as false by flag), and `thread_only` with an empty `thread` is "thread_only needs a thread" (it answered an empty pack). Test: `features::recall_can_be_limited_to_one_thread`. Refs OliviaDB/oliviadb#609
- `oliviadb dev` with `OLIVIADB_ENVIRONMENT=production` exits 2 (a refusal, as `docs/operations.md` defines it; it was 3) and the check ignores the case (`Production` was accepted). A request that gives a state or memory setting under both its names (`expected_revision` and `expected_version`) is 422, not a 409 that reads as a version conflict. Tests: `oliviadb-ops/tests/dev_production.rs`, `both_names_tests::both_names_of_one_setting_is_422`. Refs OliviaDB/oliviadb#598, Refs OliviaDB/oliviadb#609
- SQL projection: a join group on the right of a JOIN (`a JOIN (b JOIN c ON ..) ON ..`), an alias on a join group, and an interval field range (`interval '1-2' year to month`, `day to second`) answer 0A000 naming the form instead of 42601 at the next word. Test: `sql::tests::unsupported_join_and_interval_forms_are_0a000` (failed before: 42601). Not done from #619: the interval functions `extract` and `sum`, `sum` of integers as `bigint`, `::regclass` in a comparison, `constraint_column_usage`, `FILTER`, `string_agg ... ORDER BY`, the catalog items. Refs OliviaDB/oliviadb#619
- MCP `aggregate_find` (and `aggregate_lookup`) take `by` and `key` as a list as well as a comma-separated string, as the clients do (a list gave "argument by: a string, number or boolean"); the server joins the parts and percent-encodes each key part. Test: `mcp_data::aggregates_over_mcp_under_each_profile`. Refs OliviaDB/oliviadb#597
- `oliviadb-mcp` refuses a flag it does not have, or a quoted argument that holds a flag and its value (`"--scopes read,write"`), with exit 2 naming it, instead of ignoring it with exit 0. Test: `oliviadb-mcp/tests/cli.rs::an_unknown_flag_is_refused_naming_it`. Refs OliviaDB/oliviadb#598
- A `pitr_archive` member the server does not know is reported as `pitr_archive.NAME: unknown configuration key (valid: ...)`, the format of the other sections (it said `unknown field NAME`); the same for `pitr_archive.s3`. A plain-HTTP `listen` off loopback is refused before the server says it is listening. The refusal to start on an older schema file no longer says only an offline step can have deployed the newer one. Tests: `config::tests::pitr_archive_block`, `plain_listen`, `offline_hint_tests`. Refs OliviaDB/oliviadb#598
- `oliviadb load` that the data refuses (a key already stored, a segment out of hierarchic sequence, bad extract text) exits 2, "a refusal", as the help says, not 3 (usage or I/O); the duplicate-key message names the key that is already stored (`database PARTDB already holds a segment with key "P001" ... use --replace`) instead of "the tree already holds keys in its range". Test: `oliviadb-ops/tests/load_refusal.rs` (failed before: exit 3 and no key in the message). Refs OliviaDB/oliviadb#613
- `POST /v1/txn` with a `+` (assigned key) in the path of an update or delete is 422 ("only for an insert path"), not a 403 that names a key `0` the caller never wrote. Test: `auto_keys::a_plus_in_an_update_or_delete_path_is_422` (failed before: 403). Refs OliviaDB/oliviadb#597
- Agent memory recall: with an embedder, near-duplicate suppression (`dedupe_cos`, default 0.97) dropped distinct episodes that differ only in a number (`Order 1001`, `1002`, `1003` for one customer: 1 of 3 shown; two birth dates: 1 of 2), though the budget had room, and said nothing. Two items are now duplicates only when their vectors are above `dedupe_cos` and the words with a digit in their texts (an episode's text after its date and author) are the same; the pack counts what it left out (`ContextPack::deduped`; `deduped` and a line of text in the `memory_recall` answer). Items without digits are decided as before. Tests: `dedupe_numbers::episodes_that_differ_in_a_number_are_all_shown`, `the_same_text_is_one_item_and_the_pack_counts_what_it_left_out` (failed before: Order 1002 missing). Refs OliviaDB/oliviadb#608
- The server refuses at start `memory_matching.match_threshold` 0 (it joined any two names, `Maria Rossi` to `Mario Rossi`) and `memory_matching.attribute_aliases` that form a chain or a cycle or whose name is `employer`, `location` or a built-in name of them (they swapped or moved facts silently); the guide said they were accepted. Test: `memory_matching_block` (failed before: the same configurations loaded). Not done from #609: the other items of the list. Refs OliviaDB/oliviadb#609
- `GET /v1/changes` refuses a query parameter it does not take (`shape`, `credit`, a misspelling) with 400 naming it, as the other routes do, instead of ignoring it; `POST /v1/txn` with an `If-Match` or `If-None-Match` header is 422 and writes nothing (it was applied and the header ignored). Test: `changes_refuses_unknown_parameters_and_txn_refuses_header_conditions` (failed before: the changes request answered 403, not 400, for `shape=v2`). Not done from the same issue: `?shape=v2` on a node read, the other items of the list. Refs OliviaDB/oliviadb#597
- The answer of `memory_remember` and `memory_assert` (MCP and the HTTP routes) says when a name was joined to an existing entity by a matching rule: `matched` lists `name`, `entity` (the entity's own name), `rule` (`folded`, `nickname`, `initial`, `swapped letters`) and `score`, and the text says "Kathy Hales was filed under Katherine Hales (nickname, score 0.95)" with a hint that `memory_remove_alias` takes the name back. `matched` is empty for new names, names that were already aliases and a repeated step. Library: `RememberResult::matched`, `Memory::assert_fact_joined`. Tests: `entity_matching::a_remember_answer_says_that_its_name_was_joined`, `features::remember_and_assert_say_that_a_name_was_joined` (failed before: no such field). Refs OliviaDB/oliviadb#605
- `memory_add_alias` (`POST /v1/admin/memory/aliases`) accepted an empty or blank entity or alias, an alias equal to the entity's own name, and 5,000-character names (answering 200 and filing them). They are now refused with 422 (`Invalid`), names are limited to 512 bytes as an entity or attribute of a claim is, and a refused call creates no entity. An entity that does not exist is still created by the call, as the tool's description says (open: the issue also allows 404). Taking an alias back (`memory_remove_alias`, `POST /v1/admin/memory/aliases/remove`) came with 0.6.1 (#599). Test: `entity_matching::add_alias_refuses_empty_own_and_overlong_names` (failed before). Refs OliviaDB/oliviadb#604
- Agent memory entity matching: `Mrs. John Smith` joined `Mr. John Smith` and `Ms. Sam Taylor` superseded `Mr. Sam Taylor`'s facts because every title was dropped before names were compared. Titles that tell the sex of a person (Mr, Sir against Mrs, Ms, Miss, Dame) now keep two names apart; a title against no title, and Dr, Prof, Mx, match as before. Test: `entity_matching::titles_that_name_different_people_are_not_folded` (failed before). Refs OliviaDB/oliviadb#602
- Agent memory entity matching: the guard that a name joins only when exactly one entity matches depended on the order of the writes: `J. Smithe`, `John Smithe`, `Jane Smithe` made John and Jane one entity (the entity's only name was `J. Smithe`), while John first made Jane a new entity. An entity now keeps the names it was joined under (sealed with the alias row, erased with the entity, reloaded at open), and a name that matches only through an initial is not joined when it conflicts with one of them (another full given name). A short form common to two given names matches both (Ted: Edward and Theodore; also Sam, Alex, Pat), so `Ted Moore` with `Theodore Moore` and `Edward Moore` in memory is a new entity. Still open: a name written after two entities it would match (`J. Smithe` after John and Jane) is new, before Jane it joins John. Tests: `entity_matching::the_one_entity_guard_does_not_depend_on_the_order_of_the_writes`, `the_names_of_an_entity_guard_a_join_after_a_reopen` (failed before). Refs OliviaDB/oliviadb#603
- `oliviadb dev`: the generated profile also grants `search` for an aggregate whose only search index is a vector index (it granted it for text indexes only, so vector search was 403 on the dev server); a test walks every verb and every index kind. Refs OliviaDB/oliviadb#661
- `oliviadb dev`: the generated profile grants `lookup <index> -> <aggregate>` for every ordered index and `search` for every text index, and the banner example names the first aggregate of the schema (both landed with #582; this adds the regression test for the report's schema, `the_dev_profile_of_issue_661_allows_the_index_lookup`, which passed on the current trunk, so there is no failing-before run). Refs OliviaDB/oliviadb#661
- The native answer to a failed authentication (ERROR 401, code `P12`) has the problem type `https://olivia-db.com/problems/unauthorized`, as the HTTP listener's 401 has, not `protocol-error`. `spec/native-protocol.md` no longer says the HTTP listener has no back-off (it has, sharing the count), and the network API page and the adapters' troubleshooting row say that a success does not reset the count, that clients behind one address share it and that a wrong-key answer can take up to 5 s. Test: `failed_auth_has_the_unauthorized_problem_type`. Refs OliviaDB/oliviadb#660
- Agent memory recall: a pack could be larger than `budget` when the best item fitted the budget alone but not together with the overhead (the `## Memory` heading and, without an injection guard, the notice above the episodes: 37 tokens in the report; budget 360 gave a pack of 392 tokens). The overhead now comes off the budget before any item is chosen, so such an episode is shown by its parts, as at a smaller budget, and `tokens <= budget` holds at every budget. A pack at a budget that only just held an item and the overhead may now show fewer or shorter items than before. The reference model of the index test is changed the same way. Test: `split_large::the_pack_never_exceeds_the_budget_when_only_the_overhead_does_not_fit` (failed before: budget 360, 392 tokens). Refs OliviaDB/oliviadb#606
- The server accepts a schema that drops a node type of which no node is stored (it refused every removal with "its stored nodes would be orphaned", so the last step of the type-rename recipe could not be done); a type that still has nodes is refused as before. `oliviadb schema plan` and `migrate`, which do not read the data, still refuse every removal (open). Refs OliviaDB/oliviadb#591
- The server refuses to start when `pitr_archive.out` or `pitr_archive.baseline` is inside the server directory (`pitr_archive.out: must be outside the server directory`), as `POST /v1/admin/pitr/begin` already refused a baseline there. Refs OliviaDB/oliviadb#594
- `POST /v1/admin/pitr/begin` while WAL retention is on answers 409 `conflict` without a server path (it was 500 `internal` with the absolute data path). Refs OliviaDB/oliviadb#595
- Per-profile OpenAPI: `GET /v1/openapi/schema.json` has `patch` for an update grant restricted to fields, with the granted fields only; `oliviadb codegen --lang openapi` lists the granted fields only in `patch` and no longer makes optional fields required and non-nullable; a masked field is in `<Type>Fields` as a string (it was left out of a schema that forbids other members). Still open in #590: the 11 array schemas of the memory routes without `items`, which come from the pinned `spec/oliviadb-api.openapi.json` (a specification change). Refs OliviaDB/oliviadb#589, OliviaDB/oliviadb#590
- Agent state: a vector of another length than the stored ones was scored as if padded with zeros (a 1-dim or 2-dim query against a 4-dim vector scored 1.0, an 8-dim one 0.7071), and a namespace accepted vectors of mixed lengths. Now a put (and a transaction put) whose vector has another length than the other items of its namespace is refused (422, naming both lengths), and a `/v1/state/search` by `vector` or `semantic` against a stored vector of another length is refused; a text query ranks such items by their words alone. Test: `state::vectors_of_another_length_are_refused` (failed before). Refs OliviaDB/oliviadb#549
- With an external embedder (`models.embedder`), a long agent-memory episode or agent-state value could not be written: the whole text went to the service as one input, which answered 400 (`input ... exceeds the available context size`) or timed out, and the server answered 502 `model-refused` or 503 with nothing stored. A text over the new setting `max_input_chars` (default 6000 characters) is now embedded by parts (the first 48,000 characters of it) and its vector is the mean of the parts' unit vectors; a 400, 413 or 422 from the service makes the parts smaller (down to 128 characters) and asks again, and only a text the service refuses at that size is answered 502. The text is stored whole. Tests: `models_external::a_text_over_the_service_limit_is_embedded_by_parts`, `a_service_with_a_smaller_context_than_the_setting_is_asked_again_with_smaller_parts` (both failed before). Refs OliviaDB/oliviadb#607, Refs OliviaDB/oliviadb#547
- A native change stream opened with `credit=0` gets STARTED at once (only CHANGE frames count against credit; the start is fixed without reading records, and a write after STARTED is on the stream); `native_limits.credit_timeout_ms`, which the specification and `limits.md` name, is accepted in the configuration (it was refused as an unknown key; 0 stays refused). Refs OliviaDB/oliviadb#585
- Native FIND (and the other collection requests that run as JSON: BATCH_GET, facts) takes `shape=v2` as HTTP does, and the refusal of an unknown parameter on FIND names `GET /v1/find/<type>`, not `GET /v1/lookup/<index>`. The native LOOKUP and GET row forms are unchanged. Refs OliviaDB/oliviadb#586
- `GET /v1/find/<type>` on a type with no index answers 422 `no-index` (it was 404 "no index on a native type"); when the only index on the fields is partial or asynchronous the message says it is not used by a find instead of suggesting a duplicate; `by` with a field the type does not have is 422 `no field`. Refs OliviaDB/oliviadb#592
- `?include=<ref>` with `tree=true` (also `count`, `ancestors`, `descendants`) is refused with 422 on a leaf node too, as `multiple-hierarchies.md` says; it answered 200. Refs OliviaDB/oliviadb#587
- `move` and `copy` refusals carry `reason` like `insert`, `update`, `put` and `delete`: 404 `node-missing` and `parent-missing`, 409 `exists` and `unique-index`; a `position` next to a twin that does not exist is 404 `node-missing`. Refs OliviaDB/oliviadb#584
- DL/I calls through the DL/I server were slower than in 0.5.5 over a Unix socket (a GU 7 to 33 % in the reporter's runs): the compact call frames of 0.6.0 cost 11,000 to 13,000 instructions on each side of a call to save bytes that cost nothing there. Counted as instructions retired per GU (interleaved rounds, one caller, Unix socket): server 60.8 to 62.0 thousand in 0.5.5, 74.4 to 78.5 with the frames (0.6.0's default), 60.0 to 61.6 now; client 38.6 to 41.2, 51.8 to 54.8, 40.1 to 41.9. The library no longer asks for compact frames over a Unix socket or to a loopback address unless `OLIVIADB_DLI_COMPACT=1` (or the connect option `compact`) says so; other connections keep them, and a server and clients of any version interoperate as before. The bench reads `OLIVIADB_DLI_COMPACT` too. Test: `c_abi_client::compact_frames_are_not_asked_for_on_a_unix_socket_unless_told_to` (counted bytes at the server; it failed before). The codec of the frames, used wherever the library does ask for them, is also cheaper: 32,500 instructions per GU's worth of encoding and decoding before, 23,200 after (three runs, `examples/codec_bench.rs` of `oliviadb-engine-dli`); it compares eight bytes at a time, builds each field once, the client no longer copies the call, and the server shares a program's shadow instead of copying it per call. Still open: the frames still cost more than none; forced on in the bench, a whole GU measured 63.8 to 71.7 thousand instructions on the server and 49.4 to 51.9 on the client in three rounds on a loaded host (against about 60 and 41 without them, and 67 and 53 to 57 for 0.6.0 in the same rounds). Refs OliviaDB/oliviadb#625
- A single HTTP `PATCH` or `PUT` of an aggregate node ignored `returning`: the answer held `path` and `version` only, though the operation was accepted and the same operation in `POST /v1/txn` answers `values`. The answer now carries `values` (the fields after the operation, as `spec/native-protocol.md` says of `returning`, and the fields an `add` added to). Refs OliviaDB/oliviadb#556
- `oliviadb migrate`, `schema plan --against DIR` and `schema apply` read the schema the server deployed (its `deployed` record) as well as the record of an offline step, and use the newer: a breaking step is refused (exit 2) instead of applied, `--materialize` gates, and the plan no longer says "no schema deployed". Test: `migrate_schema::a_schema_the_server_deployed_is_the_one_steps_are_planned_against`. Open: each step is still printed twice (progress on standard error, summary on standard output). Refs OliviaDB/oliviadb#580
- PITR: a ship (`oliviadb pitr ship`, the scheduled `pitr_archive`) finds a damaged, cut or missing piece of the archive and fails with its path before it adds anything; before, only `pitr restore` found it. Each piece is read once (`.verified.json` records length, SHA-256 and modification time; a ship reads only new or changed pieces and stats the rest), and `oliviadb pitr check-archive --backup BASE --log LOG` is the full check that ignores the record. Test: `pitr::a_ship_finds_a_damaged_piece_of_the_archive`. Refs OliviaDB/oliviadb#593
- Server configuration: a known member with a value of the wrong JSON type (`"audit_log": true`, `"http_limits": "x"`, `"txn_limits": [1]`, `"native_listen": 18565`, `null` for a path or section, `dli.programs` that is not an object, `api_keys[].attrs` that is not an object of strings, and the like) is refused at start, naming the member and the type. Test: `config::tests::a_value_of_the_wrong_type_is_refused`. Refs OliviaDB/oliviadb#588
- `oliviadb dev`: the key file is created with mode 0600 (and the directory 0700), and a key file from an earlier run is made 0600; a run without a schema file uses the directory's `schema.olv` instead of replacing it with the starter; the `dev` profile also grants `lookup` (ordered indexes), `watch`, `search` (text indexes) and `as_of`; the banner's example request uses the schema's first type; `--help` says what `--dir` is for `dev`. Open: `search` on vector indexes is not granted. Refs OliviaDB/oliviadb#582
- A single `DELETE /v1/aggregates/<path>` reads its body like the `delete` operation of `POST /v1/txn`: `where`, `if_version` and `scope` are honoured (412 when a guard does not hold, nothing deleted), an unknown member is 422, a body that is not an object is 400. 0.6.0 ignored the body and deleted the node and its subtree. Test: `native_conditions::a_single_delete_honours_where_if_version_and_scope_and_refuses_unknown_members`. Refs OliviaDB/oliviadb#579
- `PUT` and the txn `put` no longer answer 403 under a field-restricted `update` grant when the body leaves out an optional field that is already absent (absent to absent is no change, as `null` to absent); a field that holds a value and is left out or changed is still a change the grant must cover. Test: `native_put::a_put_that_leaves_out_an_absent_optional_field_is_no_change_under_a_narrow_grant`. Refs OliviaDB/oliviadb#581
- Generated Python and TypeScript `node(model)` (`oliviadb codegen --lang python|ts`) checks every level of the model's `path`, not only the last: the clients remember the path the server named when they read the node (Python `ServerPath`, TypeScript a registry by the model object), and `node` refuses a model whose `path` was replaced, a copy (TypeScript), a model built by the program and one made from JSON, for keyed and ordered types alike; the 0.6.0 code accepted `Customer/B/Account/A1` in a model read under customer A and checked an ordered type not at all. The generated code calls `oliviadb.dsl.require_server_path` (Python) and `requireServerPath` (TypeScript), which the clients of 0.6.1 have; regenerate with 0.6.1 and update the client together. Refs OliviaDB/oliviadb#557
- Generated Python code re-exports `Named`, `fld`, `neg`, `plus`, `minus` and `coalesce` of `oliviadb.dsl` (the write conditions of the Python client of 0.6.1, which the typed-clients page describes). Refs OliviaDB/oliviadb#556
- SQL projection (OliviaDB/oliviadb#618): `SET TIME ZONE` is applied, not only stored. With a zone set, timestamps with time zone are shown in it (`2026-03-02 00:00:00+01`), a text without an offset is read in it (`timestamptz '2026-03-01 10:00:00'` is 10:00 Berlin time; a time that does not exist or is ambiguous as in documentation B.2), and `date_trunc`, `extract` (not `epoch`), `::date` and the cast to text use its wall clock: before, they all used UTC with no error, so a BI tool grouping by day got UTC days. The zones are the IANA database (new dependency `jiff` with its bundled database), names in any case; `SET TIME ZONE -7` (hours, east positive) and `INTERVAL '+02:00' HOUR TO MINUTE` work and `SHOW TIME ZONE` says `<-07>+07` as PostgreSQL does; `RESET TIME ZONE` is accepted. An unknown zone and an unknown `client_encoding` (`SET NAMES 'KLINGON'`) are 22023 instead of SET. `SET intervalstyle` to `iso_8601`, `sql_standard` or `postgres_verbose` is 0A000 (it answered SET and the intervals stayed in the postgres style); `RESET ALL` resets the session variables. Expected results: the issue's PostgreSQL 16 control output and the documentation (SET; 8.5.3; B.2; 20.11.2; 24.3.1).
- SQL projection (OliviaDB/oliviadb#616): `SQLForeignKeys` with psqlodbc 18 (18.00.0009) works. The driver's foreign-key statement writes `pg_catalog.generate_series(pg_catalog.array_lower(conkey, 1), ...)` where driver 17 wrote the bare names, so it was not recognised and reached the catalog as written (`column "confupdtype" does not exist`). Both forms are answered from the key view; the statement is the one `PGAPI_ForeignKeys_new` builds in the driver's source (tag REL-18_00_0009), with a NULL catalog name as the driver writes it when the connection has none.
- SQL projection (OliviaDB/oliviadb#656): row-value comparisons are read: `(a, b) = (?, ?)`, `<>`, `<`, `<=`, `>`, `>=` and `(a, b) IN ((?, ?), ...)` (also `NOT IN`), which Hibernate 6 writes for every comparison of a composite id (a child node type's key, a lazy collection under it, a parent-id predicate): they were 42601. A row comparison is read as the comparisons of its parts (documentation 9.25.5: `=` pairwise, an order by the first pair that differs, NULL as there), so an equality on the key parts reads the node by key and keyset paging over a composite key works. A row of another length is 42601; `(a, b) IN (SELECT ...)`, `ROW(a, b)` and a row outside a comparison are still refused.
- SQL projection (OliviaDB/oliviadb#657): the catalog reads of Hibernate 6 and pgJDBC 42.7.x that stopped an application before its first query: `pg_get_keywords()` in `FROM` (pgJDBC's `getSQLKeywords`, which Hibernate's dialect detection calls: 0A000) answers the key words of PostgreSQL 16 with `word`, `catcode`, `barelabel`, `catdesc` and `baredesc` (the words and their status from Appendix C of the documentation); `x op ALL (array)` (it was refused: pgJDBC's keyword query uses `<> ALL ('{...}'::text[])`); `information_schema.sequences` and `pg_catalog.pg_sequences` exist, empty (42P01 for `ddl-auto=validate`); pgJDBC 42.7.3 to 42.7.14's `getPrimaryKeys` (`(information_schema._pg_expandarray(i.indkey)).n`: 42601) and its type lookup by name (`generate_series` in `FROM`: 0A000, hit by `getTypeInfo`) are answered from the key view and `pg_type`. The statements are the drivers' own, read from their class files. Hibernate itself was not run; its row-value comparisons are OliviaDB/oliviadb#656.
- SQL projection (OliviaDB/oliviadb#615): `pg_catalog.pg_type` has a row for every type the projection sends, accepts or names: `interval` (OID 1186), `_interval` (1187), `name` (19), `timestamp` (1114) and `int2vector` (22) were missing, so pgJDBC could not look the OID of an interval column up (`getColumnTypeName` was `null`, `getObject` threw a `NullPointerException`, `setObject(PGInterval)` was "Unknown type interval", `getClientInfoProperties` "Unable to find name datatype"). A test checks every type of the projection against `pg_type` (PostgreSQL 16 documentation, 53.65 "pg_type"; the OIDs are those of the server's `pg_type.dat`).
- SQL projection (OliviaDB/oliviadb#617): a parameter of type `interval` in binary format is read as `interval_recv` lays it out (it was 22P03), so psycopg 3's `timedelta` works; a parameter with no type that is added to or subtracted from a timestamp (`now() - $1`) is an interval, as in PostgreSQL 16 (it was 22P02 naming the timestamp). Expected results: PostgreSQL 16 documentation, 10.2 "Operators"; the binary layout of `interval_recv` as the issue states it.
- SQL projection (OliviaDB/oliviadb#614): `ORDER BY`, `GROUP BY`, `DISTINCT`, `min`, `max` and `count(DISTINCT ...)` on interval values order and group by the interval's value (a month is 30 days, a day 24 hours), as `<` and `=` already did, not by its text: `max` of `99 days`, `598 days` and `1 mon` is `598 days`, and `1 day` and `24 hours` are one group. Expected results are PostgreSQL 16's, as the issue gives them.
- DL/I server (OliviaDB/oliviadb#610): a call-pattern run cut by `programs.pattern_bytes` that starts with a GU is no longer answered with the ordinary read-ahead of the GU (the unqualified GNPs of the record walk), which the client gave to the qualified GNP calls of the pattern: they got segments of other types with a blank status and the program skipped the rest of the record. Such a run is answered with the cut run (as 0.5.5); the fallback of #288 stays for a pattern of one repeated GN or GNP call.
- Agent memory, entity matching (OliviaDB/oliviadb#601): the rule for two letters swapped in a word now scores 0.80, below the default `match_threshold` 0.85, because the swapped form is often another real name (Elisa and Elias, Kristen and Kirsten, Brian and Brain) and joining them replaced one person's facts with the other's. `match_threshold` above 1.0 is accepted (exact alias only), as the guide says. The "0 % false merges" of the 0.6.0 benchmark holds for a set without tempting pairs.
- Agent memory, erasure (OliviaDB/oliviadb#599): the confirmation of `memory_erase_subject` says when the name is another name of an entity (and that the whole entity is erased) or stands for several entities. New `memory_remove_alias` (`POST /v1/admin/memory/aliases/remove`) takes a wrong join back; the name is not joined to that entity again. Open: facts already written under the name are not moved to a new entity (memory keeps no record of the name a claim came in under).
- Agent memory, same name two people (OliviaDB/oliviadb#600): export and erasure of a name cover every entity filed under it, and `Name [value]` addresses one of them (also `GET /v1/path`); the erase report lists `entities`.
- Docs: the Kafka page gives the Maven coordinates of the connectors, where the plugin archive is (the GitHub Release of `oliviadb-java`; 0.6.0 has none, so how to build it), the steps to install it into a worker's `plugin.path`, and source and sink connector configurations. Refs OliviaDB/oliviadb#534
- Test `gcommit::tests::concurrent_writers_share_syncs` no longer fails on a loaded machine: it passed at 12 writes per sync, where the same run gives 11 to 12 under load (no wait at all gives 8); it now needs 10, in up to four attempts. The group commit itself is unchanged (the test fails the same way on the 0.6.0 trunk and on main).
- Native maintenance trims an expired change journal in portions (at most 1,000 entries or 256 KiB of keys a commit, the write guard released between them, two seconds a pass) instead of collecting every key under the write guard and committing once. The watermark is persisted first and the journal is the progress record, so a pass after a crash or after a stopped pass continues even when the watermark did not move (before, entries left after the watermark moved were never trimmed). Test: `expired_journal_is_trimmed_in_portions_and_resumes`; `oliviadb_core::journal::trim_some`. Refs OliviaDB/oliviadb#468
- Native `search` reads the aggregate's nodes with a budget instead of materialising the whole tenant prefix first: it stops at one entry beyond 100,000 nodes or 64 MiB (keys and values) and refuses with the documented 501, so memory and bytes read are bounded however large the aggregate is (before, the whole prefix was copied into memory and counted afterwards). Test: `search_over_an_aggregate_beyond_its_limits_is_refused`. Refs OliviaDB/oliviadb#467
- `oliviadb codegen --help` lists `--api` and `--admin`, and `oliviadb load --help` lists `--replace` (the help text only). Refs OliviaDB/oliviadb#598, OliviaDB/oliviadb#613

- Release: the macOS libraries from the Linux cross build export only their C interface. Zig's Mach-O linker accepts `-exported_symbols_list` and ignores it, so the 0.6.0 build exported thousands of Rust and aws-lc symbols (the `check-macho` step failed), and every global was a root of `-dead_strip` (18-30 MB libraries). `tools/macos/cross-build.sh` now links with `-Zdefault-visibility=hidden` and C `-fvisibility=hidden`, and `tools/macos/hide-exports.py` applies each library's export list to the linked file; `liboliviadb_embedded_ffi` gets its `@rpath` install name (`llvm-install-name-tool`) and `liboliviadb_embedded_node` an `@rpath` install name (`build.rs`), `check-macho.sh` accepts the N-API entry points and no longer dies with `echo: I/O error` when it prints the offending symbols. Refs OliviaDB/oliviadb#274

## [0.6.0] - 2026-12-18

### Added

- Per-call block counters: the `stats` of `DLI_EXPLAIN` and of every `profile=stats` / `explain=stats` answer have `blocks` (`data_blocks`, `cache_hits`, `cache_misses`, `disk_reads`, `tables`, `index_partitions`, `filter_partitions`, `block_span`), counted on the calling thread from the node's block cache, so concurrent requests are not in them. Tests: `block_counters.rs` (a record that fits one block against one that spans a dozen, GU and GNP to GE) and `dli_programs.rs`. Docs: observability page. The lookup costs one thread-local read when no profile is active. Refs OliviaDB/oliviadb#434
- Rust typed clients: generated `<Type>Key` for a type with no parent and no twins (`MerchantKey::new("M1")`, a path `get` takes, `impl Keyed`); `ref.key()` returns that type (`Result<MerchantKey>`) and the decoded parts moved to `ref.key_parts()`; `Ref` has no `Default`, so a generated model never holds an empty reference. Upgrade: rename `ref.key()` to `ref.key_parts()` where you compared parts; types with a parent or twins keep `key_parts()` only. Refs OliviaDB/oliviadb#344
- TypeScript and Python typed clients: generated `<Type>Key` (the typed path of a type with no parent and no twins) and `ref.key()` returning it, for `db.get(key)`; the decoded parts moved to `ref.keyParts` (TypeScript) and `ref.key_parts` (Python), Java's to `ref.keyParts()` (its typed key of a reference stays `Merchant.of(ref)`: the path class cannot be derived from `Ref<T>`). Upgrade: rename `ref.key` where you compared parts; see `docs/upgrade-0.6.md`. Refs OliviaDB/oliviadb#344
- Typed clients: a reference gives (`key_parts`, `keyParts`; the entries above say which name) a reference's decoded key parts and Python has `Ref.to`; no reference is `null`/`None` (the Java Jackson modules read a JSON null as `null`, not `Ref("")`), `isNone` is deprecated and `""` is still read. Upgrade: replace `ref.isNone()` by a test for `null`. Refs OliviaDB/oliviadb#344
- `api_keys[].profile` names the access profile of a key: the key's principal is the profile's and, without `scopes`, `read` and `write` follow from its grants (`admin` stays explicit); a disagreeing principal, an unknown profile or no `schema` is refused at start. Refs OliviaDB/oliviadb#264.
- A service profile with no `txn scope` line whose direct writes name several aggregates is `txn scope cross`; `txn scope aggregate` keeps one. `oliviadb profile check` marks the inferred scope and `cross_txn: false` keeps it at `aggregate`. Upgrade note in `docs/upgrade-0.6.md`. Refs OliviaDB/oliviadb#264.
- Docs: a service on a high-availability pair uses the typed client over HTTP (protocols, SDKs and the skill say so alike), and the Spring page says what a read sees after a commit. Refs OliviaDB/oliviadb#264.

- `oliviadb codegen --api 2` writes a typed `find` for each index a profile may use (`find_card_by_pan(pan)`, `findCardByPan(pan)`), returning a `Find` of the SDK that builds the `GET /v1/find` question and reads the answer into the generated root model (Rust, Python, TypeScript, Java). The TypeScript code uses `Ref.codecOf`. Refs OliviaDB/oliviadb#114
- `oliviadb dev [SCHEMA.olv]`: one command for a local development server (no TLS on 127.0.0.1, a key kept in the directory, a generated access profile for the principal `dev` with every grant; refused when `OLIVIADB_ENVIRONMENT` is `production`); a concepts page, [Consistency and transaction scope](docs/consistency-transactions.md). Refs OliviaDB/oliviadb#264
- Naming (Refs OliviaDB/oliviadb#257): the key scope `memory` is `write` (`api_keys[].scopes`, `oliviadb-mcp --scopes`, token scope `oliviadb.write`); the state document counter is `revision` (`expected_revision` on `state_put`; answers carry `revision` beside `version`); `memory_read` takes `before_count` and `after_count`; `as_of` of exports and DL/I reads takes an RFC 3339 time. Each old name stays as a deprecated alias ([upgrading to 0.6.0](docs/upgrade-0.6.md)).
- Docs: Get started opens with the path (install, first write, the steps) and puts the explanation of the database and the optional coding-agent skills after it; the Build menu is grouped (clients and typed code, reading and writing data, APIs and integrations; Spring Boot and the typed clients first) and the upgrade pages are one group. No page moved: every URL is unchanged. Refs OliviaDB/oliviadb#264
- Naming: `api_keys[].scopes` (configuration), `oliviadb-mcp --scopes`, `?explain=plan|stats` and the `explain` argument of MCP `aggregate_read`/`dli_read` name the key scopes and the query plan; `profiles`, `--profiles` and `profile=explain|stats` stay as deprecated aliases (both names of one setting together are refused). The documentation says "key scope" and "query plan" throughout. Refs OliviaDB/oliviadb#257
- SQL projection: psqlodbc 17 (unixODBC) `SQLForeignKeys`, `SQLStatistics`, `SQLProcedureColumns` and `SQLColumnPrivileges` work: the driver's foreign key query is answered from the key view, `pg_index.indkey`/`indoption` are `int2vector`, `pg_proc` has the argument columns, `has_function_privilege`, and `information_schema.column_privileges` exists. Refs OliviaDB/oliviadb#181.
- `oliviadb codegen FILE --lang openapi --profile NAME --out DIR` writes `openapi.json`, the OpenAPI 3.1 document of one profile typed per node type (`<Type>Fields`, `<Type>Node`, `GET`/`POST`/`PATCH` of each type path), the same schemas as `GET /v1/openapi/schema.json` (the server now builds them with the code of `oliviadb-schema`). Refs OliviaDB/oliviadb#313
- `POST /v1/admin/pitr/begin` (admin): take the PITR baseline on the running server. Each tree, under its write lock, flushes, switches WAL retention on and hard-links its tables and copies its manifest and live logs (`Db::checkpoint`), so writers wait for a few small copies; the trees are taken at their own versions and the baseline version is the newest of them. A restore replays each tree's log after that tree's version. `pitr restore` never brings back a key destroyed after the cut (the keys come from the live directory). Restore drills are documented and tested. Refs OliviaDB/oliviadb#293
- Server option `pitr_archive` (`baseline`, `out`, `interval_secs`, `s3`): the server seals a cut, ships the log of its trees and uploads it by itself every interval; `/metrics` reports `oliviadb_pitr_archive_lag_seconds` and the other `oliviadb_pitr_archive_*` series. A ship and an upload of one archive no longer run at the same time (the second waits). Refs OliviaDB/oliviadb#293
- `oliviadb pitr ship --s3 s3://BUCKET[/PREFIX] [--s3-endpoint URL] [--s3-region R]` copies the continuous archive to an S3-compatible object store under the directory archive's rules (add-only, an existing object must match, pieces before manifests, the store's chain must be a prefix of the local one), and `oliviadb pitr fetch` rebuilds the archive from the store, checked against the baseline. Signed with Signature Version 4 (checked against botocore); not yet run against a real store. Refs OliviaDB/oliviadb#293
- `oliviadb pitr begin --server HOST:PORT --out DIR`: the baseline of a running DL/I server (`oliviadb serve --store`), taken inside the process with all stores at one moment (no stop); the server refuses it while writes are frozen. Refs OliviaDB/oliviadb#293
- `oliviadb pitr ship`: copy the retained WAL of a running server to a continuous archive without stopping it (it reads each log to its last whole record and does not lock the stores). Each ship adds write-once pieces and a manifest chained by digest to the one before and to the baseline, so a missing, changed, reordered or truncated piece is found at the next ship and at restore; a cut that some tree does not yet hold is refused. `pitr restore` reads both kinds of archive. Refs OliviaDB/oliviadb#293
- Native protocol route `0x15 FIND` (`GET /v1/find/{type}`, JSON answer), for the clients' `find` call. Refs OliviaDB/oliviadb#114
- MCP tool `aggregate_find` (`GET /v1/find/{type}`): ask a node type by the value of its fields, the server chooses the index; `find` also uses an index whose leading parts are key parts of the type (`index card_by_pan on Customer/Card(pan)`). Refs OliviaDB/oliviadb#114
- SQL projection, found by running psqlodbc 17 through unixODBC: a `FROM` of left-deep join groups in parentheses (`((a JOIN b ON ..) LEFT JOIN c ON ..)`) parses, `pg_class.relhassubclass` and `pg_index.indnkeyatts` exist, and the driver's `SQLPrimaryKeys` and `SQLSpecialColumns` queries are answered; `SQLColumns` now works. Still failing with psqlodbc: `SQLForeignKeys`, `SQLStatistics`, `SQLProcedureColumns`, `SQLColumnPrivileges` (docs/sql.md). Refs OliviaDB/oliviadb#181.
- Collection answers have one canonical shape: `?shape=v2` (or `Accept: application/vnd.oliviadb.v2+json`) answers listings, `batchGet`, `lookup`, `find` and memory `facts/list` as `items` (and `next`), a lookup's `root` as `node`; the old members `nodes`, `results` and `facts` stay the default and carry a `Deprecation: true` header. `POST /v1/aggregates:batch-get`, `/v1/admin/aggregates:erase` and `/v1/admin/subjects:erase` are second spellings of the routes of the same handlers. The OpenAPI document names the parameter and the aliases. Refs OliviaDB/oliviadb#259
- Kafka Connect source connector (`oliviadb-kafka-connect` `OliviaDbSourceConnector`): the change stream on topics, resumable by position; docs/kafka.md. Refs OliviaDB/oliviadb#179.
- Schema language: `placement` on a `ref` field of a child type declares that the child places the referenced record in its hierarchy and adds the reverse index (`Family_Child_person` for `Family/Child`, field `person`) that finds every place; refused on a field that is not a `ref`, on an aggregate's own field, or beside a hand-written index of that name. The family and company example uses it. Refs OliviaDB/oliviadb#243
- `GET /v1/aggregates/<path>?include=<ref field>`: a node or a listing returned with the record each node's `ref` field names, read as the caller's own read of it (grants, masks and row rules apply; a target the caller cannot read is an error entry in `included`, not a null); refused with 422 on a tree, count or relative `ref`. Refs OliviaDB/oliviadb#243
- Docs: tested try-it examples for a fill step (`for T fill F = V`) and for `migrate --rollback` in the migrations guide (docs-snippets groups `guide-fill` and `guide-split`). Refs OliviaDB/oliviadb#183, Refs OliviaDB/oliviadb#244
- `oliviadb migrate --rollback STEP`: runs the inverse of a finished copy, split or merge step (guarded, resumable, nothing deleted) and records the step as `rolled_back`; docs: the online consistency story and why record types carry no version of their own. Refs OliviaDB/oliviadb#244
- `oliviadb bulk export` (and `GET /v1/admin/bulk/export`, native `ADMIN_BULK`, MCP `admin_bulk_export`): `*` in the place of a key (`Customer/*/Account`) exports that listing under every parent, and `--tree` (`tree=true`) exports a listing with every descendant of each record, both at one version in key order and resumable (the cursor is the path of the last record). `--format csv-table` writes one table per record type with a column per field, for BI tools (export only). A `*` anywhere else stays a 400. Refs OliviaDB/oliviadb#294.
- `GET /v1/openapi/schema.json`: the OpenAPI document of the deployed schema as the caller's profile sees it, with typed `fields` (`<Type>Fields`, `<Type>Node`) and the operations of each node type's path for the types, fields and operations the profile grants, so generated clients are typed per schema. Refs OliviaDB/oliviadb#313
- `oliviadb migrate`: a fill step (`for Customer fill credit = 0`) writes a value into the nodes whose optional field holds none, guarded by a check that it is still null, and `--materialize` holds a schema step that makes the field required with a backfill until a finished fill step precedes it, so the data is complete before the change takes effect. Refs OliviaDB/oliviadb#183
- Docs: "Storing trees: relational patterns, and when OliviaDB replaces them" (`docs/storing-trees.md`, nav under Concepts) covers adjacency list + recursive CTE, closure table, nested sets and materialized path / `ltree` with costs and failure modes, the OliviaDB model (one-call tree reads, sibling order, logical relationships, synchronous secondary indexes, atomic subtree `move`), when to stay relational, and a worked five-level catalogue (`guide-trees`); "A tour of OliviaDB" (`docs/tour.md`) and "Features" (`docs/features.md`) provide the guided feature tour with visuals covering asynchronous aggregate vector indexes (`guide-tour`), built-in embedder and reranker, masking and access profiles, every on/off switch, and plugging in your own models. Refs OliviaDB/oliviadb#246, Refs OliviaDB/oliviadb#184
- `GET /v1/find/<type>?by=<fields>&key=<values>`: ask a native node type by the value of its fields and let the server choose the index (a synchronous, unconditional index whose leading parts are those fields, preferring a granted and a unique one); without one the answer is 422 `no-index` that names the index to declare, never a scan; `index` in the answer names the index used, so renaming an index needs no change in the program. Refs OliviaDB/oliviadb#114
- Release: the macOS libraries and programs are stripped of debug sections after the zig link (`llvm-strip --strip-debug` in `tools/macos/cross-build.sh`; zig's linker ignores cargo's `strip = "debuginfo"`, which left the DWARF of the standard library in the Mach-O JNI libraries, about 3x the size), and the build fails if a `__debug_*` section remains. Refs OliviaDB/oliviadb#274
- Embedded servers can parse their server settings in memory with `Config::from_value`, with the same unknown-key checks and relative path handling as file loading. Refs OliviaDB/oliviadb#377

- SQL projection: pgJDBC `getFunctions`, `getProcedures`, `getTablePrivileges` and `getColumnPrivileges` answer with no rows (they failed with 42601 and 42703), and psql's `\dT`, `\dx` and `\dp` queries run: `OPERATOR(pg_catalog.||)`, `SUBSTRING(x FROM a FOR b)`, `pg_class.relacl`, `pg_attribute.attacl`, `pg_proc.prorettype` and `pg_extension` exist (empty access lists, no extensions). Refs OliviaDB/oliviadb#278
- SQL projection: the `interval` type (literals, `timestamp`/`date` ± interval, interval arithmetic and comparison, `timestamp - timestamp`, `date - date`), so `ts >= now() - interval '1 month'` works. Refs OliviaDB/oliviadb#148
- Docs: typed-clients.md and upgrade-0.6.md describe as-of time, idempotency keys, typed refusals and write conditions of the Rust and Python clients. Refs OliviaDB/oliviadb#321 Refs OliviaDB/oliviadb#322 Refs OliviaDB/oliviadb#325 Refs OliviaDB/oliviadb#326
- MCP: each release publishes `server.json` (the `oliviadb-mcp` image) to the Official MCP Registry as `io.github.OliviaDB/oliviadb-mcp` (job `mcp-registry` of `release.yml`, GitHub OIDC, no secret, pre-releases skipped); the name keeps the case of the organization, which the registry's OIDC login requires, and the image label and `tools/docker-test.sh` check the same name. Refs OliviaDB/oliviadb#447
- Docs: segments are stored uncompressed (only shared key prefixes are left out), and deleting a subtree is a range read and one tombstone per node, not a range delete. Refs OliviaDB/oliviadb#445

- Docs site: `robots.txt` and `llms.txt` at the root of `gh-pages` (kept in `docs-root/`, restored by the docs workflow after each release), canonical links and sitemap entries that name `/latest/` instead of the version (mike `canonical_version`), and `tools/check_docs_site.py` run by CI. Refs OliviaDB/oliviadb#433
- Native protocol: CAUGHT_UP (`0x19`; HELLO `change_caught_up=1`, capability `watch.caught-up`): a CHANGES stream says once that it has delivered every change up to the head fixed when it opened, so a client reads a bounded backlog without guessing the end from silence. Refs OliviaDB/oliviadb#354
- `oliviadb schema plan` itemizes a changed profile and marks what it loses (`warning profile app: loses lookup account_by_iban`; grants of every verb, fields, masks, row rules, quotas), and `--fail-on-lost-access` exits 2 when access is lost; `--json` adds `loses_access` and `profile_changes`. Docs: "Write a schema", change it later. Refs OliviaDB/oliviadb#455
- Docs: "Code that survives a change of the tree" in the indexes page (find a child by a unique index instead of building paths; what still breaks; the cost), linked from the schema page; both trees are checked as schema examples and the lookup is tested. Refs OliviaDB/oliviadb#456
- Test: every integrity rule (parent, key, unique index, type and length, required field, ref target, empty required ref, unknown and key fields on update, restrict/cascade/keep and two refs to one target) through `POST`/`PATCH`/`PUT`/`DELETE` and `POST /v1/txn`, in one table; docs list the exceptions (erasure) and the write paths not yet in it. Refs OliviaDB/oliviadb#451
- Server: `audit_proposal_text: "redacted"` keeps the reason, decision and error text of proposals out of the audit log (length and SHA-256 are written instead); the default `"full"` is unchanged. Refs OliviaDB/oliviadb#290
- Server: the orderly-stop marker records the version and the time of the stop; the next start warns when another version stopped last and when files of the data directory changed after the stop (an older server cannot refuse a newer format). Docs: the zero padding of page-aligned table files in the sizing of a reorg. Refs OliviaDB/oliviadb#296
- Docs-as-tests: `tools/docs-snippets.py` runs the start and guide groups on free ports (and rewrites the pages' 8443 and 7655) when either port is taken, so a second run or another server no longer breaks them; the "Try it" requests of Queries are run. Refs OliviaDB/oliviadb#290
- DL/I server: a call-pattern run cut short by `programs.pattern_bytes` gives way to the ordinary read-ahead of the call (it answered with the cut run and cost the program a second request); `oliviadb load --replace` replaces the contents of a store that holds data with a text extract, all or nothing, in one commit (`System::replace_text`). Refs OliviaDB/oliviadb#288
- Agent state: `state_search` takes `lexical: true` (HTTP and MCP): a text query is ranked by BM25 alone, with no embedder, scores are BM25 scores (`score_scale: "bm25"`; 0 for a document that shares no word, which `only_matches` leaves out), so `min_score` cuts by them; it is refused with `semantic` or a `vector`. Refs OliviaDB/oliviadb#429
- Agent state: `state_get_many` (MCP tool and `POST /v1/state/get_many`) reads up to 100 keys of one namespace in one call and answers one entry per key in the order asked, null where there is none; the LangGraph checkpointer needs it to read a checkpoint in one request instead of one per channel. Docs: MCP tools table, server limits. Refs OliviaDB/oliviadb#430

- Docs: testing.md describes the Java `OliviaDbServer` (the ephemeral server as a process, no Docker) and what is open in the other languages. Refs OliviaDB/oliviadb#119
- `oliviadb codegen --lang java --spring` writes a read-only (`AggregateMapping.readOnly`) or append-only (`appendOnly`) repository for a root whose profile lacks `insert`, `update` or `delete`, and prints one line for it; it printed no repository before. Refs OliviaDB/oliviadb#253
- Network API: `ETag` on a node read and `If-Match` / `If-None-Match: *` on writes to a node, checked inside the write's transaction (412 `precondition-failed`); the OpenAPI document declares the headers and the 410 of `POST /v1/txn`. Refs OliviaDB/oliviadb#259
- Native aggregates: conditions on a write. `update`, `put` and `delete` take `where` (on the node before), `after` (on the node after), `if_version` and `scope: "aggregate"` (the node and its whole subtree: a stale delete of a parent is refused after a child changed, also for `unchanged`), `returning` (fields after the operation); a comparison's value may be a field of the node or `neg`, `plus`, `minus`, `coalesce`; a failed condition is 412 `condition-failed` with `phase`, `condition`, `condition_name` and the operation's `op_index`; 404 and 409 refusals carry `reason`; a transaction with two operations on one key reached through `$name` is refused (422 `alias`). `GET /v1/capabilities` and READY's `features`, `txn_max_records`, `txn_max_bytes` list what a server supports. Docs: "Conditions on a write". Refs OliviaDB/oliviadb#321, Refs OliviaDB/oliviadb#250, Refs OliviaDB/oliviadb#320, Refs OliviaDB/oliviadb#326
- Tests: seeded simulations against reference models for the server's transaction path (`POST /v1/txn`: insert, update, delete, `check`, a unique index; all or nothing) and for DL/I call sequences with their positions (GU, GN, GNP, GHN with DLET and REPL); a few seeds in every pull request, more in the nightly run (`OLIVIADB_SIM_SEEDS`); how to run them in `docs/testing.md`. The simulator with background threads and the cross-protocol differential stay open. Refs OliviaDB/oliviadb#301
- Index advisor: the server counts, per query shape (type and the names of the tested fields, no values; at most 1024 shapes), the records a `where` listing examined against those it returned, and the reads of each lookup index. `GET /v1/admin/index-advice` (also `ADMIN_STATS` path `index-advice` and the MCP tool `admin_index_advice`) and `oliviadb indexes advise --native-socket FILE [--min-examined N] [--json]` list the missing indexes with the `index ... on ...` line to add, the shapes an existing index would serve (`use_lookup`), the indexes never read and those another index begins with; page "Index advice" in `docs/operations.md`, tested. Refs OliviaDB/oliviadb#216
- SQL projection, ETL and BI drivers: `SHOW TRANSACTION ISOLATION LEVEL` (pgJDBC `getTransactionIsolation` failed with 42601), `SET TIME ZONE`, `SET NAMES` and `pg_catalog.pg_tables` / `pg_views` answer; `docs/sql.md` gains "ETL and BI tools": what was run (psql 16, pgJDBC 42.7.15, psycopg 3 and 2), what works, what is refused (server-side cursors, `COPY`, writes), and the tools that were not run. Refs OliviaDB/oliviadb#181
- Docs: "Kafka" (`docs/kafka.md`): the Kafka Connect sink connector `oliviadb-kafka-connect` (record to path and fields, `PUT` and `DELETE`, delivery and idempotency, what is not tested). Refs OliviaDB/oliviadb#179
- Container image: the labels Artifact Hub reads (`io.artifacthub.package.readme-url`, `org.opencontainers.image.created`, category, keywords, license, maintainers, url, documentation, vendor), `docker/artifacthub-repo.yml` and `tools/artifacthub-push.sh`, which pushes it under the tag `artifacthub.io` (the release does so when `OLIVIADB_ARTIFACTHUB_REPOSITORY_ID` is set); docs `docker.md`, "Artifact Hub".

- Docs: the LangGraph page: `delete_for_runs`, `copy_thread`, `prune`, transcripts and delta-channel history of the checkpointer, async without a worker thread, the store's `refresh_ttl` and `index` with your own embedding function (the matching "Not supported" lines removed). Refs OliviaDB/oliviadb#380, OliviaDB/oliviadb#381, OliviaDB/oliviadb#382
- Docs: "Framework adapters" rewritten for a developer arriving from a framework: what the adapters give, a two-minute start, a section per framework (LangGraph first, then CrewAI, LlamaIndex, Google ADK, OpenAI Agents SDK, Microsoft Agent Framework, Vercel AI SDK, Mastra, LangChain4j, Spring AI) with install, a runnable example, what it stores and its limits, MCP versus an adapter, and troubleshooting; a new page "LangGraph: checkpointer and store" (`framework-adapters/langgraph.md`, anchors `#langgraph-checkpointer` and `#langgraph-store`) with the thread and checkpoint model, resume, time travel, async, large values, deletion, and the store's namespaces, search, TTL and batch, and what is not supported. The Python examples run in CI as the `adapters` group of `tools/docs-snippets.py` (a virtual environment per framework, `OLIVIADB_ADAPTER_VENVS`).
- Agent memory (durable tree) and agent state keep 4 MiB of zero-filled space ahead of their write-ahead logs, as the DL/I stores do, so a log sync persists the data and not also a new file length (preallocation measured 2 to 3.5 times cheaper per sync in a container, indicative only; the count that is tested is the log length, a whole number of steps). Recovery over a stale zero tail is the core's (`tests/log_prealloc.rs`). Refs OliviaDB/oliviadb#210
- Memtable policy over many trees measured (`benches/memtable_policy.rs`): a shared budget of a quarter of the trees' own sizes cut peak memtable memory from 78 to 64 MiB with an unchanged p99.9 commit latency; a sixteenth cut it to 27 MiB but raised the p99.9 from 0.06 ms to 4 ms (many small tables, compaction). The shared budget (`memtable_mb`) was already in the engine and stays optional; the runbook says how to choose it. Indicative numbers from a loaded host, two runs. Refs OliviaDB/oliviadb#205
- Agent state write cost counted: with the log preallocated an acknowledged state write is exactly one file sync (50 sequential writes, 50 syncs, `tests/state_write_syncs.rs`); no further sync can be removed without weakening durability, so the remaining cost of a state write is the wait for that sync, the seal and, for a new subject, the key file (two syncs, group-synced by directory; the key must be durable before a record sealed with it is acknowledged, so that stays). No time claim: the measuring host was not quiet. Refs OliviaDB/oliviadb#210
- DL/I sync point cost counted: with the log preallocated a sync point (an ISRT, or a GHU and REPL, then the sync point) is exactly one file sync, and a window that includes a log switch adds at most 4 file syncs per flush; the "extra syncs around the sync point" are not there, the remaining cost of a sync point is the wait for that one log sync (`tests/sync_point_syncs.rs`; no time claim). Refs OliviaDB/oliviadb#210
- DL/I server and client library: compact call frames on the native protocol (HELLO option `dli_compact`, spec `dli-programs.md` 3.9): a call's PCB mask and areas and an answer's go as the bytes that differ from the program's last call on the PCB. A repeated GU is 14 bytes of request body against 106 and 11 bytes of answer against 70; the library's `read_ahead.c` run sends 1519 request bytes against 2648 and receives 3333 against 5435. Old clients and servers keep the old frames; `OLIVIADB_DLI_COMPACT=0` turns it off. Refs OliviaDB/oliviadb#202
- Docs: "Replace a segment and move on in one round trip" (`integration.md`): a REPL and the next hold call as one `oliviadb_call_group`, each member with its own status, the group stopped at a refused REPL. Refs OliviaDB/oliviadb#201
- Docs: the audit of the Python and Java clients' per-frame network overhead (`protocols.md`): `TCP_NODELAY`, one buffer and one write per frame, TLS records; no change was needed. Refs OliviaDB/oliviadb#203
- Native protocol: audit of the per-frame network overhead (`TCP_NODELAY` on the server and the clients of this repository, one buffer per frame, one write and one TLS record for frames queued together), written into `docs/protocols.md` and kept by a test that fails on a split frame or a write per frame. Refs OliviaDB/oliviadb#203
- Agent memory (durable tree) and agent state keep 4 MiB of zero-filled space ahead of their write-ahead logs, as the DL/I stores do, so a log sync persists the data and not also a new file length (preallocation measured 2 to 3.5 times cheaper per sync in a container, indicative only; the count that is tested is the log length, a whole number of steps). Recovery over a stale zero tail is the core's (`tests/log_prealloc.rs`). Refs OliviaDB/oliviadb#210
- Memtable budget across trees: `memtable_mb` (image `OLIVIADB_MEMTABLE_MB`) is one budget for the memtables of every tree of the process (it was built unlimited, so no tree ever flushed early because of the others); `cache_mb` is now allocated once for the process, the DL/I stores share the node of agent memory (before, they took a second cache of the same size). Counted tests: peak memtable bytes of four trees bounded by the budget, one node shared. Refs OliviaDB/oliviadb#205
- `oliviadb-embedded-jni` (`liboliviadb_embedded_jni`, JNI for the Java SDK) and `oliviadb-embedded-node` (`liboliviadb_embedded_node`, an N-API addon for the JavaScript SDK) over the embedded C ABI; the ffi crate has a handle registry (`registry`) for them. The three libraries and `oliviadb_embedded.h` are in each release archive (Linux and macOS) and in the native image the SDKs' CI takes them from; `docs/embedded-aggregates.md` covers Java and JavaScript. Refs OliviaDB/oliviadb#212
- `oliviadb-embedded-ffi`: the embedded aggregates through a C ABI (`liboliviadb_embedded_ffi`, version 1: open, fresh tenant, request, NDJSON load, close; no global allocator, panics caught), the library behind the Python `oliviadb.embedded`; `docs/embedded-aggregates.md` is its reference page (Java and JavaScript next). Refs OliviaDB/oliviadb#212
- Docs: "SDK parity by language" (`docs/sdk-parity.md`), generated from the four client repositories by `tools/sdk_parity.py` (reconnect, retry, busy, error base, async), and the plan for embedded aggregates in Java, Python and JavaScript (`docs/embedded-aggregates.md`). Refs OliviaDB/oliviadb#262, OliviaDB/oliviadb#212

- Agent memory: write-time entity matching. A name that no entity has joins the one entity of the tenant it matches (a nickname, an initial, a title, "Family, Given", marks, a company form, two letters swapped) when exactly one does and the score reaches `match_threshold` (default 0.85); a person of the same name is told apart by a qualifier in the text (`Ada Fox (the pianist) ...`) or an identity attribute (`date_of_birth`, `employee_id`, ...). On the 920 labelled pairs of `bench/dedup/pairs.json` missed duplicates fall from 64.3 % to 14.8 % and false merges from 11.1 % to 0 % (`docs/benchmarks-dedup.md`). New server settings `memory_matching` (`match_threshold`, `dedupe_cos`, `identity_attrs`, `attribute_aliases`, `split_large`); a route and tool `memory_add_alias` (`POST /v1/admin/memory/aliases`, admin). Refs OliviaDB/oliviadb#424
- Agent memory: an episode larger than the recall budget is shown by its best-matching parts (`[N of M parts; memory_expand reads all]`) instead of leaving the pack empty; `split_large: false` restores the empty pack. Refs OliviaDB/oliviadb#425
- Benchmarks: tree workloads against PostgreSQL's adjacency list with recursive CTE, closure table, `ltree` and nested sets (a 33,931-node bill of materials seven levels deep and a 5,000-comment thread): `tools/bench/trees/run.sh`, results and conditions in `docs/benchmarks-trees.md`. Refs OliviaDB/oliviadb#245
- Benchmarks: write-time deduplication of agent memory measured on a published labelled set of 920 claim pairs (false merges and missed duplicates by category, thresholds and what is configurable): `tools/bench/dedup/run.sh`, `bench/dedup/pairs.json`, `docs/benchmarks-dedup.md`. Refs OliviaDB/oliviadb#209
- Benchmarks: LongMemEval-V2 documented from its public definition, with what stops an accuracy run here and the parts that were run (small-tier ingest, query latency, answer-phrase presence): `tools/bench/lme2/run.sh`, `docs/benchmarks-longmemeval-v2.md`. Refs OliviaDB/oliviadb#194
- Benchmarks: the status of the 0.6.0 benchmark issues (DL/I results already published, the SQL, embedded and pgvector comparisons not yet measured) in `docs/benchmarks.md`. Refs OliviaDB/oliviadb#185, OliviaDB/oliviadb#211
- Docs (LangGraph): requests per checkpoint read (`state_get_many`), `search_mode="lexical"` is BM25 alone, `ttl_config["refresh_on_read"]`. Refs OliviaDB/oliviadb#430, Refs OliviaDB/oliviadb#429, Refs OliviaDB/oliviadb#382

- Docs: the LangGraph page: `delete_for_runs`, `copy_thread`, `prune`, transcripts and delta-channel history of the checkpointer, async without a worker thread, the store's `refresh_ttl` and `index` with your own embedding function (the matching "Not supported" lines removed). Refs OliviaDB/oliviadb#380, OliviaDB/oliviadb#381, OliviaDB/oliviadb#382
- Docs: "Framework adapters" rewritten for a developer arriving from a framework: what the adapters give, a two-minute start, a section per framework (LangGraph first, then CrewAI, LlamaIndex, Google ADK, OpenAI Agents SDK, Microsoft Agent Framework, Vercel AI SDK, Mastra, LangChain4j, Spring AI) with install, a runnable example, what it stores and its limits, MCP versus an adapter, and troubleshooting; a new page "LangGraph: checkpointer and store" (`framework-adapters/langgraph.md`, anchors `#langgraph-checkpointer` and `#langgraph-store`) with the thread and checkpoint model, resume, time travel, async, large values, deletion, and the store's namespaces, search, TTL and batch, and what is not supported. The Python examples run in CI as the `adapters` group of `tools/docs-snippets.py` (a virtual environment per framework, `OLIVIADB_ADAPTER_VENVS`).
- Agent memory: `recall` takes `thread_only` (HTTP `/v1/memory/recall`, MCP `memory_recall`): with `thread` it keeps only the episodes of that thread in the pack (`thread` alone only favours them); facts and digests carry no thread and are left out; without a thread the call is refused. Refs OliviaDB/oliviadb#399.
- Docs: "Ordered siblings", a threaded-comments and outline template on `ordered` children (insert after a given sibling, move up or down, promote or demote, read in display order, page one level), how the order is stored and what an insert in the middle costs; the page's schema is tested. Refs OliviaDB/oliviadb#242
- Native aggregates: `move` and `copy` of a subtree as operations of a transaction (`{"op": "move", "path": ..., "to": ...}`, a twin placed by `position`): every key of the subtree is rewritten in the one transaction, with its index entries; refused by name for another type, a destination inside the subtree, data-subject aggregates and subtrees with references; new page "Moving a subtree" and the cost in `docs/limits.md`. Refs OliviaDB/oliviadb#241
- Native aggregates: tree reads `depth=N` with `tree=true` (also a member of `batchGet`), `ancestors=true` (the path from the root to a node's parent, root first) and `descendants=true` (the nodes below a node the profile may see, in all and by type), in the HTTP, native-protocol and row forms; the spec is `native-protocol.md` 4.8. Refs OliviaDB/oliviadb#240
- Partial indexes: `index NAME on PATH(...) where FIELD = value` (also `!=`, `in (...)`, `is present`): a node has an entry only while the condition is true of it, entries follow a write that moves a node in or out, and `unique` holds among the nodes in the index; `schema plan` rebuilds an index whose condition changes. A query is answered from it only when the call names the index. Refs OliviaDB/oliviadb#217
- IMS sparse indexes: an imported secondary index with `NULLVAL` on one character search field gets the partial-index condition `where FIELD != "<char repeated>"`; `oliviadb_dli::ir::native_index_refusal` refuses an index with `EXTRTN=` (naming the exit) or a `NULLVAL` no condition can say, for a native build. Refs OliviaDB/oliviadb#217
- DL/I compatibility matrix: `docs/dli-compat-matrix.md` is generated from the DL/I engine's test sources by `tools/dli-matrix.py` (calls by access method, logical relationship kinds and rules); `check.sh` fails when it is stale. Refs OliviaDB/oliviadb#206
- IMS operational scenario tests (`oliviadb-dli/tests/ops_scenarios.rs`): unload and reload, reorganisation after churn, load with lookups, range delete, checkpoint and restart, with work bounds at two sizes. Refs OliviaDB/oliviadb#370

### Fixed

- DL/I: a qualified GU of a dependent no longer costs time in proportion to the unit of work's own uncommitted inserts. The check for another program's pending insert walked the calling program's own entries; they are kept per program now and never walked. Load of N roots with a GU read-back after each DESC ISRT and one sync point, in process: 1,000 roots 125 ms before, 55 ms after; 4,000 roots 1,995 ms before (16x for 4x), and 12,000 roots 667 ms after (linear). Refs OliviaDB/oliviadb#490
- Recovery: the zero-filled space of a preallocated write-ahead log is no longer reported as a cut incomplete record (`bytes_cut`, the recovery line after a clean stop); a Redis node command on a server without native data reaches the data plane again (a draining server answers TRYAGAIN).
- A `get X/{id}/**` grant no longer overrides the `limit` of a `list` or `range` grant that covers the same listing: the list grant governs, a request over it is 403, and the subtree `get` serves a listing only where no list or range grant covers it. Refs OliviaDB/oliviadb#275.
- The `budget_ms` of a model service is the budget of a whole call: the batches of one embed or rerank call share it instead of each having a full budget. Refs OliviaDB/oliviadb#275.
- docs/limits.md: the size of the JNI library measured natively (4.4 MB alone, 5.2 MB with the other release packages) against the 17-19 MB of the macOS cross build, and what is open. Refs OliviaDB/oliviadb#274
- `oliviadb COMMAND --help` describes every flag of the command and ends with the exit codes; `oliviadb dli COMMAND` is a name for the DL/I system's commands (`dli status`, `dli serve`, ...), so that `--server` is not read as the URL of `oliviadb-server`. Refs OliviaDB/oliviadb#263
- `oliviadb schema check` refuses a `ref` statement (a relationship without a field) in a native aggregate, which the server answers with 501 for every request, and warns of `residency`, `placement`, `partition by range`, `tier` and `group` on a native aggregate, which are recorded and change nothing yet. Refs OliviaDB/oliviadb#258
- DL/I: a concatenated key over 65,535 bytes of a logical parent or of a change record is refused with an error instead of being written with a wrapped length prefix; docs/limits.md lists the HDAM address, partition number and replicated log rows. Refs OliviaDB/oliviadb#213
- `on delete restrict` is no longer bypassed when two `ref` fields of one record point to the same target: a delete of the target applied only the rule of the last field written (so a `restrict` next to a `keep` or `cascade` let the delete through, and a `cascade` next to a `keep` left a dangling reference). The strictest rule now applies (restrict, then cascade, then keep); the check reads the referring record, so stores written by earlier versions (0.5.5 and before) are protected without a rebuild. Records that already hold a dangling reference from such a delete are found by reading each `ref` field and looking its target up (SQL: a `LEFT JOIN` of the referring table to the target, `WHERE target.id IS NULL`). Refs OliviaDB/oliviadb#489
- Generated Rust clients: the comparison method of a field named like a keyword is `ref_cmp`, not `ref__cmp` (rustc `non_snake_case` warning); the same for the `_range` method of an index. Refs OliviaDB/oliviadb#275

- A required `ref` refuses the empty text on every write path (422 naming the field; a node stored earlier with `""` stays updatable while the field is left as it is), and an `optional` ref given `""` is stored as no value (null). Docs: "References" in the schema language page, with how to find and migrate existing records. Refs OliviaDB/oliviadb#449
- Native aggregates: an `update` (`PATCH`, `update` in `POST /v1/txn`, and the same operations over the native protocol, MCP and proposals) with a field the type does not have, or with a key field, is refused with 422 and `field`, as an insert is; before, it answered 200 and dropped the field (an update that named both a good and an unknown field changed only the good one). Callers that send extra fields in updates now get 422. Refs OliviaDB/oliviadb#448
- `on delete restrict` is no longer bypassed when two `ref` fields of one record point to the same target: a delete of the target applied only the rule of the last field written (so a `restrict` next to a `keep` or `cascade` let the delete through, and a `cascade` next to a `keep` left a dangling reference). The strictest rule now applies (restrict, then cascade, then keep); the check reads the referring record, so stores written by earlier versions (0.5.5 and before) are protected without a rebuild. Records that already hold a dangling reference from such a delete are found by reading each `ref` field and looking its target up (SQL: a `LEFT JOIN` of the referring table to the target, `WHERE target.id IS NULL`). Refs OliviaDB/oliviadb#489
- An unknown query parameter on a memory or state route (`POST /v1/memory/recall?bogus=1`, `POST /v1/state/get?bogus=1`) is refused with 400 naming it, as on the native routes; `docs/upgrade-0.5.md` names the automatic backup `<dir>.pre-<version>-backup`. Refs OliviaDB/oliviadb#296

- Agent state: a read made while another write was in flight showed the version of that write with the value before it (the value was read as of what a reader may see, the version as the newest), so two compare-and-set writers that read together could both win; a value is now shown with its own version in get, list and search. Refs OliviaDB/oliviadb#411
- Agent state: a namespace whose items have all expired is no longer listed by `state_namespaces` (and so not by LangGraph's `list_namespaces`): it is listed while it holds a live item, the same view as get, list and search. Refs OliviaDB/oliviadb#427
- Agent state: a reverse listing (`state_list` with `reverse` and `limit` 1, the latest checkpoint of a LangGraph thread) reads backwards from the end of the namespace and reads about one page of records, not every item of the namespace; a test counts the records read at 200 and 4000 items. Refs OliviaDB/oliviadb#428
- An ordered index may have an optional part: a node without a value for it has no entry in the index (a unique index allows any number of them), where the schema check refused it; a vector index part must still be required. Refs OliviaDB/oliviadb#217
- `schema plan` names a likely type rename when a removed type and a new type of the same parent have the same key and numbered fields, and the schema language page tells how to move to a new type (a rename that carries the stored nodes is not in the language). Refs OliviaDB/oliviadb#314
- SQL: `id = ANY ($1)` with an array parameter (binary `_text`, `_varchar`, `_int2`, `_int4`, `_int8`, `_bpchar`, `_numeric`, `_float4`, `_float8`, `_bool`, or text form, with or without `::text[]`), `id = ANY (ARRAY[...])` and an `OR` of equalities on one column are key lookups like `IN` (a `get`-only grant may use them); `ARRAY[...]` is accepted; `id LIKE 'abc%'` on a text key reads only the keys with that prefix. Refs OliviaDB/oliviadb#279
- `schema check` refuses a second profile for the same service, agent or program (the first won silently and the later grants answered 403), and warns of a `mask` on a key field (the key is in every path) and of a `list` or `range` limit above the 1000 nodes a call answers. Other constructs of the issue (`ref` without a field, `range by` a non-key, placement and partition clauses) are still accepted silently. Refs OliviaDB/oliviadb#258
- `add` to an optional field that has no value says so (`add credit: Customer/C1 has no value of it`, 422) instead of `an integer expected`, and the 412 of a failed `check` against `null` names `null`, not an empty operand. Refs OliviaDB/oliviadb#280
### Changed

- Manifest rotation counts the snapshot and the edits after it separately: the snapshot's size is read back at open (each open used to cost one extra whole-manifest rewrite: 10 reopen-and-flush rounds made 10 rotations, now 0), and the edits after a large snapshot are bounded by the new option `manifest_replay_bytes` (64 MiB by default) so the replay at open does not grow with the store. Tests cover a power loss at every step of a rotation with large keys. Refs OliviaDB/oliviadb#465
- Compaction picking and install no longer cost a pass over the level: per-level byte counters, a binary search for the overlap, and one splice of the catalog instead of `retain` plus `sort`. At 1,000,000 tables per level: size check 20.6 ms before, 0.9 us after; overlap 46.5 ms before, 0.5 us after; install 203 ms before, 12 ms after (four splices; the pointer move behind the run still grows with the level). Refs OliviaDB/oliviadb#471
- The open-table-file cache is sharded and evicts with CLOCK instead of scanning every open file under one lock, opens files outside the lock, and lets concurrent readers of the same cold file share one open; a file forgotten during its open is not cached. Cost per miss at 1,024 / 4,096 open-file limits: 2.8-4.2 / 7.8-8.6 microseconds before, 0.6-0.8 / 0.9-1.0 after; hits unchanged (about 100-160 ns). Refs OliviaDB/oliviadb#469
- Dropping a retired table from the block cache visits that table's blocks through a per-table index, not every slot of every shard: 10 table drops from a cache of 1,000,000 blocks took 6.0 ms before and 0.23 ms after (10,000 blocks: 0.11 and 0.08 ms), so a compaction install no longer slows as the cache grows. Refs OliviaDB/oliviadb#470
- A cold point lookup reads the data block's Bloom filter partition before the data block: a key the filter rules out costs the filter's bytes and no block read (test: 264 bytes per cold miss against 3,952 before; a cold hit reads the same 3,952 bytes). Refs OliviaDB/oliviadb#473
- **Breaking (Rust client):** `Db::update` returns a builder and sends at `.send()` (`.send_async()` replaces `update_async`), as `insert`, `put` and `delete` do, so an update can carry `.guards(..)`; the Rust tests of the generated code (`tests/dsl/*.rs`) call `db.update(..).send()`. Migration: [Upgrading to 0.6.0](docs/upgrade-0.6.md). Refs OliviaDB/oliviadb#360
- **Breaking (schema language):** a keyed child type that says neither `unique` nor `duplicate` is `unique`, as a root's key is; before 0.6.0 it was `duplicate` (a repeated key made a twin with a `~02` ordinal instead of a 409, so a retried insert was written twice and the key could not be read back). The `schema check` warning for the missing word is gone, and `schema plan` against a deployed `duplicate` type refuses the change with the way out named (write `duplicate`). Migration: [Upgrading to 0.6.0](docs/upgrade-0.6.md). Refs OliviaDB/oliviadb#247

### Added

- A listing takes `from=KEY` (inclusive lower end; the parameter was accepted and ignored before) and `order=desc` (reverse key order, each entry found backwards from the end, so the newest N costs N) and, with `count=true` or `aggregate`, `group_by=FIELD[,FIELD]` (up to four fields the profile shows): the answer has `groups`, the count and the aggregate per distinct value, in the order of the values, absent last. Several comparisons per field are in `check` too (see the `where` entry). A selective tree read is left to the tree-read work. Refs OliviaDB/oliviadb#324
- `as_of` takes an RFC 3339 time as well as a version, on a node, a listing, `batchGet` and SQL (`AS OF TIMESTAMP $1` takes a parameter now): the newest version of that millisecond; a time still to come is 412 `not-yet-visible`, now `retryable` (it was already a type of its own); the `version` of a `batchGet` answer is a string like every other. Refs OliviaDB/oliviadb#325, OliviaDB/oliviadb#312
- `where` of a listing, of an index lookup and of a `check` takes `and`, `or` and `not` over nested condition objects, and several comparisons of one field in a `check` (as a listing already had). Truth is three-valued as in SQL, so `not` of a comparison on an absent field does not match; the limits are 8 levels and 64 conditions (422). An index lookup used to accept `where` and ignore it: it now filters the hits (`limit` counts hits). Refs OliviaDB/oliviadb#367
- `oliviadb codegen --api 2` and `--admin` (the command line and the model of the 0.6 typed facade): the model keeps, per field and per distinct read shape of a type, whether it is shown plain, masked or hidden and whether the schema declares it optional, and takes drafts and patches from the write grant alone. `--api 2` needs `--profile NAME` or `--admin` and fails with a message that says no code was generated until the SDK runtimes of API 2 land. Default stays `--api 1`. Refs OliviaDB/oliviadb#335, OliviaDB/oliviadb#355, OliviaDB/oliviadb#357
### Fixed

- A member that a node write or a transaction operation does not take (`postion`, `feilds`) is refused with 422 instead of being ignored; every unknown argument of a state or memory route is 422 (it was 409 or 412 when the tool's arguments included `expected_version` or `min_ts`). Refs OliviaDB/oliviadb#259
- Storage engine: once a store's manifest snapshot is longer than `manifest_rotate_bytes` (about 40,000 tables), every flush and compaction rewrote the whole snapshot; the next rotation now waits for as much new log as the snapshot is long. Refs OliviaDB/oliviadb#213
- Framework adapters page: the Python versions per adapter (Google ADK and Microsoft Agent Framework need 3.11), the Node.js 22.18 reason, a CrewAI and an Agent Framework example that print the same when run again, the real AI SDK output, the Mastra cost per operation, unsupported features and message size, the measured LangChain4j chat limit (980 messages of 1,000 plain characters), the limit stated as a request body, the real 401, 403 and 413 texts and the certificate error that arrives as 503; the state API's sorted object keys. Refs OliviaDB/oliviadb#392, Refs OliviaDB/oliviadb#393, Refs OliviaDB/oliviadb#398, Refs OliviaDB/oliviadb#406, Refs OliviaDB/oliviadb#414, Refs OliviaDB/oliviadb#268
- MCP: reading a watch with `resources/read`, or listing watches with `memory_watch_list`, collects the changes first, so a session over HTTP sees events with no event stream open. Refs OliviaDB/oliviadb#415
- Redis facade: `GET`, `JSON.GET`, `EXISTS` and the hash reads answer `ERR` for a key that is not a path of a served aggregate or names a listing (nil and the empty hash stay for an absent node); `SCAN ... COUNT` and `KEYS` stay within the `limit` of the profile's `list` grant (`KEYS` pages through the listing); `CLIENT SETNAME`, `GETNAME` and `ID` work per connection; `HSET` of a field the type does not have says `ERR T has no field f`; the facade page states plain connections and the `DEL` scope as the server does. Refs OliviaDB/oliviadb#418, Refs OliviaDB/oliviadb#419, Refs OliviaDB/oliviadb#420
- SQL: `AS OF VERSION` with a number that does not fit in 64 bits is refused with 22023, not 42601. Refs OliviaDB/oliviadb#422

- MCP: every parameter of the data, proposal and admin tools of `oliviadb-server` has a description, `position` of an `ops` item has a type, and a test checks all of them; `aggregate_txn` is not offered to a profile whose only write grants are `propose` grants; `proposal_submit` and `admin_reorg_start` are no longer marked destructive; a refused `Origin` answers `application/json`; `inc` without `by` says that `by` is missing. The tool table of docs/mcp.md is generated from the code and a test fails when it drifts. Refs OliviaDB/oliviadb#416, Refs OliviaDB/oliviadb#417, Refs OliviaDB/oliviadb#318
- Docs: the editors page no longer names repositories that do not exist (it shows `oliviadb-lsp` with generic LSP clients), the Limits diagram shows the real HTTP request rates, the SQL page says where `AS OF` goes. Refs OliviaDB/oliviadb#421, Refs OliviaDB/oliviadb#422, Refs OliviaDB/oliviadb#423

- MCP: a failed `memory_*`, `state_*` or `swarm_*` call on `oliviadb-server` answers `<status> <kind>: <detail>` with the problem document as `structuredContent`, like the data tools; `serverInfo.name` is `oliviadb-server` on the server (it stays `oliviadb-mcp` for the memory server alone). Refs OliviaDB/oliviadb#417
- Native aggregates and agent state: a reader (a read, a listing, the change stream) no longer sees a commit before it is durable. The tree is opened without `sync` and a commit was in the memtable, and visible, as soon as it was appended; a crash between the append and the group-commit sync could erase a write another client had already read or received on a change stream, whose writer had not been answered. A write now registers before it commits and readers read at the newest version a finished sync covers (or the oldest version a write in flight started from) while one is in flight; they do not wait. Agent memory (recall) is not covered yet: `docs/limits.md`. Refs OliviaDB/oliviadb#297
- Native protocol: flow control of change streams (`native-protocol.md` 3). A CHANGES request with `credit=N` gets at most N CHANGE frames until the client sends `CREDIT` (0x23) for more; a paused stream reads no log and holds no buffer, only its position; one paused past `native_limits.credit_timeout_ms` (default 60 000) ends with ERROR 503 `stream-paused`, retryable, carrying the position to resume from. A stream without `credit` is unchanged. The server frees a stream's place when it has sent END or ERROR on it. The SDKs' demand-to-credit mapping and bounded buffers are the typed clients' part. Refs OliviaDB/oliviadb#310, OliviaDB/oliviadb#333

### Fixed

- Graceful shutdown (SIGTERM): requests that arrive at the end are answered, not dropped. After the requests in work finish, the server goes on answering for up to `shutdown_linger_ms` (default 2000; it stops earlier when every connection is closed or no request was refused for 0.3 s and no stream is open): a request on an open connection gets its 503 `shutting-down` (not done), so a client no longer has to report "outcome unknown" for it; an open change stream (HTTP SSE, watch events, native `WATCH`) ends cleanly with the retryable problem instead of being cut by the exit. Refs OliviaDB/oliviadb#292
### Changed

- A start of `oliviadb-server` no longer raises the format mark of a directory of an earlier version: it refuses, leaves the directory untouched and names `oliviadb upgrade --server-dir DIR --backup BACKUPDIR` and the explicit `--upgrade-format` (`"upgrade_format": true`), with which the first start takes the pre-upgrade backup and then raises the level as before. Refs OliviaDB/oliviadb#300
### Fixed

- Server: the process-wide `std` locks of the server (the metrics' route table, the audit writer, the rate and connection tables, the API-key and JWKS caches, the DL/I bulk state, the native vector index and others, 75 places) no longer turn one panic in a request into a failure of every later request: they are taken again after a panic (`oliviadb_core::sync`), as the agent memory's locks already were. The feedback of a pack is one commit of the marker, the utilities and the weights since 0.5.2; the in-memory weights change only after it. Refs OliviaDB/oliviadb#302
### Fixed

- Image: the hardened run line names the seccomp profile (`--security-opt seccomp=seccomp-default.json`, Docker's default profile, shipped in the image at `/usr/share/oliviadb/seccomp-default.json`), so that a daemon whose default is `unconfined` still gives the container a filter, and `tools/docker-test.sh` runs with it. The entrypoint supervises the SQL server beside the network API: when either ends, the container ends with the reason in its log (it used to turn unhealthy without a word), and SIGTERM reaches both. Refs OliviaDB/oliviadb#289
### Fixed

- Tracing: the storage reads of a request are one `storage.read` span with their count, bytes and time (a slow memory query exported 8,553 spans, past what collectors keep); other phases export at most 32 spans per request (`oliviadb.spans_omitted` counts the rest); root spans are named by route template and method (`POST /v1/memory/recall`) and MCP calls by method and tool (`mcp tools/call memory_remember`) instead of `POST` and `mcp.request`. Refs OliviaDB/oliviadb#286
### Fixed

- `oliviadb pitr verify` says when the reference holds versions newer than the cut (the usual mistake: the live directory of a server that kept running), and `pitr archive` after `pitr end` says that WAL retention is off and to run `pitr begin`, instead of the operating system's "No such file or directory" for `RETAIN-WAL`. Sealing an archive while the server runs is not done: the recovery point is the last seal, as `docs/operations.md` says. Refs OliviaDB/oliviadb#293
### Fixed

- `oliviadb migrate --concurrency N` now walks the parents of a page at the same time (it parallelised only the children of one parent, so a backfill of one account per customer stayed sequential), recording one position per page; `oliviadb export --tree` reads the subtrees of a page with `--concurrency N` threads (default 4) and writes the lines in the listing's order. Refs OliviaDB/oliviadb#295
- A `unique` index is always maintained in the writing transaction: `async unique` refuses a duplicate (409) like `unique`, `async` has no effect on it and the schema check says so; the `plan` warning about `unique` becoming `unique async` is gone. Refs OliviaDB/oliviadb#219

- Full-text index: `index NAME text on TYPE(fields) language en|none` and `POST /v1/text-search/{index}`: tokenising with English stop words and suffix cutting, an in-memory inverted index kept current from the change journal, BM25 ranking, phrase and `word*` prefix queries, `where` and `filter`, row rules, and hybrid ranking with a vector index on the same type by reciprocal rank fusion. HTTP and native; MCP, SQL and the typed clients follow. Refs OliviaDB/oliviadb#220.
- Filtered vector search: `where` (the conditions of a listing: `eq`, `ne`, `gt`, `ge`, `lt`, `le`, `and`, `or`, `not`) is applied inside the nearest-neighbour search with the row rules, in HTTP, native, SQL and MCP; the answer has `examined` and `matched`. A selective condition still returns `limit` results (recall tested against the exact scan). Refs OliviaDB/oliviadb#221.
- Expression indexes: an index part may be `lower(f)`, `upper(f)`, `trim(f)`, `prefix(f, n)`, `date(f)`, `year(f)`, `month(f)` or `day(f)`; the entry holds the function's value, `unique` holds over it, and a lookup applies the string functions to the value it is given (`key=ADA@X.org` finds `lower(email) = ada@x.org`). SQL and `where` do not use it yet. Refs OliviaDB/oliviadb#218
- Partial indexes: `index NAME on PATH(...) where FIELD = value` (also `!=`, `in (...)`, `is present`): a node has an entry only while the condition is true of it, entries follow a write that moves a node in or out, and `unique` holds among the nodes in the index; `schema plan` rebuilds an index whose condition changes. A query is answered from it only when the call names the index. Refs OliviaDB/oliviadb#217

### Fixed

- An ordered index may have an optional part: a node without a value for it has no entry in the index (a unique index allows any number of them), where the schema check refused it; a vector index part must still be required. Refs OliviaDB/oliviadb#217
- `schema plan` names a likely type rename when a removed type and a new type of the same parent have the same key and numbered fields, and the schema language page tells how to move to a new type (a rename that carries the stored nodes is not in the language). Refs OliviaDB/oliviadb#314
- SQL: `id = ANY ($1)` with an array parameter (binary `_text`, `_varchar`, `_int2`, `_int4`, `_int8`, `_bpchar`, `_numeric`, `_float4`, `_float8`, `_bool`, or text form, with or without `::text[]`), `id = ANY (ARRAY[...])` and an `OR` of equalities on one column are key lookups like `IN` (a `get`-only grant may use them); `ARRAY[...]` is accepted; `id LIKE 'abc%'` on a text key reads only the keys with that prefix. Refs OliviaDB/oliviadb#279
- `schema check` refuses a second profile for the same service, agent or program (the first won silently and the later grants answered 403), and warns of a `mask` on a key field (the key is in every path) and of a `list` or `range` limit above the 1000 nodes a call answers. Other constructs of the issue (`ref` without a field, `range by` a non-key, placement and partition clauses) are still accepted silently. Refs OliviaDB/oliviadb#258
- `add` to an optional field that has no value says so (`add credit: Customer/C1 has no value of it`, 422) instead of `an integer expected`, and the 412 of a failed `check` against `null` names `null`, not an empty operand. Refs OliviaDB/oliviadb#280
### Changed

- **Breaking (schema language):** a keyed child type that says neither `unique` nor `duplicate` is `unique`, as a root's key is; before 0.6.0 it was `duplicate` (a repeated key made a twin with a `~02` ordinal instead of a 409, so a retried insert was written twice and the key could not be read back). The `schema check` warning for the missing word is gone, and `schema plan` against a deployed `duplicate` type refuses the change with the way out named (write `duplicate`). Migration: [Upgrading to 0.6.0](docs/upgrade-0.6.md). Refs OliviaDB/oliviadb#247

### Added

- A listing takes `from=KEY` (inclusive lower end; the parameter was accepted and ignored before) and `order=desc` (reverse key order, each entry found backwards from the end, so the newest N costs N) and, with `count=true` or `aggregate`, `group_by=FIELD[,FIELD]` (up to four fields the profile shows): the answer has `groups`, the count and the aggregate per distinct value, in the order of the values, absent last. Several comparisons per field are in `check` too (see the `where` entry). A selective tree read is left to the tree-read work. Refs OliviaDB/oliviadb#324
- `as_of` takes an RFC 3339 time as well as a version, on a node, a listing, `batchGet` and SQL (`AS OF TIMESTAMP $1` takes a parameter now): the newest version of that millisecond; a time still to come is 412 `not-yet-visible`, now `retryable` (it was already a type of its own); the `version` of a `batchGet` answer is a string like every other. Refs OliviaDB/oliviadb#325, OliviaDB/oliviadb#312
- `where` of a listing, of an index lookup and of a `check` takes `and`, `or` and `not` over nested condition objects, and several comparisons of one field in a `check` (as a listing already had). Truth is three-valued as in SQL, so `not` of a comparison on an absent field does not match; the limits are 8 levels and 64 conditions (422). An index lookup used to accept `where` and ignore it: it now filters the hits (`limit` counts hits). Refs OliviaDB/oliviadb#367
- `oliviadb codegen --api 2` and `--admin` (the command line and the model of the 0.6 typed facade): the model keeps, per field and per distinct read shape of a type, whether it is shown plain, masked or hidden and whether the schema declares it optional, and takes drafts and patches from the write grant alone. `--api 2` needs `--profile NAME` or `--admin` and fails with a message that says no code was generated until the SDK runtimes of API 2 land. Default stays `--api 1`. Refs OliviaDB/oliviadb#335, OliviaDB/oliviadb#355, OliviaDB/oliviadb#357
- `oliviadb codegen --api 2 --lang rust` writes the types of the 0.6 facade: a key, one read type per distinct read shape (a masked field is `Masked` display text, a hidden field is not a member, optional is `Option`), the draft of an insert and the patch of an update from the write grant alone, with their wire codecs. (Correction: Java, TypeScript and Python generate `--api 2` code as well in this release, as the entry on the typed `find` says; only the Rust facade types are the ones described here.) Refs OliviaDB/oliviadb#335, OliviaDB/oliviadb#357

### Fixed

- TypeScript codegen: `Customer.node(model)` (every type) refuses a model whose `path` names another key than the model's own, so a path of the same type with another key can no longer steer a write. Refs OliviaDB/oliviadb#343
- Python and Java codegen: `node()` of a model refuses a path of its type with another key than the model's own (Java: `ModelType.Builder.granted` lists the update grant's fields, as Python's `granted`). Refs OliviaDB/oliviadb#343, OliviaDB/oliviadb#339
- TypeScript codegen: `New<Type>Schema` names properties as the network API does (wire names), the string form of a 64-bit integer and a `uint32` has the type's bounds, and `new<Type>Json(node)` makes the form the schema describes from the generated interface's value (its variant nested, camel case). Refs OliviaDB/oliviadb#270
- Python codegen: the generated `ModelType` lists `granted`, the fields of the profile's update grant, so `update_checked` refuses any other field before sending (the runtime change is in the Python SDK). Refs OliviaDB/oliviadb#339
### Changed
- **Breaking:** `PUT /v1/aggregates/<path>` and the `put` operation of `POST /v1/txn` replace an existing node, as on create: an optional field the body leaves out is cleared and a required one is refused (422). 0.5.x merged. `PATCH` and `update` still merge; `"merge": true` on `put` keeps the old behaviour (the Redis facade's `HSET` sends it). See docs/upgrade-0.6.md. Refs OliviaDB/oliviadb#256.
### Changed
- **Breaking:** the server refuses to start on a configuration key no setting reads, in the file and in every section (`http_limits`, `native_limits`, `watch_limits`, `stream_limits`, `txn_limits`, `tls`, `jwt`, `api_keys[]`, `cdc_sinks[]`, `dli`, `dli.programs`, `sql`, `sql.users[]`), naming the key and the valid ones; a misspelt limit used to be accepted and ignored. See docs/upgrade-0.6.md. Refs OliviaDB/oliviadb#377.
- Twins of one key under a key whose first part is `desc` list newest first: a new twin is placed before the older ones (explicit `position` unchanged). Twins written before keep their order. See docs/upgrade-0.6.md. Refs OliviaDB/oliviadb#378.
- A change stream says when it has started: SSE `event: started` and the native STARTED frame (HELLO option `change_started=1`) carry the position it starts after, `now` resolved. A write made after the acknowledgement is always on the stream. Refs OliviaDB/oliviadb#379
### Fixed
- `oliviadb schema apply`, `schema plan` and `oliviadb migrate` with `--store DIR` open the server's native tree (`DIR/memory/state`) when `DIR` is a server data directory, so the schema record they write is the one the server reads at start (it was written to a second tree beside it, and the server ignored it); a server that has served a schema version refuses an older file of the same schema even when the difference is not breaking. Refs OliviaDB/oliviadb#291.
- Native aggregates and agent state: a reader (a read, a listing, the change stream) no longer sees a commit before it is durable. The tree is opened without `sync` and a commit was in the memtable, and visible, as soon as it was appended; a crash between the append and the group-commit sync could erase a write another client had already read or received on a change stream, whose writer had not been answered. A write now registers before it commits and readers read at the newest version a finished sync covers (or the oldest version a write in flight started from) while one is in flight; they do not wait. Agent memory has the same rule: a recall, a listing or a timeline does not return a durable episode or claim until its group-commit sync has finished (a durable write registers before it commits; readers do not wait). Reads of one entity or attribute by key are not covered. Refs OliviaDB/oliviadb#297
- `POST /v1/admin/pitr/seal` (admin): seals a recovery cut on the running server, a version at which the logs of the memory and state trees hold every commit up to it, so that a recovery point can be named without stopping the server. The archive copy still needs stopped stores. Refs OliviaDB/oliviadb#293
### Fixed
- OpenAPI and answers agree: a version in an answer is always a decimal string (a transaction of checks alone answered `"version": 0`), the versions of change records, vector search, index lookups, proposals and bulk export are typed as strings, and `read` is accepted as a `POST /v1/txn` operation by the built-in store too. A test validates real answers against `/openapi.json`. Per-schema documents with typed `fields` are what `oliviadb generate` produces. Refs OliviaDB/oliviadb#313.
### Added (rest-060)

- Code-first `optional` fields in TypeScript, Rust and Java as in Python (the SDK releases carry the change); `docs/code-first.md` no longer lists them as a limit and has a section on them. Refs OliviaDB/oliviadb#272
- `oliviadb export`, `import` and `migrate` take `--ca-file FILE` (`--ca` is the same; OLIVIADB_CA_FILE is the default) and `--key-file -` reads the API key from standard input. Refs OliviaDB/oliviadb#263
- The container image `oliviadb-mcp` (`docker/mcp.Dockerfile`, built by the release workflow beside the core image) and `server.json` for the official MCP registry (published from 0.6.0 on, see the entry on the `mcp-registry` job).
- Docs: Homebrew install (`brew tap oliviadb/tap && brew install oliviadb`); the Liquibase extension in the relational guide.

### Fixed (rest-060)

- A missing `Mcp-Name` header on MCP over HTTP is refused with the value it must hold (the tool name, prompt name or resource uri of the body); a new twin's missing parent is reported with the path as written, not with an ordinal the server would have chosen. Refs OliviaDB/oliviadb#265

### Changed

- HTTP API: an unknown member of a node write body (`POST`, `PUT`, `PATCH` on `/v1/aggregates/...`, the operations of `POST /v1/txn`) is refused with 422 and the problem member `member`, instead of being ignored; a `limit`, `each` or `as_of` that is out of range or not a number answers 422 (it was 400) on `GET /v1/aggregates/...` and `/v1/admin/hot`; `memory_list_facts`, `memory_list_episodes` and `memory_export` refuse a `limit` outside their range instead of clamping it. The rule (400 unreadable, 422 refused value) is in `docs/network-api.md`; breaking points are in `docs/upgrade-0.6.md`. Refs OliviaDB/oliviadb#259.

### Fixed

- Code-first: Python declares `optional` fields (`optional=True`, `Optional[X]`, `X | None`); `docs/code-first.md` lists the languages that cannot yet (TypeScript, Rust, Java). Refs OliviaDB/oliviadb#272.
- CLI: `oliviadb-sql-server --version`; `--json` on `schema check`, `schema fmt` and `profile check` is refused (exit 3) instead of ignored; `oliviadb status|stats|unfreeze --server https://...` says at once that the address is `HOST:PORT` of `oliviadb serve`; the usage text has the exit codes. Refs OliviaDB/oliviadb#263.
- Error messages: a caller that no profile names is told so and what to declare (it was `profile (no profile) does not grant ...`); the 403 for a write without the `memory` scope says what to give the key or token; an unknown member of a write body names itself (`unknown member "feilds"`); `as_of: a version` says what a version is. Refs OliviaDB/oliviadb#265.

- Creating the keys of new `subject`s no longer queues behind one lock: the key store locks per key and the keys created at the same moment share one directory flush. Measured on a laptop SSD with the key store alone (`kek_rate`, 1,600 new keys): 16 threads 117/s before, 251/s after; one thread unchanged at about 118/s (two flushes per key, disk bound; `docs/limits.md` states it). Refs OliviaDB/oliviadb#309.
- A `memory_query` over `memory.facts` no longer counts the episodes of the store against `scan_rows` (and the reverse), so a tenant with more episodes than the limit can still query its facts; the 54000 message names `scan_rows` instead of "the profile's limit". Refs OliviaDB/oliviadb#283.
- A repeated retract of an episode answers the first retraction's `wts` (it answered the episode's write time) and a repeated retract of a fact writes nothing and answers the first `wts` (it wrote again). `memory_recall` reports `overhead_tokens` (the prefix, the `## Memory` header and the unchecked-text notice), so the items' `tokens` plus it equal the pack's `tokens`. Refs OliviaDB/oliviadb#284.
- IMS to OliviaDB transfer: `oliviadb load --format ims-unload` loads the portable unload format offline, and `oliviadb apply` applies committed changes (ISRT, REPL, DLET, in units of work) from a portable change file (`spec/change-file-format.md`, format `ims-changes`) after the load: one commit per unit, the position kept in the store so a file applied again changes nothing, `--after` leaving out what the unload holds, exit 4 when a change found the copy different. The open core reads no IMS log (a capture program writes the file); the runbook's data page ("Changes since the unload") states what is and is not supported, with a tested snippet. Refs OliviaDB/oliviadb#180
- Idempotency keys: the HTTP header `Idempotency-Key` and the native request parameter `idempotency-key` on a transaction are the body's `idempotency_key` (a header that disagrees with the body is 422), and a replay answers the version the first request committed at. Refs OliviaDB/oliviadb#322
- CLI: `oliviadb schema import-ddl FILE.sql... [--name N] [--numeric P,S]` proposes a `.olv` draft from relational DDL (owner foreign keys become children, other foreign keys `ref`, NULL as `optional`, enum `CHECK`s as enums), with notes and refusals listed; `oliviadb_schema::ddl`. Refs OliviaDB/oliviadb#182
- Docs: one record in several hierarchies, the family and company example built from a child that refers to the record, with a tested schema; design note for a first-class placement. Refs OliviaDB/oliviadb#243
- Schema: `auto per_parent` on the last key part and `auto commit_time` on a timestamp field; an insert whose path ends with `+` takes the next counter value of its parent in the same transaction. Refs OliviaDB/oliviadb#323
- Transactions: profile statement `idempotency keep <duration>` and `"idempotency_key"` in `POST /v1/txn`; a repeat under the key answers the stored results with `replayed: true`, the same key with another request is 409 `idempotency-conflict`. The SDKs' key option and retry policy are client work. Refs OliviaDB/oliviadb#322
- Profiles: `rows <type> via <ref field>` makes a record visible when the node its reference names is visible (reads, listings, writes, SQL); `profile check` warns of a grant of an aggregate that refers to a rows-restricted one and has no rule. `on erase` through a ref is still open. Refs OliviaDB/oliviadb#331
- `oliviadb migrate` data steps split a record into a child and merge a child back: `for Person into Address[main] set line = address_line, city = city` makes the child record under each person in one transaction guarded by a `check` of the sources (an existing child is left alone), `for Person from Address[main] set address_line = line` is the other direction; `--dry-run` counts the records each step would touch; docs/migrations.md has the Person/Address example and a tested guide. Refs OliviaDB/oliviadb#244
- A service acts for its end users on one connection: an API key with `act_for` (principals it may act for, needs an `id`) sends the end user's token in the HTTP header `OliviaDB-On-Behalf-Of` or the native request parameter `on-behalf-of`; the user's profile, `$user.*` attributes and tenant apply, the audit line names the user and the service key, the rate limit stays the service's, event streams check both credentials as they go on. The SDK views (`withCredential`) are in the SDK repositories. Refs OliviaDB/oliviadb#332
### Changed

- DL/I tests: a cargo-mutants run over the engine's index, PCB mask, pattern, data set, randomizer, INQY and status modules found 67 surviving mutants of 258 (73% caught); tests for them (OLVHASH1 against the FNV-1a vectors, PCB mask fields, pattern limits and learner, data set replacement, secondary-index exits, ENVIRON user ID) bring it to 252 of 254 (99%); the two left are one equivalent mutant and one hang. Method and score are in `docs/dli-coverage.md`. Refs OliviaDB/oliviadb#207
- IMS operational scenarios (unload and reload, reorganisation, load with lookups, delete of a key range and reuse of the gap, checkpoint and restart) as engine tests with their work counted, the same load, walk and range-delete scenarios from the C ABI (`tests/c/ops_scenarios.c`), the Python and the Java binding; release-build times and conditions are in `docs/benchmarks.md`. Refs OliviaDB/oliviadb#370
- Profiles: `rows <type> via <ref field>` makes a record visible when the node its reference names is visible (reads, listings, writes, SQL); `profile check` warns of a grant of an aggregate that refers to a rows-restricted one and has no rule. Refs OliviaDB/oliviadb#331
- Schema: `ref X on delete R on erase cascade` erases the records that refer to an erased data subject (and the ones that refer to those); `on erase seal` is refused when the schema loads. Refs OliviaDB/oliviadb#331
- Docs: `guide-relational.md` says that the Liquibase extension and the Flyway migrations (`oliviadb-flyway`, oliviadb-java) exist. Refs OliviaDB/oliviadb#178
### Fixed

- Docs: `framework-adapters.md` describes the LangChain4j chat memory store as one document per message (adapter change in oliviadb-java). Refs OliviaDB/oliviadb#268

## [0.5.5] - 2026-12-16

### Changed

- API parity: the Python `oliviadb-dli` binding wraps `oliviadb_call_group`, `oliviadb_call_group_sync` and `oliviadb_call_reads`, and the Java binding `oliviadb_replace_records` and `oliviadb_export_records`; their lines are gone from `tools/api-parity-allow.txt` and `docs/dli-api-by-language.md` is regenerated.

### Fixed

- Docs: the typed clients read the pages after the first without `as_of` when the profile does not allow it (a 403), in every language, `list_all(snapshot=False)` in Python, and the HTTP clients wait the exact `retry-after-ms` of a 429; `typed-clients.md` names the 403 and how to test a paging loop, `network-api.md` says that a watch path that matches no grant is accepted and answers nothing. Refs OliviaDB/oliviadb#252, OliviaDB/oliviadb#266, OliviaDB/oliviadb#311, OliviaDB/oliviadb#319
- DL/I: a GNP (or any search inside one parent's subtree) after a reload of a database whose roots were all deleted stepped over every deleted entry that follows the subtree: each GNP cost a visit per deleted segment, so the reload was quadratic (6.3 million key visits for 9,216 calls at 1,024 roots, 15 thousand now). The iterator of a search below the root level now ends at its parent's subtree. Refs OliviaDB/oliviadb#368
- DL/I: a GU of a deleted twin key under one parent (status GE) stepped over the deleted twins before and after the key on every call, a linear cost per call that made a loop of such calls quadratic. A search whose levels down to the parent are each qualified by one unique key goes to the twin's key and ends after it, and the twin to resume after is found backwards from the end of the twins (`Txn::last_key_in`), so the entries deleted among the others are not stepped over. The test counts iterator work. Refs OliviaDB/oliviadb#368
- Generated Rust models list their optional fields (`const OPTIONAL`), so a node written by an older layout that lacks a field the code added as `optional` reads as `None`, not as the type's default (`Some("")`); the Rust client's `adapt` uses the list, the TypeScript, Python and Java clients already knew the field as optional or now check the declaration. Needs code regenerated with this release. Refs OliviaDB/oliviadb#316
- The recovery line (`recovered N commits from the write-ahead log ...`) is printed after an unclean stop only: an orderly stop (SIGTERM, requests finished) leaves a `clean-shutdown` file in the data directory that the next start removes and reads; `oliviadb import --resume` takes a 409 for a record whose stored node equals the line as already imported (counted as skipped); a memory write that cannot create the tenant's key file answers 503 retryable, not 422; `/metrics` has `oliviadb_storage_frozen`; `upgrade-0.5.md` names the backup by the version that made it. Not done: unknown query parameters on memory and state routes, storage padding (note only). Refs OliviaDB/oliviadb#296
- The `oliviadb-core` crate comment names its one dependency, `oliviadb-observe`; docs say one thing of the distributed engine: in development, a preview that runs on one host. Refs OliviaDB/oliviadb#303
- docs and skills state the request-rate defaults of the server (10,000 a second per caller with bursts of 20,000, 20,000 per address with bursts of 40,000, `retry-after-ms`) in the `oliviadb-develop` and `oliviadb-operate` skills and in the get-started page. The SDKs' use of `retry-after-ms` and their first-429 warning are in the SDK repositories. Refs OliviaDB/oliviadb#319
- docs: async code is described per transport (the async native clients hold no thread per call; `spawn_blocking`, `asyncio.to_thread` and `boundedElastic` only for HTTP and DL/I) in sdks.md, typed-clients.md and the `oliviadb-develop` skill; the MCP tool table has `aggregate_batch_get`, `aggregate_vector_search` and the `check` operation of `aggregate_txn`; connect.md has a note on .NET and other TLS 1.3 clients (macOS). Not done: the SDK docstrings and the Rust README (SDK repositories), `native-protocol.md` (status, enum type format, hex vectors: oliviadb-spec). Refs OliviaDB/oliviadb#318
- Smaller items: the header says the DL/I read-ahead default is 1024 (as the docs do); `oliviadb load` with a missing input file no longer creates the store directory; audit event lines (`txn`, `proposal.*`, `memory.view`) carry `protocol`; `memory.view` counts the rows of a query, not its columns, and logs a `teams` sent for a principal with keys as `teams_from: "request"`; `EXPLAIN ANALYZE` ends with `Execution Time`; the docs name C ABI 20. Not done: proposal free text in the audit log (documented and tested as the reason of a decision), Java code-first enums and `mvn oliviadb:schema` (SDK repository), `guide-*` ports, `queries.md` test markers. Refs OliviaDB/oliviadb#290
- `oliviadb schema export` (text and `--json`) writes the `group` of each type of an imported DBD with `DATASET` groups (spec/schema.md 4.10), and `oliviadb schema plan` treats a regroup as a breaking layout change (spec/schema.md 4.5) instead of "no changes". Not done: counting a cut pattern answer as a hit and the operator path of `replace_records`. Refs OliviaDB/oliviadb#288
- docs/docker.md says which SBOM covers what: the image attestation lists the base image's Debian packages, the release SBOM (`tools/release-sbom.py`) lists the crates of each archive's binaries, which the image shares. Refs OliviaDB/oliviadb#281
- The audit line of `POST /mcp` records per message how it ended: `"isError": true` for a tool error (a refused `memory_attribute`, a replayed or foreign `memory_erase_subject`), `"error": CODE` for a JSON-RPC error; a refused call is no longer logged like a successful one. Refs OliviaDB/oliviadb#273
- The TypeScript `New<Type>Schema` JSON Schemas bound a `decimal(p,s)` to `p-s` integer and `s` fraction digits, describe a variant (the discriminator is the enum's members, each case is a `oneOf` branch with its own fields), carry the wire field name in `x-oliviadb-field`; docs say that `maxLength` is a lower bound of the byte limit and which property names are used. Refs OliviaDB/oliviadb#270
- docs/mcp.md says that `oliviadb-mcp` and the server offer different tools (13, 28 or 32 by profile; up to 48) and which profile selects which; the `memory_watch_list` description no longer names `data_watch`. Refs OliviaDB/oliviadb#261
- `oliviadb schema plan` names the value that nodes written before an added required field read for it (`""`, 0, false, the epoch, the first enum member) and suggests `optional` plus a `backfill`; docs/schema-language.md says the same under Types. Refs OliviaDB/oliviadb#248

### Added

- Complexity regression tests that count work (iterator visits), not time: `oliviadb-dli/tests/delete_work.rs` (a deleted key range of roots read across, most twins deleted then walked, a reload after every root was deleted; HIDAM and HDAM, deletes committed or not) and `oliviadb-embedded/tests/delete_work.rs` (the same for the native aggregate API: gets, listings and index lookups). A call outside the deleted entries costs a constant, a walk across them a linear amount. A GU of a deleted twin key under one parent is bounded too (`oliviadb-dli/tests/twin_gu_after_delete.rs`). Refs OliviaDB/oliviadb#368
- `tools/api_parity.py` (in `check.sh`): every public `System` function of the DL/I engine has a C ABI function or an excuse, and every C ABI function is wrapped by the Python and Java `oliviadb-dli` bindings (read at the clients' origin/main) or excused with a reason, in `tools/api-parity-allow.txt`; a stale excuse fails too. The table is generated into `docs/dli-api-by-language.md`. Java does not wrap `oliviadb_replace_records` or `oliviadb_export_records` yet, nor Python the group and read-ahead calls (listed as gaps). Refs OliviaDB/oliviadb#369
- `replace_records` takes root keys in any order: a test proves the result equals that of the input in key order, and the docs say so. Refs OliviaDB/oliviadb#366
- `spec/` is at the commit with the C ABI 20 rule in `COMPATIBILITY.md`. Refs OliviaDB/oliviadb#366
- The release smoke of grouped reads (`oliviadb_call_reads`, `programs/c/group_smoke.c`) failed on the `GB` of a GN: the parts the earlier smoke programs leave in the same store (`SL...`) sort after its own (`GR...`), so the GN rightly returned one of them with a blank status. The grouped read reports `GB` in the status and in the PCB mask when no later key exists (C test `tests/c/client.c`, and the smoke on a fresh store); the smoke now uses a prefix that sorts last (`ZG`). Refs OliviaDB/oliviadb#364
- The typed-clients page says that a transaction function may run again (and how to count and set the reruns), that `t.get` is not part of the transaction, what the async transaction forms refuse, that a path names its type and a write never a position, and what a committed answer without results means. Refs OliviaDB/oliviadb#342, OliviaDB/oliviadb#343, OliviaDB/oliviadb#347, OliviaDB/oliviadb#348, OliviaDB/oliviadb#351, OliviaDB/oliviadb#352
- DL/I calls from GnuCOBOL need no argument count: `CBLTDLI`, `CEETDLI`, `ASMTDLI` and `AIBTDLI` take the number of arguments of the running `CALL` from the COBOL run time (`cob_get_num_params`, found with `dlsym`, no link dependency on libcob) when the call has no leading parmcount and no `oliviadb_set_argc` is pending; both stay as they were, in front of it. The quickstart and the mainframe pages' COBOL programs lose their `FOUR`/`THREE` counts, and the docs say which runtimes still need the count. A GnuCOBOL program run with and without counts gives the same statuses (`oliviadb-dli-lib/tests/c_abi.rs`, the documentation's examples). Refs OliviaDB/oliviadb#371
- The JNI library has `Native.replaceRecords` and `Native.exportRecords` (C ABI 20: `oliviadb_replace_records`, `oliviadb_export_records`), which the Java `oliviadb-dli` binding wraps as `OliviaDbSystem.replaceRecords`, `checkRecords` and `exportRecords`; `exportRecords` returns the segments as an `Object[]` of name (`String`), image (`byte[]`) pairs. Test: `oliviadb-dli-jni/tests/records.rs`.

## [0.5.4] - 2026-12-16

Not published as a whole: the core release, the engine crates, Maven Central and PyPI were not built (the macOS release runners were unavailable). Everything listed here ships in 0.5.5.
### Added

- C ABI 20: `oliviadb_replace_records` replaces the whole content of a database with segments given in hierarchic sequence (name, image) as one atomic step, validated first (`check_only` validates and writes nothing), and `oliviadb_export_records` hands the committed segments in hierarchic sequence to a callback; both are `System::replace_records`, `check_records` and the unload walk of the Rust crate, usable while other programs are scheduled on the store, not in client mode. The Python `oliviadb-dli` binds them (`replace_records`, `check_records`, `export_records`). Refs OliviaDB/oliviadb#366

### Fixed

- The generated Rust model says what an update cannot write (`Model::fixed`: key, ordinal, path, masked fields, child listings) and the generated patch the fields it grants and their limits (`Patch::granted`, `Patch::field_limits`), so the Rust client's `update_checked` refuses a changed key or an ungranted field instead of dropping it or failing with a 403 at commit; needs the `oliviadb` crate of this release. Refs OliviaDB/oliviadb#339
- A DL/I `GU` or `GN` whose root SSA names one unique key (`GU PART(PARTKEY=key) DESC`) no longer slows down quadratically in a database whose roots were all deleted and loaded again: the search starts at that root and ends after its subtree, instead of stepping over the deleted entries of every other root for each call (a failed call too, and the scan for the twin to resume after). The tests count iterator work, not time. Refs OliviaDB/oliviadb#365, OliviaDB/oliviadb#12
- `oliviadb codegen` (Rust, TypeScript, Python, Java) generates a pattern type for every node type, a path with `*` for the key of any level: `Customer.any()` (a pattern, no longer a node path), `customer.accounts().any()` and `Customer.any().accounts().any().postings()`. A pattern is watchable (where the profile grants `watch`) and has none of the get, update and delete members, so a wildcard is never taken for a node and a key `"*"` is never turned into one. Refs OliviaDB/oliviadb#311, OliviaDB/oliviadb#345
- `where` of an HTTP listing and `check` of a transaction compare `date` and `timestamp` fields as days and instants (RFC 3339 5.6, any fraction up to nine digits, `Z` or an offset), not as text, which returned wrong rows near second boundaries and with offsets, and refuse a value that is not a date or a timestamp with 422 (`"banana"` was accepted, and a `check` answered 412). Refs OliviaDB/oliviadb#305
- A read `as_of` a version or a `AS OF TIMESTAMP` whose time has passed with no commit since is answered with the newest state instead of 412 `not-yet-visible` / `22023 not reached yet`; only a time still to come is refused. The version layout (`milliseconds since 1970 << 16`, a counter below) is documented with the network API's `as_of`. Refs OliviaDB/oliviadb#312
- In the SQL projection a text compared with an enum column (`=`, `<>`, `<`, `<=`, `>`, `>=`, `IN`, `BETWEEN`) is taken as the member's code: a member's name (`status = 'open'`) is mapped to its code (`O`), and a text that is neither a code nor a name is refused with `22P02` instead of matching nothing. Refs OliviaDB/oliviadb#148
- The default HTTP request rates are 10,000 a second per caller (bursts of 20,000) and 20,000 per client address (bursts of 40,000), not 500 and 1,000, which held every HTTP benchmark to about 500 requests a second with one-second stalls; they stay on as the protection against abuse, and the server logs them at start. A 429 now also carries `retry-after-ms` and `retry_after_ms` with the exact wait (`Retry-After` stays whole seconds, as RFC 9110 has it). Refs OliviaDB/oliviadb#319
- `oliviadb codegen --lang java`: no builder field has an initial value (the first enum member, `new Ref<>("")`, `""`,
  the epoch were left in the field and hidden by the `build()` check only); a required field not set is refused by
  `build()`. Refs OliviaDB/oliviadb#248
- `oliviadb codegen --lang java --spring`: the mapping of a root that shows its children has `withChildren`, which inserts
  each child type the profile may insert with the root, and refuses (`refuseChildren`) one it cannot insert, so
  `save` no longer drops the children of an aggregate. Refs OliviaDB/oliviadb#250
- The change of an erased data subject is a frame a native client can decode: a CHANGE frame with the erased flag now carries the node's path, type and key after `parent` (it has no node to carry them), as the HTTP record has `path`, `type` and `node_key`, so that a consumer that resumes from a position before the erasure gets past it instead of failing on the same frame at every resubscribe ("a change without a node"). The Rust, Java, Python and TypeScript decoders read it (the client repositories), and the reference decoder does. Refs OliviaDB/oliviadb#308
- `lookup` on an index that is not unique returns every hit in the Rust client, which follows the server's `next` page by page (it kept the first 100 and dropped the cursor); the server's answer is unchanged (`results`, `next`), and the page size and `next` are described with the lookup route. The other clients' `lookup` is listed in `docs/typed-clients.md`. Refs OliviaDB/oliviadb#306
- A tree read of a subtree with several child types that reaches the 1000-node limit keeps the same nodes over HTTP as over the native protocol: the listings are read in key order (the order the child types are declared in), as the native protocol sends them, not in the order of their names; the members of the answer stay in name order. The typed clients now report `is_tree` false for a cut tree. Refs OliviaDB/oliviadb#266
- Generated Rust code sends an optional field that is `None` as `null`, so a `put` of a node that exists clears it (it was left out and the old value stayed); the TypeScript client does the same for `null`, `undefined` and fields left out. Refs OliviaDB/oliviadb#256
- The JSON Schema of the generated TypeScript (`New<Type>Schema`) accepts `null` for an optional field and a 64-bit integer (or `uint32`) as a decimal string, and writes no 64-bit `maximum` as a number JavaScript rounds. Refs OliviaDB/oliviadb#270
- The Rust, TypeScript and Python fixture loaders and `insert_many` load a multi-root fixture under the default `txn scope aggregate` (a batch that is refused with 403 is sent again by root); `python -m oliviadb.schema` works; the Python native client's `max_streams` wait is first come, first served and ends at the request timeout, and a 503 `busy` is sent again. Refs OliviaDB/oliviadb#269, OliviaDB/oliviadb#272, OliviaDB/oliviadb#296
- `oliviadb-embedded`: `Session::load_ndjson` loads a multi-root fixture under the default `txn scope aggregate` too: a batch of several roots that is refused with 403 (nothing applied) is sent again as one transaction for each run of operations on the same root, and later batches are cut that way at once. Refs OliviaDB/oliviadb#269
- SQL: pgJDBC `DatabaseMetaData.getTypeInfo` (called when a JDBC tool connects) and `getBestRowIdentifier` (called when a result grid is opened for editing) answer with rows instead of 42703 and 42601; the second returns the primary key columns. `pg_type_is_visible` and `pg_is_other_temp_schema` exist. `getFunctions`, `getProcedures`, privileges and psql `\dT \dx \dp` are still refused. Refs OliviaDB/oliviadb#278
- SQL `~` and `!~` refuse PostgreSQL regular expression syntax they cannot parse (back-references, `[[:class:]]`, `\y`, `\t`, `\x41`, `\w`, any escape of a letter or digit, a backslash inside `[...]`) with 0A000, or 2201B for a backslash before a letter that is no escape, instead of reading them as literal characters and returning wrong rows. `SIMILAR TO` is documented as not supported. Refs OliviaDB/oliviadb#276
- Release binaries and the JNI libraries carry no debug info: `profile.release` has `debug = 0` and `strip = "debuginfo"` (it was `debug = 1`, 85% of the Linux binaries, and the 84 MB `liboliviadb_dli_jni.so` of the Java DL/I jar come from the same build). The release workflow fails an ELF file with `debug_info` or over 60 MB. Refs OliviaDB/oliviadb#274
- The release SBOM (`oliviadb-vX.Y.Z.spdx.json`) describes what ships: per archive, the crates its binaries are built from (`cargo tree` for the target, no dev-dependencies, nothing of the fuzz workspace) with their `Cargo.lock` checksums, and the SHA-256 of every binary, from `tools/release-sbom.py`; it was a scan of the source tree with 792 packages and no checksums. `check.sh` runs `release-sbom.py --check`. Refs OliviaDB/oliviadb#281
- The models page says which builds have the built-in models (the container image and a build from source with the `models` feature; the release archives do not), and the server's error for a `models` block in a build without them names the same. `docs/platforms.md` no longer says "0.1". Refs OliviaDB/oliviadb#287
- SQL `INSERT` (the DL/I projection's writes) refuses a key longer than its field, for a root and for the key of a parent, with 22001 and stores nothing; a test now holds it (the check was already in the field encoding; the native SQL projection is read-only). Together with the HTTP and native checks this closes the server side of OliviaDB/oliviadb#255; client-side key checks stay in 0.6.0. Refs OliviaDB/oliviadb#255
- Java codegen: `newNode(..).build()` throws `IllegalStateException("missing required field ...")` for each required
  field that was not set instead of filling it with `""`, `0`, the epoch or the first enum member, and the
  components of `New` that hold an `optional` field are `@Nullable`. Refs OliviaDB/oliviadb#248
- `oliviadb codegen --lang java --spring` prints one line per root it writes no repository for, with the reason (a
  grant the profile lacks, a key of several parts, ...). Refs OliviaDB/oliviadb#253
- Java codegen: `<Schema>NativeDb` and `<Schema>HttpDb` declare `SCHEMA`, `VERSION` and `LAYOUTS` like `<Schema>Db`,
  so the Spring Boot starter's schema check runs with either as `db-class`. Refs OliviaDB/oliviadb#271
- Docs: `spec/COMPATIBILITY.md` and the DL/I pages state C ABI 19 for 0.5.0 to 0.5.2 (the rows said 16, the pages 18) and describe 18 and 19; the unload and reload of a regrouped database name `oliviadb extract` and `oliviadb load` (there is no `oliviadb ims export` or `import`); the vector-search example inserts the parent with `"fields": {}`; "the release after 0.4.0" is 0.5.0. Refs OliviaDB/oliviadb#303, OliviaDB/oliviadb#290
- Docs: `spec/sdk-dsl.md` gives the generated forms (Java `Children<Account>`, the TypeScript node path `CustomerPath`, the bound value of an `add` per language, `BankDb` for a profile without `watch`, the Java builder that refuses an unset required field, Python `with db.txn()` runs once and `run_txn` retries); the page of limits tells which status a `limit` outside 1 to 1,000 gets where. Refs OliviaDB/oliviadb#264, OliviaDB/oliviadb#262, OliviaDB/oliviadb#248
- Docs: the index-count semantics of `spec/native-protocol.md` 4.5 and the OpenAPI (`limit` counts hits the caller may see, `scanned` equals `count`, a sealed `next`, a masked, excluded or ungranted field is refused with 403); the `memory_feedback` description says feedback is per principal and credited once per principal per hour; the swarm tools' text says the claims namespace is written only by them. Refs OliviaDB/oliviadb#302, OliviaDB/oliviadb#285
- Docs: the LangChain4j chat memory store writes one document per chat (413 above 1 MiB); the PITR page states the recovery point plainly (a restore reaches the last seal, which needs the server stopped) and explains the two messages; features and concepts say that native, state and memory commits are visible to readers before they are durable (only a DL/I sync point holds its locks until durable); the Spring health check, `oliviadb = "0.5"`, the TypeScript `"type": "module"` and the release archive without built-in models are written down. Refs OliviaDB/oliviadb#268, OliviaDB/oliviadb#293, OliviaDB/oliviadb#297, OliviaDB/oliviadb#275, OliviaDB/oliviadb#287
- Docs: the `bank.olv` example declares its keyed child `Txn` `duplicate` (twins are what the example shows), which the new warning for a keyed child with neither `unique` nor `duplicate` asked for. Refs OliviaDB/oliviadb#247

### Security

- A tenant or principal that is empty or holds the control bytes 0 or 1 (a token's tenant or principal claim, an `api_keys` entry) is refused at the door (401 for a token, an error at start and reload for a key), so storage keys of different tenants cannot overlap; the same rule the memory calls already applied.
- The operator's memory view of a principal without an API key accepts only stated teams that the configuration lists (`jwt.memory_view_teams`; none listed: none can be stated); a stated team outside the list is refused with 422.
- The server's SQL listener answers a connection over its limit without ever waiting for the peer (the answer is written once on a non-blocking socket, and dropped when the peer's window is full), so a client that reads nothing cannot hold up the accept loop.
- A lock-order breach inside memory no longer panics in a release build (a panic under a lock poisons it for other calls): it is counted in `oliviadb_lock_order_breaches_total`, the first is logged, and the call goes on; test and debug builds still panic.
- The release workflow and `tools/macos/sign-notarize.sh` fail when the macOS signing secrets are missing in the public repository instead of publishing unsigned binaries with exit 0; a private or fork build may stay unsigned only by setting `OLIVIADB_UNSIGNED_OK=1`, and then prints `UNSIGNED BUILD` and puts `UNSIGNED.txt` into the archive.
- An API key that expires, or is removed by a reload, and a token past its `exp`, now end the native and Redis connections and the native change streams and HTTP event streams that were opened with them: the next request or poll is answered 401 (native `P12`, Redis `NOAUTH`, an `error` event) and the connection or stream is closed. Before, only new connections and requests were checked.
- A lookup on an index over a field the profile masks, leaves out or does not grant is refused with 403, as `where` and `check` already did. A lookup count's `limit` and `scanned` now count only entries the caller may see, and a `next` after entries the caller may not see is sealed for the caller and index instead of holding the indexed value.
- The `unchanged` precondition (and Redis `WATCH`) judges a node as the caller sees it: a record the profile's `rows` hide answers as a record that is not there, not 412.
- Native change streams count against the same per-principal (8) and server-wide (256) stream limits as HTTP event streams, answered 429 on the stream that is over the limit.
- Docs: the `version` in answers is the commit counter of the whole database, so tenants that share one can see that others write; the page on databases and tenants says so and when to use a server per customer.
- Errors that come from a model service no longer carry its address or the body of its answer to the caller, and the unauthenticated health probes show a failing model's role, id and failure count only (the address and the answer are in the server log).
- Memory feedback is scoped to the principal that sent it: item utilities and recall weights are kept per principal, so one principal's feedback no longer moves another principal's ranking, and an item is credited once per principal per hour however many packs name it.
- Facts are checked by the injection guard like episodes: a fact the guard flags, or one written with a flagged episode, is withheld from other principals' recall, search, fact listings and change feeds, and is read only by expanding its ref, with a warning.
- The agent-state namespace of swarm task claims can be written only by the swarm operations; a plain state write to it is refused for every caller, so a claim's owner and fencing epoch cannot be changed around them. Reads of it show the team's and the tenant's claims only, so a private item cannot shadow one.

## [0.5.2] - 2026-12-15

### Changed

- The DL/I engine crate is published to crates.io as `oliviadb-engine-dli` (it was `oliviadb-dli`, a name the Rust DL/I client already holds there). Its library name stays `oliviadb_dli`, so no source changes; the directory is unchanged. The release workflow, the CI `crates-package` job, RELEASING.md and `tools/check-open-deps.sh` (which now refuses an open crate with a client crate's name) follow.

### Fixed

- Memory feedback writes the pack's done marker, the utilities and the weights in one commit, and the in-memory weights change only after it; server-wide locks no longer stay poisoned after a panic in one request. Refs OliviaDB/oliviadb#302.
- A private state item no longer shadows a team's claim in `state_get` and `state_list`; the docs no longer contradict each other on team state. Refs OliviaDB/oliviadb#285.
- `oliviadb --version` and `-V` (and the same for `oliviadb-server`) print the version and exit 0 instead of the
  usage text and an error. Refs OliviaDB/oliviadb#238.
- `state_update` refuses a `set`, `inc` or `remove` path that is not a JSON pointer (no leading `/`) with 422; a path such as `owner` read as the root and replaced the whole document. Refs OliviaDB/oliviadb#273.
- The 401 of `POST /mcp` names the path-suffixed protected resource metadata (`/.well-known/oauth-protected-resource/mcp`), whose `resource` is the endpoint, also when the OAuth audience is a bare origin (RFC 9728 section 3.3). Refs OliviaDB/oliviadb#273.
- The server refuses to start with a schema file older than the version an offline `oliviadb schema apply` or `oliviadb migrate` step deployed in its store, or one that breaks it, naming both versions. Refs OliviaDB/oliviadb#291.
- A new node whose `string(n)` key part is longer than `n` bytes is refused with 422 (`field`, `limit`) on HTTP and native; keys written before stay usable. Refs OliviaDB/oliviadb#255.
- Audit log: an entry is written with one `write` call and, after a failed write, the next entry starts on a new line, so a line cut by a full volume is not glued to the next entry; under `audit_fail: "closed"` `/readyz` is 503 while the log cannot be written. Refs OliviaDB/oliviadb#282.
- `oliviadb bulk export` refuses a wildcard `--path` (400) instead of exporting nothing and reporting the export complete. Refs OliviaDB/oliviadb#294.
- A listing `aggregate=sum` over 38 digits (a sum of 10^38 or more) is 422 `aggregate overflow`; the check was the 128-bit range, which returned 39-digit sums. Refs OliviaDB/oliviadb#277.
- Docs: `PUT` on an existing node merges like `PATCH` (fields left out are kept, `null` clears an optional field, only the body's fields are checked against the `update` grant); the page said it writes the whole node. Refs OliviaDB/oliviadb#256.
- `oliviadb-mcp --help` and `--version` print and exit 0, a missing required flag is a usage error (exit 2), and an unknown `--profiles` name is refused naming it; it panicked and dropped the name. Refs OliviaDB/oliviadb#261.
- `oliviadb export` and `oliviadb migrate` without `--page` read with the `limit` of the profile's `list` grant when it is below 100, instead of ending in 403. Refs OliviaDB/oliviadb#263.
- `oliviadb upgrade` on a directory of a newer format is an error (non-zero exit, names the format and its writer), not "nothing to upgrade" with exit 0. Refs OliviaDB/oliviadb#296.
- `oliviadb_open` on a socket that never answers the handshake (the `oliviadb serve --local` socket) fails after `OLIVIADB_DLI_OPEN_TIMEOUT_MS` (default 10 s) with the reason, instead of hanging. Refs OliviaDB/oliviadb#288.
- `oliviadb schema check` and `oliviadb profile check` warn of a keyed child type that says neither `unique` nor `duplicate` (a repeated key makes a twin instead of a 409); docs state it. Refs OliviaDB/oliviadb#247.
- A failed SQL login is audited with a null principal and tenant, not those of the configured user it named. Refs OliviaDB/oliviadb#275.
- PSB source: when a non-blank column 72 continues a statement onto the line that holds `PSBGEN`, the error names the line and says column 72 started a continuation. Refs OliviaDB/oliviadb#149.

## [0.5.1] - 2026-12-15

### Added

- Docs: an Indexes page that shows every index kind with an example, its cost, the grant it needs and how a client uses it.

### Fixed

- Docs, code comments and the OpenAPI summary: erasing a data subject destroys its key, so the store and backups made after the erasure can no longer be decrypted; an earlier backup of the keys still holds the key until it is destroyed. Refs OliviaDB/oliviadb#227
- The published OpenAPI response of `GET /v1/aggregates/{path}` accepts the `count` and `aggregate` answers, and
  `NativeNode` has the `next` map of a cut tree; a test validates the server's real answers against it. Refs OliviaDB/oliviadb#230.
- Docs: a tree read is cut at 1000 nodes below the requested node (the node itself is not counted). Refs OliviaDB/oliviadb#231.
- Audit log write and flush errors are no longer discarded. They are counted
  (`audit.write_errors` and `audit.failing` in `GET /v1/admin/stats`,
  `oliviadb_audit_write_errors_total` in `/metrics`) and told on standard error (at most one line in ten
  seconds). New configuration `"audit_fail": "open" | "closed"` (default `open`: serve on); `closed` refuses
  requests (HTTP 503 `audit-unavailable`, an error frame on the native protocol) while the audit log cannot be
  written and serves again once a probe line can be written. Refs OliviaDB/oliviadb#226.
- Documentation: erasing a person makes their data in the store and in backups made after the erasure
  unreadable; a backup of the keys taken earlier still holds the key, so expire such backups on your
  retention schedule. `agent-memory.md`, `agent-memory-internals.md`, `features.md`, `network-api.md` and
  `guide-bank.md` said every copy, backups included. Refs OliviaDB/oliviadb#227.
- `oliviadb load --format hd|hisam|shisam|dedb --chunk N` accepted `--chunk` and ignored it; those readers take
  the whole input file, so the combination is now refused with an error, and the operations guide says so. Refs OliviaDB/oliviadb#234.
- `System::replace_records` and `System::check_records` (oliviadb-dli): replacing the contents of a database is one
  commit batch after the whole input was checked, so a reload that is invalid or fails midway, or a power loss
  during it, leaves the old contents; the old segments' secondary index and logical relationship entries go with
  them. HSAM and SHSAM working copies are rebuilt this way. The batch holds old keys and new segments in memory at
  once.

## [0.5.0] - 2026-12-14

### Breaking

- Upgrade to 0.5.0 and downgrade protection (Refs OliviaDB/oliviadb#154): the memory directory carries a format
  mark (`memory/FORMAT`: format level, `written_by`, features such as `multi-valued attributes`). Format level is
  now 2, rewritten on open when raising a lower level or opening after another version so an older level-aware
  build refuses the directory and names the writer. The published 0.4.0 has no mark and cannot refuse a directory
  0.5.0 has run on, so **never start 0.4.0 on an upgraded directory**. On first start against a 0.4.0 or earlier
  directory, `oliviadb-server` takes a copy backup (`<dir>.pre-0.5.0-backup`, or `upgrade_backup` in server
  configuration) before raising the level and fails to start (leaving the mark unchanged) if the backup fails;
  `oliviadb upgrade --server-dir DIR --backup BACKUPDIR` runs this offline (`upgrade_without_backup` /
  `--no-backup` skips it, dangerous). Opening via the library (`oliviadb_memory::Memory::open`) refuses the
  upgrade unless `Config::allow_format_upgrade` is set. Migration: keep the pre-upgrade backup and restore it to
  roll back; see `docs/upgrade-0.5.md`.
- Unknown query parameters are refused with 400 `invalid-request` naming the parameter on every route that takes
  a fixed set: writes, proposals (list: `status`, `limit`, `after`), layouts, `batchGet`, search, erase,
  `GET /v1/dli`, `/v1/path`, `/v1/data/catalog` and the admin reports (aggregate reads and lookups already did).
  Migration: remove stray parameters from clients and scripts. Refs OliviaDB/oliviadb#173.
- MCP: a tool call with an argument the tool's schema does not declare is a tool error (`isError`) that names it,
  suggests the nearest declared one and lists the valid ones (every `inputSchema` sets
  `additionalProperties: false`); it used to succeed with nothing changed. Migration: fix typos and old argument
  names in agent prompts and tool wrappers. Refs OliviaDB/oliviadb#95.
- A cascade (`on delete cascade`) deletes only into nodes the profile could delete itself, as a `delete` of their
  own path; otherwise 403 (member `target` names the node) and nothing is deleted (`spec/schema.md` 6.2).
  Migration: grant `delete` on the child types (or a subtree grant) for profiles that delete owners. Refs
  OliviaDB/oliviadb#127.
- Proposals: a twin named by position (`Alias/K@0`) is pinned at submission as its ordinal (`K~01ff`), a position
  that holds no twin is 404, and `unchanged` and `check` of `/v1/txn` refuse `@n` with 422. Migration: name the
  twin by ordinal. Refs OliviaDB/oliviadb#122, #123.
- SQL projection: with a TLS certificate configured it refuses plaintext connections (`require_tls`, SQLSTATE
  28000; `require_tls: false` keeps plaintext beside TLS), and a native SQL user whose principal matches no
  profile is refused at start and at login. Migration: connect with TLS and map every SQL user to a profile. Refs
  OliviaDB/oliviadb#147.
- A tree read (`?tree=true`, native `GET`) of more than 1000 nodes is cut, not refused with 422: the answer holds
  1000 nodes and `next` (HTTP) or `cuts` (native) names each listing the limit stopped, with the position to
  continue it from (an empty text when it was not started; an empty `after` is no `after`). The DL/I tree read
  still refuses above 1000 segments. Migration: a client that expected 422 must follow `next`/`cuts`; the 0.5.0
  SDKs do, and an older native client fails with protocol error P13. Refs OliviaDB/oliviadb#15.
- Erasing a data subject of a native aggregate (`POST /v1/admin/aggregates/erase`, native route `0x0C`) needs the
  confirmation of a second principal with the admin profile, as `memory_erase_subject` does: the first call
  answers 202 with `request_state`, and the repeated request erases. Migration: repeat the request with the
  returned `request_state` after another admin confirms (valid 15 minutes, single use); update runbooks and
  clients.
- `memory_attribute`: declaring cardinality `many` now requires the `admin` profile. Migration: run multi-valued
  attribute declarations under an `admin` principal.
- The write whose log append fails and freezes the node answers 503 `retryable` (agent memory was 422; native and
  agent state were 500) with the cause in the message, as subsequent writes do. `oliviadb stats|status|unfreeze`
  against `oliviadb-server` state that they target the DL/I server and that a freeze there is cleared by restart.
  Migration: retry and alert logic keyed on 422 or 500 must accept 503. Refs OliviaDB/oliviadb#157.
- `oliviadb backup` copies tables instead of hard-linking them (`--link` asks for hard links, which share blocks
  with live data); `oliviadb restore` verifies checksums, removes partial output on corruption, and names an
  incomplete backup (missing `BACKUP.json`) instead of an OS error. Migration: allow disk space and time for a
  copy, or pass `--link` where hard links were relied on. Refs OliviaDB/oliviadb#156.
- Generated Python `Patch` classes default each field to `UNSET` instead of `None`; `None` raises `ValueError`
  naming the field for required fields. Migration: omit fields that are not being updated instead of passing
  `None`, and regenerate. Refs OliviaDB/oliviadb#110.
- Generated Java code: model `equals` and `hashCode` cover fields only (not server `path`), a constructor without
  `path` builds a local model whose `node()` throws `IllegalStateException`, `CanList.grantLimit()` returns
  `OptionalInt`, index methods take `Ref<T>` for reference parts, and child listings use `Children<T>`. Migration: key
  maps/sets by `path()` or `node()`, update call sites for `OptionalInt`/`Ref`/`Children`, and regenerate with the 0.5.0
  generator. Refs OliviaDB/oliviadb#92, #115.

### Added

- Testing support (Refs OliviaDB/oliviadb#119): the server's **ephemeral mode** for tests (`"dir": ":memory:"` with `"ephemeral": true`, or `--ephemeral`): a temporary store removed when the server ends, no syncs, empty at every start, refused unless both are given, a warning in the log; an `ephemeral` option on the `OliviaDbContainer` of Java, Python, JavaScript and Rust (the SDK repositories); and `oliviadb-embedded`, the in-process aggregates for Rust tests, published to crates.io with the crates it is built from (`oliviadb-observe`, `-core`, `-memory`, `-schema`, `-shm`, `-backfill`, `-models`, `-mcp`, `-dli`, `-dli-serve`, `-dli-view`, `-ops`, `-sql`, `-server`; release job `crates`, CI job `crates-package`). `docs/testing.md`.
- Optional fields (Refs OliviaDB/oliviadb#148): `optional` on a field of the schema language; an absent value is
  `null` in JSON and MCP, carried in a `presence` section of native protocol descriptors (`spec/native-protocol.md`
  5), `NULL` in the SQL projection (`IS NULL`, `NULLS FIRST`/`LAST`, `is_nullable`), and the language's maybe type
  in generated code across all four SDKs, where patches clear a field (`clear_x`, `clearX`, `null`, `None`).
  `schema plan` allows required-to-optional with a warning and refuses optional-to-required unless a `backfill`
  clause is given (which every reader shows for versions holding no value). Layouts without optional fields keep
  their ids; DBD/copybook/class data has no `NULL` (`docs/schema-language.md`, `docs/sql.md`,
  `docs/guide-relational.md`, `oliviadb-migrate` skill).
- Typed queries and listing aggregates (Refs OliviaDB/oliviadb#114; `docs/queries.md`, `spec/native-protocol.md`
  4.5–4.7): index ranges (`from`, `to`, `prefix`, `after`, `next` on `GET /v1/lookup/<index>`, up to 10 000
  entries examined per call), `where` filtering over a listing page (`limit` examined nodes, `next` continues;
  masked or hidden fields return 403), `count=true`, and bounded listing aggregates (`aggregate=sum:F`, `min:F`,
  `max:F` on HTTP, native protocol, and MCP `aggregate_read`; exact 38-digit integer/decimal sums with 422 on
  overflow, `min`/`max` over floats/strings/dates/timestamps, absent values ignored and empty result `null`, 403
  on masked/hidden fields). Code generators (Rust, Java, TypeScript, Python) emit typed `Where`,
  `Index.name_range(..)`, and ordered/numeric field handles (`Fields`) for `sum`, `min`, and `max`.
- Whole-node upsert (`PUT /v1/aggregates/<path>`, OpenAPI `aggregate_put`, and native WRITE `method` `PUT`; 201
  on insert, 200 on update, `op` in reply) plus `CanPut` / `Puttable` / `[PUT]` in generated code where the
  profile grants insert and full update. Refs OliviaDB/oliviadb#115.
- `POST /v1/aggregates:batchGet`, native route `0x12 BATCH_GET`, and MCP tool `aggregate_batch_get` (up to 100
  nodes, or 10 with `tree`, read in one snapshot with per-path status, grants, rows, and masks;
  `spec/native-protocol.md` 4.4) plus generated `of(ref)` root paths in Rust, TypeScript, and Python. Refs
  OliviaDB/oliviadb#116.
- `oliviadb migrate` (`docs/migrations.md`, crate `oliviadb-backfill`): ordered migrations combining offline
  `NAME.olv` schema steps (planned against the deployed schema, applied with the server stopped, committed
  atomically with the layout registry, checksum-verified, `--allow-breaking`, exit 4 at a step of the other kind)
  and online `NAME.step` guarded data backfills (`for Customer/Account set balance_v2 = balance`, resumable via
  agent state namespace `migrations`, `--concurrency N`, `--dry-run`, `https://` with `--ca`). Refs
  OliviaDB/oliviadb#118.
- `oliviadb export --server URL --aggregate TYPE` and `oliviadb import`: NDJSON export and import over HTTP(S)
  through the caller's API key and profile (grants, `rows` predicates, and `mask` rules apply; masked exports are
  not backups), pinned to one snapshot with a resume file. Refs OliviaDB/oliviadb#117.
- Code-first schemas (`docs/code-first.md`): classes and structs in Java, Rust, TypeScript, and Python emit `.olv`
  text, with emit, plan, and opt-in development-only deploy; referenced by the `oliviadb-develop` skill.
- Code generator improvements across SDKs:
  - Schema constraint metadata and client-side validation: Python `New` classes emit `typing.Annotated`
    `oliviadb.constraints` (`MaxLen`, `MinLen`, `Ge`, `Le`, `Digits`), TypeScript emits `New<Type>Schema` JSON
    Schemas and field limits, Rust emits limits on `New` and `Patch` fields, and Java `--validation` emits Bean
    Validation annotations. Refs OliviaDB/oliviadb#120.
  - Java codegen: Jackson annotations (`@JsonValue` on enums, `@JsonTypeInfo`/`@JsonSubTypes` on variants,
    `@JsonIgnore` on `isTree()`; Refs OliviaDB/oliviadb#112), `newNode(keys...)` named builders with scalar
    defaults, `LAYOUTS` map on `Db` (Refs OliviaDB/oliviadb#135), checked path classes, and no empty `Index`
    class (Refs OliviaDB/oliviadb#92).
  - Rust, TypeScript, and Python codegen: `path` and `node()` on models, profile listing grant limits, typed
    `check`, bound `add` keys, and unique `LookupHit`. Refs OliviaDB/oliviadb#150.
- `oliviadb-embedded`: in-process Rust test harness (`Embedded::open(schema)`) serving native aggregates directly
  in the test process with profile sessions, `fresh_tenant`, and an NDJSON fixture loader (`load_ndjson`). Refs
  OliviaDB/oliviadb#119.
- Database-wide operational utilities (`docs/operations.md`, `spec/operational-utilities.md`):
  `oliviadb pitr` (point-in-time recovery from a baseline and sealed WAL archives, verified against an
  independent copy), `oliviadb reorg` (online table rewrite; native `0x13 ADMIN_REORG`, MCP `admin_reorg_*`,
  `/v1/admin/reorg`), `oliviadb bulk export|load|convert` (NDJSON, CSV, Parquet, and `ims-unload` over
  `spec/unload-format.md` for DBD-described DL/I hierarchies, `kind=dli` export/load honouring view PSB grants
  and masks, checkpointed load jobs, optional `sync=false` unsynced batch commits with `durable: false` synced on
  the next synced batch; native `0x14 ADMIN_BULK`, MCP `admin_bulk_*`, `/v1/admin/bulk/{export,load}`), streaming
  offline loader (`oliviadb load --chunk`, `--sorted`/`--unsorted`, `Db::bulk_load_disjoint` writing sorted
  tables directly into the tree), and per-type statistics (`oliviadb stats --native-socket`,
  `/v1/admin/stats/types`, MCP `admin_type_stats`, `oliviadb_type_*`, `oliviadb_index_*`,
  `oliviadb_system_bytes`, `type_stats_interval_secs`).
- DL/I call groups and read-ahead: ordered groups of prepared inserts or replace/delete followed by a get hold
  (C ABI 17 frames `0x41`/`0x42`, JNI), commit-closed groups (C ABI 18 `oliviadb_call_group_sync` /
  `dli_call_group=2`, `spec/dli-programs.md` 3.7), independent reads across distinct database PCBs in one request
  (C ABI 19 `oliviadb_call_reads` / `dli_call_reads=1`, JNI `Native.callReads`, 3.8), `GHN`/`GHNP` hold-walk
  read-ahead carried across `REPL` with ahead locks kept (`3.6`), read-ahead after `GU` serving unqualified
  `GNP`s up to a 1024-call window (was 64), and opt-in `defer_repl` client option.
- Graceful shutdown (Refs OliviaDB/oliviadb#173): SIGTERM and SIGINT refuse new requests with retryable 503
  `shutting-down` (HTTP and native), switch `/readyz` to 503, drain in-flight reads up to `shutdown_grace_ms`
  (default 30 000) and wait for in-flight writes past the deadline so commits are never cut (a second signal exits
  immediately; `docs/operations.md`). Also drains the Redis-protocol facade, SQL projection (SQLSTATE 57P03),
  and HA listener (`HaListener::drain`).
- Key lifecycle: `jwt.jwks_url` fetches issuer key sets in the background (RFC 7517) with `Cache-Control`
  refresh bounded by `jwks_min_refresh_s`/`jwks_max_refresh_s`, on-demand fetch for unknown `kid`, stale fallback
  up to `jwks_max_stale_s` before failing closed; `api_keys` and TLS certificates reload on `SIGHUP` (and
  `api_keys` via `POST /v1/admin/reload`, audited by key id); metrics `oliviadb_api_key_expires_in_seconds{key}`,
  `oliviadb_api_key_reloads_total`, `oliviadb_jwks_*`; startup/reload warnings for keys expiring within 14 days
  (`spec/server-limits.md` 5, 10).
- Container image hardening: health check via `oliviadb-server --health` (no `curl`), documented seccomp profile,
  hardened `/proc/1/status` verification, keyless `cosign` manifest signing, and `tools/docker-test.sh`.
- Swarm task claims: MCP tools `swarm_claim`, `swarm_heartbeat`, and `swarm_release` with leases, fencing epochs,
  and history in agent state (`swarm/claims/<task>`), team-visible by default (`visibility: team|tenant`), team
  scope in agent state, native route `0x11 SWARM`, and `POST /v1/swarm/{claim,heartbeat,release}`.
- Operator read-only view of agent memory (`POST /v1/admin/memory/view/{read,search,recall,query,list-facts,list-episodes}`):
  requires the `memory_audit` profile (`oliviadb.memory_audit`, separate from `admin`), respects the observed
  principal's teams and masks, allows no writes, and emits a `memory.view` audit line for every request (refused
  when audit logging is off).
- `oliviadb check --server-dir DIR [--online] [--json]`: offline/online integrity check of a server data
  directory (tables, keys against master key, format mark); `oliviadb check --store` on a server tree points to
  `--server-dir` instead of reporting false `unknown-namespace` errors. Refs OliviaDB/oliviadb#155.
- OpenTelemetry and request profiling (`docs/observability.md`): opt-in OTLP traces and shared metrics,
  instrumented request phases, strict W3C Trace Context 3.2.2 `traceparent` validation, audited MCP `profile_hot`,
  and authorized aggregate, DL/I, and SQL diagnostics.
- Audit log and metrics: protocol on every audit line, SQL logins and statements, MCP tool and path, key hint on
  401, and proposal id/approver on approved writes (Refs OliviaDB/oliviadb#168); native protocol load metrics
  (Refs OliviaDB/oliviadb#177).
- `oliviadb-mcp` shipped in release archives and container images with a smoke check. Refs OliviaDB/oliviadb#164.
- Model service hardening (`spec/server-limits.md` 11): per-request total `budget_ms`, 4xx and wrong dimensions
  returned as non-retryable 502 `model-refused`, and model health in stats and `/readyz`. Refs
  OliviaDB/oliviadb#163.
- `schema check`, `schema plan`, `profile check`, and LSP diagnostics: duplicate enum stored values refused
  (#124), warnings for history cut/PII/unique async/on-delete/widened enums and dedicated twin-kind refusal
  (#128), width-0 key parts, cross-txn agent without propose grant, duplicate variant discriminators (#129),
  invalid declarations, node-type and nesting-depth bounds (#136, #137), unbounded child insert under subtree
  grant (#16), agent PSB error messages naming PSB/line/operand, and LSP resilience (non-JSON replies,
  `Content-Length` cap, hover/completion details). Refs OliviaDB/oliviadb#16, #124, #128, #129, #136, #137.
- Console and catalog: console browses native aggregates readable by the profile, returns 404 for unknown paths,
  supports `HEAD`, and sets `X-Content-Type-Options: nosniff` (Refs OliviaDB/oliviadb#138); `/v1/data/catalog`
  reports schema name, version, and per-type layout ids.
- Warning for follower `max_lag 0s` and startup recovery summary after `kill -9` (Refs OliviaDB/oliviadb#160);
  `send_masked` masks each text once without re-masking placeholders (Refs OliviaDB/oliviadb#162).
- Data set groups (Refs OliviaDB/oliviadb#204; `docs/storage-layout.md`, `spec/schema.md` 4.10): a node type can be
  stored in a group of its own (`group <name>` in the schema language, `DATASET` statements of an imported DBD, at
  most 10 groups), so a walk over one segment type does not read past its siblings and dependents. The group is a
  storage choice only: keys, positions, parentage, twin order, locks and status codes are those of the clustered
  layout, which stays the default. A database that holds data cannot change layout in place: unload it, define
  the groups and reload it (`docs/upgrade-0.5.md`). Sorted bulk loads write each group.
- DL/I server read-ahead (Refs OliviaDB/oliviadb#198, #199): the read-ahead window is kept per PCB, starts small, grows
  while the program uses what was sent and shrinks to the calls its walk made when results go unused; the whole
  record after a `GU` is read ahead in one request, up to `programs.record_prefetch_bytes` (default 256 KiB, 0 is
  off; client switch `OLIVIADB_DLI_RECORD_PREFETCH=0` or option `record_prefetch`), and not for a PCB sensitive to
  one segment type. A hold walk's read-ahead (`GHN`, `REPL`) is bounded by the length of the cycle before it, so
  it does not run past the sync point. Request counters (`requests`, `read_aheads`, `ahead_unused`) are in the DL/I
  server statistics.
- DL/I call patterns (Refs OliviaDB/oliviadb#200; `spec/dli-programs.md` 3.6): the client library learns the shape of
  the `GU`, `GN` and `GNP` calls a program repeats on a PCB and sends it with the first call of a repetition; the
  server runs the following steps ahead in one answer under the read-ahead's isolation and stopping rules, and the
  client uses a result only when the program's next call is the predicted one. Off with `OLIVIADB_DLI_PATTERN=0` or
  the connect option `pattern`; size bound `programs.pattern_bytes`; counters `pattern_learned`, `pattern_aheads`,
  `pattern_hits`, `pattern_misses`, `pattern_unused`.
- DL/I engine conformance mutation harness (Refs OliviaDB/oliviadb#207; `docs/conformance-mutation.md`): an opt-in
  feature `conformance-mutation` (never in default or release builds) injects 19 deliberate DL/I deviations in six
  classes to show whether the tests notice; scores and the open gaps are recorded, and a nightly job holds them.
  Hot-root concurrency and serializability tests were added (Refs OliviaDB/oliviadb#208).
- Spring Data repositories for generated Java code (`oliviadb codegen --lang java --spring`), Spring
  `@ServiceConnection` for test containers, a tenant of its own per test (`freshTenant`) and an NDJSON fixture
  loader for Java tests (`docs/spring.md`, `docs/testing.md`). Refs OliviaDB/oliviadb#113, #119.

### Changed

- Generated Java code is `@NullMarked` (JSpecify, `org.jspecify:jspecify`) with `@Nullable` optional components,
  typed field checks, numeric `add` key bindings, and subtree-grant child reads.
- A write-frozen single server reports `"status":"frozen"` with cause on `/healthz`, 503 retryable on `/readyz`,
  a `frozen` warning (`exit_code` 1) on `GET /v1/admin/check`, freezes the state tree holding native aggregates,
  and rate-limits the maintenance log line to once per minute. Refs OliviaDB/oliviadb#157.
- A native `TXN` or `WRITE` that committed but whose reply exceeds `max_frame` answers 200 with
  `results_omitted: true` instead of ERROR 413 so callers are not tempted to re-apply. Refs
  OliviaDB/oliviadb#171.
- `memory_query` scan and timeout limits are server configuration (`memory_query.scan_rows` 100–10 000 000,
  `memory_query.timeout_ms` 100–120 000; defaults 100 000 rows and 10 s unchanged).
- `memory_erase_subject` supports MCP revisions 2025-06-18 and 2025-11-25 via optional `request_state` and
  `confirm` arguments, returning `structuredContent` `{status: "confirmation_required", request_state,
  confirm_with}` on the first call instead of a tool error.
- Vector search: `min_version` above the latest committed version is refused with 422, readiness waits hold no
  search slot, and each caller is capped at two concurrent searches; searches without `ef_search` widen
  adaptively up to `OLIVIADB_VECTOR_EF_SEARCH` (default 8192, max 16384), filtered searches widen by pass rate,
  tenants over `OLIVIADB_VECTOR_FALLBACK_ROWS` (default 250 000) skip full scan and return `"complete": false`,
  and overflowing graph neighbor lists use diversity pruning.
- DL/I server and storage engine improvements: retrieval calls and read-aheads take shared holds without
  acquiring the global lock-table lock, each read-ahead walks a single forward scan, WAL files preallocate
  zero-filled space (`Options::log_prealloc`, reclaimed on seal), DL/I stores use 4 KiB table blocks with the
  configured `cache_mb`, server workers (`OLIVIADB_WORKER_THREADS`, default `max(2 * CPUs, 16)`) run bounded
  inline table reads without starving other connections, and online DL/I bulk load reuses prior parent lineage
  and twin counts.
- Hot keys: transactions waiting for locks are served in arrival order, stats track transaction and pessimistic
  attempts, and blocking native work is shed when the server is busy. Refs OliviaDB/oliviadb#176.
- SQL projection: `ORDER BY key DESC LIMIT n` uses a reverse key cursor (Refs OliviaDB/oliviadb#145);
  `key IN (...)` uses per-value lookups and upper bounds stop scans (shown in `EXPLAIN`); added pgJDBC and psql
  catalog queries (including `array_length` and PostgreSQL 18 `pg_constraint` columns), date/timestamp
  comparisons, binary parameters, stored enum codes, and plan-time unknown column errors (SQLSTATE 42703). Refs
  OliviaDB/oliviadb#140, #142, #143, #144, #146.
- Memory, MCP, and error diagnostics: `memory_recall` names its score scale and explains empty packs under
  `min_score` 0 (#97); pack item token counts sum to the pack total, repeated retract succeeds, and erasure
  requires a known subject (#98); `memory_query` returns numeric trust/confidence and documents its SQL subset
  (#96); field-level 422s carry `field`, limit errors carry `limit`, `txn` scope 403/413 carry `scope`/`records`,
  `409 restrict` and `proposal-stale` carry structured members, `$name` works as a key part, and refusal messages
  format paths in native request form. Refs OliviaDB/oliviadb#96, #97, #98.
- Value edges: `uint64` above `i64::MAX` serialises as a JSON number, timestamps outside years 1–9999 are
  refused, and `CHAR` padding is documented. Refs OliviaDB/oliviadb#125.
- CLI and HTTP runners try every address a hostname resolves to.
- Dependency updates: updated workspace Cargo dependencies including `jsonschema` 0.64.1, `rcgen` 0.14.11,
  `parking_lot` 0.13.0, `tokio-postgres` 0.7.19, `windows-sys` 0.101.0, and `rustls` 0.23.47 (retaining the
  TLS 1.3 `EndOfEarlyData` security fix).
- Writes: group commit (agent memory, agent state and DL/I sync points) lets the leader wait a bounded time for the
  writers the last sync showed (never for a lone writer; `OLIVIADB_GROUP_COMMIT_DELAY=off` restores the immediate
  leader); the log is queued and written by the syncing thread in one write per group, and an acknowledgement still
  follows a covering sync. A state `put` after a `get` of the same key in one attempt reuses the read. A level-0
  compaction rewrites only the tables of the next level that hold a key of its inputs.
- DL/I server and protocol CPU: one task per native connection writes its own answers (queued frames go out in
  one write; a client that does not read is held back at 1 MiB queued), cold point lookups read block and filter in
  one request, index partitions are searched in their raw bytes, ancestor data is shared across the calls of a
  walk, and `REPL` takes the old data from the get hold.
- MCP aggregate reads build the JSON-RPC answer in one pass from the stored bytes, the tool catalogue is built once
  (the unknown-argument check no longer rebuilds it per call), and small MCP and state reads run on the receiving
  task. SQL page reads over an OliviaDB schema use the type's listing index in both directions and decode stored
  nodes straight into SQL values; masked absent fields stay masked. No throughput claim is made for these two
  paths (not measured against PostgreSQL).
- Measured for 0.5.0 (`docs/performance.md` has the method and every condition; figures are OliviaDB operations per
  second divided by PostgreSQL 16 on the same workload, data and machine, each in its own container with full
  durability on both sides, on one laptop): DL/I programs over a bank of 100 million segments, one Java program
  against OliviaDB's DL/I server and against a DL/I-to-JDBC adapter on PostgreSQL: a whole database record by `GNP`
  (86 calls, cold, no added round-trip time) 3.5 with 1 program and 2.1 with 16; the whole record after a `GU`
  (0, 1 and 2 ms added round-trip time, 1 and 16 programs, median of 3) 2.2 to 6.1; a deep dossier of about 2,600
  calls over 12 segment types (0 to 2 ms, 1 and 16 programs) 1.9 to 10.9; a large sweep by `GN` (10 million calls,
  cold, 1 program) 2.5. Over the native protocol, reading a customer with accounts, their last 100 transactions and
  the card (10,000 customers, 16 clients, TLS) 1.78 (11,685 against 6,573 a second).
- The DL/I server and the SQL replica use the configured cache for every store (`--cache-mb` on the standalone
  DL/I server); the memory and state trees read points in 4 KiB blocks.
- Bulk load under WAL retention: a sorted load is also logged (in bounded chunks, one version), so point-in-time
  recovery restores it exactly; it used to restore without the loaded data. See Fixed.
- The distributed engine of OliviaDB Enterprise is a **preview** that runs on one host; this release states no
  throughput, latency or scaling for it (`docs/performance.md`, `docs/enterprise.md`).

### Fixed

- Oversized HTTP requests (`Content-Length` over 1 MiB) are answered 413 before reading the body and carry
  `connection: close` so clients do not hit a connection reset ("outcome unknown") on the next request. Refs
  OliviaDB/oliviadb#175.
- Table and codec decoding uses checked arithmetic on block restart counts and hardened index/codec bounds so
  malformed tables return `Error::Corruption` instead of panicking (from `table_read` fuzzing); nightly
  simulator defaults unset `RAFTLOG_SEED` to `0` and Elle's `mutation.patch` is refreshed and validated.
- Reading a many-valued memory attribute no longer locks the durable tree twice (lock-order panic, HTTP 500 on
  `/v1/memory/recall`); each tree locks at its own rank.
- `memory_query` collects rows under the index lock and visits them after releasing it so self-joins and
  subqueries work without deadlocking; failed request tasks answer with a plain error message.
- The native session writer flushes after every frame (preventing hung large replies over TLS) and sends each
  row descriptor before any rows that reference it.
- Native maintenance is stopped and joined before reopening a store in the same process.
- Twin ordinals grow compactly on sequential inserts, and a new twin whose ordinal would exceed 1,024 bytes is
  refused with its bound. Refs OliviaDB/oliviadb#126.
- State append retries server-chosen keys on collision instead of returning 409 (Refs OliviaDB/oliviadb#166);
  `memory_feedback` reports when a pack's feedback was already applied and which refs were ignored (Refs
  OliviaDB/oliviadb#165).
- SQL projection: a key part named `seq` no longer collides with the occurrence column.
- Unload decode refuses segment bytes not covered by any `FIELD`; schema recursion uses smaller stack frames to
  avoid debug-build stack overflows; wildcard keys in change stream paths are no longer double percent-encoded;
  `oliviadb-embedded` `Session::request` percent-decodes the query string; null `request_state` on subject
  erasure asks for confirmation like a missing one; MCP kind filters and string/timestamp edges normalised;
  native protocol `ROWS` head documents every flag bit (Refs OliviaDB/oliviadb#84).
- Point-in-time recovery after a sorted bulk load with WAL retention on: the restore now holds the loaded data (see
  Changed).
- DL/I `character(n)` keys that hold control characters (bytes below 0x20, 0x7F to 0x9F): SQL key order and bound
  pushdown trust raw byte order only when every key on the path is plain printable ASCII, and bulk ingest records
  such keys, so `ORDER BY` the key and key bounds give the engine's key order for them too.
- A cursor over a grouped database stopped each group at the group's end instead of the caller's bound, so a seek
  walked the dead keys of every later parent.

### Security

- macOS release binaries and libraries are signed with a Developer ID certificate (hardened runtime) and
  notarised by Apple so Gatekeeper no longer blocks downloaded archives (`tools/macos/sign-notarize.sh` and
  manual `macos-sign` dry-run workflow). Refs OliviaDB/oliviadb#139.
- SQL text matching and memory/MCP hardening: `LIKE` uses a linear two-pointer matcher and `~` / `SIMILAR TO`
  run as an automaton (no regex backtracking) with pattern length caps; earlier MCP revisions check that
  `Mcp-Method`/`Mcp-Name` headers match the request body; without an injection guard, tools returning episode
  text mark it `trust: unchecked`.
- Proposals: an approver is shown the keys of a proposal's records only where its profile grants `get`; a field
  the viewer sees masked is always listed as changed; erasing a subject also scrubs decided proposals naming it.
- JWT: an empty tenant claim is rejected; malformed JWT attributes and change selectors are rejected. Refs
  OliviaDB/oliviadb#170.
- Partial native frames are bounded and malformed request values are rejected. Refs OliviaDB/oliviadb#173.
- Subject export and erasure reach agent state (Mem0 memories and marked documents; Refs OliviaDB/oliviadb#169)
  and verify the subject at the first step (Refs OliviaDB/oliviadb#161).
- Demo SQL is disabled on hardened containers without a demo. Refs OliviaDB/oliviadb#172.

## [0.4.0] - 2026-12-10

Release 0.4.0 adds proposals, vector indexes on aggregates, native operator routes and the
closed-loop and swarm memory tools. Read Breaking before upgrading: MCP tool names, Java
generated code and the clients' error behaviour change.

### Breaking

- MCP tools are renamed: `oliviadb_path` is `memory_browse` and `watch_create` is
  `memory_watch` (the REST `operationId`s follow). The old names are deprecated aliases for one
  release: they still work, are not listed, and answer with `_meta["io.oliviadb/deprecated"]`.
  Change clients' configuration and allow-lists now; the aliases go in the next release
  (OliviaDB/oliviadb#79).
- `memory_consolidate` refuses `cool_after_days`: consolidation never replaces or deletes an
  episode, and `cooled_episodes` of its report is always 0.
- Java: generated models take a trailing `Path` component, and the runtime interface number is
  2. Code generated by `oliviadb codegen --lang java` of an earlier release is refused when its
  classes load; regenerate it with this release. A watch is `HttpDb.watch(..).send()` or
  `NativeDb.watch(..).stream()` on the generated `<Schema>HttpDb` and `<Schema>NativeDb`
  (spec `sdk-dsl.md` 4).
- A JSON frame with a failing status is an error in every SDK (Rust, Java, JavaScript, Python),
  not a returned `(status, body)`.
- A native request on a connection that has ended fails as "not sent" (nothing was applied);
  a write that was sent and got no answer fails as outcome unknown and is not sent again.
- The change stream's `limit` above 1000 (or zero, or not a number) is refused with 422 naming
  the maximum, over HTTP and the native protocol; it used to be clamped silently
  (OliviaDB/oliviadb#14).

### Added

- Vector indexes on aggregates: `index NAME vector on Aggregate/Type(fields) [using MODEL]` in
  the schema language builds, in the background, one vector per declared text field of each
  record; large sets are searched with an HNSW graph, small or restricted sets by an exact scan.
  Search by `POST /v1/vector-search/{index}`, the MCP tool `aggregate_vector_search`, the SQL
  function `vector_search` and the native route `0x09 VECTOR_SEARCH`, under the caller's access
  profile (hidden and masked fields never take part in scoring). See docs/vector-search.md.
- Native routes `0x0A` to `0x0F` carry the layout and operator requests (`LAYOUT_GET`,
  `ADMIN_LAYOUTS`, `AGG_ERASE_SUBJECT`, `ADMIN_STATS`, `ADMIN_CHECK`, `MEMORY_INDEX_PURGE`) with
  the same authorization and audit as their HTTP twins; the SDKs have calls for them.
- Swarm memory: `team:<name>` visibility of episodes and facts written through MCP and HTTP,
  with a timeline per visibility scope (see Fixed). docs/agent-memory.md, "Swarm memory: many agents, one memory".
- Server diagnostics: a panic hook that logs the panic and a backtrace, fatal startup and
  listener errors named at their source, SIGTERM and SIGINT logged before the exit with status
  128+signal, SIGHUP logged and ignored, SIGPIPE ignored and a closed log pipe tolerated
  (docs/operations.md).
- `change_interval_ms`, how often open change streams look for new changes (default 250).
- Mask `partial(N, fixed)`: the last N characters after a fixed `***`, without the value's length.
- Transactions: `check`, a precondition on field values, and `as` on an update with `add`, whose
  new value a later path of the same transaction uses (`$name`).
- Problem documents carry `index`, `existing`, `grant`, `limit`, `field` and `target` as members.
- `oliviadb --help` and `-h` print the usage (exit 0), for each command too; the usage lists
  `codegen` and every `--lang`.
- Developer docs: designing aggregates and their pitfalls, with examples that CI runs, what
  `profile check` warns about, the framework adapters, and the network API's paging and change
  stream behaviour.
- The Java client's typed descriptors and builder, the path on models, `HttpDb` and `NativeDb`,
  and `NativePool` (see the oliviadb-java changelog).

- Attributes with several values (OliviaDB/oliviadb#69): `memory_attribute` /
  `POST /v1/memory/attributes` declares an attribute `many` for the tenant. Each value is its own
  fact with its own validity: `memory_assert` and `memory_remember` add a value (the same value
  reinforces), `memory_retract` removes one, `memory_recall` shows the set on one line and lists
  each value in `facts`. Never declared: unchanged. See docs/mcp.md, "Attributes with several
  values".
- MCP clients of the revisions 2025-06-18 and 2025-11-25 are served next to 2026-07-28, over
  `POST /mcp` and on stdio (OliviaDB/oliviadb#80): `initialize` negotiates the version
  (the same one when it is served, else 2025-11-25), `notifications/initialized` is accepted,
  requests carry `MCP-Protocol-Version` and no `_meta` version, results leave out `resultType`,
  `ttlMs` and `cacheScope`. No session ids are assigned (optional in both revisions). A
  confirmation round trip (`memory_erase_subject`) needs 2026-07-28 and says so. The HTTP error for an
  unsupported version now lists all three versions. See docs/mcp.md, "Clients of earlier revisions".
- Closed-loop retrieval over agent memory: the tools `memory_search` (ranked snippets of
  episodes and facts with ids, filters by thread, time range and entity), `memory_read` (a
  verbatim window of a thread around an episode or over a time range, paged within a token
  budget) and `memory_query` (read-only SQL over `memory.episodes` and `memory.facts`, bounded
  by a row limit and a time limit), with routes `POST /v1/memory/search`, `/read` and `/query`.
  They see only what recall may see: private by default, shared when granted, masks and row
  rules, erased subjects gone.
- The MCP server's instructions and tool descriptions tell an agent to start every task with
  `memory_recall` and `memory_search`.
- Proposals (docs/proposals.md): an agent's `propose` grants now work. The
  agent submits a change set (`POST /v1/proposals`, MCP `proposal_submit`, native route `0x08`),
  stored with the versions it read, a reason and an expiry; a profile that says `approve
  proposals of AGENT_PROFILE` lists, inspects (the difference under its own masks), approves
  (one transaction, 409 `proposal-stale` when a record changed since) or rejects it. Audit lines
  for submit, approve, reject, withdraw and stale; erasing a data subject closes its pending
  proposals. Server switch `"proposals": false`.

- `memory_remember` refuses a repeated `step_id` whose thread, text, entities or facts differ
  from the first request (it used to answer the first result and drop the new content); the
  same request still replays (OliviaDB/oliviadb#65).

- The attribute `version` that `expected_version` compares is returned by `memory_assert`, by
  `memory_remember` (`versions`) and by the facts of `memory_recall` (`oliviadb_path` already
  had it); the parameter's description says what it is (OliviaDB/oliviadb#68).

- `memory_recall` takes `only_matches` (an unrelated query gives an empty pack) and `min_score`
  (cut by the score every item already reports) (OliviaDB/oliviadb#70).

- At a small `budget`, `memory_recall` no longer fills the pack with a worse item when the best
  one does not fit: the best item is cut to its smallest form first, and if that does not fit
  the pack is empty with `needs_budget` (OliviaDB/oliviadb#71).

- `memory_recall` marks an episode whose facts were superseded since (`[outdated: superseded by
  ...]`, `superseded_by` in the structured item) (OliviaDB/oliviadb#72).

- The MCP server reports its models (`server/discover` `_meta["io.oliviadb/models"]`, an
  instructions sentence, `models` in recall, search and state search results) so that an agent
  knows when search by meaning is off (OliviaDB/oliviadb#73).
- `state_search` takes `only_matches` and `min_score` and names the scale of its scores
  (`score_scale`: `rank-fusion` or `cosine`) (OliviaDB/oliviadb#74).

- `tools/list` leaves out the aggregate tools for a caller whose access profile grants nothing,
  and an `api_keys[].mcp_data: false` switch keeps the data tools away from one principal
  (OliviaDB/oliviadb#77).

- One naming scheme for the MCP tools: `oliviadb_path` is now `memory_browse` and `watch_create`
  is `memory_watch` (the REST `operationId`s follow). The old names are deprecated aliases for
  one release: they still work, are not listed, and answer with `_meta["io.oliviadb/deprecated"]`
  (OliviaDB/oliviadb#79).

- Watch events describe the change (kind, entities, attribute, decision `new` / `supersede` /
  `dispute` / `retract`, value or episode text as the watcher may see it) instead of only a node
  id (OliviaDB/oliviadb#61). Retractions and records closed since are events too.
- `memory_watch_delete` and `memory_watch_list`, and `expires_ms` on `memory_watch`
  (OliviaDB/oliviadb#62).

- Fact verification accepts the same number or quantity in another notation (digit separators,
  units and their abbreviations, ISO 8601 durations), and a rejection quotes the closest wording
  of the text (OliviaDB/oliviadb#64).

- `memory_episode_retract`: a principal retracts its own episode (kept for audit, never recalled,
  searched, read or listed); `memory_list_facts`, `memory_list_episodes` and `memory_export` list
  and export what a principal wrote itself, with REST routes `/v1/memory/episodes/retract`,
  `/v1/memory/facts/list`, `/v1/memory/episodes/list` and `/v1/memory/export`
  (OliviaDB/oliviadb#81, #82).

### Changed

- `memory_remember` never loses the episode because of its facts: a fact that cannot be stored
  (empty field, a name or value over the size limit, an error writing it) is a `Rejected`
  decision and the episode is stored verbatim.
- Consolidation never replaces or deletes an episode: it no longer cools old episodes to a
  summary. `memory_consolidate` refuses `cool_after_days`; `cooled_episodes` of its report is
  always 0.

### Fixed

- Agent memory: a fact's timeline is kept per visibility scope (private of its author, a team,
  the tenant). A private or team write no longer supersedes a value another principal sees, and
  the writer's answer no longer names a fact of a scope it cannot see; readers get the most
  specific visible value, with `alternatives` for the others.
- MCP: `memory_recall`'s structured result carries each item's text and facts; `memory_expand`
  of a digest returns all its facts; 64-bit ids are strings in the text form too; one canonical
  attribute name in every answer; a rejected remembered fact names the missing entity or value;
  trust prints as `0.6`; `initialize` is always -32601 and names `server/discover`; over HTTP
  discovery says `resources.subscribe: false` and `watch_create` says how to read a watch; a
  401 names the `Token` and `Bearer` schemes and, with OAuth configured, serves RFC 9728
  protected resource metadata without credentials; every tool parameter has a description.
- State: `state_update` accepts `create_parents: false`; `state_delete` with `prefix` counts
  only live documents (`expired_removed` counts the rest).

### Security

- `memory_query` and the SQL projection match text in linear time: `LIKE` no longer
  backtracks, `~` and `SIMILAR TO` run as an automaton, and a pattern longer than 2000
  characters (4000 for `LIKE`) is refused by name.
- `memory_query` accepts a self-join, a join of both tables and a subquery; before, they ended
  in an internal error. An internal failure of a request now answers with a plain message.
- Declaring an attribute `many` (`memory_attribute`, `POST /v1/memory/attributes`) needs the
  admin profile; reading the declaration does not.
- The MCP transport of the 2025-06-18 and 2025-11-25 revisions refuses an `Mcp-Method` or
  `Mcp-Name` header that differs from the body, as the current revision does.
- Without an injection guard every tool that returns episode text marks it
  `"trust": "unchecked"`: `memory_search`, `memory_read`, `memory_query`,
  `memory_list_episodes`, `memory_export` and `memory_expand`, as recall already did.
- Agent state and Mem0 reads now apply the caller's masks before filters, ranking and output
  (state update replies included).
- MCP over HTTP refuses a transport header that appears more than once (`MCP-Protocol-Version`,
  `Mcp-Method`, `Mcp-Name`, `Mcp-Param-*`): the answer is 400 whatever the order and values; before, the
  first occurrence was served while an intermediary might read another.
- `memory_feedback` credits only the references that were in the pack and visible to the caller,
  once per pack and caller, and only from the principal the pack was made for; before, any caller
  could credit arbitrary references any number of times and so raise them in the tenant's ranking.
- Episode text is marked as unchecked when no injection guard runs, and the documentation says
  what the server says without one.

## [0.3.0] - 2026-12-09

### Changed

- Licensed under Apache-2.0. The open core, tools and documentation are covered;
  OliviaDB Enterprise remains commercial.

### Added

- A feature tour with diagrams, configuration switches and links to examples.
- SQL key pushdown on schema-described data for eligible keyset pages and index
  lookups, avoiding scans for those reads.
- A storage backend interface for typed native aggregate operations.
- Container environment variables: `OLIVIADB_CROSS_TXN`, `OLIVIADB_MCP_DATA`,
  and `OLIVIADB_TXN_*` for transaction limits.

### Fixed

- Enable `TCP_NODELAY` on accepted HTTP connections to avoid delayed-ACK latency.
- Grant waiting DL/I lock requests in arrival order.
- Make `oliviadb profile check` explain which grants need an explicit `scan`;
  a `search` grant already opts into a ranked text scan.
- Apply transaction limits consistently and reduce native frame and MCP data
  tool overhead.
- Fix Windows socket timeouts, backup and configuration file handling, and
  Windows test portability, including writable handles for file resizing and
  Visual Studio discovery in CI.

## [0.2.3] - 2026-12-07

### Fixed

- Bound DL/I twin scans during reload and avoid revisiting earlier deleted
  roots on repeated unqualified root GU/GHU
  ([#12](https://github.com/OliviaDB/oliviadb/issues/12)). In the 4,000-root
  reproduction, reload dropped from 17.53 s to 0.13 s and delete from 3.31 s
  to 0.05 s; fresh load stayed at 0.13 s.

## [0.2.2] - 2026-12-06

### Fixed

- Resume after the last eligible twin when a qualified GNP ends with GE
  ([#8](https://github.com/OliviaDB/oliviadb/issues/8)).
- Keep GN within the uniquely identified parent on GE when it has no children
  of the requested type ([#9](https://github.com/OliviaDB/oliviadb/issues/9)).
- Let the next GNP find the next eligible dependent after exhausting a uniquely
  identified intermediate parent's children ([#10](https://github.com/OliviaDB/oliviadb/issues/10)).
- Correct related DL/I position handling for path retrievals, nonunique and
  range-qualified ancestors, and unsuccessful insertions.

### Security

- Apply native connection limits before beginning TLS handshakes.
- Validate browser MCP origins against the configured public URL.
- Enforce a hard limit on HTTP rate-limit buckets.

## [0.2.1] - 2026-12-06

### Fixed

- Preserve the DL/I position after a qualified GU ends with GE when the parent
  path is fixed by unique keys, so a following GN can find the next segment
  in sequence ([#7](https://github.com/OliviaDB/oliviadb/issues/7)).
- Make the documentation readable and navigable on small touch screens.
- Update the JDBC benchmark's PostgreSQL driver to address dependency vulnerabilities.

## [0.2.0] - 2026-12-06

OliviaDB 0.2.0 raises the DL/I library's C ABI to 16 and adds transactions across records, MCP tools
for the server's data, cursors for agent state, models behind a network service, faster DL/I through
the server (read-ahead, retrievals without a global lock, group commit), SQL beside and writes to
DL/I data, a SQL projection of native aggregates, and a large security hardening of every listener.
Read the Security section before upgrading a deployment that is reachable from a network: some
defaults changed (memory is private to its writer, the container image's API key has no admin
profile, the listeners limit connections and request rates).

### Added

Native binary protocol and MCP (the recommended protocols for applications and agents):
- Transactions across records: a transaction is all or none and serialisable over any records of
  the database its profile may write; a transfer between two customers is one transaction
  (spec `schema.md` 6.2). `txn scope cross` is allowed for services (`max N records`, `on (A, B)`)
  and, for agents, only through `propose`. The server's `txn_limits` (16 records by default, at
  most 256, 4 MiB written; 413 `txn-too-large`) and the `cross_txn` kill switch, an audit entry per
  committed several-record transaction and the `oliviadb_txn_*` metrics. The typed clients send it
  through `Db.txn` / `txn`; the banking guide makes the transfer between customers one transaction.
- Native clients keep a quiet connection open with PING every 60 s, close an unreachable
  connection and tell a request on a closed connection at once (Rust, Java, JavaScript, Python;
  spec `native-protocol.md` section 3). The listener adds `max_connections_per_address` (see
  Security).
- Agent state read whole through cursors on every protocol that serves it (native, HTTP, MCP):
  `state_list`, `state_namespaces` and `state_search` answer with `next`, an opaque cursor; passed
  back as `after` it reads the next page with no depth bound, each item that stays in place exactly
  once while others write (spec `server-limits.md` 9). The Mem0-compatible routes follow the
  cursors. All four clients and their framework adapters read through them.
- Typed code and layouts: a layout registration may carry its source text (the copybook, the class,
  the schema declaration), kept once under its SHA-256; `GET /v1/admin/layouts` and
  `/v1/admin/layouts/{id}` read the registries (spec `schema.md` 4.2).

- MCP on `oliviadb-server` reaches the server's data: `aggregate_read`, `aggregate_lookup`,
  `aggregate_search`, `aggregate_txn` (data described by an OliviaDB schema) and `dli_read`
  (data described by a DBD/PSB, under the caller's view PSB), each run by its network API
  route's handler under the caller's access profile (rights, rows, masks, `pii masked`, as-of
  reads, quotas). Before, an MCP session reached memory and agent state only.
  `"mcp_data": false` turns the tools off (`docs/mcp.md`, "Data of the server").
DL/I:
- DL/I programs through a server: GN and GNP read-ahead (spec `dli-programs.md` 3.6). The
  library asks for it in HELLO (`OLIVIADB_DLI_READ_AHEAD`, default 64 calls, 0 turns it off)
  and the server runs a program's next GN or GNP calls ahead of it in one answer
  (`DLI_CALL_AHEAD`, `DLI_RESULTS`, `DLI_SETTLE`). A result run ahead is what the program's own
  call returns when it makes it. Another program never waits for a record read ahead beyond the
  program's position: the server asks the client on its control connection (`DLI_WATCH`) to
  take the read-ahead back (`DLI_TAKE_BACK`) and the other program goes on.
- C ABI 16: `oliviadb_call_layout` gives the layout of the next call's I/O area with the program's
  copybook text, in process and in client mode (frames `DLI_LAYOUT` 0x39 and `DLI_LAYOUT_NUMBER`
  0x3A; spec `dli-programs.md` 2.2 and 3.5). Bindings: Java `callLayout`, Python `call_layout`,
  Rust `call_layout`. Spring Data records its layouts through a DL/I server this way.
- `oliviadb layouts list|show|copybook`: reads a store's layout registry and writes a COBOL record
  from a layout (refusing, naming the field, what COBOL cannot say); never registers. Docs page
  "Layouts".
- C ABI 15: `oliviadb_register_olvhash1` (JNI: `registerOlvhash1`; Python `register_olvhash1`; Rust
  `register_olvhash1`): OliviaDB's own randomizing module chosen by the host. A database whose
  `RMNAME=` module is registered neither that way nor by the installation is refused, naming the
  module, when it is first used (before: opened with OLVHASH1 silently).
- Randomizers for the network server: the `dli` section's `randomizers` (module name or `*` to a
  shared library, or `OLVHASH1`), `oliviadb serve --randomizer`, and `OLIVIADB_DLI_RANDOMIZERS` in
  the container image.
- Multiple positioning (`POS=M`) on physical databases, from the manual's rules: a position per
  hierarchic path of the PCB; the cases the manual calls unpredictable are refused naming them.
  Still refused at schedule: HSAM, DEDB, logical databases, secondary processing sequences and index
  databases. Enterprise adds DEDB positioning (`POS=` disregarded on DEDB PCBs).
- Program isolation through logical databases and physically paired children: a call through a
  logical database locks every physical record on the reached segment's path, and ISRT, REPL and DLET
  lock the pair they change in another record.
- Java DL/I binding: opaque handles (see Security); the Spring Boot starter's typed client with
  `@Transactional`, `@AsOf`, repositories, health and metrics (client repository, release 0.2.0).

SQL and HTTP:
- SQL beside DL/I programs: `oliviadb-server`'s `sql` section has users with an agent PSB
  (`psb`) beside users with a tenant and a principal; they read the databases of the `dli`
  section from the DL/I system the server holds for its programs, each statement at one
  committed version (a program's unit of work appears once it reached its sync point), never
  waiting for the programs' locks (issue #4; `docs/sql.md`, "Beside DL/I programs").
- SQL writes on data described by a DBD/PSB, behind `"writes": true` (image:
  `OLIVIADB_SQL_WRITES=1`): INSERT, UPDATE and DELETE run as the DL/I calls a program issues
  (ISRT; GHU and REPL; GHU and DLET of the whole subtree) under the SQL user's profile PSB, beside
  the programs and under program isolation. A statement, or BEGIN ... COMMIT, is one unit of
  work; ROLLBACK backs it out; a transaction reads its own changes (PostgreSQL's Read Committed).
  Off by default: writes are refused with SQLSTATE 25006 as before (issue #5; `docs/sql.md`).
- SQL projection of native aggregates: one projection serves the store's data whichever way it is
  described. Aggregates are schemas, node types are tables with their ancestors' key parts and
  typed columns; rights as on the network API (list or get grants, `fields`/`except`, rows, masks,
  erased subjects); read only. Enabled by the `sql` section of `oliviadb-server`'s configuration.
  psql 19's describe queries and `\d` column types are right (`format_type`).
- Models behind a network service: the `models` block's `embedder` and `reranker` may be an object
  with a `provider`: `openai` (any OpenAI-compatible embeddings API: OpenAI, a LiteLLM proxy in front
  of Bedrock, Ollama ...) and `cohere` (a Cohere-compatible rerank API), with timeouts, retries with
  backoff on 429 and 5xx, batches, a cap on requests at a time, the vectors' dimensions checked
  (and probed at start), `ca_file` for a private CA. A model that fails refuses the request with 503,
  retryable, nothing written. The recall index records `<provider>:<model>[+masked]` and the
  dimensions, so another model needs `memory-index reindex`. The image takes the block in
  `OLIVIADB_MODELS_BLOCK`.
- Agent memory: valid time and transaction time of claims (spec `memory-index.md`): a claim holds
  until the next claim's `valid_from` in its attribute's timeline; a fact told late about the past
  closes only the claim that held then; `known_at` answers from the claims recorded by then. Subject
  erasure is confirmed at the server's own route, `/v1/admin/confirmations/{nonce}`, by another
  principal with the admin profile.
- Watches and event streams: 429 when a principal or the server holds the most it may, `first` in a
  watch's answer (the position of the oldest kept event), 404 for a watch that is gone.

Operations:
- `oliviadb backup --server-dir DIR --out DIR` and `oliviadb restore --backup DIR --server-dir NEWDIR`:
  a server's whole data directory in one command, taken while the server writes: its three trees at
  one version, then the keys and the master key; each key is checked to open with that master key.
- Storage engine: a tree's versions read in pages of bounded size and bulk-loaded into an empty tree
  (`Db::next_versions`, `Db::bulk_load`): a tree's history is copied in memory bounded by one page
  and one table (used by Enterprise's streamed resynchronisation).
- Windows: the workspace compiles for Windows; what needs Unix (the local call path, randomizing
  libraries, the Unix-socket listeners) fails there saying so instead of being missing, and a
  configuration that asks for it is refused. (Unverified until the public `test-windows` job has
  run: see Part 3.)
- Checks: an Elle workload (list-append and rw-register over one to four records through
  `POST /v1/txn`, checked by elle-cli for serializable and strict serializable, with the mutation
  proof; nightly); DL/I benchmarks on every call path checked call by call against a PostgreSQL
  mapping, and against a DL/I-to-JDBC adapter (`bench/dli-jdbc`).

Documentation:
- New pages: Spring Boot (the starter's typed client and DL/I in process, every switch by property
  name; its application is run by the docs checks), Layouts, OliviaDB Enterprise, Fast Path and
  HALDB, Models ("Your own models"), the limits an application meets (concepts), a platforms
  matrix, and a PostgreSQL comparison with a chart and the method in plain words. Every page gives
  its purpose first. Skills: `oliviadb-operate` (new) and updated `oliviadb-develop`,
  `oliviadb-migrate`.

### Changed

- DL/I performance: retrieval calls (GU, GN, GNP and their hold forms through full-function
  PCBs) run with the DL/I system shared instead of under one global lock, on a lock table
  sharded by record; through the server, retrievals that need no lock wait are answered on the
  connection's task instead of the blocking pool (less server CPU per call). Group commit of sync
  points, in process (`liboliviadb_dli`) and through the DL/I server: a sync point writes its
  unit of work to the log without syncing it, the program keeps its locks, and one log sync, made
  without the system's lock, makes every commit written before it durable; the call returns (and
  the locks go) only once its commit is durable. A sync point across several stores and the end
  of a program still sync before they return.
- DL/I: a PSB whose DB PCB asks for multiple positioning on a database where it is not built
  (HSAM, DEDB, logical, index) is refused when it is loaded, naming it, and so is a profile carrying
  it. Before, such a program ran with single positioning and its calls answered differently without
  an error (`docs/dli-coverage.md`, "What is refused").
- DL/I: a FLD VERIFY that no longer holds at the sync point backs out the unit of work and fails the
  sync point (AO, naming it) for the program to reprocess, instead of dropping that change and
  committing the rest; a changed LPCK on REPL of a logical child is ignored (documented); Fast Path
  databases are used by BMPs and a DB batch program that opens one is refused.
- Agent memory: `memory_remember` and `memory_assert` without `visibility` are private to their
  writer (before: the whole tenant). Pass `"visibility": "tenant"` to share.
- Container image: the generated API key has the profiles `read` and `memory`; an operator key
  (profiles `read` and `admin`) is a second key, opt in with `OLIVIADB_ADMIN_KEY=1` or a key of your
  own. Images up to 0.1.3 made one key with all three profiles; an operator script that used the
  application key for `/v1/admin/...` or `/metrics` needs the operator key now.
- `GET /metrics` needs a credential with the admin profile.
- `spec/` re-pinned to oliviadb-spec 0.2.0 (its changelog and compatibility row: C ABI 16, DL/I
  programs 3.6 read-ahead).
- Docs and skills present the protocols in one order: the native binary protocol and MCP first,
  then DL/I, then SQL and HTTP, then the compatible facades.

### Fixed

- DL/I: a GNP with SSAs above the established parent checks them against the current position
  (GE, position unchanged, when they are not satisfied) instead of ending GP; GP stays for a last
  SSA that is not below the parent (IMS 15.5 Application Programming APIs, "GNP/GHNP call";
  issue #1).
- DL/I: a qualified GN without a maximum key (`>`, `>=`) that reaches the end of the database ends
  GB, not GE (IMS 15.5 Messages and Codes, Volume 4, GB; issue #2).
- DL/I: after a GN that ends GE on a path fixed by unique keys, the position follows the last
  occurrence of the target type under the parent it found, so an unqualified GN returns the next
  segment there (IMS 15.5 Application Programming, "Position after an unsuccessful retrieval or
  ISRT call"; issue #3).
- DL/I: ISRT or REPL with an I/O area shorter than the segment, refused with AO, now says why
  (the call, the segment and both lengths), and each call clears the reason of an earlier one.
- SQL projection: character fields of data described by a DBD/PSB are `character(n)` (`bpchar`)
  instead of `varchar(n)`: shown padded with blanks to the field's length, trailing blanks
  disregarded in comparisons (PostgreSQL documentation 8.3; issue #6).
- Server backup: the cut holds every commit acknowledged in the millisecond the backup began;
  before, such a commit could be missing after the restore.
- DL/I statistics: the last latency bucket's upper bound was computed with an overflow.
- DL/I client mode: the library's copy in the client refused to schedule a PSB over an HDAM database
  whose randomizing module only the server registers; it now places no roots and serves every module
  with OLVHASH1.
- SQL projection: psql 19 starts every describe query with a comment, which made the catalog queries
  answered with no rows unrecognised; `\d` showed `???` for `smallint`, `double precision`, `date` and
  `timestamp with time zone`.
- Mem0-compatible API: Memory History of an id the caller has no history of answers 404 `Memory not
  found`, as Get Memory does, instead of `200 []` (see Security for the paging).
- DL/I C ABI: lengths given by callers are checked before a slice is made of them (see Security).

### Security

Sorted by exposure. Findings from the security review of 2026-12-04 carry their review numbers.

- **SQL listener exhaustion.**
  Up to 0.1.3 `oliviadb-sql-server` started a thread for every connection with no limit, never
  closed a connection that did not authenticate, and allocated a message's declared length (up to
  64 MiB) before reading it, so a client without credentials could exhaust threads and memory. Now at
  most `max_connections` connections (default 100; one more is refused with SQLSTATE 53300 without a
  thread), optionally `max_connections_per_address`; a client that has not authenticated within
  `auth_timeout_ms` (default 60 s) is disconnected however slowly it sends; messages before
  authentication are at most 10,000 bytes; a message's buffer grows with the bytes that arrive;
  `idle_timeout_ms` closes idle sessions (default off). The container image starts the projection on
  `0.0.0.0:5432` unless `OLIVIADB_SQL=0`: upgrade, or publish no port 5432.
- Network API listener (SEC-04): at most 1 024 connections, 256 from one client address; a connection
  over either is closed at once, before TLS; the TLS handshake must end within 10 s, a request's head
  within 10 s, its body within 60 s (else 408), and a connection with no request in flight is closed
  after 60 s. The native protocol adds `max_connections_per_address` (256) and the Redis facade takes
  the same limits. Configured with `http_limits`.
- Request rates (SEC-04): token buckets per client address (1 000 a second, bursts of 2 000; IPv6 by
  its /64) and per caller (500, bursts of 1 000): 429 `rate-limited` with `Retry-After`; 256 requests
  in work at a time, a request waiting more than 5 s for a place gets 503 `busy`.
- Object authorisation in agent memory and state (review P0: SEC-01, SEC-02, SEC-08, SEC-09): a fact
  is retracted by its author or by an admin that can see it, anyone else (and any other tenant) gets
  the answer of a missing fact; a step (`step_id`) is idempotent per principal, so another principal
  sending the same step id no longer gets the first principal's episode and decisions; a tenant state
  item records its creator and only the creator changes or deletes it (created with `"shared": true`
  it is changed by others with `expected_version`; 403 otherwise).
- Sealed handles (context packs, the erasure's request state) carry the tenant as well as the
  principal (SEC-14): a principal of the same name in another tenant could use them before.
- Mem0-compatible API (SEC-17): reads are paged, and history is the caller's.
- Keys (SEC-03): the master key, the key files and the data directory are created 0600/0700 whatever
  the umask, never over an existing file or through a symbolic link; a master key others can read is
  refused at start (chmod 600 it, and rotate it if others could read it).
- API keys: an `id` (named in the audit log) and an `expires` (refused with 401 from then on)
  per entry of `api_keys` (SEC-13): a rotation with an overlap ends by itself.
- Models behind a service: the key only from the environment variable `api_key_env` names, never in
  the log, an error or a `Debug` form; no key over plain `http` to another host without
  `insecure_http`; `send_masked` masks personal data before text leaves the server.
- DL/I C ABI and JNI binding (SEC-10): the C ABI checks the lengths callers give before it makes a
  slice of them; the JNI binding hands Java opaque handle numbers instead of pointers (forged, stale,
  wrong-kind and closed handles are refused; a close waits for calls in progress).
- Resource bounds (SEC-06): event streams are woken by one notifier per server, not each on a 250 ms
  timer; context packs for `memory_expand` are bounded (the newest 256 per principal, 16 384 in all, 24
  hours); agent state pages (`limit` 1 to 1000, `offset` at most 10 000) and search vectors (4096
  components) have upper bounds, refused with 422; a watch keeps its latest 1000 events, is deleted
  after an hour unread, a principal holds 16 and the server 1024, at most 8 event streams per principal
  and 256 in all (429).
- Local DL/I call path (`oliviadb serve --local`): the socket, the slot directory and the slot files
  are 0600/0700/0600 whatever the umask, and each connection's peer credentials are checked (the
  server's own user, `--local-allow-uid` users, `--local-group` members).
- OAuth: the issuer's JWKS file is read again when a second has passed, so a removed key is refused
  and a new one accepted without a restart.
- Restore: a store directory named in `BACKUP.json` must be one plain name inside the backup, a real
  directory (not a symbolic link) holding regular files only; anything else refuses the backup before
  anything is written.
- Opening a store: write-ahead logs and the manifest are read record by record; a record that claims
  more bytes than its file has left is not a record, a table whose footer or index lies outside the
  file is corrupt, `CURRENT` over 4 KiB is corrupt. A crafted length no longer makes the server
  allocate the size it claims.
- Container image (SEC-11, SEC-12): OCI labels name the source repository and the commit built (also
  in `/etc/oliviadb-revision`); no file keeps a setuid or setgid bit; `docs/docker.md` has a hardened
  run line and compose file (read-only root file system, `--cap-drop ALL`, no-new-privileges).
- Clients: the decoders of the native protocol's frames are fuzzed in all four clients and every
  malformed frame found (a node deeper than its parent allows, lengths that overflow, overlapping
  fixed strings, a date beyond the language's range) is a protocol error now, not a panic, an
  out-of-bounds read or a wrong value; the Python client's TLS context has a TLS 1.2 floor; the JS
  client trims base URLs in linear time (a ReDoS finding); dependency upgrades in the Java client.

## [0.1.3] - 2026-12-04

No changes to the server, the `oliviadb` command or `liboliviadb_dli` (C ABI 14); released in
lockstep with the Java client fix (`oliviadb-client` 0.1.3: an insert of a node whose key has
several parts sent the parts out of their declared order in about every other JVM run, and the
server refused it with 422).

### Changed
- Docs: typed Java code needs `oliviadb-client` 0.1.3 or later; install pages, Maven
  coordinates and archive names at 0.1.3; the Java examples whose HTTP client needs a trust
  store say how to make it.
- `spec/` re-pinned at oliviadb-spec release-0.1.3 (the compatibility row).
- `tools/release-smoke`: the DL/I server's certificate is an end-entity one, and the Java
  examples run as the page says.

## [0.1.2] - 2026-12-04

### Added
- Typed code (`spec/sdk-dsl.md`): `oliviadb codegen FILE --lang rust|ts|python|java --out DIR
  [--profile NAME]` writes a model per node type, keys, typed paths, patches and the
  operations a profile grants (a call it does not grant does not compile), on the SDK runtimes
  of the same release (`oliviadb::dsl` and the Java, TypeScript and Python equivalents).
  `oliviadb schema client FILE --lang L --profile NAME` is codegen for one profile; the
  method-per-grant generator of 0.1.1 is gone.
- Watch in the typed code: a watch grant's change stream as models, over HTTP and the native
  protocol.
- Typed code reads nodes written under an older layout of their type by field number: the
  writer layout from the native protocol's descriptor or from the new route
  `GET /v1/layouts/{id}`; a field whose type conflicts is refused, naming it and both types.
- A get grant of a subtree (`get Customer/{id}/**`) makes each type under it readable by its
  own path in the typed code.
- Docs: Get started as a path (skills, run, connect, databases, schema, application on typed
  code), guides (banking, relational and mainframe migration), typed clients, platforms,
  protocols, skills for coding agents (`skills/`); every Get started command runs in CI.
- `tools/release-smoke`: the published artifacts checked as a user gets them (the image on both
  registries, the GitHub Release archive and its signature, crates.io, PyPI, npm, Maven Central,
  the Get started pages as printed), to run after each release.

### Changed
- The distributed engine (scale-out across nodes, ACID across ranges, failover) is in
  development for OliviaDB Enterprise, as high availability is; the single-node engine stays
  AGPL-3.0 or commercial (README, `docs/multi-raft.md`, status, platforms).
- Install docs, the DL/I quickstart and the SDK pages point at 0.1.2; spec 0.1.2.
- `docs/run.md` says how to verify a release archive: `SHA256SUMS`, its keyless signature
  (`cosign verify-blob`), the build provenance (`gh attestation verify`).

### Fixed
- macOS: `liboliviadb_dli.dylib` and `liboliviadb_dli_jni.dylib` of the release archives had the
  build machine's path as their install name, so a program linked against them failed to load
  on any other machine ("Library not loaded:" followed by the CI build directory). Their install name is
  now `@rpath/<file>`; the release workflow checks it.
- A crate generated by `oliviadb codegen --lang rust` requires the `oliviadb` crate of the release
  that generated it (it required `"0.1"`, which Cargo could resolve to 0.1.0 or 0.1.1, neither
  of which has `oliviadb::dsl`).
- The DL/I quickstart's `cc` and `cobc` lines set the run path; as printed before, the programs
  did not find the shared library when they ran.
- Get started step 4 with the container image removes step 1's container first; as printed, the
  second `docker run --name oliviadb` failed on the name.

## [0.1.1] - 2026-12-04

### Added
- The DL/I engine of a server (`oliviadb-dli-serve`): the programs of many clients on one DL/I
  system, a call that needs another program's lock waits until it is granted (program
  isolation), deadlocks end one program with BC (INIT STATUS GROUPB) or U0777, an optional lock
  wait limit ends the waiting program with U3310, a client that goes away is backed out.
  `oliviadb serve` runs on it unchanged.
- DL/I programs through the server (`spec/dli-programs.md`): `programs` in the server's `dli`
  section (grants per principal, a Unix socket, an optional lock wait limit) and the native
  protocol's frames `0x30` to `0x38`: schedule, calls, commit points, ends, the outcome of a
  commit point whose answer was lost, and the server's library. A connection that ends backs its
  programs out.
- C ABI 14, client mode of `liboliviadb_dli`: with `OLIVIADB_DLI_SERVER` (`host:port` over TLS,
  or `unix:/path`) or `oliviadb_connect`, programs' calls run in an `oliviadb-server` that holds
  the store, unchanged (CBLTDLI and the other entries, schedule, terminate, sync, backout);
  definitions are checked against the server's library; `oliviadb_is_remote`,
  `oliviadb_outcome` and `OLIVIADB_LOST` for a connection that ended; the JNI library's
  `connect`, `isRemote`, `outcome`. Additive: every version 13 function keeps its behaviour
  without a server.
- The image runs DL/I programs: `OLIVIADB_DLI_PROGRAMS`, `OLIVIADB_DLI_SOCKET`,
  `OLIVIADB_DLI_LOCK_TIMEOUT` (`docs/docker.md`).
- Tests from processes: a client killed in a unit of work is backed out; a server that dies at a
  commit point keeps exactly the committed work and answers DLI_OUTCOME after its restart.

### Changed
- Install docs, the DL/I quickstart and the SDK pages point at 0.1.1.

### Fixed
- A schema version that adds a node type before existing ones (without `code` lines) no longer
  moves the existing types' codes: the server records the deployed schema, with every type's
  code, in the transaction of the first write, and at start keeps those codes, gives a new type
  a free code between its siblings (as `oliviadb schema plan` reports), and refuses a schema
  whose changes the stored data cannot follow, naming them. Before, such a restart read the
  earlier data as corrupt (500).

## [0.1.0] - 2026-12-03

### Added
- DL/I databases over the network API, read only: a `dli` section in the server's
  configuration (`OLIVIADB_DLI_*` in the image), `GET /v1/dli/{path}` and native route
  `0x07 DLI` (`spec/native-protocol.md` 6.4): segments, subtrees and listings typed by the DBD's
  TYPE=, under view PSBs (SENSEG, SENFLD, ROWS, MASK); answers in the form of aggregate
  answers, so the clients read DL/I rows unchanged.
- Store lock (`spec/storage-format.md`, "Store lock"): a store has one opener at a time across
  processes; a second opener (a DL/I program, a command, a server) fails at once naming the
  holder's process id, and a killed holder leaves no lock. A server serving DL/I databases
  holds their stores while it runs.
- Relative updates: an update (`POST /v1/txn`, `PATCH /v1/aggregates/...`) takes `"add"`,
  numbers added to integer, decimal and float64 fields in the same transaction.
- Engine: memtable flushes and compactions on background threads, with documented
  backpressure limits (`max_immutable_memtables`, `l0_stop_trigger`).
- Benchmarks against PostgreSQL 16 (`bench/`, `docs/benchmarks.md`).

### Changed
- A commit no longer waits for a table write or a compaction; write stalls of hundreds of
  milliseconds are gone (`docs/benchmarks.md`, "Write stalls").
