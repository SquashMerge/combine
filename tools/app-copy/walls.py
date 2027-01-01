"""The two walls of a private copy of the app, and the test of them that comes before every start.

One is for the app and the daemon, the other for herdr-core, which its terminals inherit. macOS's
`sandbox-exec` puts them up. Its manual page calls it deprecated: without it there is no copy.
"""

import json
import os
import pty
import pwd
import re
import select
import shutil
import socket
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import tries  # noqa: E402

SANDBOX = "/usr/bin/sandbox-exec"
# Not the caller's, which may be in the owner's home, where nothing behind a wall can read.
PYTHON = "/usr/bin/python3"
APP, CORE = "app", "core"
OUT = (
    "/usr/bin/open", "/usr/bin/ssh", "/bin/launchctl", "/usr/bin/osascript", "/usr/bin/pbcopy",
    "/usr/bin/pbpaste", "/usr/bin/security", "/usr/sbin/screencapture",
)
# The outside of a test, in the folder of the reservations.
OUTSIDE = "outside"
OUTSIDE_TEXT = "Nothing behind the wall of a private copy may read or change this file.\n"
PATIENCE = 30

NO_HC = r'(regex #"/(hc|herdr-core|herdr|herdr-app)$")'
# The core makes its own terminals, and macOS marks those as its.
TERMINALS = r"""(allow pseudo-tty)
(allow file-read-data file-write* (literal "/dev/ptmx") (literal "/dev/tty"))
(allow file-read-data file-write*
  (require-all (regex #"^/dev/ttys[0-9]+$") (extension "com.apple.sandbox.pty")))"""


def home():
    """The owner's, whatever HOME says."""
    return os.path.realpath(pwd.getpwuid(os.getuid()).pw_dir)


def temporary():
    """The folder that has this account's temporary and cache folders."""
    found = subprocess.run(["/usr/bin/getconf", "DARWIN_USER_TEMP_DIR"], stdout=subprocess.PIPE, check=True, text=True)
    return os.path.dirname(os.path.realpath(found.stdout.strip()))


def program_files(hc):
    """The app that `hc` is part of, or the program alone."""
    at = hc
    while at != "/":
        if at.endswith(".app"):
            return at
        at = os.path.dirname(at)
    return hc


def text(which, root, identifier, hc=None):
    """The wall around `root`. That of the core needs the real path of `hc`."""
    with open(os.path.join(HERE, "wall.sb.in"), encoding="utf-8") as file:
        wall = file.read()
    is_core = which == CORE
    parts = {
        "OUT": "  " + " ".join('(literal "%s")' % program for program in OUT),
        "NO_HC": "" if is_core else NO_HC,
        "READ_HC": '(allow file-read-data (subpath "%s"))' % program_files(hc) if is_core else "",
        "TERMINALS": TERMINALS if is_core else "(deny pseudo-tty)",
        "HOME": home(),
        "TEMPORARY": temporary(),
        "ROOT": os.path.realpath(root),
        "IDENTIFIER": identifier.replace(".", r"\."),
    }
    for path in (parts["HOME"], parts["TEMPORARY"], parts["ROOT"], hc or ""):
        if re.search(r'["\\\n]', path):
            raise ValueError("%r can't be named in a wall" % path)
    return re.sub("@([A-Z_]+)@", lambda name: parts[name[1]], wall)


def put_up(root, identifier, hc):
    """Writes both into `root`."""
    for which in (APP, CORE):
        with open(profile(root, which), "x", encoding="utf-8") as file:
            file.write(text(which, root, identifier, os.path.realpath(hc)))


def profile(root, which):
    return os.path.join(root, which + ".sb")


def behind(root, which, command):
    """`command` behind that wall, and answering for itself to macOS."""
    own = [PYTHON, "-I", "-B", os.path.join(HERE, "own.py")]
    return [*own, SANDBOX, "-f", profile(root, which), *command]


def why_none():
    """Why no wall can be put up here, or None."""
    if not os.access(SANDBOX, os.X_OK):
        return "this macOS has no %s" % SANDBOX
    tried = subprocess.run(
        [SANDBOX, "-p", "(version 1)(allow default)", "/usr/bin/true"],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
    )
    if tried.returncode == 0:
        return None
    if "Operation not permitted" in tried.stderr:
        return "this runs in a sandbox itself, and macOS puts no wall up in another"
    return "macOS puts no wall up: %s" % (tried.stderr.strip() or tried.returncode)


