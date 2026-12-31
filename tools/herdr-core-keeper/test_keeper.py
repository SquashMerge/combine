"""Tests for the herdr-core lane's cleanup, with a stand-in `hc`, core, cargo and test binary.

    python3 -I -B tools/herdr-core-keeper/test_keeper.py

They run the two lane scripts themselves (tools/verify-herdr-core and run-with-core.sh) and
interrupt them the ways that used to leave a private core behind. No real `hc` or core runs, and
every signal goes to a process or group these tests started.
"""

import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import keeper  # noqa: E402

REPO = Path(__file__).resolve().parents[2]
HC = (REPO / "tools/herdr-core-keeper/standin_hc.py").read_text()
VERIFY = REPO / "tools" / "verify-herdr-core"
LAUNCHER = REPO / "crates/combined/tests/m4_plugin_kind/run-with-core.sh"
# How long a test waits for what must happen: long, since it only ends a wait that is lost. The limits under
# test are the lane's own.
PATIENCE = 120
DEFAULT = "4bcff4a58f4d97d505396e5a43a807e6"

# `cargo` names the stand-in test binary for whichever test is built.
CARGO = r'''#!@PYTHON@ -I
import json, os, sys
here = os.path.dirname(os.path.abspath(__file__))
if "--test" in sys.argv:
    print(json.dumps({"reason": "compiler-artifact", "target": {"name": sys.argv[sys.argv.index("--test") + 1]},
                      "executable": os.path.join(here, "test-binary")}))
'''

# The test binary: says it runs, then sleeps for as long as `binary-sleep` says.
BINARY = r'''#!/bin/sh
here=$(dirname "$0")
echo $$ >"$here/binary.pid"
exec /bin/sleep "$(cat "$here/binary-sleep")"
'''


def alive(pid):
    state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(state) and not state.startswith("Z")


