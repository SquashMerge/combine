#!/usr/bin/env python3
"""python3 -I -B tools/stream-bench/test_stream_bench.py: what stream-bench passes and what it doesn't."""
import copy
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import source  # noqa: E402
import stream_bench as bench  # noqa: E402

GOOD = {
    "idle": {"echo_ms": {"p50": 0.5, "p95": 1.0}},
    "usual": {"panels": 10, "panels_updated": 10, "updates_s": 10, "cpu_percent": 2, "bytes_s": 18_000},
    "full": {"panels": 16, "panels_updated": 16, "bytes_s": 510_000, "large_updates_before_an_echo": {"p95": 0, "max": 1},
             "echo_ms": {"p50": 1.0, "p95": 17.0}, "large_update_ms": {"p50": 1.0}},
}


class Judged(unittest.TestCase):
    def failed(self, space, **changes):
        results = copy.deepcopy(GOOD)
        results[space].update(changes)
        return [name for name, passed in bench.judged(results).items() if not passed]

    def test_passes_what_the_design_allows(self):
        self.assertEqual(self.failed("full"), [])

    def test_an_echo_that_comes_later_than_one_flush_and_one_update_fails(self):
        for echo in ({"p50": 18.0, "p95": 18.0}, {"p50": 1.0, "p95": 18.5}):
            self.assertRegex(self.failed("full", echo_ms=echo)[0], "^full: an echo comes at most 17.0 ms later")

    def test_a_single_echo_behind_two_updates_fails(self):
        self.assertEqual(len(self.failed("full", large_updates_before_an_echo={"p95": 0, "max": 2})), 1)

    def test_a_load_that_did_not_arrive_fails(self):
        for space, change in (("usual", {"updates_s": 5}), ("usual", {"panels_updated": 9}), ("full", {"bytes_s": 100_000}),
                              ("full", {"panels_updated": 15})):
            self.assertEqual(len(self.failed(space, **change)), 1)

    def test_the_usual_panels_are_the_designs(self):
        self.assertEqual((bench.SPACES["usual"].count("chart"), bench.SPACES["usual"].count("table")), (8, 2))
        self.assertEqual((len(source.points(1, 2)), len(source.rows(1, 100, ""))), (2, 100))


if __name__ == "__main__":
    unittest.main()
