<!-- SPDX-License-Identifier: Apache-2.0 -->
# Release smoke test

Checks a published release as a user gets it: everything is installed from the public
registries (GitHub Releases, ghcr.io and Docker Hub, crates.io, PyPI, npm, Maven Central) and
the published docs (docs.olivia-db.com), never from a checkout or a local build. Run it after
each release, once every registry has the version.

```sh
tools/release-smoke/smoke.sh 0.7.0 /tmp/oliviadb-smoke            # every step
tools/release-smoke/smoke.sh 0.7.0 /tmp/oliviadb-smoke image clients
OLIVIADB_DOCS=https://docs.olivia-db.com/0.7.0 tools/release-smoke/smoke.sh 0.7.0 /tmp/s getstarted
```

A run is isolated: its `CARGO_HOME`, npm, pip and uv caches and Maven repository are in one temp directory of its own (under `TMPDIR`), removed on exit; its containers and volumes have unique names, use ports Docker picks, and are removed by the id this run started, never by a fixed name.

Each check prints `ok` or `FAIL` with its log; the exit status is 1 when any failed.

The steps run in the order of the table: the native-protocol clients first (each program of
`clients` starts with the native checks, then the HTTP ones), then DL/I, then the 0.4.0 features (and, for 0.5.0, `bulk`, `codefirst`, `aggregates`, `migrate`, `springdata`, `upgrade` and `notarize` after `layouts`),
then SQL and HTTP, then the rest. `call-layouts` is another name of `layouts`. `smoke.sh --list-steps [STEP...]` prints
the steps that would run; `selftest.sh` (run by `check.sh`) checks that both modes resolve the
same ones.

## Before the release: `--local`

```sh
tools/release-smoke/local-stage.sh 0.7.0 /tmp/stage --core . --java ../oliviadb-java --python ../oliviadb-python --js ../oliviadb-js --rust ../oliviadb-rust
OLIVIADB_SITE_DIR=../oliviadb-site-v1/public tools/release-smoke/smoke.sh --local /tmp/stage 0.7.0 /tmp/oliviadb-smoke
```

`local-stage.sh` builds what the release jobs publish, from checkouts that are already at the
version (the core's workspace version and docs, the clients' release branches), into the stage
directory: the host's release archive and `SHA256SUMS`, the image `oliviadb:local-VERSION`, the
docs (`mkdocs build --strict`), wheels, npm tarballs, crates (`cargo package`) and a Maven
repository (`mvn install -P release`, unsigned). `--only` builds some parts. `smoke.sh --local
STAGE` then runs the same steps against it:

| Step | Registry mode | `--local` |
|---|---|---|
| `release` | download, `cosign verify-blob`, `gh attestation verify` | the archive copied from the stage and its `SHA256SUMS` checked; signature and attestation skipped (the release job makes them) |
| `image` | both registries, both platforms | `oliviadb:local-VERSION` (or `OLIVIADB_LOCAL_IMAGE`) run as the docs run the image; the multi-arch manifests skipped |
| `clients`, `dli`, `features`, `adapters`, `aggregates` | PyPI, npm, crates.io, Maven Central | `PIP_FIND_LINKS`/`UV_FIND_LINKS` on the staged wheels, the staged npm tarballs, a `[patch.crates-io]` to the staged crates in `WORKDIR/.cargo/config.toml`, a copy of the staged Maven repository as `WORKDIR/m2` |
| `getstarted` | the pages' commands | as printed, except that the release download line is a `file://` URL of the stage, `cargo add oliviadb` is `cargo add oliviadb --path` the staged crate and `npm install @olivia-db/client` is the staged tarball |
| `spring`, `springdata`, `layouts` | the published docs, Maven Central | the local docs build, served on a free port (`OLIVIADB_DOCS` overrides), the copied Maven repository, `OLIVIADB_LOCAL_IMAGE` for `OliviaDbContainer` |
| `upgrade` | `0.4.0` -> `VERSION` image | `0.4.0` (`OLIVIADB_UPGRADE_FROM` overrides) -> `oliviadb:local-VERSION` |
| `notarize` | macOS `codesign` strict verify, Developer ID authority and the `notarized` requirement | `codesign --verify --strict` on the staged binaries; authority and notarization skipped (the release job signs and notarizes) |
| `skills` | the README of `main` and its archive | the staged README, its archive URL pointing at the staged archive of the core's `skills/` |
| `notes` | the release body equals `CHANGELOG.md`'s section of `VERSION` on `main` (blank lines aside) | skipped: there is no release yet |
| `site` | olivia-db.com | the site's tree in `OLIVIADB_SITE_DIR` (skipped when unset), its docs links on the local docs, image tags checked for the version but not on a registry |

What `--local` cannot show: the registries' own behaviour (index propagation, Central's
validation, the manifest lists, signatures), other platforms' archives and wheels, and
third-party packages, which are fetched from their registries as for a user. The registry
mode after publishing is the real check.

