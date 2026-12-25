#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The agent-tool plugin packages (OliviaDB/oliviadb#731), written from one source.

  python3 tools/build_plugins.py          writes plugins/oliviadb/, the marketplace files at the
                                          repository root and deploy/docker-mcp-catalog/
  python3 tools/build_plugins.py --check  fails when a committed file differs from what would be
                                          written (check.sh runs it)

The skills are copies of skills/*/SKILL.md; the version is the workspace version of Cargo.toml.
"""
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PLUGIN = "plugins/oliviadb"
REPO = "https://github.com/OliviaDB/oliviadb"
# The commit of the public repository's release tag that the Docker MCP catalogue entry names
# (`gh api repos/OliviaDB/oliviadb/commits/vX.Y.Z --jq .sha`); it exists only after the release.
CATALOG_COMMIT = ("0.7.0", "ffe3938a94fb82d6728cf5ab6c6e2b1ff30993f3")
DESCRIPTION = ("OliviaDB for coding agents: skills to develop, migrate and operate, and persistent "
               "agent memory over MCP.")
AUTHOR = {"name": "The OliviaDB Authors"}
KEYWORDS = ["database", "mcp", "agent-memory", "ims", "cobol"]
ENV = ["OLIVIADB_TENANT", "OLIVIADB_PRINCIPAL", "OLIVIADB_SCOPES"]

RULES = """# Working with OliviaDB

* Use the OliviaDB skills: `oliviadb-develop` (schemas, access profiles, typed clients, tests),
  `oliviadb-migrate` (relational schemas and IMS DL/I applications) and `oliviadb-operate`
  (deployment, backup, upgrades, security). Read the skill before writing code or commands.
* The `oliviadb-memory` MCP server is persistent memory, not the application's database: use
  `memory_recall` before a task and `memory_remember` for decisions that should outlive the
  session. Its `dir` is the Docker volume `oliviadb-mcp-data`.
* Never invent a `.olv` statement, a command or a tool name; check the skill or `docs.olivia-db.com`.
"""

SETUP = """---
description: Start the OliviaDB memory server and check that a record can be stored and read back
---

Set up OliviaDB for this machine, one step at a time, and stop at the first step that fails.

1. Run `docker version`. The memory server needs a running Docker engine.
2. Run `docker pull ghcr.io/oliviadb/oliviadb-mcp:{version}`.
3. Check that the `oliviadb-memory` MCP server is connected (its tools begin with `memory_`).
4. Call `memory_remember` with thread `setup`, step_id `setup-1` and the text `OliviaDB setup check`.
5. Call `memory_recall` with the query `setup check` and show the record that came back.

The tenant, principal and scopes are `demo`, `agent` and `read,write` unless the environment variables
`OLIVIADB_TENANT`, `OLIVIADB_PRINCIPAL` and `OLIVIADB_SCOPES` say otherwise.
"""

README = """# OliviaDB plugin

Gives a coding agent the three OliviaDB skills (develop, migrate, operate), a setup command and the
`oliviadb-memory` MCP server: persistent, encrypted, erasable memory in the Docker volume
`oliviadb-mcp-data`.

## Install

In Claude Code: `/plugin install oliviadb --marketplace OliviaDB/oliviadb`. The other tools:
{repo}/blob/main/docs/guide-coding-agent.md#plugin-packages.

## What it runs

The MCP server is the published image `ghcr.io/oliviadb/oliviadb-mcp:{version}`, started with
`docker run -i --rm`. It needs a running Docker engine and pulls the image on first use. It opens no
port and sends nothing elsewhere. The variables `OLIVIADB_TENANT` (default `demo`),
`OLIVIADB_PRINCIPAL` (default `agent`) and `OLIVIADB_SCOPES` (default `read,write`) are passed to it
when they are set in the client's environment.

To give an agent a running OliviaDB server's records under an access profile, add that server's
`/mcp` endpoint as described in {repo}/blob/main/docs/mcp.md.
"""


def version():
    text = (ROOT / "Cargo.toml").read_text()
    return re.search(r'\[workspace\.package\][^\[]*?\nversion = "([^"]+)"', text, re.S).group(1)


def dumps(obj):
    return json.dumps(obj, indent=2) + "\n"


def files():
    v = version()
    image = f"ghcr.io/oliviadb/oliviadb-mcp:{v}"
    # `-e NAME` with no value passes the variable on only when it is set, so no client needs
    # variable substitution and the image's defaults apply otherwise.
    args = ["run", "-i", "--rm", "-v", "oliviadb-mcp-data:/data"]
    for name in ENV:
        args += ["-e", name]
    args.append(image)
    server = {"command": "docker", "args": args}
    common = {"name": "oliviadb", "version": v, "description": DESCRIPTION, "author": AUTHOR,
              "homepage": "https://olivia-db.com", "repository": REPO, "license": "Apache-2.0",
              "keywords": KEYWORDS}
    out = {
        # Agent Plugins 1.0 (Codex, GitHub Copilot).
        f"{PLUGIN}/plugin.json": dumps({"$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json", **common}),
        f"{PLUGIN}/mcp.json": dumps({"$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
                                     "mcpServers": {"oliviadb-memory": {"type": "stdio", **server}}}),
        # Claude Code.
        f"{PLUGIN}/.claude-plugin/plugin.json": dumps(common),
        f"{PLUGIN}/.mcp.json": dumps({"mcpServers": {"oliviadb-memory": server}}),
        # Cursor.
        f"{PLUGIN}/.cursor-plugin/plugin.json": dumps({**common, "displayName": "OliviaDB", "category": "database",
                                                       "skills": "./skills/", "commands": "./commands/",
                                                       "rules": "./rules/", "mcpServers": "./.mcp.json"}),
        f"{PLUGIN}/commands/oliviadb-setup.md": SETUP.replace("{version}", v),
        f"{PLUGIN}/rules/oliviadb.mdc": "---\ndescription: How to work with OliviaDB\nalwaysApply: false\n---\n\n" + RULES,
        f"{PLUGIN}/AGENTS.md": RULES,
        f"{PLUGIN}/README.md": README.replace("{version}", v).replace("{repo}", REPO),
        f"{PLUGIN}/LICENSE": (ROOT / "LICENSE").read_text(),
        # Marketplaces. Claude Code, GitHub Copilot and Codex read the first one.
        ".claude-plugin/marketplace.json": dumps({"name": "oliviadb", "description": DESCRIPTION, "owner": AUTHOR,
                                                  "plugins": [{"name": "oliviadb", "source": f"./{PLUGIN}", "description": DESCRIPTION}]}),
        ".cursor-plugin/marketplace.json": dumps({"name": "oliviadb", "owner": AUTHOR,
                                                  "plugins": [{"name": "oliviadb", "source": f"./{PLUGIN}", "description": DESCRIPTION}]}),
    }
    for skill in sorted((ROOT / "skills").glob("*/SKILL.md")):
        out[f"{PLUGIN}/skills/{skill.parent.name}/SKILL.md"] = skill.read_text()
    out[f"{PLUGIN}/assets/icon.png"] = (ROOT / "tools/plugin-icon.png").read_bytes()
    # docker/mcp-registry, CONTRIBUTING.md: servers/<name>/server.yaml of a local server with its own image.
    cv, commit = CATALOG_COMMIT
    out["deploy/docker-mcp-catalog/servers/oliviadb/server.yaml"] = f"""name: oliviadb
image: ghcr.io/oliviadb/oliviadb-mcp:{cv}
type: server
meta:
  category: database
  tags:
    - database
    - memory
about:
  title: OliviaDB Agent Memory
  description: Persistent, encrypted, erasable memory for AI agents. Remember, recall, correct and forget.
  icon: https://olivia-db.com/mark.png
source:
  project: {REPO}
  commit: {commit}
run:
  volumes:
    - oliviadb-mcp-data:/data
config:
  description: Who the memory belongs to and what the agent may do with it.
  env:
    - name: OLIVIADB_TENANT
      example: demo
      value: "{{{{oliviadb.tenant}}}}"
    - name: OLIVIADB_PRINCIPAL
      example: agent
      value: "{{{{oliviadb.principal}}}}"
    - name: OLIVIADB_SCOPES
      example: read,write
      value: "{{{{oliviadb.scopes}}}}"
  parameters:
    type: object
    properties:
      tenant:
        type: string
      principal:
        type: string
      scopes:
        type: string
"""
    return out


def data(content):
    return content if isinstance(content, bytes) else content.encode()


def main():
    check = sys.argv[1:] == ["--check"]
    out = files()
    wrong = [p for p, text in out.items() if not (ROOT / p).is_file() or (ROOT / p).read_bytes() != data(text)]
    extra = [str(f.relative_to(ROOT)) for f in (ROOT / PLUGIN).rglob("*") if f.is_file() and str(f.relative_to(ROOT)) not in out]
    if check:
        for p in wrong:
            print(f"{p}: differs from tools/build_plugins.py")
        for p in extra:
            print(f"{p}: not written by tools/build_plugins.py")
        print("build_plugins: stale" if wrong or extra else "build_plugins: ok")
        return 1 if wrong or extra else 0
    for p, text in out.items():
        (ROOT / p).parent.mkdir(parents=True, exist_ok=True)
        (ROOT / p).write_bytes(data(text))
    for p in extra:
        (ROOT / p).unlink()
    print(f"build_plugins: {len(out)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
