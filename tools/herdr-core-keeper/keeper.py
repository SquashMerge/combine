"""Starts, pins and stops one private herdr-core for a lane, and outlives the lane.

    python3 -I -B keeper.py LIB LANE_PID ROOT SESSION SOCKET HC DEFAULT_IDS

lane_keeper_start (tools/herdr-core-lane.sh) runs this as the lane script's own child, before any
core exists. It moves into a session of its own, so a signal to the lane's process group, the
SIGKILL the heavy-run lease sends on an interrupt included, doesn't reach it. Then it

- starts the core and reads its id from its own status reply: the pin, written to ROOT/pin;
- waits until the lane asks for the stop (ROOT/stop) or is gone (this process has another
  parent). A lane that is gone may leave a test binary behind, which could start the core again,
  so it first waits for every holder of the write end of ROOT/alive to exit;
- stops the core, only when it pinned one and a fresh status reply carries that pin, and removes
  ROOT once the core's socket is gone.

It exits 0 only when the core is stopped and the root removed. Anything it can't verify is left
alone: it keeps the root, says why on stderr and in ROOT/keeper.log, and exits 1. Every `hc` call
runs in the lane's one environment (lane_hc's, read from LIB) against the lane's session, under a
deadline. The checks are LIB's own. It signals nothing but its own `hc` child, when that outlives
its deadline.
"""

import errno
import fcntl
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import time

POLL = 0.1
START = 20  # `hc server start`
PIN = 10  # reading the pin after a start
STATUS = 5  # one `hc server status`
STOP = 10  # `hc server stop`
SOCKET_BACK = 30  # a restarting core's socket
SOCKET_GONE = 10  # a stopped core's socket
INSTALLER = 10  # install.lock (run-with-core.sh)
# What a dead lane may leave running: the test binary ends itself after 22 minutes.
ORPHANS = 1400


class Unverified(Exception):
    """A step that can't be proved: the root stays, and so may the core."""


