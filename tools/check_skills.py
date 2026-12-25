#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The agent skills (skills/*/SKILL.md) stay short and name only things that exist.

Fails when a SKILL.md
  * exceeds its line budget (BUDGET), or has no valid `name` / `description` frontmatter;
  * runs `oliviadb COMMAND [SUBCOMMAND] [--flag]` that the CLI's usage text (USAGE in
    open/crates/oliviadb-ops/src/cli.rs) does not list;
  * names an `oliviadb-*` program or package that is neither built from this repository (Cargo
    [[bin]] / src/bin / package names) nor in EXTERNAL;
  * names an MCP tool (a `prefix_name` in backticks, prefixes in TOOL_PREFIX) that is not in the
    generated tool table of docs/mcp.md;
  * names a configuration key: every backticked word in a paragraph that starts `Config keys:` must be
    a key `open/crates/oliviadb-server/src/config.rs` reads, and a dotted `section.key` whose first
    part is such a key needs its other parts as quoted words in the server's sources;
  * names an `OLIVIADB_*` environment variable that no source under open/ or docker/ mentions;
  * links a docs page written as `slug/` (or docs.olivia-db.com/latest/slug/) that has no docs/slug.md.

Run from anywhere: python3 tools/check_skills.py
"""
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
BUDGET = {"oliviadb-develop": 300, "oliviadb-migrate": 200, "oliviadb-operate": 200}
TOOL_PREFIX = ("admin", "aggregate", "data", "dli", "memory", "profile", "proposal", "state", "swarm")
NOT_TOOLS = {"memory_audit"}  # a profile name, not a tool
# Programs and packages of the Enterprise edition and of the client repositories: not built here.
EXTERNAL = {
    "oliviadb-migrate", "oliviadb-catalog", "oliviadb-ha-node", "oliviadb-agent-server",  # Enterprise
    "oliviadb-dli", "oliviadb-client", "oliviadb-spring-boot-starter", "oliviadb-spring-boot3-starter",
    "oliviadb-testcontainers", "oliviadb-spring-ai", "oliviadb-langchain4j", "oliviadb-langgraph",
    "oliviadb-llamaindex", "oliviadb-crewai", "oliviadb-agent-framework", "oliviadb-google-adk",
    "oliviadb-openai-agents", "oliviadb-cobol4j",  # client repositories
    "oliviadb-data",  # a Docker volume name in the examples
}
EXTERNAL_ENV = {"OLIVIADB_DEV_AUTO_DEPLOY"}  # read by the client libraries (docs/code-first.md)
DOCS_PLACEHOLDER = {"slug"}
FILE_EXT = {"json", "pem", "key", "md", "olv", "cbl", "sock", "state", "yaml", "yml", "toml", "pid", "log", "dbd", "psb"}


def usage_text():
    src = (ROOT / "open/crates/oliviadb-ops/src/cli.rs").read_text()
    m = re.search(r'pub const USAGE: &str = "(.*?)";\n', src, re.S)
    return m.group(1)


def cli_table(usage):
    """{command: {subcommands}} from the usage lines `  oliviadb COMMAND [SUB]`; plus the synonyms."""
    table = {}
    for line in usage.splitlines():
        m = re.match(r"\s+oliviadb ([a-z]+)(?: ([a-z][a-z-]*))?", line)
        if m:
            table.setdefault(m.group(1), set())
            if m.group(2) and not m.group(2).isupper():
                table[m.group(1)].add(m.group(2))
    for syn in ("database", "psb", "dli", "help"):
        table.setdefault(syn, set())
    return table


def code_pieces(text):
    """Inline code spans and the lines of fenced blocks (a trailing backslash joins the next line)."""
    pieces, fence, buf = [], False, ""
    for line in text.splitlines():
        if line.startswith("```"):
            fence = not fence
            continue
        if fence:
            buf += line.rstrip("\\").rstrip() + " "
            if not line.endswith("\\"):
                pieces.append(buf)
                buf = ""
        else:
            pieces += re.findall(r"`([^`]+)`", line)
    return pieces


def check_cli(text, table, usage):
    bad = []
    for p in code_pieces(text):
        if p.startswith("docker "):
            continue
        for m in re.finditer(r"(?:^|[\s(|;&])oliviadb\s+([a-z|-]+)(?:\s+([a-z][a-z|-]*)(?=\s|$))?", p):
            for cmd in m.group(1).split("|"):
                if cmd not in table:
                    bad.append(f"oliviadb {cmd}: not a command")
                    continue
                subs = table[cmd]
                if m.group(2) and subs and m.group(1) == cmd:
                    for sub in m.group(2).split("|"):
                        if sub not in subs and sub not in ("java",):
                            bad.append(f"oliviadb {cmd} {sub}: not a subcommand")
        if re.search(r"(?:^|[\s(|;&])oliviadb\s+[a-z]", p):
            for flag in re.findall(r"(?<![\w-])(--[a-z][a-z0-9-]*)", p):
                if flag not in usage:
                    bad.append(f"{flag}: not in the usage of oliviadb ({p.strip()[:60]})")
    return bad


def built_programs():
    names = set()
    for cargo in (ROOT / "open/crates").glob("*/Cargo.toml"):
        t = cargo.read_text()
        names |= set(re.findall(r'^name\s*=\s*"(oliviadb-[a-z0-9-]+)"', t, re.M))
        for f in (cargo.parent / "src/bin").glob("*.rs"):
            names.add(f.stem)
    return names


def check_programs(text, built):
    skills = {d.name for d in (ROOT / "skills").iterdir() if d.is_dir()}
    found = set(re.findall(r"(?<![\w/.-])(oliviadb-[a-z0-9]+(?:-[a-z0-9]+)*)", text))
    return [f"{n}: no such program or package" for n in sorted(found) if n not in built | EXTERNAL | skills]


def mcp_tools():
    doc = (ROOT / "docs/mcp.md").read_text()
    table = doc.split("<!-- tool-table:begin", 1)[1].split("<!-- tool-table:end", 1)[0]
    return set(re.findall(r"^\| `([a-z_]+)` \|", table, re.M))


def check_tools(text, tools):
    pat = re.compile(r"^(?:%s)_[a-z_]+$" % "|".join(TOOL_PREFIX))
    found = {w for w in re.findall(r"`([^`\s]+)`", text) if pat.match(w) and w not in NOT_TOOLS}
    return [f"{t}: not in the MCP tool table of docs/mcp.md" for t in sorted(found - tools)]


def config_words():
    server = ROOT / "open/crates/oliviadb-server/src"
    text = (server / "config.rs").read_text()
    cfg = set(re.findall(r'"([a-z][a-z_0-9]*)"', text))
    sections = set(re.findall(r'(?:get\("|\[")([a-z_]+)"', text))
    everywhere = set()
    for f in server.rglob("*.rs"):
        everywhere |= set(re.findall(r'"([a-z][a-z_0-9]*)"', f.read_text()))
    return cfg, sections, everywhere


def check_config(text, cfg, sections, everywhere):
    bad = []
    m = re.search(r"^Config keys:.*?(?:\n\n|\Z)", text, re.M | re.S)
    if m:
        for w in re.findall(r"`([^`]+)`", m.group(0)):
            if w not in cfg:
                bad.append(f"{w}: not a configuration key (config.rs)")
    for w in set(re.findall(r"`([a-z_]+(?:\.[a-z_]+)+)`", text)):
        parts = w.split(".")
        if parts[0] in sections and parts[-1] not in FILE_EXT and parts[0] not in ("server",):
            for p in parts[1:]:
                if p not in everywhere:
                    bad.append(f"{w}: `{p}` is not a configuration key of the server")
    return bad


def env_names():
    names = set()
    for base in ("open", "docker", "tools"):
        for f in (ROOT / base).rglob("*"):
            if f.is_file() and not f.name.startswith("check_skills") and f.suffix in (".rs", ".sh", ".py", ".toml", ".h", "") and "target" not in f.parts:
                try:
                    names |= set(re.findall(r"OLIVIADB_[A-Z0-9_]+", f.read_text(errors="ignore")))
                except OSError:
                    pass
    return names


def check_env(text, names):
    found = set(re.findall(r"OLIVIADB_[A-Z0-9]+(?:_[A-Z0-9]+)*(?!_\*)", re.sub(r"OLIVIADB_[A-Z_]*_\*", "", text)))
    return [f"{n}: no source mentions this variable" for n in sorted(found - names - EXTERNAL_ENV)]


def check_pages(text):
    slugs = set(re.findall(r"`([a-z0-9-]+)/(?:#[a-z0-9-]+)?`", text))
    slugs |= set(re.findall(r"docs\.olivia-db\.com/latest/([a-z0-9-]+)/", text))
    return [f"{s}/: no docs/{s}.md" for s in sorted(slugs - DOCS_PLACEHOLDER) if not (ROOT / "docs" / f"{s}.md").exists()]


def check_frontmatter(name, text):
    m = re.match(r"---\nname: (.+)\ndescription: (.+)\n---\n", text)
    if not m:
        return [f"{name}: frontmatter must be `name:` and a one-line `description:` between `---` lines"]
    return [] if m.group(1) == name else [f"{name}: frontmatter name is {m.group(1)}"]


def find_oliviadb_bin():
    for env in ("OLIVIADB_BIN",):
        v = os.environ.get(env)
        if v:
            p = pathlib.Path(v)
            if p.is_dir():
                p = p / "oliviadb"
            if p.is_file() and os.access(p, os.X_OK):
                return str(p)
    target = os.environ.get("CARGO_TARGET_DIR")
    candidates = []
    if target:
        candidates += [pathlib.Path(target) / "release" / "oliviadb", pathlib.Path(target) / "debug" / "oliviadb"]
    candidates += [ROOT / "target" / "release" / "oliviadb", ROOT / "target" / "debug" / "oliviadb"]
    for p in candidates:
        if p.is_file() and os.access(p, os.X_OK):
            return str(p)
    return shutil.which("oliviadb")


def check_schemas(text):
    """Validate every fenced `.olv` schema block (static `except` field check, plus `oliviadb schema/profile check` when a binary is present)."""
    bad = []
    blocks = re.findall(r"```(?:text|olv)\n(schema\s+\w+\s+version\s+\d+.*?)```", text, re.S)
    cli = find_oliviadb_bin()
    for idx, blk in enumerate(blocks, 1):
        # Strip line comments for static field/except checks.
        clean = re.sub(r"//.*", "", blk)
        # Collect every field name declared anywhere inside aggregate/child/variant blocks (before profile blocks).
        body = clean.split("\nprofile ", 1)[0]
        declared = set(re.findall(r"(?m)^\s*(?:\d+\s+)?([a-z_][a-z0-9_]*)\s*:", body))
        declared |= set(re.findall(r"\{\s*(?:\d+\s+)?([a-z_][a-z0-9_]*)\s*:", body))
        for m in re.finditer(r"\bexcept\s+([A-Za-z0-9_/]+)\.([a-z_][a-z0-9_]*)", clean):
            field = m.group(2)
            if field not in declared:
                bad.append(f"schema block {idx}: except {m.group(1)}.{field}: no field `{field}` declared in block")
        if cli:
            with tempfile.TemporaryDirectory() as td:
                f = pathlib.Path(td) / "skill.olv"
                f.write_text(blk, encoding="utf-8")
                for sub in ("schema", "profile"):
                    r = subprocess.run([cli, sub, "check", str(f)], capture_output=True, text=True)
                    if r.returncode != 0:
                        msg = (r.stderr or r.stdout).strip().splitlines()[:2]
                        bad.append(f"schema block {idx}: `oliviadb {sub} check` failed (exit {r.returncode}): {' '.join(msg)}")
                        break
    return bad


def problems(name, text, ctx):
    out = []
    lines = text.count("\n")
    if lines > BUDGET[name]:
        out.append(f"{lines} lines, budget {BUDGET[name]}")
    out += check_frontmatter(name, text)
    out += check_cli(text, ctx["table"], ctx["usage"])
    out += check_programs(text, ctx["built"])
    out += check_tools(text, ctx["tools"])
    out += check_config(text, ctx["cfg"], ctx["sections"], ctx["everywhere"])
    out += check_env(text, ctx["env"])
    out += check_pages(text)
    out += check_schemas(text)
    return out


def context():
    usage = usage_text()
    cfg, sections, everywhere = config_words()
    return {"usage": usage, "table": cli_table(usage), "built": built_programs(), "tools": mcp_tools(),
            "cfg": cfg, "sections": sections, "everywhere": everywhere, "env": env_names()}


def main():
    ctx = context()
    bad = 0
    for name in sorted(BUDGET):
        path = ROOT / "skills" / name / "SKILL.md"
        text = path.read_text()
        for p in problems(name, text, ctx):
            print(f"skills/{name}/SKILL.md: {p}")
            bad += 1
    print(f"check_skills: {bad} problem(s)" if bad else "check_skills: ok")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
