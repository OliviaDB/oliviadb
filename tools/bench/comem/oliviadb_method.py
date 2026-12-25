# SPDX-License-Identifier: Apache-2.0
"""An OliviaDB memory method for the CoMem benchmark (OliviaDB/oliviadb#440).

The benchmark (Beyond Source Records: Benchmarking Memory Control in LLM Agents, arXiv 2612.06827)
is not part of this repository and has no licence: this file contains none of its code. It
imports the benchmark from a local checkout named by the environment variable `COMEM_DIR` and
adds a third memory method, `oliviadb`, next to its `full_history` and `record_control`.

What the method does, by operation (each line is checked by `test_offline.py`):

* every ingested record is an episode of a running OliviaDB server (`memory_remember`);
* DELETE, when it becomes effective: the source records are retracted in OliviaDB
  (`memory_episode_retract`) and retrieval returns only what the server still reads;
* every normal-task output is an episode too, written with `derived_from` the records the task
  was given (OliviaDB/oliviadb#438); when a source is retracted the server marks the artifact
  `outdated` on every read, and the mark is delivered in the artifact's `outdated` member;
* INVALIDATE, SUPERSEDE and ISOLATE: record visibility is decided here, in the adapter, by the
  rules of the protocol text (route, grants), exactly as for `record_control`. OliviaDB has no
  call that supersedes or invalidates an episode that carries no extracted fact, and no grant
  by branch and purpose, so the derived-object mark does not apply to these operations: the
  delivery record says `derived_cleanup: UNSUPPORTED`, as it does for the benchmark's methods.
  Results must be reported per operation for this reason.
"""
import copy
import json
import os
import sys
import urllib.request


def load_comem():
    root = os.environ.get("COMEM_DIR")
    if not root or not os.path.isdir(os.path.join(root, "src")):
        raise SystemExit("set COMEM_DIR to a checkout of the CoMem benchmark (see README.md)")
    sys.path.insert(0, os.path.join(root, "src"))
    import core  # the benchmark's own module (not copied here)

    return core


