# Working with OliviaDB

* Use the OliviaDB skills: `oliviadb-develop` (schemas, access profiles, typed clients, tests),
  `oliviadb-migrate` (relational schemas and IMS DL/I applications) and `oliviadb-operate`
  (deployment, backup, upgrades, security). Read the skill before writing code or commands.
* The `oliviadb-memory` MCP server is persistent memory, not the application's database: use
  `memory_recall` before a task and `memory_remember` for decisions that should outlive the
  session. Its `dir` is the Docker volume `oliviadb-mcp-data`.
* Never invent a `.olv` statement, a command or a tool name; check the skill or `docs.olivia-db.com`.
