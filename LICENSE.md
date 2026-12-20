# Licensing of this repository

The open core of OliviaDB is licensed under the **Apache License, Version 2.0**
(`LICENSE`, SPDX `Apache-2.0`). Every source file carries an SPDX header that says so, and
`NOTICE` carries the copyright notice and the third-party notices. What is in the open core
and what is in OliviaDB Enterprise, and what the licence means for you:
[`docs/licensing.md`](docs/licensing.md).

| Part | Licence |
|------|---------|
| This repository: `open/` (engine, simulator, agent memory, MCP server, network API, native protocol, SQL projection, full-function DL/I, the C ABI and its JNI binding, the DL/I server, tools), `docs/`, `tools/`, `docker/` | Apache-2.0 (`LICENSE`) |
| `spec/` (open formats and specifications, a copy of the repository `oliviadb-spec`, pinned by `spec.pin`) | Apache-2.0 (`spec/LICENSE`) |
| Clients and framework adapters: repositories `oliviadb-java`, `oliviadb-python`, `oliviadb-js`, `oliviadb-rust` | Apache-2.0 |
| OliviaDB Enterprise (repository `oliviadb-enterprise`; high availability, Fast Path, HALDB, IMS migration and capture, agent data access to IMS replicas) | Commercial licence by agreement; legal@olivia-db.com |

The documentation is Apache-2.0, including the pages that describe Enterprise features.
That licence does not cover the Enterprise software itself.

Licensor: The OliviaDB Authors.

Contributions are accepted under the Contributor License Agreement in `CLA.md`. The licences
above cover the code, not the name or the logo: use of the name "OliviaDB" is governed by
`TRADEMARKS.md` (draft, not yet in force); in particular, a modified version or a fork may
not be called OliviaDB.
