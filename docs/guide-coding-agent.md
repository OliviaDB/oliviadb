<!-- SPDX-License-Identifier: Apache-2.0 -->
# Runbook: Build with a coding agent

This runbook takes you from zero to a validated OliviaDB schema, a generated typed client, and
a passing live-server integration test driven by a coding agent (Claude Code, Codex, Cursor,
Gemini CLI, or another agent). Every command and test runs against real `oliviadb` and
`oliviadb-server` binaries (`tools/docs-snippets.py`, groups `guide-coding-agent` and
`schema-coding-agent`).

!!! note "These examples use API 1"
    In Python, TypeScript and Rust, API 1 (`codegen` without `--api 2`) is deprecated since 0.7.1;
    `codegen` says so when it writes it. For new code use [your classes as the model](sdk2/index.md)
    or [`--api 2`](typed-clients.md#generated-types-in-api-2-read-draft-patch-key).

## What skills and MCP give your coding agent

Without guidance, a coding agent invents SQL tables, guesses field syntax, opens a new client
per request, or skips profile checks. Pairing OliviaDB's **skills** with **MCP** fixes both
sides:

* **Skills (`skills/`)** give the agent exact OliviaDB conventions: how to model aggregates,
  write `.olv` schemas and profiles, run `oliviadb schema check` / `profile check` / `codegen`,
  respect client thread-safety rules, and test against a real server.
* **MCP (`oliviadb-mcp` or `POST /mcp`)** gives the agent persistent memory across sessions
  (decisions, schema choices, pitfalls) and, when connected to a local dev `oliviadb-server`,
  read-only tools (`aggregate_read`, `aggregate_lookup`, `memory_query`) to verify data it
  writes.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/runbook-coding-agent.svg"

<figcaption>Install the three skills and connect MCP once; the coding agent writes and checks the schema, generates typed code, and verifies against a live server while you review the diff and plan.</figcaption>
</figure>

## Prerequisites

You need `oliviadb-server` and `oliviadb` on your `PATH` ([Run the server](run.md)), plus
`curl`, `openssl`, and Python 3.10+ with `oliviadb` installed (`pip install oliviadb`, or the
language client of your choice: Rust, Java, or TypeScript).

## Plugin packages

One plugin, `oliviadb`, holds the three skills of step 1, a setup command and the `oliviadb-memory`
MCP server (the image `ghcr.io/oliviadb/oliviadb-mcp`, so Docker must be running). The repository is its
own marketplace. Install it instead of copying the skills by hand:

| Tool | Commands |
|---|---|
| Claude Code | `claude plugin marketplace add OliviaDB/oliviadb`, then `claude plugin install oliviadb@oliviadb` |
| OpenAI Codex CLI | `codex plugin marketplace add OliviaDB/oliviadb`, then `codex plugin add oliviadb@oliviadb` |
| GitHub Copilot CLI | `copilot plugin marketplace add OliviaDB/oliviadb`, then `copilot plugin install oliviadb@oliviadb` |
| Cursor | copy `plugins/oliviadb` from the repository to `~/.cursor/plugins/local/oliviadb` and restart Cursor |

The Claude Code and Codex commands are tested; the Copilot CLI and Cursor packages are checked against
their published schemas. The setup command (`/oliviadb-setup`
where the tool has plugin commands) stores a memory record and reads it back under the key scopes
`read,write`. The variables `OLIVIADB_TENANT`, `OLIVIADB_PRINCIPAL` and `OLIVIADB_SCOPES` change who the
memory belongs to ([the image](mcp.md#the-oliviadb-mcp-container-image)). The plugin's memory is separate
from a running server's data: for that, add the server's `/mcp` endpoint ([Option B](#option-b-live-dev-server-data-inspection-over-streamable-http-post-mcp) below).

## 1. Install the OliviaDB skills

OliviaDB ships three skills in the repository's `skills/` directory:

| Skill | File | Use it for |
|---|---|---|
| `oliviadb-develop` | `skills/oliviadb-develop/SKILL.md` | Running a server, writing and changing `.olv` schemas and profiles, generating typed clients (Rust, Java, TypeScript, Python), Spring Boot, transactions, agent memory, MCP, SQL, facades, limits, and live-server tests |
| `oliviadb-migrate` | `skills/oliviadb-migrate/SKILL.md` | Moving relational schemas (tables to aggregates, bulk loading, rewriting queries) and IMS DL/I applications (DBDs, PSBs, unloads, COBOL/C programs, coverage checks) |
| `oliviadb-operate` | `skills/oliviadb-operate/SKILL.md` | Production container hardening and variables, backups and PITR, online reorg, bulk export/load, upgrades, key and TLS rotation, monitoring, audit logs, and Enterprise HA |

=== "Claude Code (user-wide)"

    Installs all three skills into `~/.claude/skills/` for every project you open:

    ```sh
    mkdir -p ~/.claude/skills && \
      curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/tags/v0.7.1.tar.gz | \
      tar -xz -C ~/.claude/skills --strip-components=2 oliviadb-0.7.1/skills
    ls ~/.claude/skills/oliviadb-*/SKILL.md
    ```

=== "Claude Code (checked into a project)"

    Installs into `.claude/skills/` so teammates and CI agents share the exact version:

    ```sh
    mkdir -p .claude/skills && \
      curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/tags/v0.7.1.tar.gz | \
      tar -xz -C .claude/skills --strip-components=2 oliviadb-0.7.1/skills
    ls .claude/skills/oliviadb-*/SKILL.md
    ```

=== "AGENTS.md agents (Codex, Cursor, Gemini CLI, Aider)"

    Places the skills under `docs/agents/` and references them from `AGENTS.md`:

    ```sh
    mkdir -p docs/agents && \
      curl -fsSL https://github.com/OliviaDB/oliviadb/archive/refs/tags/v0.7.1.tar.gz | \
      tar -xz -C docs/agents --strip-components=2 oliviadb-0.7.1/skills
    cat >> AGENTS.md <<'EOF'

    ## OliviaDB
    This project uses OliviaDB. Before editing `.olv` schemas, data access code, or tests,
    read and follow `docs/agents/oliviadb-develop/SKILL.md`; for migrations also read
    `docs/agents/oliviadb-migrate/SKILL.md`; for deployment and operations read
    `docs/agents/oliviadb-operate/SKILL.md`.
    EOF
    ls docs/agents/oliviadb-*/SKILL.md
    ```

Verify that all three files exist before starting: `oliviadb-develop/SKILL.md`,
`oliviadb-migrate/SKILL.md`, and `oliviadb-operate/SKILL.md`.

Skills are plain Markdown files an agent reads before it works. They are not code and need no
build step; updating them means downloading the folder again.

!!! agent "Ask your agent"
    ```text
    Install the OliviaDB skills for this project: download the oliviadb archive from
    github.com/OliviaDB/oliviadb, copy its skills/ directory into .claude/skills (or docs/agents
    with a reference in AGENTS.md for non-Claude agents), and verify that
    oliviadb-develop/SKILL.md, oliviadb-migrate/SKILL.md and oliviadb-operate/SKILL.md exist.
    Then read oliviadb-develop/SKILL.md and summarize its first section to prove it is loaded.
    ```

## 2. Connect MCP in your coding agent

You can wire OliviaDB MCP two ways — or both together:

### Option A: Persistent project memory over stdio (`oliviadb-mcp`)

Give the coding agent its own local memory directory so design decisions and schema rules carry
over across sessions. Add this entry to your coding agent's MCP configuration (for example
`.mcp.json` in Claude Code or your editor's MCP settings):

```json
{
  "mcpServers": {
    "oliviadb-memory": {
      "command": "oliviadb-mcp",
      "args": [
        "--dir", ".oliviadb-agent-memory",
        "--tenant", "dev",
        "--principal", "coding-agent",
        "--scopes", "read,write"
      ]
    }
  }
}
```

Exact flags (`open/crates/oliviadb-mcp/src/bin/oliviadb-mcp.rs`): `--dir` (created if absent;
exclusive to one process at a time), `--tenant`, `--principal`, optional `--teams`,
`--scopes` (`read,write`), and optionally `--models` / `--no-rerank` when built with the
`models` feature.

### Option B: Live dev-server data inspection over Streamable HTTP (`POST /mcp`)

Point your coding agent's HTTP MCP client at your local `oliviadb-server` URL
(`https://localhost:8443/mcp`) using a **read-only** API key (`"scopes": ["read"]`, bound to
a read-only `for agent` profile in the schema below). The agent can then call `aggregate_read`
and `aggregate_lookup` to inspect test data without ever holding write tools. Both MCP revision
`2026-07-28` and earlier revisions (`2025-06-18`, `2025-11-25`) work on the same `/mcp`
endpoint ([MCP server](mcp.md)).

Verify Option A by asking the agent to call `memory_remember` with a short note and then
`memory_recall` for it in a new session; the note must come back. Verify Option B with the
`tools/list` call shown in step 5: a read-only key must not be offered `aggregate_txn`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add the oliviadb-mcp stdio entry to our MCP configuration
    (--dir .oliviadb-agent-memory, --tenant dev, --principal coding-agent, --scopes read,write)
    and add .oliviadb-agent-memory to .gitignore. Verify with a memory_remember followed by a
    memory_recall in a fresh session.
    ```

## 3. Write and check the schema (`orders.olv`)

What this step does: defines an `Order` aggregate with `Line` children, a secondary index on
`customer`, a service profile `app` for your application, and a read-only `dev_agent` profile
for your coding agent.

<!-- test: guide-coding-agent/orders.olv -->
```text
schema orders version 1

aggregate Order {
  key id: string(12)
  customer: string(80)
  status:   enum { open = "O", paid = "P" }
  total:    decimal(18,2)

  child Line [no: int32] unique {
    sku:   string(24)
    qty:   int32
    price: decimal(18,2)
  }
}

index order_by_customer on Order(customer)

profile app for service "app" {
  consistency strong
  get    Order/{id}/**
  list   Order limit 100
  insert Order
  insert Order/{id}/Line
  update Order/{id} fields(status)
  lookup order_by_customer -> Order
}

profile dev_agent for agent "dev-agent" {
  consistency strong
  get    Order/{id}/**
  list   Order limit 50
  lookup order_by_customer -> Order
}
```

Every syntax element in `orders.olv`:

* `schema orders version 1`: names the schema (`orders`, used in generated client names) and
  its version.
* `key id: string(12)`: primary key of each `Order` root, at most 12 characters.
* `customer: string(80)`, `status: enum { open = "O", paid = "P" }`, `total:
  decimal(18,2)`: fields ([numbers](schemas.md#field-numbers) are kept in the lock file).
  `enum` maps readable names (`open`, `paid`) to compact stored codes (`"O"`, `"P"`);
  `decimal(18,2)` stores exact base-10 currency amounts (never floating point).
* `child Line [no: int32] unique`: child nodes stored inside their parent `Order`'s key range,
  uniquely keyed by 32-bit integer `no`.
* `index order_by_customer on Order(customer)`: non-unique secondary index for looking up
  orders by customer name.
* `update Order/{id} fields(status)`: restricts `app` updates on `Order` to the `status` field
  only — the generated typed client enforces this at compile/type-check time.
* `profile dev_agent for agent "dev-agent"`: read-only access profile for the coding agent's
  MCP key.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, create orders.olv with an Order aggregate (key id,
    customer, status enum open/paid, total decimal(18,2)), a unique child Line (key no, sku,
    qty, price), an index order_by_customer on Order(customer), a service profile app (get,
    list, insert Order and Line, update Order status only, lookup order_by_customer), and a
    read-only agent profile dev_agent. Run oliviadb schema check and oliviadb profile check
    and fix every message they print.
    ```

## 4. Start the local server and generate a typed client

What this step does: runs `oliviadb schema check` and `oliviadb profile check`, starts a local
TLS `oliviadb-server` exposing both HTTPS/MCP (`127.0.0.1:8443`) and the native binary protocol
(`127.0.0.1:7655`), and generates a typed client strictly scoped to the `app` profile.

<!-- test: guide-coding-agent/01-run.sh -->
```sh
oliviadb schema check orders.olv
oliviadb profile check orders.olv

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null

(umask 077; openssl rand -hex 24 > app.key; openssl rand -hex 24 > dev-agent.key)
hash() { oliviadb-server --hash-key - < "$1.key"; }

cat > config.json <<JSON
{
  "listen": "127.0.0.1:8443",
  "native_listen": "127.0.0.1:7655",
  "dir": "data",
  "tls": {"cert": "server.pem", "key": "server.key"},
  "schema": "orders.olv",
  "api_keys": [
    {"id": "app-dev", "sha256": "$(hash app)", "tenant": "dev", "principal": "app",
     "scopes": ["read", "write"]},
    {"id": "agent-dev", "sha256": "$(hash dev-agent)", "tenant": "dev", "principal": "dev-agent",
     "scopes": ["read"]}
  ]
}
JSON

oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null

cat > dev.env <<ENV
export OLIVIADB_URL=https://localhost:8443
export OLIVIADB_NATIVE_HOST=localhost
export OLIVIADB_NATIVE_PORT=7655
export OLIVIADB_CA_FILE=$PWD/server.pem
export CURL_CA_BUNDLE=$PWD/server.pem
export OLIVIADB_KEY=\$(cat $PWD/app.key)
export AGENT_KEY=\$(cat $PWD/dev-agent.key)
ENV
```

Generate the typed client with `oliviadb codegen` (`oliviadb schema client` is an alias that
requires `--profile`). This runbook executes the Python module below; use the matching tab for
Rust, Java, or TypeScript:

=== "Python"

    <!-- test: guide-coding-agent/02-codegen.sh -->
    ```sh
    oliviadb schema lock orders.olv   # the field numbers: commit orders.lock with the schema
    oliviadb codegen orders.olv --lang python --profile app --api 2 --out .
    test -f orders_app_v2.py
    ```

=== "Rust"

    ```sh
    oliviadb codegen orders.olv --lang rust --profile app --api 2 --out orders-app
    ```

=== "Java"

    ```sh
    oliviadb codegen orders.olv --lang java --profile app --api 2 --out src
    ```

=== "TypeScript"

    ```sh
    oliviadb codegen orders.olv --lang ts --profile app --api 2 --out .
    ```

### Client lifecycle and thread-safety rules your agent must follow

* **Share one client per process, never pool**: `NativeClient` and `Db` in Python, Java
  (`NativeClient` / `V2Db`), Rust (`Arc<Db>`), and TypeScript (`NativeClient` per worker
  thread) multiplex concurrent requests over one connection. Never open a new client per
  request and never wrap clients in a connection pool.
* **Transactions are not shared**: use the `Txn` object only inside the `run_txn` callback;
  `run_txn` runs the callback again when a node it read with `t.read` changed under it.
* **Close at shutdown**: always close `NativeClient` cleanly (shown in `try`/`finally` below).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start a local TLS oliviadb-server for orders.olv with an app
    key and a read-only dev-agent key (hashes from oliviadb-server --hash-key), generate the typed
    client for the app profile in Python with oliviadb codegen, and verify that orders_app_v2.py was
    written and GET /readyz returns 200. Keep the server's pid in oliviadb.pid.
    ```

## 5. Run a passing live-server test and verify MCP access

What this step does: runs `test_orders.py` against the live native listener (`localhost:7655`)
to insert an order and two lines atomically, read the typed tree, update `status` with
`t.read`, look up via `find_order_by_customer`, verify that `OrderPatch` refuses
ungranted fields, and verify that the coding agent's read-only MCP key reads `Order/ORD-100`
while receiving no write tools.

<!-- test: guide-coding-agent/test_orders.py -->
```python
"""Live-server test for the generated orders_app_v2 typed client."""

import os
from decimal import Decimal

from oliviadb.native import NativeClient
from oliviadb.v2 import Db, Set, Txn
from orders_app_v2 import (
    Order, OrderDraft, OrderKey, OrderPatch, OrderSubtree, LineDraft, LineKey, find_order_by_customer,
)


def main() -> None:
    native = NativeClient.connect_tls(
        os.environ["OLIVIADB_NATIVE_HOST"],
        int(os.environ["OLIVIADB_NATIVE_PORT"]),
        "token",
        os.environ["OLIVIADB_KEY"],
        ca_file=os.environ["OLIVIADB_CA_FILE"],
    )
    try:
        db = Db(native)

        # 1. Insert the root Order and two Line children in one atomic transaction.
        def create_order(t: Txn) -> None:
            order = OrderKey(id="ORD-100")
            t.insert(OrderDraft(customer="Ada Lovelace", status="open", total=Decimal("54.50")), order)
            t.insert(LineDraft(sku="BOOK-01", qty=1, price=Decimal("34.50")), order, LineKey(no=1))
            t.insert(LineDraft(sku="MUG-02", qty=2, price=Decimal("10.00")), order, LineKey(no=2))

        db.run_txn(create_order)

        # 2. Read the whole aggregate tree as typed dataclasses (exact Decimal, enum).
        key = OrderKey(id="ORD-100")
        tree = db.get_tree(OrderSubtree, key).value
        assert tree.node.status == "open"
        assert tree.node.total == Decimal("54.50")
        assert [(ln.key.no, ln.sku, ln.qty) for ln in tree.lines] == [
            (1, "BOOK-01", 1),
            (2, "MUG-02", 2),
        ]

        # 3. Read-modify-write: the commit fails, and the callback runs again, if the order changed
        #    after t.read.
        def mark_paid(t: Txn) -> None:
            assert t.read(Order, key).model.status == "open"
            t.update(OrderPatch(status=Set("paid")), key)

        db.run_txn(mark_paid)
        updated = db.get(Order, key)
        assert updated.status == "paid"

        # 4. Secondary index lookup by customer name.
        hits = db.find(find_order_by_customer("Ada Lovelace")).hits
        assert any(h.record == "Order/ORD-100" for h in hits), hits

        # 5. Profile contract: app only grants update on status, not total.
        try:
            OrderPatch(total=Decimal("0.00"))  # type: ignore[call-arg]
            raise AssertionError("OrderPatch should not accept ungranted field total")
        except TypeError:
            pass

        print("typed client test passed: Order/ORD-100 =", updated.status)
    finally:
        native.close()


if __name__ == "__main__":
    main()
```

<!-- test: guide-coding-agent/03-test.sh -->
```sh
. ./dev.env

# 1. Run the generated typed-client integration test against localhost:7655.
python3 test_orders.py

# 2. Verify the coding agent's read-only MCP key reads Order/ORD-100 and has no write tools.
mcp_agent() {
  curl -fsS -H "Authorization: Token $AGENT_KEY" -H 'Content-Type: application/json' \
    -H 'MCP-Protocol-Version: 2026-07-28' -H "Mcp-Method: $1" ${3:+-H "Mcp-Name: $2"} \
    "$OLIVIADB_URL/mcp" -d "${3:-$2}"
}
META='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}'

mcp_agent tools/list "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{$META}}" \
  | python3 -c '
import json, sys
names = {t["name"] for t in json.load(sys.stdin)["result"]["tools"]}
assert "aggregate_read" in names and "aggregate_lookup" in names, names
assert "aggregate_txn" not in names, f"read-only dev-agent must not see aggregate_txn: {names}"
'

mcp_agent tools/call aggregate_read "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{$META,
  \"name\":\"aggregate_read\",\"arguments\":{\"path\":\"Order/ORD-100\",\"tree\":true}}}" \
  | python3 -c '
import json, sys
r = json.load(sys.stdin)["result"]["structuredContent"]
assert r["fields"]["status"] == "paid", r
assert len(r["children"]["Line"]) == 2, r
print("dev-agent MCP read verified: status =", r["fields"]["status"])
'
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, generate the Python typed client for profile app from
    orders.olv, then write and run a live-server test using one shared NativeClient.connect_tls
    connection that: (1) inserts Order/ORD-100 and two Lines in one run_txn, (2) reads the
    typed tree with exact Decimal total, (3) reads the order with t.read and sets status to paid,
    (4) looks up ORD-100 via find_order_by_customer, (5) checks that OrderPatch rejects
    ungranted fields, and (6) verifies the dev-agent MCP key reads the order and is not offered
    aggregate_txn.
    ```

## 6. Review every schema change with `oliviadb schema plan`

Treat coding-agent changes like a colleague's pull request. Whenever an agent edits a deployed
`.olv` schema, run `oliviadb schema plan NEW --against DEPLOYED` before deploying (exit `0`
compatible, exit `3` refused: a breaking change or an invalid schema). For example, adding an optional `currency` field is compatible:

<!-- test: schema-coding-agent/01-v1.olv -->
```text
schema orders version 1

aggregate Order {
  key id: string(12)
  customer: string(80)
  status:   enum { open = "O", paid = "P" }
  total:    decimal(18,2)
}

profile app for service "app" {
  get    Order/{id}
  insert Order
  update Order/{id} fields(status)
}
```

<!-- test: schema-coding-agent/02-v2.olv -->
```text
schema orders version 2

aggregate Order {
  key id: string(12)
  customer: string(80)
  status:   enum { open = "O", paid = "P" }
  total:    decimal(18,2)
  currency: string(3) optional
}

profile app for service "app" {
  get    Order/{id}
  insert Order
  update Order/{id} fields(status)
}
```

<!-- test: schema-coding-agent/03-plan.sh -->
```sh
oliviadb schema plan 02-v2.olv --against 01-v1.olv
```

### Final review checklist before merging agent work

1. **Schema & profiles**: `oliviadb schema check`, `oliviadb profile check`, and
   `oliviadb schema plan NEW --against DEPLOYED` all pass cleanly.
2. **Typed client regenerated**: run `oliviadb codegen` after every `.olv` edit and run your
   language's strict type checker (`mypy --strict`, `tsc --strict`, `cargo check`, or `javac`).
3. **No auto-deploy flag**: confirm `OLIVIADB_DEV_AUTO_DEPLOY=1` is never set in scripts, CI,
   or container configs for shared or real data.
4. **Live-server test & clean secrets**: confirm tests ran against `oliviadb-server` and that
   no `.key`, `.pem`, or `config.json` secrets are staged in `git status`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, review my pending change to orders.olv: run oliviadb schema
    check, profile check and oliviadb schema plan orders.olv --against <deployed file>, regenerate
    the typed client, run the strict type checker and the live-server test, and report every
    breaking change. Do not deploy; confirm OLIVIADB_DEV_AUTO_DEPLOY is not set and that no .key,
    .pem or config.json file is staged.
    ```

## Next steps

* [Skills for coding agents](skills.md): skill-to-documentation index and additional prompt
  templates.
* [Typed clients reference](typed-clients.md): full Rust, Java, TypeScript, and Python API
  reference.
* [Give an AI agent access to your data safely](guide-agent-access.md): wire OAuth token
  exchange, field masks, row rules, and proposals for production AI agents.
