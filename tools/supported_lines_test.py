#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of tools/supported_lines.py against the policy's own words (docs/support-policy.md):
a line is supported until the next minor release plus 3 months."""
import datetime
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import supported_lines as s  # noqa: E402

LOG = """# Changelog
## [Unreleased]
## [0.6.1] - 2026-12-20
## [0.6.0] - 2026-12-18
## [0.5.5] - 2026-12-16
## [0.5.0] - 2026-12-14
## [0.4.0] - 2026-12-10
"""
D = datetime.date


class Lines(unittest.TestCase):
    def names(self, today, log=LOG):
        return [(k, ".".join(map(str, v))) for k, v, _ in s.supported(log, D.fromisoformat(today))]

    def test_floor_is_the_policy_first_line(self):
        self.assertEqual(s.POLICY_FROM, (0, 6))
        self.assertEqual(self.names("2026-12-20"), [((0, 6), "0.6.0")])

    def test_a_line_is_kept_until_the_next_minor_plus_three_months(self):
        log = LOG + "## [0.7.0] - 2027-01-10\n"
        self.assertEqual(self.names("2027-04-10", log), [((0, 6), "0.6.0"), ((0, 7), "0.7.0")])
        self.assertEqual(self.names("2027-04-11", log), [((0, 7), "0.7.0")])

    def test_each_line_starts_from_its_oldest_release_not_its_latest(self):
        self.assertEqual([v for _, v in self.names("2027-01-01")], ["0.6.0"])

    def test_this_repository_changelog(self):
        r = s.supported((s.ROOT / "CHANGELOG.md").read_text(), D(2026, 12, 20))
        self.assertEqual(((0, 6), "0.6.0"), (r[0][0], ".".join(map(str, r[0][1]))))

    def matrix(self, *args, log=LOG):
        import contextlib, io, json, tempfile
        with tempfile.TemporaryDirectory() as d:
            path = pathlib.Path(d) / "CHANGELOG.md"
            path.write_text(log)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                s.main(["--today", "2026-12-26", "--changelog", str(path), *args])
        return [e["from"] for e in json.loads(out.getvalue())["include"]]

    def test_extra_entry_is_first_and_not_repeated(self):
        self.assertEqual(self.matrix("--extra", "0.5.0"), ["0.5.0", "0.6.0"])
        self.assertEqual(self.matrix("--extra", "0.6.0"), ["0.6.0"])

    def test_a_release_that_is_not_published_yet_is_not_a_start(self):
        # The commit of a new minor release has its heading before there is an archive to download.
        log = LOG + "## [0.7.0] - 2026-12-26\n"
        self.assertEqual(self.matrix(log=log), ["0.6.0", "0.7.0"])
        self.assertEqual(self.matrix("--unpublished", "0.7.0", log=log), ["0.6.0"])
        self.assertEqual(self.matrix("--unpublished", "0.6.1", log=log), ["0.6.0", "0.7.0"])

    def test_month_end_is_clamped(self):
        self.assertEqual(s.add_months(D(2026, 11, 30), 3), D(2027, 2, 28))

    def test_unreleased_is_not_a_release(self):
        self.assertEqual(len(s.releases(LOG)), 5)


if __name__ == "__main__":
    unittest.main()
