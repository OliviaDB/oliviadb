---
description: "Letta Code with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Letta Code

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

`@olivia-db/letta-code` is a [Letta Code](https://github.com/letta-ai/letta-code) mod with two agent
tools, `archival_memory_insert` and `archival_memory_search` (the names and parameters of the Letta
server's archival memory), that keep passages in OliviaDB. On npm since 0.7.0:

```sh
letta install npm:@olivia-db/letta-code
export OLIVIADB_URL=https://localhost:8443 OLIVIADB_API_KEY="$KEY"   # read and write, not admin
export NODE_EXTRA_CA_CERTS="$PWD/oliviadb-ca.pem"                    # only for a private certificate
letta
```

## What is stored

One agent state document per passage (`content`, `tags`, `created_at`) under
  `["letta", <agent id>, "archival"]`. Letta Code's own memory (MemFS) and conversations stay with
  Letta.

## Options

The mod reads environment variables of the Letta Code process.

| Variable | Default | Effect |
|---|---|---|
| `OLIVIADB_URL` | required | The server |
| `OLIVIADB_API_KEY` | required | A key with read and write, not an admin key |
| `OLIVIADB_LETTA_ROOT` | `letta` | First level of the namespace |
| `NODE_EXTRA_CA_CERTS` | unset | The CA of a private certificate (a Node.js variable) |

The tools take the parameters of the Letta server's archival memory: `content` and `tags` to insert; `query`, `tags`,
`tag_match_mode` (`any` or `all`), `top_k` (1 to 1000, default 10), `start_datetime` and `end_datetime` to search.

## Errors

A tool call fails with a message the model sees: the server's HTTP status and answer; a redirect
(set `OLIVIADB_URL` to the server itself); a missing `OLIVIADB_URL` or `OLIVIADB_API_KEY`; a parameter
that is missing or out of range.

## Limits

* **Limits:** there is no adapter for the Python Letta server (0.16 and earlier): its archival store
  is chosen from a fixed list, and Letta's current source no longer holds that server.

## Versions and source

Source: [`adapters/letta-code`](https://github.com/OliviaDB/oliviadb-js/tree/main/adapters/letta-code).
Tested with the mod engine of @letta-ai/letta-code 0.34.111.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, install the OliviaDB Letta Code mod and check that a fact
    stored with archival_memory_insert is found by archival_memory_search in a new session.
    ```