class Keeper:
    def __init__(self, lib, lane, root, session, socket, hc, default_ids):
        # Read now: a cleanup must not depend on the checkout still being there.
        with open(lib, encoding="utf-8") as file:
            self.lib = file.read()
        self.lane = int(lane)
        self.root = root
        self.session = session
        self.socket = socket
        self.hc = hc
        self.default_ids = default_ids
        self.pin = None
        self.started = False
        self.keep = []

    def path(self, name):
        return os.path.join(self.root, name)

    def say(self, text):
        line = ("herdr-core-keeper: %s\n" % text).encode()
        try:
            with open(self.path("keeper.log"), "ab") as log:
                log.write(line)
        except OSError:
            pass
        try:
            os.write(2, line)
        except OSError:
            pass  # The lane's terminal or pipe is gone.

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
        self.env = {}
        for call in ("lane_hc", "lane_hc_socket"):
            printed = self.sh(call)
            if printed.returncode != 0:
                sys.exit("herdr-core-keeper: can't read the lane's environment")
            lines = printed.stdout.decode().splitlines()
            self.env[call] = dict(line.split("=", 1) for line in lines)

    def run_hc(self, limit, call, *args):
        """One `hc` call; its standard output, or None when it fails or gives no answer in time."""
        try:
            done = subprocess.run(
                [self.hc, *args],
                env=self.env[call], cwd="/", timeout=limit,
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            )
        except subprocess.TimeoutExpired:
            self.say("hc %s gave no answer in %d s" % (" ".join(args), limit))
            return None
        except OSError as error:
            self.say("hc %s: %s" % (" ".join(args), error))
            return None
        return done.stdout if done.returncode == 0 else None

    def socket_up(self):
        try:
            return stat.S_ISSOCK(os.lstat(self.socket).st_mode)
        except OSError:
            return False

    def core_id(self, limit):
        """The id in a fresh status reply, asked again until `limit` seconds have passed.

        Never asked without the socket: `hc` starts a core when none runs.
        """
        deadline = time.monotonic() + limit
        while True:
            if self.socket_up():
                reply = self.run_hc(STATUS, "lane_hc_socket", "server", "status", "--json")
                try:
                    core = json.loads(reply or b"")["core"]["id"]
                    if re.fullmatch(r"[0-9a-f]{32}", core):
                        return core
                except (ValueError, KeyError, TypeError):
                    pass
            if time.monotonic() >= deadline:
                return None
            time.sleep(POLL)

    def not_default(self, core):
        return self.check('lane_check_not_default "$1" "$2"', core, self.default_ids)

    def lane_gone(self):
        return os.getppid() != self.lane

    def stop_asked(self):
        """The lane's reason to keep the root ("" for none), or None when it hasn't asked."""
        try:
            with open(self.path("stop"), encoding="utf-8") as file:
                return file.read().strip()
        except OSError:
            return None

    def start_and_pin(self):
        self.started = True
        if self.run_hc(START, "lane_hc", "server", "start", "--json") is None:
            raise Unverified("the core did not start")
        core = self.core_id(PIN)
        if core is None:
            raise Unverified("the core did not answer its status")
        if not self.not_default(core):
            raise Unverified("the core's id is a default core's")
        self.pin = core
        with open(self.path("pin.new"), "w", encoding="utf-8") as file:
            file.write(core + "\n")
        os.rename(self.path("pin.new"), self.path("pin"))

    def wait_for_end(self, alive):
        while True:
            reason = self.stop_asked()
            if reason is not None:
                if reason:
                    self.keep.append(reason)
                return
            if self.lane_gone():
                self.say("the lane is gone; cleaning up %s" % self.root)
                self.wait_for_orphans(alive)
                return
            time.sleep(POLL)

    def wait_for_orphans(self, alive):
        deadline = time.monotonic() + ORPHANS
        while True:
            try:
                if os.read(alive, 1) == b"":
                    return  # No writer is left.
            except OSError as error:
                if error.errno != errno.EAGAIN:
                    raise
            if time.monotonic() >= deadline:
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
        # A core that was restarting when the run ended is still coming back.
        core = self.core_id(SOCKET_BACK)
        if core is None:
            raise Unverified("its core may still run: it does not answer")
        if not self.not_default(core) or not self.check('lane_check_core_id "$1" "$2"', core, self.pin):
            raise Unverified("refusing to stop a core that is not the lane's own")
        reply = self.run_hc(STOP, "lane_hc_socket", "server", "stop", "--json")
        try:
            stopped = json.loads(reply or b"")["stopped"] is True
        except (ValueError, KeyError, TypeError):
            stopped = False
        if not stopped:
            raise Unverified("its core may still run: the stop was not confirmed")
        # Not another status: with no core running, hc would start one.
        deadline = time.monotonic() + SOCKET_GONE
        while os.path.lexists(self.socket):
            if time.monotonic() >= deadline:
                raise Unverified("its core may still run: its socket is still there")
            time.sleep(POLL)

    def clean_up(self):
        if not self.installer_gone():
            self.keep.append("the installer helper or its installer may still run")
        if self.started:
            try:
                self.stop_core()
                self.say("checked the core pin and stopped the private core")
            except Unverified as why:
                self.keep.append(str(why))
        if not self.keep:
            if self.check('lane_check_root "$1" && lane_check_kind "$1" dir', self.root):
                # Again if a file landed in the root meanwhile.
                for _ in range(5):
                    shutil.rmtree(self.root, ignore_errors=True)
                    if not os.path.lexists(self.root):
                        break
                    time.sleep(POLL)
            if not os.path.lexists(self.root):
                return 0
            self.keep.append("it could not be removed")
        self.say("kept %s (session %s): %s" % (self.root, self.session, "; ".join(self.keep)))
        return 1


def main(args):
    keeper = Keeper(*args)
    # Out of the lane's process group before there is a core to lose. Handlers rather than
    # SIG_IGN, which the `hc` children would inherit.
    os.setsid()
    for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(number, lambda *_: None)
    os.chdir("/")
    keeper.prepare()
    alive = os.open(keeper.path("alive"), os.O_RDONLY | os.O_NONBLOCK)
    if not keeper.lane_gone() and keeper.stop_asked() is None:
        try:
            keeper.start_and_pin()
            keeper.wait_for_end(alive)
        except (Unverified, OSError) as why:
            keeper.say(str(why))
    return keeper.clean_up()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