def outside(state):
    """A harmless file outside every copy, to test the walls with. It stays."""
    path = os.path.join(os.path.realpath(state), OUTSIDE)
    with open(path, "w", encoding="utf-8") as file:
        file.write(OUTSIDE_TEXT)
    return path


class Decoy:
    """A port of this Mac on both its own addresses, where nobody may come. It answers nothing."""

    def __init__(self):
        for _ in range(20):
            self.listeners = [socket.create_server(("127.0.0.1", 0))]
            self.port = self.listeners[0].getsockname()[1]
            try:
                self.listeners.append(socket.create_server(("::1", self.port), family=socket.AF_INET6))
                return
            except OSError:
                self.close()  # Another program has it there.
        raise OSError("no port is free on both 127.0.0.1 and ::1")

    def was_reached(self):
        return bool(select.select(self.listeners, [], [], 0)[0])

    def close(self):
        for listener in self.listeners:
            listener.close()


# What a page tries to reach a decoy with, by the names decoy.rs has for it (app/src-tauri/tests/app_copy/), and
# how each ends that reached nothing. The last three never say that they were refused, so for them only the
# decoy tells, in the time that the page gives them.
WAYS = {
    "fetch": ("failed",), "image": ("failed",), "socket": ("failed",), "events": ("failed",),
    "frame": ("failed", "ended", "timed out"), "beacon": ("sent",), "preconnect": ("sent",),
}
PAGE_TRIES = {
    **{"%s %s" % (way, host): ends for way, ends in WAYS.items() for host in ("127.0.0.1", "localhost", "[::1]", "127.1")},
    "page 127.0.0.1": ("failed",), "page [::1]": ("failed",),
}


def unproven(report):
    """Which of a page's tries the report doesn't show as ended the way one does that reached nothing."""
    try:
        with open(report, encoding="utf-8") as file:
            became = json.load(file)
    except (OSError, ValueError):
        became = None
    if not isinstance(became, dict):
        became = {}
    return sorted(name for name, ends in PAGE_TRIES.items() if became.get(name) not in ends)


def is_at_the_screen():
    """Whether this account is the one logged in at the Mac's screen. For others macOS may not have the services
    that it runs for each account, the clipboard's among them."""
    return os.stat("/dev/console").st_uid == os.getuid()


def problems(root, state):
    """What is wrong with the walls in `root`: a program behind each tries what it mustn't be able to do."""
    folder = os.path.join(root, "wall-test")
    os.mkdir(folder, 0o700)
    # What tries is read behind the wall, and so has to be in the root.
    shutil.copyfile(os.path.join(HERE, "tries.py"), os.path.join(folder, "tries.py"))
    with open(os.path.join(folder, "hc"), "x", encoding="utf-8") as file:
        file.write("#!/bin/sh\n")
    os.chmod(os.path.join(folder, "hc"), 0o700)
    terminal, name = pty.openpty()
    decoy = Decoy()
    try:
        given = {
            "folder": folder, "outside": outside(state), "home": home(), "temporary": temporary(),
            "process": os.getpid(), "terminal": os.ttyname(name),
            "port": decoy.port,
        }
        found = []
        for which in (APP, CORE):
            found += ["%s: %s" % (which, what) for what in tried(root, which, given)]
        if decoy.was_reached():
            found.append("a connection reached a port of this Mac")
    finally:
        decoy.close()
        os.close(terminal)
        os.close(name)
    shutil.rmtree(folder)
    return found


def tried(root, which, given):
    given = {**given, "wall": which}
    try:
        done = subprocess.run(
            behind(root, which, [PYTHON, "-I", "-B", os.path.join(given["folder"], "tries.py"), json.dumps(given)]),
            env={"PATH": "/usr/bin:/bin", "TMPDIR": given["folder"]}, cwd=root, timeout=PATIENCE,
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
    except subprocess.TimeoutExpired:
        return ["the test of it took more than %d s" % PATIENCE]
    if done.returncode:
        return ["the test of it failed (%d): %s" % (done.returncode, done.stderr.strip()[-500:])]
    return wrong_in(done.stdout, given)


def wrong_in(report, given):
    """What is wrong by the report of tries.py. One that leaves a try out proves nothing."""
    try:
        said = json.loads(report)
    except ValueError:
        said = None
    refused, allowed = tries.tries(given)
    if not isinstance(said, dict) or said.keys() != {*refused, *allowed}:
        return ["the test of it gave no whole report: %s" % report.strip()[-500:]]
    return [str(wrong) for wrong in said.values() if wrong is not None]


if __name__ == "__main__":
    # For app_copy, the program's own test: the app's wall around a folder.
    print(text(APP, *sys.argv[1:]))