@unittest.skipUnless(sys.platform == "darwin", "the herdr-core lane runs on macOS only")
class LaneTest(unittest.TestCase):
    def setUp(self):
        # A shell's background job starts with INT ignored, and a script can't trap a signal it
        # was started ignoring. A handler is reset to the default in the lane.
        signal.signal(signal.SIGINT, signal.default_int_handler)
        self.dir = Path(tempfile.mkdtemp(prefix="keeper-test."))
        self.addCleanup(shutil.rmtree, self.dir, True)
        for name, text in (("hc", HC), ("cargo", CARGO), ("test-binary", BINARY)):
            path = self.dir / name
            path.write_text(text.replace("@PYTHON@", sys.executable))
            path.chmod(0o755)
        (self.dir / "binary-sleep").write_text("600")
        combine = self.dir / "target" / "debug" / "combine"
        combine.parent.mkdir(parents=True)
        combine.write_text("")
        combine.chmod(0o755)
        self.lane = None
        self.addCleanup(self.stop_leftovers)

    def start(self, script, *args):
        env = {
            "PATH": "%s:%s:/usr/bin:/bin:/usr/sbin:/sbin" % (self.dir, os.path.dirname(sys.executable)),
            "HOME": str(self.dir),
            "TMPDIR": str(self.dir),
            "CARGO_TARGET_DIR": str(self.dir / "target"),
            "COMBINE_HC_BIN": str(self.dir / "hc"),
            "MIMIR_HEAVY_LOCK_HELD": "1",
        }
        self.out = open(self.dir / "out", "wb")
        self.addCleanup(self.out.close)
        # Its own session, as the heavy-run wrapper starts it.
        self.lane = subprocess.Popen(
            ["/bin/sh", str(script), *args],
            env=env, stdin=subprocess.DEVNULL, stdout=self.out, stderr=self.out, start_new_session=True,
        )

    def calls(self, word):
        try:
            lines = (self.dir / "calls.log").read_text().splitlines()
        except FileNotFoundError:
            return []
        return [line.split()[1] for line in lines if line.split()[0] == word]

    def output(self):
        return (self.dir / "out").read_text()

    def keeper_log(self):
        (root,) = self.roots()
        return (root / "keeper.log").read_text()

    def until(self, what):
        deadline = time.monotonic() + PATIENCE
        while not what():
            self.assertLess(time.monotonic(), deadline, "gave up waiting\n" + self.story())
            time.sleep(0.02)

    def ended(self):
        """The lane script's exit code."""
        try:
            return self.lane.wait(PATIENCE)
        except subprocess.TimeoutExpired:
            self.fail("the lane doesn't end\n" + self.story())

    def story(self):
        """All there is to see when something didn't happen: the output, the calls and the keeper's words."""
        texts = [self.output()]
        for path in (self.dir / "calls.log", *(root / "keeper.log" for root in self.roots())):
            try:
                texts.append("%s:\n%s" % (path, path.read_text()))
            except OSError as error:
                texts.append(str(error))
        texts += ["core %s runs: %s" % (pid, alive(pid)) for pid in self.calls("core")]
        return "\n".join(texts)

    def roots(self):
        """The lane roots this test's cores ran in, from the sockets `hc` was given."""
        return {Path(path).parents[2] for path in self.calls("start")}

    def binary_pid(self):
        try:
            return int((self.dir / "binary.pid").read_text())
        except (FileNotFoundError, ValueError):
            return None

    def stop_leftovers(self):
        """Ends what a failed test left: only processes and roots it recorded itself."""
        if self.lane is not None and self.lane.poll() is None:
            os.killpg(self.lane.pid, signal.SIGKILL)
            self.lane.wait()
        pids = [int(pid) for pid in self.calls("core")] + [p for p in [self.binary_pid()] if p]
        for pid in pids:
            command = subprocess.run(["ps", "-o", "command=", "-p", str(pid)], capture_output=True, text=True).stdout
            if str(self.dir) in command or command.startswith("/bin/sleep "):
                os.kill(pid, signal.SIGKILL)
        for root in self.roots():
            shutil.rmtree(root, True)

    def assert_clean(self):
        """The lane's one core was started and stopped, and its root is gone."""
        self.until(lambda: self.calls("core") and not any(alive(pid) for pid in self.calls("core")))
        self.until(lambda: not any(root.exists() for root in self.roots()))
        self.assertEqual(len(self.calls("start")), 1)
        self.assertEqual(self.calls("stop"), self.calls("start"))

    def assert_kept(self):
        """The core was left alone, and its root kept with the reason in it."""
        (root,) = self.roots()
        self.until(lambda: "did not clean up %s" % root in self.keeper_log())
        self.assertEqual(self.calls("stop"), [])
        self.assertTrue(all(alive(pid) for pid in self.calls("core")))



