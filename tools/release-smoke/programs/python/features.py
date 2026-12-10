# SPDX-License-Identifier: Apache-2.0
"""Release smoke, the `features` step: what release 0.4.0 added, through the PyPI client
`oliviadb` and MCP over HTTP, against a server of the release archive started with
`features.olv` (smoke.sh, step_features).

Expected results come from the documentation and the specification, never from a run:
docs/mcp.md ("Tool names": the new names, the old ones as deprecated aliases that answer with
`_meta["io.oliviadb/deprecated"]`), docs/agent-memory.md ("Try it: two agents of a team and an
outsider"), docs/proposals.md (submit, approve, 409 `proposal-stale`), docs/vector-search.md
(the nearest match of a query equal to the stored text has distance zero, `search_method` is
`hnsw` or `exact`), spec native-protocol.md 4.2 (operator routes), docs/network-api.md (the
change stream's `limit` is 1 to 1000).

Environment: OLIVIADB_URL, OLIVIADB_NATIVE_HOST, OLIVIADB_NATIVE_PORT, OLIVIADB_CA_FILE and
KEYS, the directory with one `NAME.key` file per principal.
"""

import json
import os
import ssl
import sys
import urllib.request

from oliviadb import OliviaDbClient, OliviaDbError
from oliviadb.native import NativeClient

env = os.environ
URL, CA, KEYS = env["OLIVIADB_URL"], env["OLIVIADB_CA_FILE"], env["KEYS"]
VERSION = "2026-07-28"


def check(cond, what):
    if not cond:
        sys.exit(f"FAIL features: {what}")
    print(f"ok   features: {what}")


def key(name):
    with open(os.path.join(KEYS, name + ".key")) as f:
        return f.read().strip()


def http(name):
    return OliviaDbClient(URL, api_key=key(name), ca_file=CA)


def refused(f):
    """The status of a call that is refused (raised as OliviaDbError), and its problem."""
    try:
        f()
    except OliviaDbError as e:
        return e.status, e.problem
    return None, None


CTX = ssl.create_default_context(cafile=CA)


def mcp(name, method, params):
    """One MCP request over HTTP (docs/mcp.md): the revision 2026-07-28 and its headers."""
    params = dict(params, _meta={"io.modelcontextprotocol/protocolVersion": VERSION})
    headers = {
        "Authorization": "Token " + key(name),
        "Content-Type": "application/json",
        "MCP-Protocol-Version": VERSION,
        "Mcp-Method": method,
        "Accept": "application/json, text/event-stream",
    }
    if "name" in params:
        headers["Mcp-Name"] = params["name"]
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    with urllib.request.urlopen(urllib.request.Request(URL + "/mcp", body, headers), context=CTX) as r:
        return json.load(r)


def tool(name, tool_name, arguments):
    r = mcp(name, "tools/call", {"name": tool_name, "arguments": arguments})
    if "error" in r or r["result"].get("isError") is True:
        print(str(r)[:400])
    check("error" not in r and r["result"].get("isError") is not True, f"MCP {tool_name} answers")
    return r["result"]


# --- MCP: the tool names of 0.4.0, and an old name as a deprecated alias --------------------
tools = [t["name"] for t in mcp("planner", "tools/list", {})["result"]["tools"]]
for new in ("memory_browse", "memory_watch", "memory_search", "memory_read", "memory_query"):
    check(new in tools, f"tools/list offers {new}")
for old in ("oliviadb_path", "watch_create"):
    check(old not in tools, f"tools/list does not offer the old name {old}")
tool("planner", "memory_remember", {
    "step_id": "smoke-1", "thread": "smoke", "text": "Dee Park works at Acme.", "entities": ["Dee Park"],
    "facts": [{"entity": "Dee Park", "attr": "employer", "value": "Acme"}]})
