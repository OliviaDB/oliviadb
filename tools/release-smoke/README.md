<!-- SPDX-License-Identifier: Apache-2.0 -->
# Release smoke test

Checks a published release as a user gets it: everything is installed from the public
registries (GitHub Releases, ghcr.io and Docker Hub, crates.io, PyPI, npm, Maven Central) and
the published docs (docs.olivia-db.com), never from a checkout or a local build. Run it after
each release, once every registry has the version.

```sh
tools/release-smoke/smoke.sh 0.1.3 /tmp/oliviadb-smoke            # every step
tools/release-smoke/smoke.sh 0.1.3 /tmp/oliviadb-smoke image clients
OLIVIADB_DOCS=https://docs.olivia-db.com/0.1.3 tools/release-smoke/smoke.sh 0.1.3 /tmp/s getstarted
```

Each check prints `ok` or `FAIL` with its log; the exit status is 1 when any failed.

| Step | What it does |
|---|---|
| `release` | The GitHub Release archive for this host: `SHA256SUMS`, its keyless signature (`cosign verify-blob`, as `docs/run.md` says) and the build provenance (`gh attestation verify`); runs `oliviadb`, `oliviadb-server`, `oliviadb-sql-server` and `oliviadb-lsp` (an LSP session over stdio, `programs/lsp_check.py`); on macOS, that `liboliviadb_dli.dylib` is relocatable |
| `dli` | `programs/c/dli_smoke.c` against the archive's `liboliviadb_dli` and `oliviadb_dli.h`: ISRT, GU, GN, GHU, REPL, DLET in process, and through `oliviadb-server` (`OLIVIADB_DLI_SERVER`, C ABI 14), a wrong key refused; the DL/I quickstart's Python, Rust and Java examples on `oliviadb-dli` from PyPI, crates.io and Maven Central, against the output the page prints |
| `image` | `ghcr.io/oliviadb/oliviadb` and `docker.io/oliviadb/oliviadb`: both list linux/amd64 and linux/arm64; each started as the docs start it (schema `bank.olv`, native protocol), healthy, TLS with the generated certificate, a wrong key refused (401). The Docker Hub container stays up for the next steps |
| `clients` | The clients from crates.io, PyPI, npm (type-checked with `tsc --strict`) and Maven Central against that server: insert, 409 on an existing node, a tree read, a listing in pages, a lookup on the unique index, an update, a transaction (and one that fails as a whole), 403 for a call the profile does not grant, 404, agent memory |
| `adapters` | `@olivia-db/ai-sdk`, `@olivia-db/mastra` and the PyPI adapters (LangGraph, LlamaIndex, Microsoft Agent Framework, CrewAI) as their READMEs use them, with no LLM: the AI SDK's own mock model calls the tools, the other frameworks' memory and stores are driven directly |
| `sql` | The image's SQL projection with `psql` (from the `postgres:17-alpine` image): a read, a write refused, a wrong password refused |
| `getstarted` | `getstarted.sh`: the Get started pages, every block copied as printed (`blocks.py`) and run in one shell, then step 5 and the typed clients page in each language (code generated with the archive's `oliviadb`, the programs as printed, TypeScript also under `tsc --strict`, Python under `mypy --strict`) |
| `spring` | The Spring Boot page's application, every block as printed (`blocks.py`): the starter and `spring-data-oliviadb` of VERSION resolved from Maven Central into an empty local repository, run against the archive's `oliviadb-server` with the DL/I library the `oliviadb-dli` jar carries; each script's output compared with the page's (transactions, `@AsOf`, a DL/I repository, health, metrics, the switches, layouts registered on first write) |
| `skills` | The README's skills install command, into a scratch `HOME` |
| `site` | `site.py --version VERSION`: olivia-db.com as published. Every link and asset on the page answers (third-party pages that refuse automated clients are warnings), links into the docs land on an existing page and anchor, and every `oliviadb/oliviadb` image tag the page's install commands name exists on its registry and is VERSION |

Needs: Docker, `curl`, `openssl`, a C compiler, Python 3 and `uv` (CrewAI needs Python 3.10 to
3.13), Node.js 22.18 or later, a JDK 17 and Maven, Rust, `cosign` (or `COSIGN=path`) and `gh`.
Ports 8443, 7655 and 5432 must be free; the `image` step refuses to run when a container named
`oliviadb` or a volume `oliviadb-data` exists already (the docs' names), and removes the ones
it made. Maven uses a repository of its own under the work directory, so artifacts installed
locally under the same version cannot stand in for Central's.

Expected results come from the docs as published and the specification (status codes of the
network API, DL/I status codes as the DL/I quickstart gives them), never from what a run
printed.
