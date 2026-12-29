#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Self-test of tools/network_api_parity.py: a removed SDK operation, a stale exception entry
(either for a nonexistent spec operation or for an operation now present on a handle), a new
spec operation, an unmapped SDK method, an unmatched native route, an out-of-date doc page and
absent client repositories."""
import contextlib
import io
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import network_api_parity as np  # noqa: E402

BASELINE_SDK = {
    "rust": {
        "txn_result",
        "run_txn",
        "run_txn_with",
        "count",
        "sum",
        "avg",
        "min",
        "max",
        "group_by",
        "group_by_sum",
        "list",
        "next",
        "all",
        "get_versioned",
        "get_tree",
        "get_tree_as_of",
        "delete",
        "changes",
        "find",
        "get",
        "get_as_of",
        "get_many",
        "include",
        "insert",
        "insert_auto",
        "insert_auto_returning",
        "insert_returning",
        "lookup",
        "outcome",
        "put",
        "put_returning",
        "search",
        "send",
        "transaction",
        "update",
        "update_returning",
        "vector_search",
    },
    "java": {
        "txnResult",
        "runTxn",
        "count",
        "sum",
        "avg",
        "min",
        "max",
        "groupBy",
        "getVersioned",
        "getTree",
        "getTreeAsOf",
        "list",
        "next",
        "all",
        "changes",
        "delete",
        "find",
        "get",
        "getAsOf",
        "getMany", "include",
        "insertMany",
        "insertManyAuto",
        "insert",
        "insertAuto",
        "lookup",
        "outcome",
        "put",
        "search",
        "send",
        "transaction",
        "update",
        "vectorSearch",
    },
    "ts": {
        "txnResult",
        "runTxn",
        "count",
        "sum",
        "avg",
        "min",
        "max",
        "groupBy",
        "list",
        "next",
        "all",
        "getVersioned",
        "getTree",
        "changes",
        "delete",
        "find",
        "get",
        "getAsOf",
        "getMany", "include",
        "insertMany",
        "insertManyAuto",
        "insert",
        "insertAuto",
        "lookup",
        "outcome",
        "put",
        "search",
        "send",
        "transaction",
        "update",
        "vectorSearch",
    },
    "python": {
        "txn_result",
        "run_txn",
        "count",
        "sum",
        "avg",
        "min",
        "max",
        "group_by",
        "list",
        "next",
        "all",
        "get_versioned",
        "get_tree",
        "changes",
        "delete",
        "find",
        "get",
        "get_as_of",
        "get_many",
        "include",
        "insert_many",
        "insert_many_auto",
        "insert",
        "insert_auto",
        "lookup",
        "outcome",
        "put",
        "search",
        "send",
        "transaction",
        "update",
        "vector_search",
    },
}


def run(argv=(), env_overrides=None):
    out = io.StringIO()
    old_argv = sys.argv
    old_env = {}
    overrides = env_overrides or {}
    for k, v in overrides.items():
        old_env[k] = os.environ.get(k)
        if v is None:
            os.environ.pop(k, None)
        else:
            os.environ[k] = v
    sys.argv = ["network_api_parity.py", *argv]
    try:
        with contextlib.redirect_stdout(out):
            rc = np.main()
    finally:
        sys.argv = old_argv
        for k, v in old_env.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
    return rc, out.getvalue()


def with_mock_sdks(sdk_map, doc_matches=True):
    """Context manager patching load_sdk_methods and optionally the doc comparison."""

    @contextlib.contextmanager
    def cm():
        real_load = np.load_sdk_methods
        real_read_doc = np.read_doc
        np.load_sdk_methods = lambda repos, ref: (
            {k: set(v) for k, v in sdk_map.items()},
            None,
        )
        if doc_matches:
            np.read_doc = lambda: None  # sentinel handled by patching render below
        real_render = np.render
        if doc_matches:
            rendered = {}

            def cap_render(*args, **kwargs):
                page = real_render(*args, **kwargs)
                rendered["page"] = page
                return page

            np.render = cap_render
            np.read_doc = lambda: rendered.get("page", "")
        try:
            yield
        finally:
            np.load_sdk_methods = real_load
            np.read_doc = real_read_doc
            np.render = real_render

    return cm()


class NetworkApiParity(unittest.TestCase):
    def test_clean_offline(self):
        rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": "1", "OLIVIADB_REQUIRE_CLIENTS": None})
        self.assertEqual(rc, 0, out)
        self.assertIn("SDK columns not checked", out)

    def test_absent_repos_skips_with_message(self):
        with tempfile.TemporaryDirectory() as empty:
            rc, out = run(
                argv=["--repos", empty],
                env_overrides={"OLIVIADB_PARITY_OFFLINE": None, "OLIVIADB_REQUIRE_CLIENTS": None},
            )
        self.assertEqual(rc, 0, out)
        self.assertIn("not found", out)
        self.assertIn("SDK columns not checked", out)

    def test_absent_repos_fails_when_required(self):
        with tempfile.TemporaryDirectory() as empty:
            with self.assertRaises(SystemExit) as ctx:
                run(
                    argv=["--repos", empty],
                    env_overrides={"OLIVIADB_PARITY_OFFLINE": None, "OLIVIADB_REQUIRE_CLIENTS": "1"},
                )
        self.assertIn("not found", str(ctx.exception))

    def test_clean_online_with_baseline_sdks(self):
        with with_mock_sdks(BASELINE_SDK):
            rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": None, "OLIVIADB_REQUIRE_CLIENTS": None})
        self.assertEqual(rc, 0, out)
        self.assertIn("network_api_parity: ok", out)

    def test_removed_default_operation_fails(self):
        sdks = {k: set(v) for k, v in BASELINE_SDK.items()}
        sdks["java"].remove("find")
        with with_mock_sdks(sdks):
            rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": None})
        self.assertEqual(rc, 1, out)
        self.assertIn("java: aggregate_find", out)
        self.assertIn("find", out)

    def test_removed_mapped_operation_fails(self):
        sdks = {k: set(v) for k, v in BASELINE_SDK.items()}
        sdks["python"].remove("get")
        with with_mock_sdks(sdks):
            rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": None})
        self.assertEqual(rc, 1, out)
        self.assertIn("python: method 'get' for aggregate_read not found", out)

    def test_stale_exception_when_operation_added_to_sdk_fails(self):
        # The allow-list excuses an operation that the handle has.
        real = np.load_allow

        def excused():
            allow, errs = real()
            allow[("rust", "aggregate_delete")] = ("!", "a reason that is long enough")
            return allow, errs

        np.load_allow = excused
        try:
            with with_mock_sdks(BASELINE_SDK):
                rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": None})
        finally:
            np.load_allow = real
        self.assertEqual(rc, 1, out)
        self.assertIn("rust aggregate_delete", out)
        self.assertIn("stale line", out)

    def test_stale_exception_for_nonexistent_spec_operation_fails(self):
        real = np.load_allow

        def stale():
            allow, errs = real()
            allow[("all", "no_such_operation")] = ("!", "a reason that is long enough")
            allow[("rust", "another_missing_op")] = ("!", "another reason that is long enough")
            return allow, errs

        np.load_allow = stale
        try:
            rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": "1"})
        finally:
            np.load_allow = real
        self.assertEqual(rc, 1, out)
        self.assertIn("no_such_operation is not a network API operation (stale line)", out)
        self.assertIn("another_missing_op is not a network API operation (stale line)", out)

    def test_new_spec_operation_without_sdk_or_excuse_fails(self):
        real = np.spec_operations

        def extra():
            ops, errs = real()
            ops["aggregate_bulk_delete"] = ("POST", "/v1/aggregates:bulkDelete")
            return ops, errs

        np.spec_operations = extra
        try:
            with with_mock_sdks(BASELINE_SDK):
                rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": None})
        finally:
            np.spec_operations = real
        self.assertEqual(rc, 1, out)
        self.assertIn("aggregate_bulk_delete", out)

    def test_unmapped_public_method_on_sdk_handle_fails(self):
        sdks = {k: set(v) for k, v in BASELINE_SDK.items()}
        sdks["ts"].add("bulkExport")
        with with_mock_sdks(sdks):
            rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": None})
        self.assertEqual(rc, 1, out)
        self.assertIn("ts: public method 'bulkExport'", out)

    def test_unmatched_native_route_fails(self):
        real = np.native_routes

        def extra(ops):
            by_op, unmatched = real(ops)
            return by_op, [*unmatched, "0x99 UNKNOWN_ROUTE"]

        np.native_routes = extra
        try:
            rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": "1"})
        finally:
            np.native_routes = real
        self.assertEqual(rc, 1, out)
        self.assertIn("0x99 UNKNOWN_ROUTE", out)

    def test_out_of_date_doc_fails(self):
        with with_mock_sdks(BASELINE_SDK, doc_matches=False):
            real_read_doc = np.read_doc
            np.read_doc = lambda: "stale doc content\n"
            try:
                rc, out = run(env_overrides={"OLIVIADB_PARITY_OFFLINE": None})
            finally:
                np.read_doc = real_read_doc
        self.assertEqual(rc, 1, out)
        self.assertIn("docs/network-api-by-language.md is out of date", out)

    def test_source_extractors(self):
        rust_src = """
