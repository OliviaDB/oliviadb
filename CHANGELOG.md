# Changelog

All notable changes are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may break
compatibility; `spec/COMPATIBILITY.md` states the interface versions).

## [Unreleased]

### Added

- MCP: `server.json` describes the stdio MCP server of the container image; each release publishes it to the Official MCP Registry as `io.github.OliviaDB/oliviadb`, and the image carries the label the registry checks.

## [0.5.5] - 2026-12-16

### Changed

- API parity: the Python `oliviadb-dli` binding wraps `oliviadb_call_group`, `oliviadb_call_group_sync` and `oliviadb_call_reads`, and the Java binding `oliviadb_replace_records` and `oliviadb_export_records`; their lines are gone from `tools/api-parity-allow.txt` and `docs/dli-api-by-language.md` is regenerated.

### Fixed

- Docs: the typed clients read the pages after the first without `as_of` when the profile does not allow it (a 403), in every language, `list_all(snapshot=False)` in Python, and the HTTP clients wait the exact `retry-after-ms` of a 429; `typed-clients.md` names the 403 and how to test a paging loop, `network-api.md` says that a watch path that matches no grant is accepted and answers nothing. Refs OliviaDB/oliviadb#252, OliviaDB/oliviadb#266, OliviaDB/oliviadb#311, OliviaDB/oliviadb#319
- DL/I: a GNP (or any search inside one parent's subtree) after a reload of a database whose roots were all deleted stepped over every deleted entry that follows the subtree: each GNP cost a visit per deleted segment, so the reload was quadratic (6.3 million key visits for 9,216 calls at 1,024 roots, 15 thousand now). The iterator of a search below the root level now ends at its parent's subtree. Refs OliviaDB/oliviadb#368

### Added

- Complexity regression tests that count work (iterator visits), not time: `oliviadb-dli/tests/delete_work.rs` (a deleted key range of roots read across, most twins deleted then walked, a reload after every root was deleted; HIDAM and HDAM, deletes committed or not) and `oliviadb-embedded/tests/delete_work.rs` (the same for the native aggregate API: gets, listings and index lookups). A call outside the deleted entries costs a constant, a walk across them a linear amount. A GU of a deleted twin key under one parent is bounded too (`oliviadb-dli/tests/twin_gu_after_delete.rs`). Refs OliviaDB/oliviadb#368
- `tools/api_parity.py` (in `check.sh`): every public `System` function of the DL/I engine has a C ABI function or an excuse, and every C ABI function is wrapped by the Python and Java `oliviadb-dli` bindings (read at the clients' origin/main) or excused with a reason, in `tools/api-parity-allow.txt`; a stale excuse fails too. The table is generated into `docs/dli-api-by-language.md`. Java does not wrap `oliviadb_replace_records` or `oliviadb_export_records` yet, nor Python the group and read-ahead calls (listed as gaps). Refs OliviaDB/oliviadb#369
- `replace_records` takes root keys in any order: a test proves the result equals that of the input in key order, and the docs say so. Refs OliviaDB/oliviadb#366
- `spec/` is at the commit with the C ABI 20 rule in `COMPATIBILITY.md`. Refs OliviaDB/oliviadb#366
- The release smoke of grouped reads (`oliviadb_call_reads`, `programs/c/group_smoke.c`) failed on the `GB` of a GN: the parts the earlier smoke programs leave in the same store (`SL...`) sort after its own (`GR...`), so the GN rightly returned one of them with a blank status. The grouped read reports `GB` in the status and in the PCB mask when no later key exists (C test `tests/c/client.c`, and the smoke on a fresh store); the smoke now uses a prefix that sorts last (`ZG`). Refs OliviaDB/oliviadb#364
- The typed-clients page says that a transaction function may run again (and how to count and set the reruns), that `t.get` is not part of the transaction, what the async transaction forms refuse, that a path names its type and a write never a position, and what a committed answer without results means. Refs OliviaDB/oliviadb#342, OliviaDB/oliviadb#343, OliviaDB/oliviadb#347, OliviaDB/oliviadb#348, OliviaDB/oliviadb#351, OliviaDB/oliviadb#352
### Added

- DL/I calls from GnuCOBOL need no argument count: `CBLTDLI`, `CEETDLI`, `ASMTDLI` and `AIBTDLI` take the number of arguments of the running `CALL` from the COBOL run time (`cob_get_num_params`, found with `dlsym`, no link dependency on libcob) when the call has no leading parmcount and no `oliviadb_set_argc` is pending; both stay as they were, in front of it. The quickstart and the mainframe pages' COBOL programs lose their `FOUR`/`THREE` counts, and the docs say which runtimes still need the count. A GnuCOBOL program run with and without counts gives the same statuses (`oliviadb-dli-lib/tests/c_abi.rs`, the documentation's examples). Refs OliviaDB/oliviadb#371

- The JNI library has `Native.replaceRecords` and `Native.exportRecords` (C ABI 20: `oliviadb_replace_records`, `oliviadb_export_records`), which the Java `oliviadb-dli` binding wraps as `OliviaDbSystem.replaceRecords`, `checkRecords` and `exportRecords`; `exportRecords` returns the segments as an `Object[]` of name (`String`), image (`byte[]`) pairs. Test: `oliviadb-dli-jni/tests/records.rs`.

### Fixed

- DL/I: a GU of a deleted twin key under one parent (status GE) stepped over the deleted twins before and after the key on every call, a linear cost per call that made a loop of such calls quadratic. A search whose levels down to the parent are each qualified by one unique key goes to the twin's key and ends after it, and the twin to resume after is found backwards from the end of the twins (`Txn::last_key_in`), so the entries deleted among the others are not stepped over. The test counts iterator work. Refs OliviaDB/oliviadb#368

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
