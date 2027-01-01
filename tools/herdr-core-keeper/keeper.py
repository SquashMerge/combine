"""Starts, pins and stops one private herdr-core for a lane, and outlives the lane.

    python3 -I -B keeper.py LIB LANE_PID ROOT SESSION SOCKET HC DEFAULT_IDS [COPY]

lane_keeper_start (tools/herdr-core-lane.sh) runs this as the lane script's own child, before any
core exists. It moves into a session of its own, so a signal to the lane's process group, the
SIGKILL the heavy-run lease sends on an interrupt included, doesn't reach it. Then it

- starts the core and reads its id from its own status reply: the pin, written to ROOT/pin;
- waits for end-of-file on ROOT/alive. The lane script and its test binary hold the write end, so
  it comes when the lane asks for the stop by closing its own, or when the lane is gone, but only
  once the test binary, which could start the core again, has exited too;
- stops the core, only when it pinned one and a fresh status reply carries that pin, and removes
  ROOT once the core's socket is gone.

It asks the core over its socket, status and stop on one connection. `hc` would start a core when none
answers, and between two of its calls another core could come. So `hc` only starts the core, in the
lane's one environment (lane_hc's, read from LIB) and under a deadline.

It exits 0 only when the core is stopped and the root removed. Anything it can't verify is left
alone: it keeps the root, says why on stderr (which is ROOT/keeper.log), and exits 1. That holds for a
root that isn't the folder it began with, too. The checks are LIB's own. It signals nothing but its own
`hc` child, when that outlives its deadline.

A private copy of the app (tools/app-copy) is a lane too: its supervisor is the script, and its programs
stand for the test binary. COPY is then a JSON object: `slot`, the copy's reservation, and `copy`, its
ID. The keeper notes the core there and clears it last of all. `client` and `back` stand for ORPHANS and
SOCKET_BACK. A core whose copy has a program that never ended is not stopped, and `app_copy.py recover`
does the rest later.
"""

import errno
import fcntl
import importlib.util
import json
import os
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import time

POLL = 0.1
START = 20  # `hc server start`
PIN = 10  # reading the pin after a start
STATUS = 5  # one `server.status`
STOP = 10  # `server.stop`
SOCKET_BACK = 30  # a restarting core's socket
SOCKET_GONE = 10  # a stopped core's socket
INSTALLER = 10  # install.lock (run-with-core.sh)
# What a dead lane may leave running: the test binary ends itself after 22 minutes.
ORPHANS = 1400
REPLY = 1 << 20  # bytes; a status has a few hundred


class Unverified(Exception):
    """A step that can't be proved: the root stays, and so may the core."""


def identity(path):
    """What tells this file or folder from another one put in its place. OSError when there is none."""
    facts = os.lstat(path)
    return facts.st_dev, facts.st_ino


def is_same(path, noted):
    try:
        return identity(path) == tuple(noted)
    except OSError:
        return False


def check_folders(folder, root, noted_root):
    """ConnectionError unless the root is still the folder that was noted, and it and each folder on the
    way from it to `folder` is this account's own, with no link. FileNotFoundError at the first of them
    that isn't there."""
    if not is_same(root, noted_root):
        raise ConnectionError("another folder is in the place of %s" % root)
    at = root
    for name in (".", *os.path.relpath(folder, root).split("/")):
        at = os.path.normpath(os.path.join(at, name))
        facts = os.lstat(at)
        if name == ".." or not stat.S_ISDIR(facts.st_mode) or facts.st_uid != os.getuid():
            raise ConnectionError("%s is no folder of %s" % (at, root))


def open_alive(root, noted=None):
    """The end of ROOT/alive that sees when the last of its writers has gone. ConnectionError when what is
    there isn't this account's own pipe, or isn't the one that was noted: the end of another one says
    nothing about the writers of this."""
    path = os.path.join(root, "alive")
    try:
        alive = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW | os.O_CLOEXEC)
    except OSError as error:
        raise ConnectionError("%s can't be opened: %s" % (path, error.strerror)) from error
    facts = os.fstat(alive)
    its_own = stat.S_ISFIFO(facts.st_mode) and facts.st_uid == os.getuid()
    if not its_own or noted is not None and (facts.st_dev, facts.st_ino) != tuple(noted):
        os.close(alive)
        raise ConnectionError("%s isn't the pipe that was made there" % path)
    return alive