browse = tool("planner", "memory_browse", {"path": "ENTITY=Dee Park"})
check("Acme" in json.dumps(browse["structuredContent"]), "memory_browse reads the fact")
check("io.oliviadb/deprecated" not in browse.get("_meta", {}), "the new name carries no deprecation note")
alias = tool("planner", "oliviadb_path", {"path": "ENTITY=Dee Park"})
note = alias.get("_meta", {}).get("io.oliviadb/deprecated", "")
check("oliviadb_path" in note and "memory_browse" in note, f"the old name oliviadb_path still answers, with the deprecation note ({note!r})")
check(alias["structuredContent"] == browse["structuredContent"], "the alias answers as the new tool")
watch = tool("planner", "memory_watch", {"entities": ["Dee Park"]})
check("/watch/" in watch["structuredContent"]["uri"], "memory_watch creates a watch")

# --- memory_search: ranked snippets with ids, through MCP and HTTP ---------------------------
found = tool("planner", "memory_search", {"query": "Where does Dee Park work"})["structuredContent"]["hits"]
check(any("Acme" in json.dumps(h) for h in found), "memory_search (MCP) finds the episode and the fact")
hits = http("planner").request("POST", "/v1/memory/search", {"query": "Dee Park Acme"})["hits"]
check(len(hits) >= 1 and all("id" in h for h in hits), "memory_search (HTTP) answers hits with ids")

# --- swarm memory: team visibility with two keys of the team and one outsider ----------------
planner = http("planner")
planner.remember(thread="task-42", step_id="task-42-1", text="Private note: task 42 waits for the courier quote.", entities=["Ann Lee"])
planner.remember(thread="task-42", step_id="task-42-2", text="Team lesson: Lyon customers get courier delivery, not post.",
                 entities=["Ann Lee"], facts=[{"entity": "Ann Lee", "attr": "delivery", "value": "courier"}], visibility="team:support")
planner.remember(thread="notices", step_id="task-42-3", text="Tenant notice: the card printing vendor changes on Monday.", visibility="tenant")


def seen(name):
    hits = http(name).request("POST", "/v1/memory/search", {"query": "courier quote vendor Lyon", "kind": "episodes"})["hits"]
    return sorted(h["snippet"].split(":")[0] for h in hits)


check(seen("planner") == ["Private note", "Team lesson", "Tenant notice"], f"planner sees all three records ({seen('planner')})")
check(seen("scribe") == ["Team lesson", "Tenant notice"], f"scribe, of the team, sees the team and tenant records ({seen('scribe')})")
check(seen("outsider") == ["Tenant notice"], f"outsider sees the tenant record only ({seen('outsider')})")
status, _ = refused(lambda: http("outsider").remember(thread="x", step_id="x-1", text="Not my team.", visibility="team:support"))
check(status is not None and 400 <= status < 500, f"a team the writer is not in is refused ({status})")

# --- proposals: an agent submits, a reviewer approves; a changed record makes one stale -------
loader, reviewer = http("loader"), http("reviewer")
loader.request("POST", "/v1/aggregates/Customer/C1", {"fields": {"name": "Ann", "region": "EU"}})
with NativeClient.connect_tls(env["OLIVIADB_NATIVE_HOST"], int(env["OLIVIADB_NATIVE_PORT"]), "token", key("advisor"), ca_file=CA) as agent:
    p = agent.proposal_submit("customer moved", [{"op": "update", "path": "Customer/C1", "fields": {"region": "US"}}])