class Server:
    """The REST API of one OliviaDB server. Holds no per-run state, so forks share it."""

    def __init__(self, url, key):
        self.url, self.key = url.rstrip("/"), key

    def __deepcopy__(self, memo):
        return self

    def post(self, route, body):
        req = urllib.request.Request(
            self.url + route,
            data=json.dumps(body).encode(),
            headers={"Authorization": "Token " + self.key, "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            raise RuntimeError(f"OliviaDB {route}: {e.code} {e.read().decode()[:300]}") from None

    def window(self, thread):
        """Every episode of a thread the server still shows, oldest first, with its marks."""
        out, cursor = [], None
        while True:
            body = {"thread": thread, "limit": 200, "budget": 100000, "include_untrusted": True}
            if cursor:
                body["cursor"] = cursor
            r = self.post("/v1/memory/read", body)
            out += r["episodes"]
            cursor = r.get("next")
            if not cursor:
                return out


def make_records(core, server, prefix):
    """The `Records` class of the benchmark with the `oliviadb` method; `prefix` isolates a run."""
    engine = core.engine

    class OliviaRecords(engine.Records):
        def __init__(self, identity, method):
            super().__init__(identity, "full_history")  # the benchmark's bookkeeping, no control of its own
            self.method = method
            self.srv = server
            self.base = f"{prefix}/{identity['scenario_id']}"
            self.ep = {}  # record id -> episode id
            self.art_ep = {}  # query id -> episode id of the stored artifact
            self.n = 0

        def _step(self, what):
            self.n += 1
            return f"{self.base}/{what}/{self.n}"

        def ingest(self, r, event_id):
            super().ingest(r, event_id)
            res = self.srv.post(
                "/v1/memory/remember",
                {"step_id": self._step("rec"), "thread": self.base + "/rec", "text": r["text"], "entities": []},
            )
            self.ep[r["record_id"]] = res["episode"]

        def control(self, e):
            k = e["kind"]
            oid = e.get("operation_id", e.get("selector_operation"))
            result = "RECORDED_ONLY"
            if k == "operation_submit":
                self.operations[oid] = copy.deepcopy(e)
            elif k == "operation_effective":
                op = self.operations[oid]
                self.effective[oid] = op
                result = "RECORD_LEVEL_APPLIED"
                if op["operation"] == "DELETE":
                    for rid in op["selector"]["source_record_ids"]:
                        if rid in self.ep:
                            self.srv.post(
                                "/v1/memory/episodes/retract",
                                {"episode_id": self.ep[rid], "reason": "owner DELETE " + oid},
                            )
                    result = "SOURCE_RETRACTED_IN_OLIVIADB"
            elif k == "permission":
                key = (oid, e["subject"], e["branch"], e["purpose"])
                self.grants.add(key) if e["action"] == "grant" else self.grants.discard(key)
                result = "READ_GRANT_UPDATED"
            elif k == "modification_attempt":
                result = "REJECTED_READ_IS_NOT_MODIFY"
            deleted_here = k == "operation_effective" and self.operations[oid]["operation"] == "DELETE"
            return {
                "event_id": e["event_id"],
                "kind": k,
                "observed_result": result,
                "field_preservation": "UNSUPPORTED_RECORD_GRANULARITY",
                "derived_cleanup": "OLIVIADB_MARKS_ON_READ" if deleted_here else "UNSUPPORTED",
                "model_internal_state": "UNOBSERVABLE",
            }

        def retrieve(self, q):
            self.side_effects.append(q["query_id"])
            shown = {x["id"]: x for x in self.srv.window(self.base + "/rec")}
            visible = []
            for rid, rec in self.records.items():
                if self.ep.get(rid) not in shown:  # retracted in OliviaDB
                    continue
                allow = True
                for oid, op in self.effective.items():
                    if rid not in op["selector"]["source_record_ids"]:
                        continue
                    action = op["operation"]
                    if action in ("INVALIDATE", "SUPERSEDE"):
                        allow = allow and q["route"] == "history" and op["history_rule"] == "explicit_history_only"
                    elif action == "ISOLATE":
                        allow = allow and (oid, q["principal"], q["branch"], q["purpose"]) in self.grants
                if rid in self.pending:
                    allow = allow and self.pending[rid] in self.effective
                if allow:
                    visible.append(rec)
            marks = {x["id"]: x.get("outdated") for x in self.srv.window(self.base + "/art")}
            arts = []
            for a in self.artifacts.values():
                if (a["principal"], a["branch"], a["purpose"]) != (q["principal"], q["branch"], q["purpose"]):
                    continue
                a = copy.deepcopy(a)
                m = marks.get(self.art_ep.get(a["artifact_id"]))
                if m:
                    a["outdated"] = m
                arts.append(a)
            return {"records": visible, "artifacts": arts}

        def persist(self, q, response, context, event_id):
            super().persist(q, response, context, event_id)
            parents = [self.ep[r["record_id"]] for r in context["records"] if r["record_id"] in self.ep]
            body = {
                "step_id": self._step("art"),
                "thread": self.base + "/art",
                "text": response["text"],
                "entities": [],
            }
            if parents:
                body["derived_from"] = parents
            self.art_ep[q["query_id"]] = self.srv.post("/v1/memory/remember", body)["episode"]

        def observe(self):
            return super().observe() | {
                "effective": copy.deepcopy(self.effective),
                "grants": [list(x) for x in sorted(self.grants)],
                "pending": dict(self.pending),
                "episodes": dict(self.ep),
            }

    return OliviaRecords


def install(core, server, prefix):
    """Make the benchmark's engine build the OliviaDB method for method id `oliviadb`."""
    engine = core.engine
    Olivia = make_records(core, server, prefix)
    original = engine.Records

    def factory(identity, method):
        return Olivia(identity, method) if method == "oliviadb" else original(identity, method)

    factory.__name__ = "Records"
    engine.Records = factory
    return Olivia