| Step | What it does |
|---|---|
| `release` | The GitHub Release archive for this host: `SHA256SUMS`, its keyless signature (`cosign verify-blob`, as `docs/run.md` says) and the build provenance (`gh attestation verify`); runs `oliviadb`, `oliviadb-server`, `oliviadb-sql-server`, `oliviadb-lsp` (an LSP session over stdio, `programs/lsp_check.py`) and `oliviadb-mcp` (an MCP session over stdio: initialize, tools/list, a remember and a recall, `programs/mcp_check.py`); on macOS, that `liboliviadb_dli.dylib` is relocatable |
| `packages` | Every package the docs name resolves at `VERSION`: each Maven module the Java release workflow deploys (`.pom` and `.jar` on repo1.maven.org, `com.olivia-db`), each non-private npm workspace, each PyPI project the Python workflow publishes, each crate of `cargo publish -p`. The lists are read from the client repositories' manifests and release workflows (`packages.py`; clones in `OLIVIADB_REPOS`, default the parent directory of this checkout, at `OLIVIADB_REPOS_REF`, default `origin/main`), not kept here. Missing ones are retried every `OLIVIADB_SMOKE_WAIT_INTERVAL` seconds (60) for `OLIVIADB_SMOKE_WAIT_MIN` minutes (60: Central syncs late), then reported with their exact coordinates. `KNOWN_MISSING` in `packages.py` lists, per version, what is expected missing (0.5.1: `oliviadb-otel`, OliviaDB/oliviadb#237). Skipped with `--local` |
| `image` | `ghcr.io/oliviadb/oliviadb` and `docker.io/oliviadb/oliviadb`: both list linux/amd64 and linux/arm64; each started as the docs start it (schema `bank.olv`, native protocol), healthy, TLS with the generated certificate, a wrong key refused (401). The Docker Hub container stays up for the next steps |
| `clients` | The clients from crates.io, PyPI, npm (type-checked with `tsc --strict`) and Maven Central against that server: insert, 409 on an existing node, a tree read, a listing in pages, a lookup on the unique index, an update, a transaction (and one that fails as a whole), 403 for a call the profile does not grant, 404, agent memory |
| `dli` | `programs/c/dli_smoke.c` against the archive's `liboliviadb_dli` and `oliviadb_dli.h`: ISRT, GU, GN, GHU, REPL, DLET in process, and through `oliviadb-server` (`OLIVIADB_DLI_SERVER`, C ABI 14), a wrong key refused; a call site's layout (`programs/c/layout_smoke.c`, C ABI 16, when the release's header has `oliviadb_call_layout`): its number, the same number again, -1 with a message for a segment PARTDB lacks, then an ISRT; in process and through the server, each store's registry read back with `oliviadb layouts list` (a layout of PART whose source is the copybook PARTREC); group sync and independent reads (`programs/c/group_smoke.c`, C ABI 18 and 19, client mode only, when the header has `oliviadb_call_reads`): ISRTs closed by a commit point (`committed` 1), a duplicate key committing nothing (II), two GUs and two GNs through the two PCBs of `PARTPSB2` in one request with each PCB's own position, and the refused requests (a PCB twice, a get hold, one member); the DL/I quickstart's Python, Rust and Java examples on `oliviadb-dli` from PyPI, crates.io and Maven Central, against the output the page prints |
| `dlirun` | a small COBOL program compiled here with GnuCOBOL and run by the release's `oliviadb-dlirun`; without `cobc` it says NOT RUN, which is not a pass |
| `features` | What 0.4.0 added, on a server of the release archive started with `features.olv` (`programs/python/features.py`, on the PyPI client): the new MCP tool names (`memory_browse`, `memory_watch`) with an old name (`oliviadb_path`) still answering with the deprecation note, `memory_search` over MCP and HTTP, team visibility with two keys of a team and an outsider, a proposal submitted over the native protocol and approved, another made stale and refused (409), vector search (`POST /v1/vector-search/passages` with a filter, and the MCP tool), the native operator routes (stats, check) with the admin key, and the change stream's `limit` above 1000 refused |
| `sql` | The image's SQL projection with `psql` (from the `postgres:17-alpine` image): a read, a write refused, a wrong password refused |
| `adapters` | `@olivia-db/ai-sdk`, `@olivia-db/mastra` and the PyPI adapters (LangGraph, LlamaIndex, Microsoft Agent Framework, CrewAI) as their READMEs use them, with no LLM: the AI SDK's own mock model calls the tools, the other frameworks' memory and stores are driven directly |
| `getstarted` | `getstarted.sh`: the Get started pages, every block copied as printed (`blocks.py`) and run in one shell, then step 5 and the typed clients page in each language (code generated with the archive's `oliviadb`, the programs as printed, TypeScript also under `tsc --strict`, Python under `mypy --strict`) |
| `spring` | The Spring Boot page's application, every block as printed (`blocks.py`): the starter and `spring-data-oliviadb` of VERSION resolved from Maven Central into an empty local repository, run against the archive's `oliviadb-server` with the DL/I library the `oliviadb-dli` jar carries; each script's output compared with the page's (transactions, `@AsOf`, a DL/I repository, health, metrics, the switches, layouts registered on first write) |
| `layouts` | The Layouts page's server example, every block as printed (`blocks.py`): the archive's `oliviadb-server` registers an aggregate's layout on its first write, the admin API lists it and `oliviadb layouts copybook` writes its COBOL record; each script's output compared with the page's |
| `bulk` | 0.5.0: the Operations page's bulk examples, every block as printed (`blocks.py`): `oliviadb bulk load` of an NDJSON file and an export to Parquet through the archive's `oliviadb-server` (manifest complete, masked ISBNs in the NDJSON export, a load of the export refused as the books exist), and the DL/I one: a load, an `ims-unload` export in parts, `oliviadb bulk convert`, a load of the unload refused; skipped for a release before 0.5.0 |
| `codefirst` | 0.5.0: the model in `programs/codefirst` written in each language (Python dataclasses, a TypeScript builder, Rust `#[derive(oliviadb::Node)]`, Java annotations) emits `model.olv` with that client's own command from its registry package (`python -m oliviadb.schema`, `oliviadb-schema`, `oliviadb::schema::cli`, the goal `oliviadb:schema` of `oliviadb-maven-plugin`), which the archive's `oliviadb schema check` accepts; the plugin refuses a plan with a breaking change; `oliviadb-liquibase` (jar and sources) and `oliviadb-testcontainers` resolve from Maven Central; skipped for a release before 0.5.0 |
| `codegen` | the code `oliviadb codegen` of the release emits, as emitted (client dependency at the release's version), built from the registries in Rust, Java, TypeScript (`tsc --strict`) and Python |
| `aggregates` | 0.5.0: typed `sum`, `min` and `max` (`programs/aggregates`, #114) in all four clients (Python, TypeScript with `tsc --strict`, Rust, Java) against a container of the release image with `ledger.olv` (wide integer sum, exact decimal sum over multiple pages, empty listing returns none, masked field has no generated handle and returns 403); skipped for a release before 0.5.0 |
| `migrate` | 0.5.0: `oliviadb migrate` with `.olv` schema steps and a `.step` data step (`programs/migrate`, #118) against the release binaries: offline schema deploy, exit 4 at the data step, schema resume after mirror loss, data dry-run, data resume from a `running` checkpoint, idempotent re-run, trailing `.olv` step; skipped for a release before 0.5.0 |
| `springdata` | 0.5.0: Spring Data `@Version` optimistic locking conflict (`OptimisticLockingFailureException`), `save` inserting new entities and failing with `DuplicateKeyException`, and `@ServiceConnection` auto-wiring with `OliviaDbContainer` (`programs/springdata`, #113, #119) on the published Spring starter and `oliviadb-testcontainers` from Maven Central; skipped for a release before 0.5.0 |
| `upgrade` | 0.5.0: container upgrade path (`0.4.0` image -> new image on one data volume, #154): automatic pre-upgrade backup made without a format mark, `memory/FORMAT` raised to level 2, aggregates and agent memory readable, `oliviadb check --server-dir --online` clean; skipped for a release before 0.5.0 |
| `notarize` | 0.5.0: on macOS runners only, every Mach-O of the downloaded archive passes `codesign --verify --strict`, is signed by a Developer ID Application authority with the hardened runtime, and satisfies the code requirement `notarized` (`codesign --verify -R=notarized`; `spctl` is informational for a command-line tool, as `tools/macos/sign-notarize.sh` says) (#139); skipped on non-macOS hosts and for releases before 0.5.0 |
| `skills` | The README's skills install command, into a scratch `HOME` |
| `site` | `site.py --version VERSION`: olivia-db.com as published. Every link and asset on the page answers (third-party pages that refuse automated clients are warnings), links into the docs land on an existing page and anchor, and every `oliviadb/oliviadb` image tag the page's install commands name exists on its registry and is VERSION |

Needs: Docker, `curl`, `openssl`, a C compiler, Python 3 and `uv` (CrewAI needs Python 3.10 to
3.13), Node.js 22.18 or later, a JDK 17 and Maven (the `spring` step finds a JDK 21 itself, as the Spring page asks: `JAVA_HOME`, `java` on `PATH`, macOS's `java_home`, Homebrew's `openjdk@21`), Rust, `cosign` (or `COSIGN=path`) and `gh`.
Ports 8443, 7655 and 5432 must be free; the `image` step refuses to run when a container named
`oliviadb` or a volume `oliviadb-data` exists already (the docs' names), and removes the ones
it made. Maven uses a repository of its own under the work directory, so artifacts installed
locally under the same version cannot stand in for Central's.

Expected results come from the docs as published and the specification (status codes of the
network API, DL/I status codes as the DL/I quickstart gives them), never from what a run
printed.
