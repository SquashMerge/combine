"""Tests private copies of the real app, with the real `combined`, `combine` and herdr-core.

    sh tools/verify-app-copy [CASE...]

That builds what this needs. The core is the copy's own, in a root of its own; the keeper checks its id,
stops it and removes the root. The app's window is off every screen, but it needs the account logged in at
the screen.
"""

import json
import os
import pty
import re
import shutil
import signal
import struct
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
        programs = self.programs()
        counted = self.counted(programs)
        self.assertEqual(app_copy.stop(self.copy, self.state)["state"], "ended")
        self.assertFalse(self.root.exists())
        # WebKit's may take a moment more.
        self.nothing_is_left(programs, counted, 20)

    def taken(self):
        """The files of taken slots, also of those nobody can read."""
        return [name for name in os.listdir(self.state) if name.startswith("slot-") or name.endswith(".held")]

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

    def open_terminal(self):
        self.act({"do": "key", "key": "Meta+k"}, {"do": "type", "text": "zsh"}, {"do": "wait", "text": "/bin/zsh"}, {"do": "key", "key": "Enter"})
        self.until(lambda: self.controls("Terminal"), "no terminal is open")

    def a_command(self, text):
        """The steps that run one in the open terminal."""
        place = self.controls("Terminal")[0]
        return {"do": "click", "x": place["x"] + 100, "y": place["y"] + 100}, {"do": "type", "text": text}, {"do": "key", "key": "Enter"}

    def test_the_five_flows(self):
        """Combine calls a terminal by its program, whatever its name in herdr-core is."""
        self.start(stand_ins=["agent-asks"])
        question = agent.QUESTION

        with self.subTest("the palette opens a terminal"):
            self.assertEqual(self.controls("Terminal"), [])
            self.open_terminal()
            self.assertEqual(self.controls("Search spaces, terminals and panels"), [])

        with self.subTest("a command in it"):
            self.act(*self.a_command("echo it-is-$((6*7))"))
            self.until(lambda: "\nit-is-42\n" in self.screen("shell"), "the command didn't run")

        with self.subTest("a menu renames it"):
            self.until(lambda: self.controls("Actions: zsh"), "its row has no menu")
            self.act({"do": "click", "on": "Actions: zsh"}, {"do": "wait", "text": "Rename…"}, {"do": "click", "on": "Rename…"})
            self.until(lambda: self.controls("Terminal name"), "there is no field for its name")
            self.act({"do": "type", "text": "renamed", "clear": True}, {"do": "key", "key": "Enter"})
            self.until(lambda: self.controls("Actions: renamed") and not self.controls("Actions: zsh"), "it has its old name")

        with self.subTest("an agent's question is answered"):
            self.until(lambda: question in self.read()["text"], "the question isn't there", 40)
            self.act({"do": "click", "on": question})
            self.until(lambda: "antigravity, idle" in self.read()["text"], "Combine doesn't know who asks")
            self.act({"do": "type", "text": "a dark red", "on": "Your answer to: " + question}, {"do": "click", "on": "Send answer"})
            # Its own words, since a terminal shows what is typed also when nobody reads it.
            self.until(lambda: "\ngot: a dark red\n" in self.screen("agent-asks") + "\n", "the agent didn't get it")
            self.until(lambda: "Sent to antigravity" in self.read()["text"], "the item doesn't say that it was sent")
            self.act({"do": "key", "key": "Escape"})
            self.until(lambda: self.controls("▸ In progress (1)") and "waiting for you in project" not in self.read()["text"], "it still waits")

        with self.subTest("a tile is split and closed"):
            (old,) = self.controls("Close tile")
            self.act({"do": "click", "on": "Split right"})
            self.until(lambda: self.controls("Cancel"), "it doesn't ask what to add")
            self.act({"do": "click", "on": "Cancel"})
            tiles = self.until(lambda: len(it := self.controls("Close tile")) == 2 and it, "there is no second tile")
            left, right = sorted(tiles, key=lambda it: it["x"])
            self.assertEqual((left["y"], right["y"], right["x"]), (old["y"], old["y"], old["x"]))
            # The terminal is in the left one, and the right one has nothing.
            self.assertLess(self.controls("Terminal")[0]["x"], left["x"])
            self.assertLess(self.controls("Active: renamed")[0]["x"], left["x"])
            self.assertIn("No panels", self.read()["text"])
            self.act({"do": "click", "control": right["control"]})
            (last,) = self.until(lambda: len(it := self.controls("Close tile")) == 1 and it, "the second tile is still there")
            self.assertEqual((last["x"], last["y"]), (old["x"], old["y"]))
            self.assertNotIn("No panels", self.read()["text"])
            self.assertTrue(self.controls("Active: renamed"))
            self.act(*self.a_command("echo still-$((6*8))"))
            self.until(lambda: "\nstill-48\n" in self.screen("shell"), "the first tile's terminal takes no command")
        self.stop()

    def picture(self, name):
        """One of the whole window, kept for a look by eye where APP_COPY_PICTURES names a folder."""
        said = app_copy.picture(self.copy, self.state)
        self.assertEqual(app_copy.exit_code(said, "picture"), 0, said)
        shown = self.read()
        size = shown["width"], shown["height"]
        self.assertEqual((said["from_app"]["width"], said["from_app"]["height"]), size)
        # What the file itself has, whatever the answer says.
        ask = ["/usr/bin/sips", "-g", "format", "-g", "pixelWidth", "-g", "pixelHeight", said["picture"]]
        facts = dict(re.findall(r"^  (\w+): (\w+)$", subprocess.run(ask, check=True, capture_output=True, text=True).stdout, re.M))
        self.assertEqual(facts, {"format": "jpeg", "pixelWidth": str(size[0]), "pixelHeight": str(size[1])})
        keep = os.environ.get("APP_COPY_PICTURES")
        if keep:
            shutil.copy(said["picture"], os.path.join(keep, name + ".jpg"))
        return said["picture"]

    def colors(self, picture, points):
        """The colour of a picture at each point: (red, green, blue)."""
        plain = self.dir / "plain.bmp"
        subprocess.run(["/usr/bin/sips", "-s", "format", "bmp", picture, "--out", str(plain)], check=True, capture_output=True)
        data = plain.read_bytes()
        start, (width, height), depth = struct.unpack_from("<I", data, 10)[0], struct.unpack_from("<ii", data, 18), struct.unpack_from("<H", data, 28)[0]
        row = (width * depth + 31) // 32 * 4
        found = []
        for x, y in points:
            # From the lowest row up, unless the height is negative.
            at = start + (y if height < 0 else height - 1 - y) * row + x * depth // 8
            blue, green, red = data[at:at + 3]
            found.append((red, green, blue))
        return found

    def test_a_web_page_and_what_lies_over_it(self):
        self.start(stand_ins=["web-page"], scheme="light")
        self.act({"do": "click", "on": "project"})
        page = "Stand-in page"
        self.until(lambda: "from_app" in (said := app_copy.read(self.copy, self.state, page=page)) and "problem" not in said, "it isn't shown", 40)
        said = app_copy.act(self.copy, self.state, steps.steps([{"do": "click", "on": "Press"}]), page)
        self.assertEqual(app_copy.exit_code(said, "act"), 0, said)
        self.assertIn("pressed", self.read(page=page)["text"].split("\n"))

        def is_red(color):
            # Also where the palette dims it.
            return color[0] > 60 and color[0] > 2 * max(color[1:])

        # Two points of the page: under the palette, and beside it.
        shown = self.read()
        points = (shown["width"] // 2 + 150, 140), (shown["width"] - 40, shown["height"] - 120)
        alone = self.colors(self.picture("page"), points)
        self.assertEqual([is_red(color) for color in alone], [True, True], alone)
        self.act({"do": "key", "key": "Meta+k"})
        self.until(lambda: self.controls("Search spaces, terminals and panels"), "no palette")
        # The page goes under it only once the app has heard of it.
        end = time.monotonic() + 20
        while is_red((covered := self.colors(self.picture("page-under-the-palette"), points))[0]) and time.monotonic() < end:
            time.sleep(0.1)
        self.assertEqual([is_red(color) for color in covered], [False, True], covered)
        self.act({"do": "key", "key": "Escape"})
        self.stop()

    def test_panels_of_a_stand_in(self):
        self.start(stand_ins=["diagram", "records"])
        self.act({"do": "click", "on": "project"})
        self.until(lambda: {"row one", "row two"} <= set(self.read()["text"].split("\n")), "no records", 40)
        self.picture("records")
        # The diagram's words are there already, behind that window.
        self.act({"do": "click", "on": "Close"})
        self.until(lambda: "row one" not in self.read()["text"], "the records stay")
        self.until(lambda: {"Begin", "End"} <= set(self.read()["text"].split("\n")), "no diagram", 40)
        self.picture("diagram")
        self.stop()

    def test_two_copies_share_nothing(self):
        """Each is used while the other is there, and the end of one is none of the other's."""
        self.start(size="1100x700", scheme="light")
        one = self.copy, self.root
        self.start(size="1000x760", scheme="dark")
        other = self.copy, self.root
        third = app_copy.start_app(self.state)
        self.assertEqual(third["state"], "busy", third)
        self.assertIn(one[0], json.dumps(third))
        for (self.copy, self.root), word in ((one, "first"), (other, "second")):
            self.open_terminal()
            self.act(*self.a_command("echo %s-$((6*7))" % word))
            self.until(lambda word=word: "\n%s-42\n" % word in self.screen("shell"), "the command didn't run")
        # Each has only its own, and a picture is of the one it is asked of.
        for (self.copy, self.root), word, others, width in ((one, "first", "second", 1100), (other, "second", "first", 1000)):
            screen = self.screen("shell")
            self.assertIn("\n%s-42\n" % word, screen)
            self.assertNotIn(others, screen)
            picture = self.picture("copy-" + word)
            self.assertEqual(Path(os.path.realpath(picture)).parent, self.root / "pictures")
            self.assertEqual(self.read()["width"], width)
        # A crash of one leaves the other, and a new one takes the free slot. The old name reaches none.
        self.copy, self.root = one
        programs = self.programs()
        counted = self.counted(programs)
        os.kill(programs["app"], signal.SIGKILL)
        end = time.monotonic() + 120
        while slots.find(self.state, one[0]) is not None:
            self.assertLess(time.monotonic(), end, "its slot stays")
            time.sleep(0.1)
        # WebKit's may take a moment more.
        end = time.monotonic() + 20
        while left := counted & self.all_running():
            self.assertLess(time.monotonic(), end, left)
            time.sleep(0.1)
        self.copy, self.root = other
        self.act(*self.a_command("echo still-$((6*7))"))
        self.until(lambda: "\nstill-42\n" in self.screen("shell"), "the other one went too")
        self.start()
        new = self.copy, self.root
        self.assertEqual(app_copy.stop(one[0], self.state)["state"], "ended")
        self.assertEqual(app_copy.act(one[0], self.state, [{"type": "wait", "ms": 1}])["state"], "ended")
        for self.copy, self.root in (new, other):
            self.assertIn("project", self.read()["text"].split("\n"))
        for self.copy, self.root in (new, other):
            self.assertEqual(app_copy.stop(self.copy, self.state)["state"], "ended")
            self.assertFalse(self.root.exists())
        self.assertEqual(self.taken(), [])

    # What ends by itself.

    def programs(self):
        """The processes of the copy by name."""
        found = app_copy.ask(slots.find(self.state, self.copy)[1], "about", 10)["processes"]
        root, known = str(self.root), keeper.identity(self.root)
        found["daemon"] = supervisor.listens(root + "/daemon/wire.sock", root, known)
        status = json.loads(self.hc("server", "status", "--json"))
        self.assertEqual(status["core"]["id"], (self.root / "pin").read_text().strip())
        found["core"] = status["pid"]
        for number, holder in enumerate(status["holders"]):
            found["holder %d" % number] = holder["pid"]
        return found

    def counted(self, programs):
        """What macOS counts under the programs of the copy, by ID and start: WebKit's processes, and what
        runs in the terminals. Nothing else says whose those are."""
        of_ours = set(programs.values())
        return {one for one in self.all_running() if one[0] not in of_ours and own.responsible(one[0]) in of_ours}

    def all_running(self):
        listed = subprocess.run(["/bin/ps", "-axo", "pid=,lstart="], capture_output=True, text=True).stdout.splitlines()
        return {(int(pid), started.strip()) for pid, started in (line.split(None, 1) for line in listed)}

    WHY = {"app": "the app ended by itself (-9)", "daemon": "its daemon ended by itself", "core": "its herdr-core is gone"}

    def test_a_kill_leaves_nothing(self):
        for what in ("app", "supervisor", "daemon", "core"):
            for in_step in (False, True):
                with self.subTest(what, in_step=in_step):
                    self.start()
                    programs, said = self.programs(), {}
                    if in_step:
                        step = self.a_long_step(said)
                    counted = self.counted(programs)
                    shell = json.loads(self.hc("get", "shell", "--json"))["pid"]
                    self.assertIn(shell, [pid for pid, _ in counted])
                    self.assertGreater(len([pid for pid, _ in counted if own.responsible(pid) == programs["app"]]), 1, "WebKit's")
                    self.assertEqual(said, {}, "the step ended before the kill")
                    counted |= self.counted(programs)  # The last thing before it.
                    os.kill(programs[what], signal.SIGKILL)
                    self.nothing_is_left(programs, counted)
                    kept = os.path.join(self.state, self.copy)
                    if in_step:
                        step.join()
                        self.interrupted(what, said, kept)
                    # A call that comes after the end.
                    late = app_copy.act(self.copy, self.state, [{"type": "wait", "ms": 1}])
                    self.assertEqual(late["state"], "ended")
                    # Nobody is left to say why, or to keep the logs, when the supervisor is killed.
                    self.assertEqual(late.get("logs"), None if what == "supervisor" else kept)
                    self.assertIn(self.WHY.get(what, ""), late.get("why", ""))

    def a_long_step(self, said):
        """An `act` that is seen to be under way: its first steps have run a command, and its last one waits."""
        self.open_terminal()
        asked = steps.steps([*self.a_command("echo begun-$((1+1))"), {"do": "wait", "text": "never there"}])
        asked[-1]["ms"] = 20000
        step = threading.Thread(target=lambda: said.update(app_copy.act(self.copy, self.state, asked)))
        step.start()
        end = time.monotonic() + 20
        # Asked of the core, since the app takes one call at a time.
        while "\nbegun-2" not in self.hc("read", "shell"):
            self.assertEqual(said, {})
            self.assertLess(time.monotonic(), end, "the step didn't begin")
            time.sleep(0.1)
        self.assertEqual(app_copy.ask(slots.find(self.state, self.copy)[1], "about", 10)["calls"], 1)
        return step

    def interrupted(self, what, said, kept):
        """What the call says that was under way."""
        self.assertIn(said["state"], ("ending", "ended"), said)
        self.assertEqual("why" in said, what != "supervisor", said)
        self.assertIn(self.WHY.get(what, ""), said.get("why", ""))
        # While it ends its logs aren't kept yet.
        self.assertEqual(said.get("logs", kept), kept)
        if said["state"] == "ended" and what != "supervisor":
            self.assertEqual(said.get("logs"), kept)
        if what in ("daemon", "core"):
            # The app was there until the step came to its end.
            self.assertEqual(said["steps_done"], 3, said)
            self.assertIn("problem", said["from_app"])

    def nothing_is_left(self, programs, counted, seconds=120):
        """No process, slot or root. Folders of WebKit under the copy's identifier may stay, as the design has it.

        A process that begins between the last look and a kill isn't seen: once its owner is gone, macOS counts
        it under itself. One that stays regularly would show in some of the eight kills of each run."""
        end, known = time.monotonic() + seconds, set(counted)

        def left():
            # One that came since counts too, as long as the program lives that it is counted under.
            known.update(self.counted(programs))
            ours = subprocess.run(["/bin/ps", "-o", "pid=,command=", "-p", ",".join(map(str, programs.values()))], capture_output=True, text=True).stdout
            return self.taken() or (self.root.exists() and "its root") or known & self.all_running() or ours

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
