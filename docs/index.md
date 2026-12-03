# OliviaDB

A hierarchical database with a DL/I interface and memory for AI agents. Its engine is an
LSM tree with a write-ahead log and versions in the key; for hierarchical databases the
hierarchic sequence equals the order of *path keys*, so "get next" is a cursor step over an
ordered store.

* **Start**: [install and quick start](install.md), [the container image](docker.md) (the
  network API, the console, a demo bank), [client libraries](sdks.md) (Rust, Java,
  JavaScript, Python; HTTP and the native protocol).
* **Use**: [the network API](network-api.md), [agent memory](agent-memory.md),
  [MCP](mcp.md), [the SQL projection](sql.md), [embedding the DL/I layer](integration.md).
* **Run**: [operations](operations.md), [high availability](ha.md), [limits](limits.md).
* **Evidence**: [what works and what is open](status.md), [benchmarks](benchmarks.md).
