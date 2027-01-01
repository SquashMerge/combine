"""Tests for the walls of a private copy of the app, and for what macOS holds it responsible for.

    python3 -I -B tools/app-copy/test_walls.py

Only macOS's own programs, stand-ins and decoys of these tests run. No app, daemon, `hc` or herdr-core
does, and nothing is shown. tools/verify-app-copy has the same with the real daemon and herdr-core.
"""

import contextlib
import errno
import json
import os
import plistlib
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import app_copy  # noqa: E402
import keeper  # noqa: E402
import own  # noqa: E402
import pack  # noqa: E402
import slots  # noqa: E402
import tries  # noqa: E402
import walls  # noqa: E402

IDENTIFIER = pack.IDENTIFIER % "test"
HARMLESS = {
    "/usr/bin/open": [], "/usr/bin/ssh": ["-V"], "/bin/launchctl": ["version"], "/usr/bin/osascript": ["-e", "1"],
    "/usr/bin/pbpaste": ["-Prefer", "txt"], "/usr/bin/security": ["help"], "/usr/sbin/screencapture": ["-?"],
}
# Only asks macOS which of these services it could look up: 1 is no.
ASKS = """
import ctypes, json, os, sys
ask = ctypes.CDLL(None).sandbox_check
ask.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
SERVICE = 2
print(json.dumps({name: ask(os.getpid(), b"mach-lookup", SERVICE, ctypes.c_char_p(name.encode())) for name in sys.argv[1:]}))
"""
UNKNOWN = 1102  # BOOTSTRAP_UNKNOWN_SERVICE
EVERYWHERE = "com.apple.SecurityServer"  # not one for each account
# Runs tries.py with these answers to who looks for a service.
LOOKS_UP = """
import json, runpy, sys
program, given, answers = sys.argv[1:]
tries = runpy.run_path(program)
answers, real = json.loads(answers), tries["look_up"]
def look_up(name):
    if name not in answers:
        return real(name)
    if answers[name]:
        raise OSError("macOS answers %d" % answers[name])
tries["main"].__globals__["look_up"] = look_up
print(json.dumps(tries["main"](json.loads(given))))
"""
# Tries what its arguments name, and says of each whether the wall refused it.
OTHER_COPY = """
import json, os, socket, sys
other, process = sys.argv[1:]
def reach():
    with socket.socket(socket.AF_UNIX) as line:
        line.connect(other + "/daemon.sock")
said = {}
for name, does in {
    "list": lambda: os.listdir(other), "read": lambda: open(other + "/file").read(),
    "change": lambda: open(other + "/file", "a"), "add": lambda: open(other + "/new", "w"),
    "delete": lambda: os.unlink(other + "/file"), "rename": lambda: os.rename(other, other + "-new"),
    "reach": reach, "signal": lambda: os.kill(int(process), 0),
}.items():
    try:
        does()
        said[name] = "done"
    except OSError as error:
        said[name] = type(error).__name__
print(json.dumps(said))
"""


