"""Tests for the walls of a private copy of the app, and for what macOS holds it responsible for.

    python3 -I -B tools/app-copy/test_walls.py

Only macOS's own programs, stand-ins and decoys of these tests run. No app, daemon, `hc` or herdr-core
does, and nothing is shown. tools/verify-app-copy has the same with the real daemon and herdr-core.
"""

import json
import os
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
import walls  # noqa: E402

IDENTIFIER = pack.IDENTIFIER % "test"
HARMLESS = {
    "/usr/bin/open": [], "/usr/bin/ssh": ["-V"], "/bin/launchctl": ["version"], "/usr/bin/osascript": ["-e", "1"],
    "/usr/bin/pbpaste": ["-Prefer", "txt"], "/usr/bin/security": ["help"], "/usr/sbin/screencapture": ["-?"],
}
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
        with mock.patch.object(walls, "behind", lambda root, which, command: command):
            found = walls.problems(self.walled(), self.state)
        self.assertEqual([it for it in found if " it could " not in it and "a connection" not in it], [])
        # Both ways: the tries that are for the app's wall alone are the last two.
        of_app = {it[len("app: "):] for it in found if it.startswith("app: ")}
        of_core = {it[len("core: "):] for it in found if it.startswith("core: ")}
        self.assertEqual(of_app - of_core, {"it could run an hc", "it could make a terminal"})
        self.assertEqual(len(of_core), 20)
        self.assertEqual(found.count("a connection reached a port of this Mac"), 2)

    def test_a_hole_in_a_wall_is_noticed(self):
        for hole, seen in (
            ("(deny network-outbound (remote ip))", "reach 127.0.0.1"),
            ("(deny file-write*)", "change a file outside"),
            ("(deny signal)", "signal a process outside"),
            ("(deny user-preference-write)", "write preferences"),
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

    def test_a_wall_that_macos_cant_read_is_noticed(self):
        root = self.walled()
        Path(walls.profile(root, walls.CORE)).write_text("(version 1)(no such thing)")
        (found,) = walls.problems(root, self.state)
        self.assertIn("core: the test of it gave no answer", found)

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
                self.assertEqual(app_copy.exit_code(said), 75)
        self.assertEqual(slots.read(self.state), {})

    def test_no_start_in_a_sandbox(self):
        root = self.walled()
        for name in ("walls.py", "own.py", "wall.sb.in"):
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
