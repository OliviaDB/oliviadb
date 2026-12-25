---
description: Start the OliviaDB memory server and check that a record can be stored and read back
---

Set up OliviaDB for this machine, one step at a time, and stop at the first step that fails.

1. Run `docker version`. The memory server needs a running Docker engine.
2. Run `docker pull ghcr.io/oliviadb/oliviadb-mcp:0.7.0`.
3. Check that the `oliviadb-memory` MCP server is connected (its tools begin with `memory_`).
4. Call `memory_remember` with thread `setup`, step_id `setup-1` and the text `OliviaDB setup check`.
5. Call `memory_recall` with the query `setup check` and show the record that came back.

The tenant, principal and scopes are `demo`, `agent` and `read,write` unless the environment variables
`OLIVIADB_TENANT`, `OLIVIADB_PRINCIPAL` and `OLIVIADB_SCOPES` say otherwise.