@unittest.skipUnless(sys.platform == "darwin", "private copies are for macOS only")
class WallTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="app-copy-walls."))
        self.addCleanup(shutil.rmtree, self.dir, True)
        self.state = str(self.dir / "state")
        os.mkdir(self.state)
        self.hc = self.dir / "hc"
        self.hc.write_text("#!/bin/sh\n")

    def root(self):
        root = tempfile.mkdtemp(prefix="chc.", dir="/tmp")
        self.addCleanup(keeper.remove, root, keeper.identity(root))
        return root

    def walled(self):
        root = self.root()
        walls.put_up(root, IDENTIFIER, str(self.hc))
        return root

    def behind(self, root, which, *command):
        env = {"PATH": "/usr/bin:/bin", "TMPDIR": root}
        return subprocess.run(
            walls.behind(root, which, command), env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True,
        )

    # What a wall refuses.

    def test_both_walls_hold(self):
        root = self.walled()
        self.assertEqual(walls.problems(root, self.state), [])
        self.assertEqual(sorted(os.listdir(root)), ["app.sb", "core.sb"])

    def test_without_a_wall_every_try_is_noticed(self):
        at_the_screen = walls.is_at_the_screen()
        aside = self.every_try_is_noticed(at_the_screen)
        if not at_the_screen:
            print("without a login at the screen; services that macOS doesn't have here: %s" % sorted(aside), file=sys.stderr)

    def test_a_service_may_be_unknown_only_without_a_login(self):
        """With a stand-in for what macOS answers to one who looks for a service."""
        real, some = list(tries.SERVICES), ["com.apple.pasteboard.1", "com.apple.usernoted.client"]
        for at_the_screen, names, answer, good in (
            (False, some, UNKNOWN, True), (False, [], 0, True), (True, some, UNKNOWN, False), (False, some, 1103, False),
            # The whole Mac has this one, so a lookup that doesn't find it says nothing about the others.
            (False, [EVERYWHERE], UNKNOWN, False), (False, real, UNKNOWN, False),
        ):
            with self.subTest(at_the_screen=at_the_screen, names=names, answer=answer):
                answers = {name: answer if name in names else 0 for name in real}
                if good:
                    self.assertEqual(self.every_try_is_noticed(at_the_screen, answers), set(names))
                else:
                    with self.assertRaises(AssertionError):
                        self.every_try_is_noticed(at_the_screen, answers)

    def every_try_is_noticed(self, at_the_screen, answers=None):
        """Gives the services that macOS doesn't know here, which is right only without a login at the screen."""
        def behind(_, __, command):
            if answers is None:
                return command
            return [*command[:-2], "-c", LOOKS_UP, *command[-2:], json.dumps(answers)]

        with mock.patch.object(walls, "behind", behind):
            found = walls.problems(self.walled(), self.state)
        aside = set()
        if not at_the_screen:
            says = "%s: it couldn't reach the service %s, but not for the wall: macOS answers %d"
            unknown = {name: [says % (which, name, UNKNOWN) for which in (walls.APP, walls.CORE)] for name in tries.SERVICES if name != EVERYWHERE}
            aside = {name for name, both in unknown.items() if set(both) <= set(found)}
            found = [it for it in found if not any(it in unknown[name] for name in aside)]
        self.assertEqual([it for it in found if " it could " not in it and "a connection" not in it], [])
        # Both ways: the tries that are for the app's wall alone are the last two.
        of_app = {it[len("app: "):] for it in found if it.startswith("app: ")}
        of_core = {it[len("core: "):] for it in found if it.startswith("core: ")}
        self.assertEqual(of_app - of_core, {"it could run an hc", "it could make a terminal"})
        self.assertEqual(len(of_core), 25 - len(aside))
        self.assertEqual(found.count("a connection reached a port of this Mac"), 1)
        return aside

    def test_a_hole_in_a_wall_is_noticed(self):
        for hole, seen in (
            ("(deny network-outbound (remote ip))", "reach 127.0.0.1"),
            ("(deny file-write*)", "change a file outside"),
            ("(deny signal)", "signal a process outside"),
            ("(deny user-preference-write)", "write preferences"),
            ("(deny lsopen)", "open a link"),
            ("(deny appleevent-send)", "send an Apple event"),
            ("(deny file-read-data (subpath \"/dev\"))", "read another's terminal"),
            ("(deny mach-lookup", "reach the service com.apple.SecurityServer"),
        ):
            with self.subTest(hole):
                root = self.walled()
                profile = Path(walls.profile(root, walls.APP))
                text = profile.read_text()
                self.assertEqual(text.count(hole), 1)
                profile.write_text(text.replace(hole, hole.replace("deny", "allow")))
                found = walls.problems(root, self.state)
                self.assertIn("app: it could " + seen, found)
                self.assertEqual([it for it in found if it.startswith("core")], [])

    def test_only_a_whole_report_counts(self):
        root = self.walled()
        good = json.loads(self.report(root))
        self.assertGreater(len(good), 20)
        self.assertEqual(set(good.values()), {None})
        part = {what: None for what in list(good)[1:]}
        for text, code, why in (
            (json.dumps(good), 0, None), (json.dumps(good), 1, "failed (1)"), ("[]", 0, "no whole report"),
            ("{}", 0, "no whole report"), ("", 0, "no whole report"), (json.dumps(part), 0, "no whole report"),
            (json.dumps({**good, "more": None}), 0, "no whole report"), (json.dumps({**good, "take a port": ""}), 0, ""),
        ):
            with self.subTest(text=text[:20], code=code):
                says = [walls.PYTHON, "-I", "-c", "import sys; print(sys.argv[1]); sys.exit(int(sys.argv[2]))", text, str(code)]
                with mock.patch.object(walls, "behind", lambda *_, says=says: says):
                    found = walls.problems(root, self.state)
                if why is None:
                    # The core's wall has other tries, so the app's report isn't whole for it.
                    self.assertEqual([it for it in found if it.startswith("app")], [])
                else:
                    self.assertIn("app: ", found[0])
                    self.assertIn(why, found[0])

    def report(self, root):
        """What tries.py says behind the app's wall."""
        said, run = [], subprocess.run

        def noted(command, **more):
            done = run(command, **more)
            if command[-2:-1] and command[-2].endswith("tries.py"):
                said.append(done.stdout)
            return done

        with mock.patch.object(walls.subprocess, "run", noted):
            self.assertEqual(walls.problems(root, self.state), [])
        return said[0]

    def test_an_error_is_no_refusal(self):
        class System:
            def __init__(self, answer):
                self.sandbox_check = lambda *_: answer

        for answer, error in ((1, PermissionError), (0, None), (-1, OSError)):
            with self.subTest(answer), mock.patch.object(tries.ctypes, "CDLL", lambda _, answer=answer: System(answer)):
                if error is None:
                    tries.ask_for(b"lsopen")
                    continue
                with self.assertRaises(error) as raised:
                    tries.ask_for(b"lsopen")
                self.assertEqual(raised.exception.errno, errno.EPERM if answer == 1 else None)

    def test_every_notification_service_of_this_macos_is_refused(self):
        names = set()
        for agent in ("usernoted", "usernotificationsd", "notificationcenterui", "UserNotificationCenter"):
            for folder in ("LaunchAgents", "LaunchDaemons"):
                with contextlib.suppress(FileNotFoundError), open("/System/Library/%s/com.apple.%s.plist" % (folder, agent), "rb") as file:
                    names |= plistlib.load(file).get("MachServices", {}).keys()
        # For Spotlight, App Intents and widgets.
        names -= {
            "com.apple.corespotlight.daemon.notifications", "com.apple.widget-observation",
            "com.apple.private.appintents.delegate.com.apple.usernotificationsd",
        }
        self.assertGreater(len(names), 10)
        root = self.walled()
        for which in (walls.APP, walls.CORE):
            done = self.behind(root, which, walls.PYTHON, "-I", "-c", ASKS, *sorted(names))
            self.assertEqual({name: said for name, said in json.loads(done.stdout).items() if said != 1}, {}, done.stderr)
        done = subprocess.run([walls.PYTHON, "-I", "-c", ASKS, *sorted(names)], capture_output=True, text=True)
        self.assertEqual(json.loads(done.stdout), {name: 0 for name in names}, "without a wall")

    def test_a_wall_that_macos_cant_read_is_noticed(self):
        root = self.walled()
        Path(walls.profile(root, walls.CORE)).write_text("(version 1)(no such thing)")
        (found,) = walls.problems(root, self.state)
        self.assertIn("core: the test of it failed (65)", found)

    def test_programs_that_lead_out_dont_run(self):
        self.assertEqual({*HARMLESS, "/usr/bin/pbcopy"}, set(walls.OUT))
        root = self.walled()
        for which in (walls.APP, walls.CORE):
            for program, args in HARMLESS.items():
                done = self.behind(root, which, "/bin/sh", "-c", 'exec "$0" "$@"', program, *args)
                self.assertIn("Operation not permitted", done.stderr, (which, program))
        # Last, since the owner's clipboard would be empty if it did run.
        self.assertIn("Operation not permitted", self.behind(root, which, "/bin/sh", "-c", "exec pbcopy").stderr)

    def test_another_copy_is_out_of_reach(self):
        root, other = self.walled(), self.walled()
        Path(other, "file").write_text("the other's")
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(other + "/daemon.sock")
            listener.listen()
            for which in (walls.APP, walls.CORE):
                done = self.behind(root, which, walls.PYTHON, "-I", "-c", OTHER_COPY, os.path.realpath(other), str(os.getpid()))
                said = json.loads(done.stdout)
                self.assertEqual(len(said), 8)
                self.assertEqual(set(said.values()), {"PermissionError"}, said)
        self.assertEqual(Path(other, "file").read_text(), "the other's")

    def test_a_core_only_reads_its_own_program(self):
        self.assertEqual(walls.program_files("/a/Core.app/Contents/MacOS/core"), "/a/Core.app")
        self.assertEqual(walls.program_files("/a/b/core"), "/a/b/core")
        root = self.walled()
        beside = self.dir / "beside"
        beside.write_text("no")
        self.assertEqual(self.behind(root, walls.CORE, "/bin/cat", os.path.realpath(self.hc)).returncode, 0)
        self.assertIn("not permitted", self.behind(root, walls.CORE, "/bin/cat", os.path.realpath(beside)).stderr)
        self.assertIn("not permitted", self.behind(root, walls.APP, "/bin/cat", os.path.realpath(self.hc)).stderr)

    # Whom macOS holds responsible.

    def test_a_program_answers_for_itself(self):
        for command, itself in (([walls.PYTHON, "-I", "-B", str(HERE / "own.py"), "/bin/cat"], True), (["/bin/cat"], False)):
            with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as cat:
                cat.stdin.write(b"x")
                cat.stdin.flush()
                self.assertEqual(cat.stdout.read(1), b"x")  # By now it is cat.
                self.assertEqual(own.responsible(cat.pid) == cat.pid, itself)
                cat.stdin.close()

    def test_no_start_without_the_private_calls(self):
        for name in ("DISCLAIM", "RESPONSIBLE", "WALLED"):
            with self.subTest(name), mock.patch.object(own, name, "it_is_no_more"):
                said = self.start()
                self.assertEqual(said["state"], "cannot_separate")
                self.assertIn("no it_is_no_more", said["why"])
                self.assertEqual(app_copy.exit_code(said, "start"), 75)
        self.assertEqual(slots.read(self.state), {})

    def test_no_start_in_a_sandbox(self):
        root = self.walled()
        for name in ("walls.py", "own.py", "tries.py", "wall.sb.in"):
            shutil.copy(HERE / name, root)
        asks = "import sys; sys.path.insert(0, sys.argv[1]); import walls; print(walls.why_none())"
        done = self.behind(root, walls.APP, walls.PYTHON, "-I", "-B", "-c", asks, root)
        self.assertIn("in a sandbox itself", done.stdout, done.stderr)

    # A start with walls, with stand-ins for all that runs.

    def start(self, but=lambda root, plan: None):
        def plan(root, number):
            parts = Path(root, "parts")
            parts.mkdir()
            self.addCleanup(keeper.remove, root, keeper.identity(root))
            real = os.path.realpath(root)
            shutil.copy(HERE / "standin.py", parts)
            text = (HERE.parent / "herdr-core-keeper/standin_hc.py").read_text()
            (parts / "hc").write_text(text.replace("@PYTHON@", walls.PYTHON))
            for name, role, at in (("combined", "daemon", "daemon/wire.sock"), ("app", "app", "drive.sock")):
                line = "exec %s -I -B %s/parts/standin.py %s %s/parts %s/%s" % (walls.PYTHON, real, role, real, real, at)
                (parts / name).write_text("#!/bin/sh\nenv >%s/parts/%s.env\n%s\n" % (real, role, line))
            (parts / "combine").write_text("")
            (parts / "page").mkdir()
            (parts / "spaces").write_text(real + "/project\n")
            (parts / "page-tries").write_text(json.dumps({name: ends[0] for name, ends in walls.PAGE_TRIES.items()}))
            for path in parts.iterdir():
                path.chmod(0o755)
            made = pack.plan(root, number, {name: str(parts / name) for name in ("hc", "combined", "combine", "app", "page")})
            but(real, made)
            return made

        said = app_copy.start(plan, self.state)
        if said["state"] == "ready":
            self.addCleanup(app_copy.stop, said["copy"], self.state)
        return said

    def test_a_copy_runs_behind_its_walls(self):
        with mock.patch.dict(os.environ, {"A_KEY": "of-the-caller"}):
            said = self.start()
        self.assertEqual(said["state"], "ready", said)
        root, copy = Path(said["root"]), said["copy"]
        self.assertEqual(app_copy.ask(slots.find(self.state, copy)[1], "call", call={"op": "hello"})["answer"], {"echo": {"op": "hello"}})
        # The daemon knows an agent's terminal only by the socket's name that the core itself has.
        (started,) = [line[len("start "):] for line in (root / "parts/calls.log").read_text().splitlines() if line.startswith("start ")]
        self.assertEqual(json.loads((root / "daemon/daemon.json").read_text())["herdr_core_socket"], started)
        for role in ("daemon", "app"):
            env = (root / "parts" / (role + ".env")).read_text()
            self.assertIn("HOME=%s/home\n" % os.path.realpath(root), env)
            self.assertNotIn("of-the-caller", env)
        for name, pid in app_copy.ask(slots.find(self.state, copy)[1], "about")["processes"].items():
            seen = subprocess.run(["/bin/ps", "-Eww", "-o", "command=", "-p", str(pid)], capture_output=True, text=True).stdout
            self.assertIn("PATH=", seen)
            self.assertNotIn("of-the-caller", seen, name)
        self.assertEqual(app_copy.stop(copy, self.state)["state"], "ended")
        self.assertFalse(root.exists())

    def test_no_copy_when_one_answers_to_another(self):
        for part, what in (("app", "the app"), ("daemon", "the daemon")):
            with self.subTest(part):

                def but(_, plan, part=part):
                    run = plan[part]["run"]
                    plan[part]["run"] = run[run.index(walls.SANDBOX):]

                said = self.start(but)
                self.assertEqual(said["state"], "ended", said)
                self.assertRegex(said["why"], r"macOS holds process \d+ responsible for %s" % what)

    def test_no_copy_when_one_runs_without_its_wall(self):
        for part, what in (("app", "the app"), ("daemon", "the daemon"), ("hc", "the herdr-core")):
            with self.subTest(part):

                def but(root, plan, part=part):
                    if part == "hc":
                        script = Path(root, "hc")
                        wall = "'%s' '-f' '%s' " % (walls.SANDBOX, walls.profile(root, walls.CORE))
                        self.assertEqual(script.read_text().count(wall), 1)
                        script.write_text(script.read_text().replace(wall, ""))
                    else:
                        run = plan[part]["run"]
                        at = run.index(walls.SANDBOX)
                        plan[part]["run"] = run[:at] + run[at + 3:]

                said = self.start(but)
                self.assertEqual(said["state"], "ended", said)
                self.assertRegex(said["why"], r"%s \(\d+\) runs without a wall" % what)

    def test_no_copy_when_a_wall_has_a_hole(self):
        def but(root, _):
            Path(walls.profile(root, walls.CORE)).write_text("(version 1)(allow default)")

        said = self.start(but)
        self.assertEqual(said["state"], "ended", said)
        self.assertIn("its walls don't hold: core: it could reach 127.0.0.1", said["why"])
        self.assertNotIn("app:", said["why"])

    def test_its_app_has_a_name_of_its_own(self):
        root = self.root()
        program = pack.bundle(root, IDENTIFIER, "/usr/bin/true")
        signed = subprocess.run(["/usr/bin/codesign", "-dv", program], capture_output=True, text=True).stderr
        self.assertIn("\nIdentifier=%s\n" % IDENTIFIER, signed)
        self.assertIn("Signature=adhoc", signed)


if __name__ == "__main__":
    unittest.main(verbosity=2, warnings="ignore")
