<!-- SPDX-License-Identifier: Apache-2.0 -->
<p align="center"><img src="docs/assets/logo.png" alt="OliviaDB" width="200"></p>

<h1 align="center">OliviaDB open formats and specifications</h1>

<p align="center">
  <a href="https://github.com/OliviaDB/oliviadb-spec/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/OliviaDB/oliviadb-spec/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="Licence: Apache-2.0" src="https://img.shields.io/badge/licence-Apache--2.0-blue"></a>
  <a href="https://api.reuse.software/info/github.com/OliviaDB/oliviadb-spec"><img alt="REUSE status" src="https://api.reuse.software/badge/github.com/OliviaDB/oliviadb-spec"></a>
  <a href="https://docs.olivia-db.com/"><img alt="Docs" src="https://img.shields.io/badge/docs-docs.olivia--db.com-informational"></a>
</p>

<p align="center">
  <a href="https://olivia-db.com/">Website</a> ·
  <a href="https://docs.olivia-db.com/">Docs</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="SECURITY.md">Security</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

Licensed under Apache-2.0 (`LICENSE`), so that other systems can read and write them.

* [`path-keys.md`](path-keys.md): how tree nodes are named in an ordered key space
  (format 1; format 2, typed keys, is a draft).
* [`schema.md`](schema.md): schemas (`aggregate`, the modern DBD), access profiles
  (`profile`, the modern PSB), the layout registry and the writer layout id (draft).
* [`memory-retrieval.md`](memory-retrieval.md): search, windows and SQL over the memory log, and
  the guarantee that the log is the source (draft).
* [`storage-format.md`](storage-format.md): the on-disk files of one LSM tree (write-ahead
  log, tables, manifest).
* [`dli-programs.md`](dli-programs.md): DL/I programs through a server (program isolation,
  units of work, the client mode of the DL/I library, the native protocol's DL/I frames;
  draft for 0.1.1).

Format version: 1 (phase 0). Changes to a format bump its magic or version field.

* [`oliviadb-api.openapi.json`](oliviadb-api.openapi.json): the network API (v1).
* [`sdk-dsl.md`](sdk-dsl.md): typed models generated from a schema and the typed path and
  query API of the SDKs (draft).
* [`sdk-model.md`](sdk-model.md): the application's own classes as the SDKs' runtime model
  (draft, 0.7.1).
* [`native-protocol.md`](native-protocol.md): the native protocol (TCP, TLS, Unix socket) and
  its row format: stored key and value bytes with per-connection type descriptors (draft).
* [`unload-format.md`](unload-format.md): OliviaDB's portable unload format.
* [`operational-utilities.md`](operational-utilities.md): database-wide recovery commands and sealed WAL coverage.
* [`server-limits.md`](server-limits.md): what the servers hold for a caller and what a caller
  gets at a limit: watches (the `first` position), event streams (429), the SQL projection's
  connections (53300), authentication deadline and pre-authentication message size, the local
  DL/I socket's permissions and peer check, JWKS reload, `/metrics` for operators.
* [`memory-index.md`](memory-index.md): agent memory's recall index as entries of its trees
  (format 1, draft): keys, values, writes, the memory budget, erasure, upgrade.
* [`schema/`](schema/): the JSON Schema of the schema language and an example.
* [`COMPATIBILITY.md`](COMPATIBILITY.md): which releases of the core and the clients work
  together.

This repository is the source of truth for these documents. The core repository (`oliviadb`)
keeps a copy under `spec/` pinned to one commit of this repository (`spec.pin`), and its
check fails when the copy differs from that commit. `./check.sh` checks the documents
(JSON well-formed, the example against the core's schema checker and the JSON Schema).

## Licence

Apache-2.0 (`LICENSE`, `NOTICE`). The OliviaDB core is Apache-2.0 too; OliviaDB Enterprise is a
separate commercial product. The Apache License does not give rights to the name or the logo
"OliviaDB" (its section 6): see `TRADEMARKS.md` of the core repository.
