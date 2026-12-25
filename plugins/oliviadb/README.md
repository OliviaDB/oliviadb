# OliviaDB plugin

Gives a coding agent the three OliviaDB skills (develop, migrate, operate), a setup command and the
`oliviadb-memory` MCP server: persistent, encrypted, erasable memory in the Docker volume
`oliviadb-mcp-data`.

## Install

In Claude Code: `/plugin install oliviadb --marketplace OliviaDB/oliviadb`. The other tools:
https://github.com/OliviaDB/oliviadb/blob/main/docs/guide-coding-agent.md#plugin-packages.

## What it runs

The MCP server is the published image `ghcr.io/oliviadb/oliviadb-mcp:0.7.0`, started with
`docker run -i --rm`. It needs a running Docker engine and pulls the image on first use. It opens no
port and sends nothing elsewhere. The variables `OLIVIADB_TENANT` (default `demo`),
`OLIVIADB_PRINCIPAL` (default `agent`) and `OLIVIADB_SCOPES` (default `read,write`) are passed to it
when they are set in the client's environment.

To give an agent a running OliviaDB server's records under an access profile, add that server's
`/mcp` endpoint as described in https://github.com/OliviaDB/oliviadb/blob/main/docs/mcp.md.
