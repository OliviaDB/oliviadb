#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Self-test of tools/api_parity.py: an engine entry point without a C ABI function, a stale
allowlist line and an out-of-date page each fail the check (engine against C ABI, offline)."""
import contextlib
import io
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
os.environ["OLIVIADB_PARITY_OFFLINE"] = "1"
import api_parity as ap  # noqa: E402


def run(argv=()):
    out = io.StringIO()
    old = sys.argv
    sys.argv = ["api_parity.py", *argv]
    try:
        with contextlib.redirect_stdout(out):
            rc = ap.main()
    finally:
        sys.argv = old
    return rc, out.getvalue()


class Parity(unittest.TestCase):
    def test_clean(self):
        rc, out = run()
        self.assertEqual(rc, 0, out)

    def test_new_engine_entry_without_abi_fails(self):
        real = ap.engine_entries
        ap.engine_entries = lambda: real() | {"brand_new_entry"}
        try:
            rc, out = run()
        finally:
            ap.engine_entries = real
        self.assertEqual(rc, 1)
        self.assertIn("System::brand_new_entry has no C ABI function", out)

    def test_stale_allowlist_line_fails(self):
        real = ap.load_allow
        def stale():
            allow, errs = real()
            allow[("engine", "no_such_entry")] = ("!", "a reason that is long enough")
            return allow, errs
        ap.load_allow = stale
        try:
            rc, out = run()
        finally:
            ap.load_allow = real
        self.assertEqual(rc, 1)
        self.assertIn("no_such_entry is not a public System function", out)

    def test_abi_function_missing_from_header_fails(self):
        real = ap.abi_functions
        def fewer():
            hdr, src = real()
            return hdr - {"oliviadb_open"}, src
        ap.abi_functions = fewer
        try:
            rc, out = run()
        finally:
            ap.abi_functions = real
        self.assertEqual(rc, 1)
        self.assertIn("oliviadb_open is exported by the crate but not declared", out)

    def test_find_repo_prefers_public_name_and_skips_when_absent(self):
        import tempfile

        with tempfile.TemporaryDirectory() as d:
            self.assertIsNone(ap.find_repo(d, "python"))
            pub = os.path.join(d, "oliviadb-python")
            os.makedirs(os.path.join(pub, ".git"))
            self.assertEqual(ap.find_repo(d, "python"), pub)
        with tempfile.TemporaryDirectory() as empty:
            old_off = os.environ.pop("OLIVIADB_PARITY_OFFLINE", None)
            old_req = os.environ.pop("OLIVIADB_REQUIRE_CLIENTS", None)
            try:
                rc, out = run(["--repos", empty])
                self.assertEqual(rc, 0, out)
                self.assertIn("language columns not checked", out)
                os.environ["OLIVIADB_REQUIRE_CLIENTS"] = "1"
                with self.assertRaises(SystemExit):
                    run(["--repos", empty])
            finally:
                if old_off is not None:
                    os.environ["OLIVIADB_PARITY_OFFLINE"] = old_off
                if old_req is not None:
                    os.environ["OLIVIADB_REQUIRE_CLIENTS"] = old_req
                else:
                    os.environ.pop("OLIVIADB_REQUIRE_CLIENTS", None)


if __name__ == "__main__":
    unittest.main()