check(p["status"] == "pending", f"a proposal submitted over the native protocol is pending ({p['status']})")
check(loader.request("GET", "/v1/aggregates/Customer/C1")["fields"]["region"] == "EU", "nothing is written until it is approved")
check(any(q["id"] == p["id"] for q in reviewer.request("GET", "/v1/proposals")["proposals"]), "the reviewer's queue lists it")
done = reviewer.request("POST", f"/v1/proposals/{p['id']}/approve", {"reason": "checked"})
check(done["status"] == "approved", f"approval applies it ({done['status']})")
check(loader.request("GET", "/v1/aggregates/Customer/C1")["fields"]["region"] == "US", "the approved change is in the data")
advisor = http("advisor")
second = advisor.request("POST", "/v1/proposals", {"reason": "again", "ops": [{"op": "update", "path": "Customer/C1", "fields": {"region": "UK"}}]})
loader.request("PATCH", "/v1/aggregates/Customer/C1", {"fields": {"region": "DE"}})
status, problem = refused(lambda: reviewer.request("POST", f"/v1/proposals/{second['id']}/approve", {"reason": "checked"}))
check(status == 409 and problem["type"].endswith("/proposal-stale"), f"approving after the record changed is 409 proposal-stale ({status})")
check(loader.request("GET", "/v1/aggregates/Customer/C1")["fields"]["region"] == "DE", "a stale approval writes nothing")
check(refused(lambda: advisor.request("POST", f"/v1/proposals/{second['id']}/approve", {}))[0] in (403, 404), "an agent does not approve")

# --- vector search over aggregate records ------------------------------------------------------
catalog = http("catalog")
catalog.request("POST", "/v1/aggregates/Library/Guide", {"fields": {}})
w = catalog.request("POST", "/v1/aggregates/Library/Guide/Passage/1", {
    "fields": {"title": "Ice safety", "body": "Check the thickness of the ice before crossing a frozen lake.", "topic": "outdoors"}})
catalog.request("POST", "/v1/aggregates/Library/Guide/Passage/2", {
    "fields": {"title": "Bread", "body": "Knead the dough and let it rise for an hour.", "topic": "kitchen"}})
q = {"query": "Ice safety", "filter": {"topic": "outdoors"}, "limit": 3, "min_version": w["version"]}
r = catalog.request("POST", "/v1/vector-search/passages", q)
check([x["path"] for x in r["results"]] == ["Library/Guide/Passage/1"], f"vector search (HTTP) with a filter finds the passage ({[x['path'] for x in r['results']]})")
check(abs(r["results"][0]["distance"]) < 1e-6, "its cosine distance is zero for the stored text")
check(r["search_method"] in ("hnsw", "exact") and "applied_through" in r and "version" in r, f"the answer names the method ({r['search_method']}) and the checkpoint")
r = catalog.request("POST", "/v1/vector-search/passages", {"query": "Ice safety", "limit": 3, "min_version": w["version"]})
check(r["results"][0]["path"] == "Library/Guide/Passage/1" and len(r["results"]) <= 2, "without the filter the nearest passage is the same")
via_mcp = tool("catalog", "aggregate_vector_search", {"index": "passages", "query": "Ice safety", "limit": 1})["structuredContent"]
check(via_mcp["results"][0]["path"] == "Library/Guide/Passage/1", "aggregate_vector_search (MCP) finds it too")

# --- native operator routes (0x0D, 0x0E) with the admin key; the change stream's limit --------
with NativeClient.connect_tls(env["OLIVIADB_NATIVE_HOST"], int(env["OLIVIADB_NATIVE_PORT"]), "token", key("admin"), ca_file=CA) as ops:
    st, stats = ops.admin_report("stats")
    check(st == 200 and "trees" in stats and stats["frozen"] is False, f"native admin stats -> 200 with the trees ({st})")
    st, chk = ops.admin_report("check")
    check(st == 200 and chk["result"] == "clean", f"native admin check -> clean ({st} {chk.get('result')})")
st, _ = refused(lambda: http("planner").request("GET", "/v1/admin/stats"))
check(st == 403, f"the same report is refused to a key without the admin profile ({st})")
st, problem = refused(lambda: loader.request("GET", "/v1/changes?path=Customer/*&limit=1001"))
check(st == 422, f"a change stream limit above 1000 is refused ({st})")
print("PASS features")
