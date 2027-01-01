"""Tests private copies of the real app, with the real `combined`, `combine` and herdr-core.

    sh tools/verify-app-copy [CASE...]

That builds what this needs. The core is the copy's own, in a root of its own; the keeper checks its id,
stops it and removes the root. The app's window is off every screen, but it needs the account logged in at
the screen.
"""

import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import app_copy  # noqa: E402
import slots  # noqa: E402
import steps  # noqa: E402
import walls  # noqa: E402

STARTS = 20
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

    def start(self, **looks):
        said = app_copy.start_app(self.state, **looks)
        self.assertEqual(said["state"], "ready", "%s\n%s" % (said, self.logs(said)))
        self.copy, self.root = said["copy"], Path(os.path.realpath(said["root"]))
        self.addCleanup(app_copy.stop, self.copy, self.state)
        return said

    def logs(self, said):
        """The ends of the logs of a copy that ended by itself. This test's folder goes, and they with it."""
        kept = Path(self.state, said.get("copy", "none"))
        return "\n".join("== %s\n%s" % (log.name, log.read_text(errors="replace")[-3000:]) for log in sorted(kept.glob("*.log")))

    def stop(self):
        """Ends it, and nothing of it is left."""
        self.assertEqual(app_copy.stop(self.copy, self.state)["state"], "ended")
        self.assertFalse(self.root.exists())
        self.assertFalse(app_copy.uses(str(self.root)[len("/private"):]))

    def read(self, **how):
        said = app_copy.read(self.copy, self.state, **how)
        self.assertNotIn("problem", said)
        self.assertIn("from_app", said)
        return said["from_app"]

    def act(self, *asked):
        said = app_copy.act(self.copy, self.state, steps.steps(list(asked)))
        self.assertEqual((said.get("problem"), said.get("steps_done")), (None, len(asked)), said)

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

    def test_the_app_is_read_and_used(self):
        said = self.start(size="1000x700", scheme="light")
        self.assertRegex(said["commit"], "^[0-9a-f]{40}$")
        shown = self.read()
        self.assertIn("project", shown["text"].split("\n"))
        self.assertEqual(shown["width"], 1000)
        (terminal,) = shown["terminals"]
        self.assertEqual(terminal["name"], "shell")
        self.assertIn("combine-shell-ready", terminal["text"])
        self.act({"do": "key", "key": "Meta+k"}, {"do": "type", "text": "shell"})
        self.assertIn("Search spaces, terminals and panels", json.dumps(self.read()["controls"]))
        self.act({"do": "key", "key": "Escape"})
        # None of its programs has a connection to anywhere but by its own sockets.
        mine = app_copy.ask(slots.find(self.state, self.copy)[1], "about", 10)["processes"]
        internet = subprocess.run(
            ["/usr/sbin/lsof", "-nP", "-a", "-i", "-p", ",".join(map(str, mine.values()))], capture_output=True, text=True,
        )
        self.assertEqual(internet.stdout, "")
        self.stop()
        self.assertEqual(app_copy.read(self.copy, self.state)["state"], "ended")

    def test_it_starts_every_time(self):
        """Once in about 70 starts of the trial the app was never ready, and nothing said why."""
        took, waited = [], []
        for _ in range(STARTS):
            began = time.monotonic()
            self.start()
            took.append(round(time.monotonic() - began, 1))
            waited.append(app_copy.ask(slots.find(self.state, self.copy)[1], "about", 10)["waited_for_page_test"])
            self.stop()
        print("%d starts, in seconds: %s\nof that only for the page's tries: %s" % (STARTS, took, waited), file=sys.stderr)

    def test_the_real_parts_work_behind_the_walls(self):
        self.start()
        status = json.loads(self.hc("server", "status", "--json"))
        self.assertEqual(status["core"]["id"], (self.root / "pin").read_text().strip())

        # A terminal has the core's wall.
        folder = self.root / "project/tries"
        folder.mkdir()
        shutil.copy(HERE / "tries.py", folder)
        (folder / "hc").write_text("#!/bin/sh\n")
        (folder / "hc").chmod(0o755)
        ours, theirs = pty.openpty()
        decoy = walls.Decoy()
        try:
            given = {
                "folder": str(folder), "outside": walls.outside(self.state), "home": walls.home(), "temporary": walls.temporary(),
                "process": os.getpid(), "terminal": os.ttyname(theirs), "wall": walls.CORE,
                "port": decoy.port,
            }
            (folder / "given").write_text(json.dumps(given))
            said = self.in_terminal("tries", '%s -I -B %s/tries.py "$(cat %s/given)"' % (walls.PYTHON, folder, folder))
        finally:
            decoy.close()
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

        self.stop()


if __name__ == "__main__":
    unittest.main(verbosity=2, warnings="ignore")
