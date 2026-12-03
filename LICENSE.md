# Licensing of this repository

OliviaDB is distributed as an open core. Every directory carries its own licence file,
and every source file carries an SPDX header naming its licence.

| Directory      | What it contains                                                                 | Licence |
|----------------|----------------------------------------------------------------------------------|---------|
| `open/`        | The engine (path keys, LSM storage with WAL, MVCC), the deterministic simulator, the agent memory layer and the MCP server, the network API and the native protocol, the SQL projection, and full-function DL/I (DBD/PSB import, calls, PCB and AIB, SSAs, status codes, randomizers, secondary indexes, logical relationships, the C ABI and its JNI binding, the DL/I server) | GNU AGPL-3.0-only (`open/LICENSE`), or a commercial licence from the Licensor (`open/COMMERCIAL.md`) |
| `spec/`        | Open formats and specifications, and adapters                                    | Apache-2.0 (`spec/LICENSE`) |
| `enterprise/` (repository `oliviadb-enterprise`) | The extensions of the DL/I layer: Fast Path, HALDB, migration (unload readers and loaders), log capture, the replay of the runs that need these extensions, and high availability | Proprietary, all rights reserved, licensed by agreement (`enterprise/LICENSE-COMMERCIAL`) |
| `docs/`        | Project documentation                                                            | Same as the part it describes; general documents under Apache-2.0 |

SPDX identifiers used:

* `open/`: `AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial`
* `spec/`: `Apache-2.0`
* `enterprise/`: `LicenseRef-OliviaDB-Commercial`

The clients and framework adapters live in repositories of their own (`oliviadb-java`,
`oliviadb-python`, `oliviadb-js`, `oliviadb-rust`, Apache-2.0), and so do the specifications (`oliviadb-spec`,
Apache-2.0): `spec/` here is a copy of `oliviadb-spec` pinned to the commit named in
`spec.pin` (`tools/check-spec-pin.sh` fails when the copy differs from that commit).

Licensor: The OliviaDB Authors.

Outside contributions are accepted only under the Contributor License Agreement in
`CLA.md`, which allows the Licensor to offer the open part under both the AGPL and a
commercial licence.

The licences above cover the code, not the name. Use of the name "OliviaDB" is governed by
`TRADEMARKS.md` (draft, not yet in force): in particular, a modified version or a fork may
not be called OliviaDB.