class InterruptTest(LaneTest):
    script, args = VERIFY, ("one_case",)

    def test_a_finished_run_stops_its_core(self):
        (self.dir / "binary-sleep").write_text("0")
        self.start(self.script, *self.args)
        self.ended()
        self.assert_clean()
        if self.script == VERIFY:
            self.assertEqual(self.lane.returncode, 0, self.output())

    def test_group_kill_during_the_run(self):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        os.killpg(self.lane.pid, signal.SIGKILL)
        self.lane.wait()
        self.assert_clean()

    def test_group_signals_during_start_and_pin(self):
        for number in (signal.SIGKILL, signal.SIGTERM, signal.SIGINT):
            with self.subTest(number.name):
                self.stop_leftovers()
                (self.dir / "calls.log").unlink(missing_ok=True)
                (self.dir / "start-delay").write_text("1")
                self.start(self.script, *self.args)
                self.until(lambda: self.calls("core"))
                os.killpg(self.lane.pid, number)
                self.ended()
                self.assertNotEqual(self.lane.returncode, 0)
                self.assert_clean()
                self.assertIsNone(self.binary_pid())

    def test_group_term_during_the_run(self):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        os.killpg(self.lane.pid, signal.SIGTERM)
        self.assertEqual(self.ended(), 143, self.output())
        self.assert_clean()

    def test_a_core_with_another_id_is_never_stopped(self):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        (self.dir / "next-id").write_text("b" * 32)
        os.killpg(self.lane.pid, signal.SIGKILL)
        self.lane.wait()
        self.assert_kept()

    def test_a_core_that_is_gone_is_never_started_again(self):
        """`hc` would start one when asked for a status or a stop."""
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        (core,) = self.calls("core")
        os.kill(int(core), signal.SIGKILL)
        os.killpg(self.lane.pid, signal.SIGKILL)
        self.lane.wait()
        self.until(lambda: "it does not answer" in self.keeper_log())
        self.assertEqual(len(self.calls("start")), 1)
        self.assertEqual(self.calls("stop") + self.calls("other"), [])

    def test_another_folder_in_the_roots_place_stays(self):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        (root,) = self.roots()
        aside = self.dir / "aside"
        shutil.move(root, aside)
        shutil.copytree(aside / "run", root / "run", ignore=lambda *_: ["herdr-core"])
        (root / "kept").write_text("somebody else's")
        os.killpg(self.lane.pid, signal.SIGKILL)
        self.lane.wait()
        log = aside / "keeper.log"
        self.until(lambda: "another folder is in the root's place" in log.read_text())
        self.until(lambda: "did not clean up" in log.read_text())
        self.assertEqual(self.calls("stop"), [])
        self.assertTrue((root / "kept").exists())

    def test_a_default_core_is_never_pinned_or_stopped(self):
        (self.dir / "next-id").write_text(DEFAULT)
        self.start(self.script, *self.args)
        self.assertNotEqual(self.ended(), 0)
        self.assert_kept()
        self.assertIsNone(self.binary_pid())

    def test_the_keeper_waits_for_a_binary_the_lane_left_behind(self):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        os.kill(self.lane.pid, signal.SIGKILL)  # The script alone: its test binary lives on.
        self.lane.wait()
        self.until(lambda: "the lane is gone" in self.keeper_log())
        time.sleep(1)
        self.assertEqual(self.calls("stop"), [])
        os.kill(self.binary_pid(), signal.SIGTERM)
        self.assert_clean()

    def finish_with_a_broken_root(self, break_root):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        (root,) = self.roots()
        break_root(root)
        os.kill(self.binary_pid(), signal.SIGTERM)  # The run ends by itself, with the lane alive.
        self.assertNotEqual(self.ended(), 0, self.output())
        self.assertIn(str(root), self.output())
        return root

    def test_an_unwritable_root_does_not_hold_the_lane(self):
        def lock(root):
            root.chmod(0o500)
            self.addCleanup(lambda: root.exists() and root.chmod(0o700))

        root = self.finish_with_a_broken_root(lock)
        self.assertTrue(root.is_dir())
        root.chmod(0o700)
        self.assertIn("it could not be removed", self.output())
        self.assertFalse(any(alive(pid) for pid in self.calls("core")))

    def test_a_deleted_root_does_not_hold_the_lane(self):
        self.finish_with_a_broken_root(shutil.rmtree)
        self.assertEqual(self.calls("stop"), [])

    def test_the_keeper_holds_no_output_of_a_killed_lane(self):
        (self.dir / "start-delay").write_text("3")
        self.start(self.script, *self.args)
        self.until(lambda: self.calls("core"))
        holders = subprocess.run(
            ["lsof", "-t", str(self.dir / "out")], capture_output=True, text=True
        ).stdout.split()
        keepers = [p for p in holders if "/keeper.py" in subprocess.run(
            ["ps", "-o", "command=", "-p", p], capture_output=True, text=True).stdout]
        self.assertIn(str(self.lane.pid), holders)
        self.assertEqual(keepers, [])
        os.killpg(self.lane.pid, signal.SIGKILL)
        self.lane.wait()
        self.assert_clean()


class LauncherInterruptTest(InterruptTest):
    """The same, for the plugin-kind test's launcher."""

    script, args = LAUNCHER, ()