def connect(path, root, noted_root, limit, noted=None):
    """An open connection to a socket in a root, for every one that is made there. ConnectionError unless
    the root is still that folder and what is at `path` is this account's own socket, with no link of
    either kind on the way: a socket with a second name may be somebody else's. `noted` is the socket's
    own identity, where whoever made it could note that; a herdr-core that restarts makes a new one."""
    try:
        check_folders(os.path.dirname(path), root, noted_root)
        facts = os.lstat(path)
        its_own = stat.S_ISSOCK(facts.st_mode) and facts.st_uid == os.getuid() and facts.st_nlink == 1
        if not its_own or noted is not None and (facts.st_dev, facts.st_ino) != tuple(noted):
            raise ConnectionError("%s isn't the socket that was made there" % path)
    except FileNotFoundError as error:
        raise ConnectionError("there is no %s" % error.filename) from error
    line = socket.socket(socket.AF_UNIX)
    try:
        line.settimeout(limit)
        line.connect(path)
    except BaseException:
        line.close()
        raise
    return line


def remove(folder, noted):
    """Deletes a folder with all in it, if it is the one that was noted: every recursive delete here and
    in tools/app-copy. It tries again if a file landed there meanwhile, and looks again each time. Says
    whether nothing is there any more."""
    for _ in range(5):
        if not is_same(folder, noted):
            break
        shutil.rmtree(folder, ignore_errors=True)
        if not os.path.lexists(folder):
            break
        time.sleep(POLL)
    return not os.path.lexists(folder)


class Refused(ValueError):
    """The core answered with an error: `error`, in its own words. `kind` is the name that it has for it, if any."""

    def __init__(self, error):
        super().__init__("no result")
        self.error = error
        data = error.get("data") if isinstance(error, dict) else None
        self.kind = data.get("kind") if isinstance(data, dict) else None


def ask(line, method, limit, params=None):
    """The core's answer to one call on an open connection. OSError or ValueError when it gives none in
    `limit` seconds, whatever else it sends."""
    deadline = time.monotonic() + limit
    call = {"jsonrpc": "2.0", "id": method, "method": method, "params": params or {}}
    line.settimeout(limit)
    line.sendall(json.dumps(call).encode() + b"\n")
    got = b""
    while True:
        while b"\n" in got:
            first, got = got.split(b"\n", 1)
            answer = json.loads(first)
            if isinstance(answer, dict) and answer.get("id") == method:
                if not isinstance(answer.get("result"), dict):
                    raise Refused(answer.get("error"))
                return answer["result"]
        left = deadline - time.monotonic()
        if left <= 0:
            raise TimeoutError("no answer in %s s" % limit)
        if len(got) > REPLY:
            raise ValueError("its answer has no end")
        line.settimeout(left)
        more = line.recv(65536)
        if not more:
            raise ValueError("it closed the connection")
        got += more


def status(line, limit=STATUS):
    """The id and the process of the core at the other end."""
    said = ask(line, "server.status", limit)
    try:
        core, pid = said["core"]["id"], said["pid"]
    except (KeyError, TypeError) as error:
        raise ValueError("no status") from error
    if not isinstance(core, str) or not re.fullmatch(r"[0-9a-f]{32}", core):
        raise ValueError("no core id")
    return core, pid


