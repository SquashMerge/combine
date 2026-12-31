"""Tests a private copy's walls with the real `combined`, `combine` and herdr-core behind them.

    sh tools/verify-app-copy

That builds what this needs. The core is the copy's own, in a root of its own; the keeper checks its id,
stops it and removes the root. In the app's place is a stand-in so far, so nothing is shown.
"""

import json
import os
import pty
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import app_copy  # noqa: E402
import build  # noqa: E402
import pack  # noqa: E402
import walls  # noqa: E402

HC = os.environ.get("COMBINE_HC_BIN") or shutil.which("hc")
# What an agent in the copy says to `combine mcp`.
TALK = [
    {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}},
    {"method": "notifications/initialized"},
    {"id": 2, "method": "tools/call", "params": {"name": "list_panels", "arguments": {}}},
]


class RealTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="app-copy-real."))
        self.addCleanup(shutil.rmtree, self.dir, True)
        self.state = str(self.dir / "state")
        said = app_copy.start(self.plan, self.state)
        self.assertEqual(said["state"], "ready", said)
        self.copy, self.root = said["copy"], Path(os.path.realpath(said["root"]))
        self.addCleanup(self.stop)

    def stop(self):
        self.assertEqual(app_copy.stop(self.copy, self.state)["state"], "ended")

    def plan(self, root, number):
        parts = Path(os.path.realpath(root), "parts")
        parts.mkdir()
        shutil.copy(HERE / "standin.py", parts)
        app = parts / "app"
        app.write_text("#!/bin/sh\nexec %s -I -B %s/standin.py app %s %s/drive.sock\n" % (walls.PYTHON, parts, parts, parts.parent))
        app.chmod(0o755)
        with build.finished() as (built, _):
            return pack.plan(root, number, {**built, "app": str(app), "hc": HC})

    def hc(self, *args):
        # Another session and socket in the environment change nothing.
        env = {"PATH": "/usr/bin:/bin", "HC_SESSION": "none", "HC_SOCKET": "/tmp/none.sock"}
        done = subprocess.run([str(self.root / "hc"), *args], env=env, cwd=self.root / "project", capture_output=True, text=True, timeout=30)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout

    def in_terminal(self, name, script):
        """What a script in a terminal of the copy's core prints."""
        out = self.root / "project" / (name + ".out")
        (self.root / "project" / (name + ".sh")).write_text("(%s) >%s.part 2>&1; mv %s.part %s\n" % (script, out, out, out))
        self.hc("run", "--bg", "--name", name, "/bin/sh", str(self.root / "project" / (name + ".sh")))
        end = time.monotonic() + 40
        while not out.exists():
            self.assertLess(time.monotonic(), end, "no answer from the terminal")
            time.sleep(0.05)
        return out.read_text()

    def test_the_real_parts_work_behind_the_walls(self):
        status = json.loads(self.hc("server", "status", "--json"))
        self.assertEqual(status["core"]["id"], (self.root / "pin").read_text().strip())

        # A terminal has the core's wall.
        folder = self.root / "project/tries"
        folder.mkdir()
        shutil.copy(HERE / "tries.py", folder)
        (folder / "hc").write_text("#!/bin/sh\n")
        (folder / "hc").chmod(0o755)
        ours, theirs = pty.openpty()
        listeners = [socket.create_server((at, 0), family=of) for at, of in (("127.0.0.1", socket.AF_INET), ("::1", socket.AF_INET6))]
        try:
            given = {
                "folder": str(folder), "outside": walls.outside(self.state), "home": walls.home(), "temporary": walls.temporary(),
                "process": os.getpid(), "terminal": os.ttyname(theirs), "wall": walls.CORE,
                "ports": [listener.getsockname()[1] for listener in listeners],
            }
            (folder / "given").write_text(json.dumps(given))
            said = self.in_terminal("tries", '%s -I -B %s/tries.py "$(cat %s/given)"' % (walls.PYTHON, folder, folder))
        finally:
            for listener in listeners:
                listener.close()
            os.close(ours)
            os.close(theirs)
        # Before that Apple's python3 says that it can't write its cache.
        self.assertEqual(walls.wrong_in(said.splitlines()[-1], given), [], said)

        # An agent there reaches the copy's daemon, which asks this core who that is.
        (self.root / "project/talk").write_text("".join(json.dumps({"jsonrpc": "2.0", **line}) + "\n" for line in TALK))
        said = self.in_terminal("agent", "(cat %s/project/talk; sleep 5) | %s/combine mcp --socket %s/daemon/wire.sock" % ((self.root,) * 3))
        answers = {}
        for answer in map(json.loads, filter(lambda line: line.startswith("{"), said.splitlines())):
            answers[answer.get("id")] = answer
        self.assertIn("result", answers.get(2, {}), said)
        self.assertFalse(answers[2]["result"].get("isError"), said)

        root = str(self.root)[len("/private"):]
        self.stop()
        self.assertFalse(self.root.exists())
        self.assertFalse(app_copy.uses(root))


if __name__ == "__main__":
    unittest.main(verbosity=2, warnings="ignore")
