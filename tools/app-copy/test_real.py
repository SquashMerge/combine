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
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import agent  # noqa: E402
import app_copy  # noqa: E402
import keeper  # noqa: E402
import own  # noqa: E402
import slots  # noqa: E402
import steps  # noqa: E402
import supervisor  # noqa: E402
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

    # As an agent would use it.

    def until(self, what, why, seconds=20):
        end = time.monotonic() + seconds
        while not (found := what()):
            if time.monotonic() >= end:
                self.fail("%s\n%s" % (why, json.dumps(self.read(), ensure_ascii=False)[:6000]))
            time.sleep(0.1)
        return found

    def controls(self, name):
        return [control for control in self.read()["controls"] if control["name"] == name]

    def screen(self, name):
        return next(terminal["text"] for terminal in self.read()["terminals"] if terminal["name"] == name)

    def test_the_five_flows(self):
        """Combine calls a terminal by its program, whatever its name in herdr-core is."""
        self.start(stand_ins=["agent-asks"])
        question = agent.QUESTION

        with self.subTest("the palette opens a terminal"):
            self.assertEqual(self.controls("Terminal"), [])
            self.act({"do": "key", "key": "Meta+k"}, {"do": "type", "text": "zsh"}, {"do": "wait", "text": "/bin/zsh"}, {"do": "key", "key": "Enter"})
            self.until(lambda: self.controls("Terminal"), "no terminal is open")
            self.assertEqual(self.controls("Search spaces, terminals and panels"), [])

        with self.subTest("a command in it"):
            place = self.controls("Terminal")[0]
            self.act(
                {"do": "click", "x": place["x"] + 100, "y": place["y"] + 100}, {"do": "type", "text": "echo it-is-$((6*7))"}, {"do": "key", "key": "Enter"},
            )
            self.until(lambda: "\nit-is-42\n" in self.screen("shell"), "the command didn't run")

        with self.subTest("a menu renames it"):
            self.act({"do": "click", "on": "Actions: zsh"}, {"do": "click", "on": "Rename…"})
            self.until(lambda: self.controls("Terminal name"), "there is no field for its name")
            self.act({"do": "type", "text": "renamed", "clear": True}, {"do": "key", "key": "Enter"})
            self.until(lambda: self.controls("Actions: renamed") and not self.controls("Actions: zsh"), "it has its old name")

        with self.subTest("an agent's question is answered"):
            self.until(lambda: question in self.read()["text"], "the question isn't there", 40)
            self.act({"do": "click", "on": question})
            self.until(lambda: "antigravity, idle" in self.read()["text"], "Combine doesn't know who asks")
            self.act({"do": "type", "text": "a dark red", "on": "Your answer to: " + question}, {"do": "click", "on": "Send answer"})
            self.until(lambda: "a dark red" in self.screen("agent-asks"), "the agent didn't get it")
            self.act({"do": "key", "key": "Escape"})

        with self.subTest("a tile is split and closed"):
            self.act({"do": "click", "on": "Split right"})
            self.until(lambda: self.controls("Cancel"), "it doesn't ask what to add")
            self.act({"do": "click", "on": "Cancel"})
            tiles = self.until(lambda: len(it := self.controls("Close tile")) == 2 and it, "there is no second tile")
            self.act({"do": "click", "control": max(tiles, key=lambda it: it["x"])["control"]})
            self.until(lambda: len(self.controls("Close tile")) == 1, "the second tile is still there")
        self.stop()

    # What ends by itself.

    def programs(self):
        """The processes of the copy by name, and WebKit's for it, which macOS counts under its app."""
        found = app_copy.ask(slots.find(self.state, self.copy)[1], "about", 10)["processes"]
        root, known = str(self.root), keeper.identity(self.root)
        found["daemon"] = supervisor.listens(root + "/daemon/wire.sock", root, known)
        status = json.loads(self.hc("server", "status", "--json"))
        self.assertEqual(status["core"]["id"], (self.root / "pin").read_text().strip())
        found["core"] = status["pid"]
        of_all = subprocess.run(["/bin/ps", "-axo", "pid="], capture_output=True, text=True).stdout.split()
        helpers = [int(pid) for pid in of_all if int(pid) != found["app"] and own.responsible(int(pid)) == found["app"]]
        self.assertGreater(len(helpers), 1)
        return found, helpers

    def test_a_kill_leaves_nothing(self):
        for what in ("app", "supervisor", "daemon", "core"):
            for in_step in (False, True):
                with self.subTest(what, in_step=in_step):
                    self.start()
                    programs, helpers = self.programs()
                    said = {}
                    step = threading.Thread(target=lambda said=said: said.update(app_copy.act(self.copy, self.state, [{"type": "wait", "ms": 20000, "text": "never there"}])))
                    if in_step:
                        step.start()
                        time.sleep(1)
                    os.kill(programs[what], signal.SIGKILL)
                    self.nothing_is_left([*programs.values(), *helpers])
                    if in_step:
                        step.join()
                        self.assertIn(said["state"], ("ending", "ended"), said)
                        # Nobody is left to say why, or to keep the logs, when the supervisor is killed.
                        self.assertEqual("why" in said, what != "supervisor", said)
                        self.assertEqual(os.path.exists(os.path.join(self.state, self.copy, "why")), what != "supervisor")

    def nothing_is_left(self, processes, seconds=120):
        end = time.monotonic() + seconds

        def left():
            there = subprocess.run(["/bin/ps", "-o", "pid=,command=", "-p", ",".join(map(str, processes))], capture_output=True, text=True).stdout
            return slots.find(self.state, self.copy) is not None or self.root.exists() or there

        while it := left():
            self.assertLess(time.monotonic(), end, "left: %s\n%s" % (it, app_copy.listed(self.state)))
            time.sleep(0.1)
        self.assertFalse(app_copy.uses(str(self.root)[len("/private"):]))

    def test_it_outlives_the_shell_that_started_it(self):
        home = self.dir / "home"
        home.mkdir()
        self.state = str(home / ".local/state/combine/app-copy")
        out = self.dir / "said"
        run = "%s -I -B %s start >%s.part; mv %s.part %s; sleep 300" % (sys.executable, HERE / "app_copy.py", out, out, out)
        shell = subprocess.Popen(["/bin/sh", "-c", run], env={**os.environ, "HOME": str(home)}, start_new_session=True)
        try:
            while not out.exists():
                self.assertIsNone(shell.poll())
                time.sleep(0.1)
            said = json.loads(out.read_text())
            self.assertEqual(said["state"], "ready", said)
            self.copy, self.root = said["copy"], Path(os.path.realpath(said["root"]))
            self.addCleanup(app_copy.stop, self.copy, self.state)
        finally:
            os.killpg(shell.pid, signal.SIGKILL)
            shell.wait()
        self.assertIn("project", self.read()["text"].split("\n"))
        self.stop()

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