class Keeper:
    def __init__(self, lib, lane, root, session, at, hc, default_ids, copy=None):
        # Read now: a cleanup must not depend on the checkout still being there.
        with open(lib, encoding="utf-8") as file:
            self.lib = file.read()
        self.lane = int(lane)
        self.root = root
        self.session = session
        self.socket = at
        self.hc = hc
        self.default_ids = default_ids
        self.pin = None
        self.alive = None  # the identity of ROOT/alive, where it was noted
        self.started = False
        self.keep = []
        self.copy = json.loads(copy) if copy else {}
        self.orphans = self.copy.get("client", ORPHANS)
        self.back = self.copy.get("back", SOCKET_BACK)
        self.slots = None
        if self.copy:
            self.slots = beside("app-copy/slots.py")

    def path(self, name):
        return os.path.join(self.root, name)

    def say(self, text):
        try:
            os.write(2, ("herdr-core-keeper: %s\n" % text).encode())
        except OSError:
            pass  # A full disk.

    def sh(self, script, *args):
        """Runs `script` with the lane library's functions."""
        env = dict(
            os.environ,
            LANE_HC="/usr/bin/env",
            LANE_ROOT=self.root,
            LANE_SESSION=self.session,
            LANE_SOCKET=self.socket,
        )
        return subprocess.run(
            ["/bin/sh", "-c", self.lib + "\n" + script, "sh", *args],
            env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        )

    def check(self, script, *args):
        return self.sh(script, *args).returncode == 0

    def prepare(self):
        if not self.check(
            'lane_check_root "$1" && lane_check_kind "$1" dir && lane_check_socket_path "$2" "$1" "$3" "$HOME"',
            self.root, self.socket, self.session,
        ):
            sys.exit("herdr-core-keeper: %s is not a lane of its own" % self.root)
        self.identity = identity(self.root)
        if self.copy:
            entry = self.slots.find(os.path.dirname(self.copy["slot"]), self.copy["copy"])
            if entry is None or self.identity != (entry[1]["device"], entry[1]["inode"]):
                sys.exit("herdr-core-keeper: %s isn't the root its slot was taken for" % self.root)
            self.alive = entry[1]["alive"]
        printed = self.sh("lane_hc")
        if printed.returncode != 0:
            sys.exit("herdr-core-keeper: can't read the lane's environment")
        self.env = dict(line.split("=", 1) for line in printed.stdout.decode().splitlines())

    def note_core(self, core):
        if self.copy:
            self.slots.note(self.copy["slot"], self.copy["copy"], core=core)

    def run_hc(self, limit, *args):
        """One `hc` call; its standard output, or None when it fails or gives no answer in time."""
        try:
            done = subprocess.run(
                [self.hc, *args],
                env=self.env, cwd="/", timeout=limit,
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            )
        except subprocess.TimeoutExpired:
            self.say("hc %s gave no answer in %d s" % (" ".join(args), limit))
            return None
        except OSError as error:
            self.say("hc %s: %s" % (" ".join(args), error))
            return None
        return done.stdout if done.returncode == 0 else None

    def same_root(self):
        return is_same(self.root, self.identity)

    def reach(self, limit):
        """An open connection to the core and the id it gave there, tried again until `limit` seconds
        have passed. (None, None) without one."""
        deadline = time.monotonic() + limit
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                return None, None
            line = None
            try:
                line = connect(self.socket, self.root, self.identity, min(STATUS, left))
                return line, status(line, min(STATUS, left))[0]
            except (OSError, ValueError):
                if line is not None:
                    line.close()
            time.sleep(POLL)

    def not_default(self, core):
        return self.check('lane_check_not_default "$1" "$2"', core, self.default_ids)

    def lane_gone(self):
        return os.getppid() != self.lane

    def ended(self, alive):
        """True when no process holds the write end of ROOT/alive any more."""
        try:
            return os.read(alive, 1) == b""
        except OSError as error:
            if error.errno != errno.EAGAIN:
                raise
            return False

    def check_unused(self):
        """Raises Unverified unless `hc` would start the core in the root's own folders, and none was
        started there yet."""
        for name in ("run", "state", "config"):
            try:
                check_folders(self.path(os.path.join(name, "herdr-core")), self.root, self.identity)
            except FileNotFoundError:
                pass  # `hc` makes what isn't there.
            except OSError as why:
                raise Unverified(str(why)) from why
        if os.path.lexists(self.socket):
            raise Unverified("something is in the place of its socket already")

    def start_and_pin(self):
        try:
            self.check_unused()
        except Unverified as why:
            # Nothing of it was started, so what is there is somebody else's.
            self.keep.append(str(why))
            return
        self.note_core("starting")
        self.started = True
        if self.run_hc(START, "server", "start", "--json") is None:
            raise Unverified("the core did not start")
        line, core = self.reach(PIN)
        if core is None:
            raise Unverified("the core did not answer its status")
        line.close()
        if not self.not_default(core):
            raise Unverified("the core's id is a default core's")
        self.pin = core
        self.note_core(core)
        with open(self.path("pin.new"), "w", encoding="utf-8") as file:
            file.write(core + "\n")
        os.rename(self.path("pin.new"), self.path("pin"))

    def wait_for_end(self, alive):
        deadline = None
        while not self.ended(alive):
            if deadline is None and self.lane_gone():
                self.say("the lane is gone; waiting for its test binary")
                deadline = time.monotonic() + self.orphans
            if deadline is not None and time.monotonic() >= deadline:
                self.keep.append("a process of the lane's may still run")
                return
            time.sleep(POLL)

    def installer_gone(self):
        """True when no installer helper (install-pty.py) or installer holds install.lock: each
        takes it before the installer starts and keeps it until it exits. A helper that takes it
        later finds its test gone and starts nothing."""
        try:
            lock = os.open(self.path("install.lock"), os.O_RDWR)
        except FileNotFoundError:
            return True
        deadline = time.monotonic() + INSTALLER
        while True:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                return True
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    return False
                time.sleep(POLL)

    def stop_core(self):
        if self.pin is None:
            raise Unverified("its core may still run: it was never pinned")
        if not os.path.isdir(self.root):
            raise Unverified("its core may still run: the root is gone, and its socket with it")
        if not self.same_root():
            raise Unverified("its core may still run: another folder is in the root's place")
        # A core that was restarting when the run ended is still coming back.
        line, core = self.reach(self.back)
        if core is None:
            raise Unverified("its core may still run: it does not answer")
        with line:
            if not self.not_default(core) or not self.check('lane_check_core_id "$1" "$2"', core, self.pin):
                raise Unverified("refusing to stop a core that is not the lane's own")
            # On the connection that gave the id, so it is that core which stops.
            try:
                stopped = ask(line, "server.stop", STOP).get("stopped") is True
            except (OSError, ValueError):
                stopped = False
        if not stopped:
            raise Unverified("its core may still run: the stop was not confirmed")
        deadline = time.monotonic() + SOCKET_GONE
        while os.path.lexists(self.socket):
            if time.monotonic() >= deadline:
                raise Unverified("its core may still run: its socket is still there")
            time.sleep(POLL)

    def clean_up(self):
        if not self.installer_gone():
            self.keep.append("the installer helper or its installer may still run")
        if not self.started and not self.keep:
            try:
                self.check_unused()
            except Unverified as why:
                self.keep.append(str(why))
        # A copy's core stays under a program that may still use it: `recover` can stop it later.
        if self.started and not (self.copy and self.keep):
            try:
                self.stop_core()
                self.say("checked the core pin and stopped the private core")
            except Unverified as why:
                self.keep.append(str(why))
        if not self.keep:
            if self.same_root() and self.check('lane_check_root "$1" && lane_check_kind "$1" dir', self.root):
                remove(self.root, self.identity)
            if not os.path.lexists(self.root):
                if self.copy:
                    self.slots.clear(self.copy["slot"], self.copy["copy"])
                return 0
            self.keep.append("it could not be removed")
        self.say("did not clean up %s (session %s): %s" % (self.root, self.session, "; ".join(self.keep)))
        return 1


def beside(name):
    """A module of another tool. Read now, as the library is: a cleanup must not depend on the checkout."""
    tools = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    spec = importlib.util.spec_from_file_location("slots", os.path.join(tools, name))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main(args):
    keeper = Keeper(*args)
    # Out of the lane's process group before there is a core to lose. Handlers rather than
    # SIG_IGN, which the `hc` children would inherit.
    os.setsid()
    for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(number, lambda *_: None)
    os.chdir("/")
    keeper.prepare()
    try:
        alive = open_alive(keeper.root, keeper.alive)
    except ConnectionError as why:
        sys.exit("herdr-core-keeper: %s" % why)
    if not keeper.lane_gone() and not keeper.ended(alive):
        try:
            keeper.start_and_pin()
            if keeper.started:
                keeper.wait_for_end(alive)
        except (Unverified, OSError, LookupError) as why:
            keeper.say(str(why))
    return keeper.clean_up()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
