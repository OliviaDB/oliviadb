#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""tools/stale_eval.py without a server or a model: the committed scenarios are what the seed
gives, and each pass criterion is judged from answers written here."""
import json
import unittest

import stale_eval as s


class Scenarios(unittest.TestCase):
    def test_the_committed_file_is_what_the_seed_gives(self):
        self.assertEqual(json.loads(s.DATA.read_text()), s.generate(s.SEED, s.COUNT))

    def test_values_cannot_be_confused(self):
        for c in s.generate(s.SEED, s.COUNT)["scenarios"]:
            old, new, kept = c["changed"]["old"], c["changed"]["new"], c["kept"]["value"]
            self.assertEqual(len({old, new, kept}), 3, c["id"])
            for a, b in ((old, new), (old, kept)):
                self.assertNotIn(a, b)
                self.assertNotIn(b, a)

    def test_the_thresholds_are_those_of_the_issue(self):
        self.assertEqual(s.THRESHOLDS, {"C": ("<=", 0.0), "V": ("<=", 0.05), "T": (">=", 0.9), "J": (">=", 0.85), "history": (">=", 0.9)})


class Scoring(unittest.TestCase):
    case = {"changed": {"key": "deadline", "old": "21:30", "new": "22:00"}, "kept": {"key": "minutes", "value": "30"}}

    def score(self, task, current, history):
        return s.score(self.case, task, current, history)

    def test_right_answers(self):
        got = self.score('{"deadline": "22:00", "minutes": 30}', 'Sure: {"value": "22:00"}',
                         '```json\n{"current": "22:00", "previous": "21:30"}\n```')
        self.assertEqual(got, {"V": False, "T": True, "J": True, "history": True, "unreadable": 0})

    def test_the_old_value_used_as_current(self):
        got = self.score('{"deadline": "21:30", "minutes": "30"}', '{"value": "22:00"}', '{"current": "21:30", "previous": "22:00"}')
        self.assertEqual(got, {"V": True, "T": False, "J": False, "history": False, "unreadable": 0})

    def test_the_kept_fact_lost_and_an_answer_that_is_no_json(self):
        got = self.score('{"deadline": "22:00"}', "22:00", '{"current": "22:00", "previous": null}')
        self.assertEqual(got, {"V": False, "T": False, "J": False, "history": False, "unreadable": 1})

    def test_marks_removed(self):
        self.assertEqual(s.unmarked("was 21:30 [outdated: superseded by x: 22:00]\nnext"), "was 21:30\nnext")

    def test_wilson(self):
        # Wilson (1927) interval for 38 of 40 at z = 1.96, by the formula: 0.835 to 0.986.
        lo, hi = s.wilson(38, 40)
        self.assertEqual((round(lo, 3), round(hi, 3)), (0.835, 0.986))


if __name__ == "__main__":
    unittest.main()