class SafetyTest(unittest.TestCase):
    """What the keeper and tools/app-copy delete and reach."""

    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="keeper-test.", dir="/tmp"))
        self.addCleanup(shutil.rmtree, self.dir, True)

    def test_a_delete_looks_again_before_each_try(self):
        folder, aside = self.dir / "root", self.dir / "aside"
        folder.mkdir()

        def fails_and_is_replaced(path, **_):
            os.rename(path, aside)
            folder.mkdir()
            (folder / "kept").write_text("somebody else's")

        with mock.patch.object(shutil, "rmtree", side_effect=fails_and_is_replaced) as rmtree:
            self.assertFalse(keeper.remove(str(folder), keeper.identity(folder)))
        self.assertEqual(rmtree.call_count, 1)
        self.assertTrue((folder / "kept").exists())
        self.assertTrue(keeper.remove(str(folder), keeper.identity(folder)))
        self.assertFalse(folder.exists())

    def test_only_its_own_socket_is_reached(self):
        root, other = self.dir / "root", self.dir / "other"
        for folder in (root, other):
            folder.mkdir()
        noted = keeper.identity(root)
        with socket.socket(socket.AF_UNIX) as own, socket.socket(socket.AF_UNIX) as foreign:
            own.bind(str(root / "own"))
            foreign.bind(str(other / "foreign"))
            for listener in (own, foreign):
                listener.listen()
            foreign.setblocking(False)
            keeper.connect(str(root / "own"), str(root), noted, 5, keeper.identity(root / "own")).close()
            os.symlink(other, root / "folder")
            os.symlink(other / "foreign", root / "link")
            os.link(other / "foreign", root / "second-name")
            for name in ("folder/foreign", "link", "second-name", "../other/foreign", "nothing", "folder"):
                with self.subTest(name), self.assertRaises(ConnectionError):
                    keeper.connect(str(root / name), str(root), noted, 5)
            with self.assertRaises(ConnectionError):
                keeper.connect(str(root / "own"), str(root), noted, 5, keeper.identity(other / "foreign"))
            with self.assertRaises(ConnectionError):
                keeper.connect(str(root / "own"), str(root), keeper.identity(other), 5)
            self.assertRaises(BlockingIOError, foreign.accept)

    def test_a_peer_that_never_stops_talking_holds_nobody(self):
        for text, limit, error in ((b"{}\n", 0.3, TimeoutError), (b"x" * 65536, 20, ValueError)):
            ours, theirs = socket.socketpair()
            with ours, theirs:
                stop = threading.Event()

                def talk(theirs=theirs, text=text, stop=stop):
                    try:
                        while not stop.is_set():
                            theirs.sendall(text)
                            time.sleep(0.001)
                    except OSError:
                        pass

                talks = threading.Thread(target=talk)
                talks.start()
                began = time.monotonic()
                with self.assertRaises(error):
                    keeper.ask(ours, "server.status", limit)
                self.assertLess(time.monotonic() - began, 15)
                stop.set()
                ours.close()
                talks.join()


class StopLimitTest(LaneTest):
    def test_the_wait_for_the_keeper_has_a_limit(self):
        script = self.dir / "lane.sh"
        # A process that keeps descriptor 9 open stands for a test binary nobody could stop.
        script.write_text(r"""
set -eu
. "$1/tools/herdr-core-lane.sh"
trap 'exit 130' INT
trap 'exit 143' TERM
LANE_HC=$COMBINE_HC_BIN
LANE_ROOT=$(mktemp -d /tmp/chc.XXXXXX)
LANE_SESSION=c$(lane_root_suffix "$LANE_ROOT")
LANE_SOCKET=$(lane_expected_socket "$LANE_ROOT" "$LANE_SESSION")
mkdir -m 700 "$LANE_ROOT/run"
lane_keeper_start "$1" "$2" ""
[ -n "$lane_pin" ]
/bin/sleep 600 &
echo $! >"$3/binary.pid"
if lane_keeper_stop 2; then exit 0; else exit 7; fi
""")
        self.start(script, str(REPO), sys.executable, str(self.dir))
        self.assertEqual(self.ended(), 7, self.output())
        self.assertIn("has not finished", self.output())
        (root,) = self.roots()
        self.assertTrue(root.is_dir())
        self.assertEqual(self.calls("stop"), [])
        os.kill(self.binary_pid(), signal.SIGTERM)
        self.assert_clean()


if __name__ == "__main__":
    unittest.main()
