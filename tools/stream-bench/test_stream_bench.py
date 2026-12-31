#!/usr/bin/env python3
"""python3 -I -B tools/stream-bench/test_stream_bench.py: what stream-bench passes and what it doesn't."""
import copy
import os
import sys
import threading
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import source  # noqa: E402
import stream_bench as bench  # noqa: E402

GOOD = {
    "idle": {"echo_ms": {"p50": 0.5, "p95": 1.0}, "one_large_update_ms": 1.0},
    "usual": {"panels": 10, "panels_updated": 10, "updates_s": 10, "cpu_percent": 2, "bytes_s": 18_000},
    "full": {"panels": 16, "panels_updated": 16, "bytes_s": 510_000, "large_updates_before_an_echo": {"p95": 0, "max": 1},
             "echo_ms": {"p50": 1.0, "p95": 17.0}},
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

    def test_a_slow_update_gives_the_echo_no_more_than_5_ms(self):
        results = copy.deepcopy(GOOD)
        results["idle"]["one_large_update_ms"] = 250.0
        results["full"]["echo_ms"]["p95"] = 22.5
        failed = [name for name, passed in bench.judged(results).items() if not passed]
        self.assertRegex(failed[0], "at most 21.0 ms later")

    def test_a_single_echo_behind_two_updates_fails(self):
        self.assertEqual(len(self.failed("full", large_updates_before_an_echo={"p95": 0, "max": 2})), 1)

    def test_a_load_that_did_not_arrive_fails(self):
        for space, change in (("usual", {"updates_s": 5}), ("usual", {"panels_updated": 9}), ("full", {"bytes_s": 100_000}),
                              ("full", {"panels_updated": 15})):
            self.assertEqual(len(self.failed(space, **change)), 1)

    def test_the_usual_panels_are_the_designs(self):
        self.assertEqual((bench.SPACES["usual"].count("chart"), bench.SPACES["usual"].count("table")), (8, 2))
        self.assertEqual((len(source.points(1, 2)), len(source.rows(1, 100, ""))), (2, 100))


class OneLargeUpdate(unittest.TestCase):
    """Real frames through a pipe, as the bridge gives them."""

    def bridge(self):
        read, self.write = os.pipe()
        os.set_blocking(read, False)
        self.addCleanup(os.close, read)
        bridge = bench.Bridge.__new__(bench.Bridge)
        bridge.out_fd, bridge.decoder, bridge.eof, bridge.bytes_in = read, bench.wire.FrameDecoder(), False, 0
        return bridge

    def frame(self, size):
        message = {"type": "panel_result_replace", "panel": "p", "records": ["x" * size]}
        return bench.wire.encode_control(message)

    def send(self, *parts):
        def run():
            for part in parts:
                if isinstance(part, float):
                    time.sleep(part)
                else:
                    os.write(self.write, part)
            os.close(self.write)
        thread = threading.Thread(target=run)
        thread.start()
        self.addCleanup(thread.join)

    def test_a_wait_that_began_with_an_earlier_frame_does_not_count(self):
        bridge = self.bridge()
        large = self.frame(40_000)
        # A small frame with the first byte of a large one, and the rest much later. Then one alone.
        self.send(self.frame(10) + large[:1], 0.3, large[1:], 0.1, large)
        self.assertLess(bridge.one_large_ms(1, 5), 100)
        self.assertEqual(bridge.large, 2)

    def test_updates_that_do_not_come_fail_with_a_sentence(self):
        bridge = self.bridge()
        self.send(self.frame(10), 0.6)
        with self.assertRaisesRegex(SystemExit, "the load didn't arrive: 0 of 3 large updates"):
            bridge.one_large_ms(3, 0.3)


if __name__ == "__main__":
    unittest.main()