impl Txn {
    pub fn insert(&mut self) {}
}
impl Db {
    pub fn new() -> Db { todo!() }
    fn helper(&self) {}
    pub fn get(&self) {}
    pub async fn find(&self) {}
}
"""
        self.assertEqual(np.rust_v2_methods(rust_src), {"get", "find"})

        java_src = """
// public void commentedOut() {}
public final class V2Db {
    /* public void alsoCommented() {} */
    public V2Db(Object c) { String brace = "{"; }
    public record Returned<T>(Object w, T v) {}
    private void helper() {}
    public <T> T get(Object r) { return null; }
    public Object insertAuto(
            Object a, Object b) { return null; }
}
"""
        self.assertEqual(np.java_v2_methods(java_src), {"get", "insertAuto"})

        ts_src = """
export class Txn2 {
  insert(): void {}
}
export class Db2 {
  // fakeMethod(): void {}
  constructor(c: unknown) { const s = "{"; }
  private one(): void {}
  async get<T>(r: unknown): Promise<T> {
    if (true) { this.one(); }
    return null as T;
  }
  find<T>(f: unknown, o: { limit?: number } = {}): Promise<T> {
    return null as unknown as Promise<T>;
  }
}
"""
        self.assertEqual(np.ts_v2_methods(ts_src), {"get", "find"})

        py_src = """
class Txn:
    def delete(self): pass

class Db:
    def __init__(self, c): pass
    def _one(self): pass
    def get(self, r): pass
    async def find(self, f): pass
"""
        self.assertEqual(np.python_v2_methods(py_src), {"get", "find"})


if __name__ == "__main__":
    unittest.main()
