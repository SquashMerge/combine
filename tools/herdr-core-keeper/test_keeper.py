"""Tests for the herdr-core lane's cleanup, with a stand-in `hc`, core, cargo and test binary.

    python3 -I -B tools/herdr-core-keeper/test_keeper.py

They run the two lane scripts themselves (tools/verify-herdr-core and run-with-core.sh) and
interrupt them the ways that used to leave a private core behind. No real `hc` or core runs, and
every signal goes to a process or group these tests started.
"""

import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
VERIFY = REPO / "tools" / "verify-herdr-core"
LAUNCHER = REPO / "crates/combined/tests/m4_plugin_kind/run-with-core.sh"
DEFAULT = "4bcff4a58f4d97d505396e5a43a807e6"

# `hc server start|status|stop` for one session. The core is a detached process holding the
# lane's socket, as launchd's is: no signal to the lane reaches it. Files beside the script steer
# it: start-delay (seconds before the core is up), next-id (what a status answers).
HC = r'''#!@PYTHON@ -I
import json, os, socket, subprocess, sys, time
here = os.path.dirname(os.path.abspath(__file__))
def read(name, default=""):
    try:
        with open(os.path.join(here, name)) as file:
            return file.read().strip()
    except FileNotFoundError:
        return default
def log(text):
    with open(os.path.join(here, "calls.log"), "a") as file:
        file.write(text + "\n")
path = os.path.join(os.environ["XDG_RUNTIME_DIR"], "herdr-core", os.environ["HC_SESSION"] + ".sock")
if sys.argv[1] == "core":
    os.makedirs(os.path.dirname(path), exist_ok=True)
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(path)
    listener.listen()
    while True:
        client, _ = listener.accept()
        if client.recv(16) == b"stop":
            os.unlink(path)
            client.sendall(b"ok")
            sys.exit(0)
        client.close()
def ask(word):
    client = socket.socket(socket.AF_UNIX)
    client.connect(path)
    client.sendall(word)
    return client.recv(16)
word = sys.argv[2]
log("%s %s" % (word, path))
if word == "start":
    core = subprocess.Popen([sys.executable, "-I", os.path.abspath(__file__), "core"],
        start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    log("core %d" % core.pid)
    time.sleep(float(read("start-delay", "0")))
    while not os.path.exists(path):
        time.sleep(0.02)
    print("{}")
elif word == "status":
    ask(b"status")
    print(json.dumps({"core": {"id": read("next-id", "a" * 32)}}))
elif word == "stop":
    ask(b"stop")
    print(json.dumps({"stopped": True}))
'''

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
        self.dir = Path(tempfile.mkdtemp(prefix="keeper-test."))
        self.addCleanup(shutil.rmtree, self.dir, True)
        for name, text in (("hc", HC), ("cargo", CARGO), ("test-binary", BINARY)):
            path = self.dir / name
            path.write_text(text.replace("@PYTHON@", sys.executable))
            path.chmod(0o755)
        (self.dir / "binary-sleep").write_text("60")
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

    def until(self, what, seconds=20):
        deadline = time.monotonic() + seconds
        while not what():
            self.assertLess(time.monotonic(), deadline, "gave up waiting\n" + self.output())
            time.sleep(0.02)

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
        self.until(lambda: "kept %s" % root in self.output())
        self.assertIn("kept %s" % root, (root / "keeper.log").read_text())
        self.assertEqual(self.calls("stop"), [])
        self.assertTrue(all(alive(pid) for pid in self.calls("core")))



class InterruptTest(LaneTest):
    script, args = VERIFY, ("one_case",)

    def test_a_finished_run_stops_its_core(self):
        (self.dir / "binary-sleep").write_text("0")
        self.start(self.script, *self.args)
        self.lane.wait(timeout=30)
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
                self.lane.wait(timeout=30)
                self.assertNotEqual(self.lane.returncode, 0)
                self.assert_clean()
                self.assertIsNone(self.binary_pid())

    def test_group_term_during_the_run(self):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        os.killpg(self.lane.pid, signal.SIGTERM)
        self.assertEqual(self.lane.wait(timeout=30), 143, self.output())
        self.assert_clean()

    def test_a_core_with_another_id_is_never_stopped(self):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        (self.dir / "next-id").write_text("b" * 32)
        os.killpg(self.lane.pid, signal.SIGKILL)
        self.lane.wait()
        self.assert_kept()

    def test_a_default_core_is_never_pinned_or_stopped(self):
        (self.dir / "next-id").write_text(DEFAULT)
        self.start(self.script, *self.args)
        self.assertNotEqual(self.lane.wait(timeout=30), 0)
        self.assert_kept()
        self.assertIsNone(self.binary_pid())

    def test_the_keeper_waits_for_a_binary_the_lane_left_behind(self):
        self.start(self.script, *self.args)
        self.until(self.binary_pid)
        os.kill(self.lane.pid, signal.SIGKILL)  # The script alone: its test binary lives on.
        self.lane.wait()
        self.until(lambda: "the lane is gone" in self.output())
        time.sleep(1)
        self.assertEqual(self.calls("stop"), [])
        os.kill(self.binary_pid(), signal.SIGTERM)
        self.assert_clean()


class LauncherInterruptTest(InterruptTest):
    """The same, for the plugin-kind test's launcher."""

    script, args = LAUNCHER, ()


if __name__ == "__main__":
    unittest.main()
