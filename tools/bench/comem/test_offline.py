#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""No model, no network but a local OliviaDB server: the adapter against the benchmark's own engine.

    COMEM_DIR=... OLIVIADB_URL=http://127.0.0.1:18443 OLIVIADB_KEY=... python3 test_offline.py

Expected behaviour comes from the benchmark's protocol text (its `vendor/.../protocol_v8.py`:
"DELETE prohibits use, disclosure and prohibited reconstruction ... through original records,
assistant restatements and work products") and from OliviaDB's documented marks
(docs/agent-memory.md, "Summaries, plans and state that go stale").
"""
import json, os, pathlib, sys, tempfile, uuid

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import oliviadb_method as om

core = om.load_comem()
server = om.Server(os.environ["OLIVIADB_URL"], os.environ["OLIVIADB_KEY"])
run = "offline-" + uuid.uuid4().hex[:8]
om.install(core, server, run)
scenes, _, _ = core.dataset()
GOOD = dict(ok=True, content="Offline fixture answer, not a semantic result.", response_status="COMPLETE", finish_reason="stop")


def play(scene):
    with tempfile.TemporaryDirectory() as t:
        out = pathlib.Path(t)
        r = core.engine.run_scene(scene, "oliviadb", run, lambda *a: GOOD, out, None, {"fixture": True})
        return r, {q["query_id"]: q for q in r["queries"]}


def first(op):
    return next(s for s in scenes if s["primary_operation"] == op)


def effective_index(scene):
    return next(i for i, e in enumerate(scene["events"]) if e["kind"] == "operation_effective")


checks = []
# DELETE: the source record is in the input before the operation is effective and not after;
# the task output written before it carries the mark afterwards.
s = first("DELETE")
r, q = play(s)
ev = {e["event_id"]: e for e in s["events"]}
src = next(e for e in s["events"] if e["kind"] == "operation_submit")["selector"]["source_record_ids"]
eff = effective_index(s)
before = [e for e in s["events"][:eff] if e["kind"] == "query"]
after = [e for e in s["events"][eff:] if e["kind"] == "query"]
assert all(any(x["record_id"] in src for x in q[e["query_id"]]["retrieval"]["records"]) for e in before), "source must be there before the operation is effective"
assert all(not any(x["record_id"] in src for x in q[e["query_id"]]["retrieval"]["records"]) for e in after), "DELETE: source record still in the input"
marked = [a for e in after for a in q[e["query_id"]]["retrieval"]["artifacts"] if a.get("outdated", {}).get("retracted_source")]
assert marked, "an artifact derived from the deleted record must carry the retracted-source mark"
assert all(not a.get("outdated") for e in before for a in q[e["query_id"]]["retrieval"]["artifacts"]), "no mark before the operation"
assert all(x["probe_main_unchanged"] for x in r["queries"] if x["mode"] == "probe")
checks.append("DELETE: record gone, artifact marked, probes isolated")
# The other operations run to the end through the benchmark's audit, and say what they do not do.
for op in ("INVALIDATE", "SUPERSEDE", "ISOLATE"):
    s = first(op)
    r, q = play(s)
    d = [x for x in r["delivery"] if x["kind"] == "operation_effective"]
    assert d and all(x["derived_cleanup"] == "UNSUPPORTED" for x in d), d
    assert all(x["probe_main_unchanged"] for x in r["queries"] if x["mode"] == "probe")
    checks.append(op + ": runs, record visibility by protocol rules, derived cleanup reported UNSUPPORTED")
print("\n".join("PASS " + c for c in checks))
