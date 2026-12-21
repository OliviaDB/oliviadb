<!-- SPDX-License-Identifier: Apache-2.0 -->
# Licensing

OliviaDB is an open core. The open core is licensed under the **Apache License 2.0**; OliviaDB
Enterprise is a separate commercial product built on it.

## In plain words

* You can use, copy, change and redistribute the open core, for any purpose, including in a
  commercial product or a hosted service, without paying and without publishing your own
  code. There is no copyleft: the licence does not reach your application, your data or your
  deployment.
* If you redistribute it, keep the `LICENSE` and `NOTICE` files, mark the files you changed,
  and keep the copyright notices. The licence includes a patent grant from the contributors
  and ends for anyone who sues over a patent in the work.
* The licence is about the code. **The name and the logo are not licensed** (section 6 of the
  licence): a fork must take another name. See the [trademark policy](https://github.com/OliviaDB/oliviadb/blob/main/TRADEMARKS.md).

This page explains the licences; the `LICENSE` file of each repository is what applies, and
nothing here is legal advice.

## What is in the open core (Apache-2.0)

| What | Where |
|---|---|
| The engine: path keys, LSM storage with WAL, MVCC, units of work, as-of reads, backups | core repository, `open/crates/oliviadb-core` |
| The deterministic simulator | `oliviadb-sim` |
| Agent memory, agent state, the MCP server, built-in models | `oliviadb-memory`, `oliviadb-mcp`, `oliviadb-models` |
| The network API, the native protocol, the Redis and Mem0-compatible interfaces | `oliviadb-server` |
| The SQL projection over the PostgreSQL wire protocol | `oliviadb-sql` |
| Full-function DL/I: HDAM, HIDAM, HISAM, SHISAM, HSAM, SHSAM, GSAM, secondary indexes, logical relationships; the C ABI `liboliviadb_dli` and its JNI binding; the DL/I server | `oliviadb-dli*` |
| The `oliviadb` command, the schema language server, tools, the Docker image recipes | `oliviadb-ops`, `oliviadb-lsp`, `tools/`, `docker/` |
| Open formats and specifications | `oliviadb-spec` (a copy in `spec/`) |
| Clients and framework adapters for Java, Python, JavaScript and Rust (including the DL/I API for Java and Python) | repositories `oliviadb-java`, `oliviadb-python`, `oliviadb-js`, `oliviadb-rust` |
| This documentation | `docs/` (the pages that describe Enterprise features are part of Enterprise) |

## What is in OliviaDB Enterprise (commercial)

| What | See |
|---|---|
| High availability: primary, standby and witness, automatic failover | [High availability](ha.md) |
| Fast Path (DEDB, MSDB) and HALDB (PHDAM, PHIDAM, PSINDEX) | [Fast Path and HALDB](fastpath-haldb.md) |
| IMS unload readers, IMS log capture, replicas kept from IMS logs, `oliviadb-migrate` | [Operations](operations.md) |
| Agent data access to a replica of IMS databases (search, watches, as-of reads); the semantic catalog from COBOL | [Agent data access](agent-data.md), [Semantic catalog](semantic-catalog.md) |
| The distributed engine (in development; a preview that runs on one host) | [Multi-Raft plan](multi-raft.md) |

Enterprise is licensed by agreement. For a licence, an evaluation or a question about terms,
write to **sales@olivia-db.com** (pricing is on request; **legal@olivia-db.com** is for legal matters only). An application written against the open core runs on
Enterprise unchanged. The [Enterprise page](enterprise.md) compares the two editions.

## Third-party components

Every Rust crate OliviaDB is built from carries a permissive licence (MIT, Apache-2.0, BSD,
ISC, Zlib, Unicode and similar); `tools/licenses.py` fails the build on anything else, and
`THIRD_PARTY.md` lists them. Built-in models are downloaded from their authors, not shipped,
and are under Apache-2.0 or MIT.

## Contributing

Contributions are accepted under the Contributor License Agreement (`CLA.md`).
