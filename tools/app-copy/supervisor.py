"""Runs one private copy of the app from its start to its end.

    python3 -I -B supervisor.py ROOT SLOT-FILE HELD

`app_copy.start` runs this in a session of its own, with the plan in ROOT/plan.json. It outlives that
call and answers on ROOT/control.sock. It tests the walls first. Then it starts, in this order, the keeper
with the copy's herdr-core (tools/herdr-core-keeper), the daemon on its leash, the terminals and the app, and
asks macOS whether each of the three has a wall and answers for itself. Meanwhile a page in the app's program asks for a
port of this Mac, and no page of Combine is loaded before that is known to be refused. The copy is ready once
Combine lists the terminals' space. When it is asked to, when a part ends or when a limit is reached, it
ends them: calls under way first, then the app, then the daemon.
Closing ROOT/alive then lets the keeper stop the core, remove ROOT and clear the slot.

If this one is killed, the app and the leash see the end of their input and the keeper that of the pipe,
which the app and the leash hold too. So the keeper still comes last.

It signals only its own children that it hasn't reaped, and saves no process ID.
"""

import contextlib
import json
import os
import select
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.dirname(HERE)
sys.path[:0] = [HERE, os.path.join(TOOLS, "herdr-core-keeper")]

import keeper  # noqa: E402
import life  # noqa: E402
import own  # noqa: E402
import walls  # noqa: E402
from life import PICTURES_KEPT, Ends  # noqa: E402, F401

POLL = 0.05
LIMITS = {
    "ready": 60,  # each of core, daemon, app and its space, to be there
    "core": 10,  # one call to the herdr-core
    "step": 120,  # one call to the app
    "idle": 600,  # without a call
    "total": 3600,
    "quit": 5,  # the app, before it is killed
    "client": 60,  # the app and the leash, once this one is gone
    "back": 30,  # a core that doesn't answer at the end
}
LAST_LOOK = 5  # seconds for what the page shows when it isn't as it has to be
SOL_LOCAL, LOCAL_PEERPID = 0, 2  # sys/un.h


def listens(path, root, noted_root):
    """The process that listens on a socket of the copy."""
    with keeper.connect(path, root, noted_root, 10) as line:
        return line.getsockopt(SOL_LOCAL, LOCAL_PEERPID)


class Supervisor(life.Life):
    def __init__(self, root, slot, held):
        super().__init__(root, slot, held, LIMITS)
        self.keeper = self.daemon = self.app = self.core = None
        self.asks = self.decoy = None
        self.waited = None  # seconds that the start took longer for the test of what a page can reach
        self.seen = None  # what the app or the core answered last, when that is why it ends

    # What it starts.

    def start_keeper(self):
        session = "c" + self.copy
        self.core_socket = self.path("run", "herdr-core", session + ".sock")
        copy = {"slot": self.slot, "copy": self.copy, "client": self.limits["client"], "back": self.limits["back"]}
        with open(self.path("keeper.log"), "ab") as log:
            self.keeper = subprocess.Popen(
                [
                    sys.executable, "-I", "-B", os.path.join(TOOLS, "herdr-core-keeper", "keeper.py"),
                    os.path.join(TOOLS, "herdr-core-lane.sh"), str(os.getpid()), self.root, session,
                    self.core_socket, self.plan["hc"], self.plan.get("default_ids", ""), json.dumps(copy),
                ],
                stdin=subprocess.DEVNULL, stdout=log, stderr=log, pass_fds=(self.held,),
            )
        self.wait_for("pin", "its herdr-core")
        with open(self.path("pin"), encoding="utf-8") as file:
            self.pin = file.read().strip()
        self.watch_core()

    def watch_core(self):
        """Opens a connection that ends when the core does."""
        try:
            self.core = keeper.connect(self.core_socket, self.root, self.identity, keeper.STATUS)
            core, self.core_process = keeper.status(self.core)
            same = core == self.pin
        except (OSError, ValueError):
            same = False
        if not same:
            raise Ends("its herdr-core is gone")

    def start_daemon(self):
        with self.log("daemon.log") as log:
            self.daemon = subprocess.Popen(
                [sys.executable, "-I", "-B", os.path.join(HERE, "leash.py"), str(self.alive), *self.plan["daemon"]["run"]],
                env=self.plan["daemon"]["env"], cwd=self.root,
                stdin=subprocess.PIPE, stdout=log, stderr=log, pass_fds=(self.alive,),
            )
        self.wait_for(self.plan["daemon"]["ready"], "its daemon")

    @contextlib.contextmanager
    def asking_core(self):
        """Gives what asks the core: a function of a method and of what goes with it, on one connection."""
        limit = self.limits["core"]
        with keeper.connect(self.core_socket, self.root, self.identity, limit) as line:
            if keeper.status(line)[0] != self.pin:
                raise ValueError("another core answers there")
            yield lambda method, more: keeper.ask(line, method, limit, more)

    def start_terminals(self):
        for terminal in self.plan.get("terminals", ()):
            try:
                with self.asking_core() as ask:
                    ask("terminal.run", terminal)
            except keeper.Refused as error:
                self.seen = {"herdr_core": error.error}
                raise Ends("its herdr-core refused its terminal %s" % terminal["name"]) from error
            except (OSError, ValueError) as error:
                raise Ends("its terminal %s didn't start: %s" % (terminal["name"], error)) from error

    def terminals(self):
        """What is on the screen of each terminal. The page only draws that, and has no text of it."""
        shown = []
        try:
            with self.asking_core() as ask:
                for terminal in ask("terminal.list", {})["terminals"]:
                    name = terminal.get("name") or terminal["address"]
                    try:
                        shown.append({"name": name, "text": ask("terminal.read", {"terminal": name})["text"]})
                    except keeper.Refused as error:
                        if error.kind != "not_found":  # It has gone since.
                            raise
        except (OSError, ValueError, KeyError, TypeError) as error:
            more = {"herdr_core": error.error} if isinstance(error, keeper.Refused) else {}
            return {"problem": "its herdr-core doesn't say what they show: %s" % error, **more}
        return shown

    def start_asking(self):
        """Has a page ask for a port of this Mac in the ways that walls.PAGE_TRIES has: in the app's own program,
        behind the app's wall, and before there is an app."""
        if self.decoy is None:
            self.decoy = walls.Decoy()
        with contextlib.suppress(FileNotFoundError):
            os.unlink(self.path("decoy.json"))  # an earlier run's
        env = {**self.plan["app"]["env"], "COPY_ALIVE": str(self.alive), "COPY_DECOY": str(self.decoy.port)}
        with self.log("decoy.log") as log:
            self.asks = subprocess.Popen(
                self.plan["app"]["run"], env=env, cwd=self.root,
                stdin=subprocess.PIPE, stdout=log, stderr=log, pass_fds=(self.alive,),
            )

    def wait_for_refusal(self):
        """Until it is proven that a page reaches no port. A Mac that is very busy gets a second run for it."""
        began = time.monotonic()
        why = self.why_unproven()
        if why is not None:
            print("a page's tries, once more: %s" % why, flush=True)
            self.start_asking()
            why = self.why_unproven()
        if why is not None:
            raise Ends("it couldn't be proven that a page in it reaches no port of this Mac: " + why)
        self.decoy.close()
        self.waited = time.monotonic() - began

    def why_unproven(self):
        """Waits for the end of a run. Ends the copy when somebody came, and says what else is missing."""
        end = time.monotonic() + self.limits["ready"]
        why = None
        while self.asks.poll() is None:
            self.look_at_decoy()
            self.look()
            if time.monotonic() >= end:
                why = "the page took more than %d s" % self.limits["ready"]
                self.asks.kill()
                self.asks.wait()
                break
            time.sleep(POLL)
        self.let_go(self.asks)
        if why is None and self.asks.returncode:
            why = "its program failed (%d)" % self.asks.returncode
        if why is None:
            missing = walls.unproven(self.path("decoy.json"))
            why = "no refusal of " + ", ".join(missing) if missing else None
        # Last, so that whoever came until now is seen.
        self.look_at_decoy()
        return why

    def look_at_decoy(self):
        if self.decoy.was_reached():
            raise Ends("a page in it could reach a port of this Mac")

    def wait_for_space(self):
        """Until the rail of Combine's own page has a row for the space. A key that is sent sooner may be lost."""
        space = self.plan.get("space")
        end = time.monotonic() + self.limits["ready"]
        while space is not None:
            self.look()
            left = end - time.monotonic()
            if left <= 0:
                self.seen = self.ask_app({"op": "read"}, LAST_LOOK).get("answer")
                raise Ends("Combine didn't list its space in %d s" % self.limits["ready"])
            if (self.ask_app({"op": "lists", "space": space}, left).get("answer") or {}).get("listed") is True:
                return
            time.sleep(POLL)

    def start_app(self):
        env = {**self.plan["app"]["env"], "COPY_ALIVE": str(self.alive)}
        if self.plan["walled"]:
            # The app tests its wall by itself too.
            env.update(COPY_OUTSIDE=walls.outside(self.state_folder), COPY_OUTSIDE_HOME=walls.home())
        with self.log("app.log") as log:
            self.app = subprocess.Popen(
                self.plan["app"]["run"],
                env=env, cwd=self.root,
                stdin=subprocess.PIPE, stdout=log, stderr=log, pass_fds=(self.alive,),
            )
        self.wait_for("drive.sock", "the app")
        self.drive = keeper.identity(self.path("drive.sock"))

    def test_walls(self):
        """Before anything runs behind them."""
        wrong = walls.problems(self.root, self.state_folder)
        if wrong:
            raise Ends("its walls don't hold: " + "; ".join(wrong))

    def test_parts(self):
        """Each of the three has a wall. Which one it is was tried before. And whom macOS holds responsible:
        this one for its helpers, each of the others for itself."""
        me = os.getpid()
        daemon = listens(self.path(self.plan["daemon"]["ready"]), self.root, self.identity)
        for what, process in (("the daemon", daemon), ("the app", self.app.pid), ("the herdr-core", self.core_process)):
            if not own.is_walled(process):
                raise Ends("%s (%d) runs without a wall" % (what, process))
        for what, process, answers in (
            ("the supervisor", me, me), ("the keeper", self.keeper.pid, me), ("the leash", self.daemon.pid, me),
            ("the daemon", daemon, daemon), ("the app", self.app.pid, self.app.pid),
            ("the herdr-core", self.core_process, self.core_process),
        ):
            found = own.responsible(process)
            if found != answers:
                raise Ends("macOS holds process %d responsible for %s (%d), not %d" % (found, what, process, answers))

    def wait_for(self, name, what):
        end = time.monotonic() + self.limits["ready"]
        while not os.path.lexists(self.path(name)):
            self.look()
            if time.monotonic() >= end:
                raise Ends("%s wasn't there in %d s" % (what, self.limits["ready"]))
            time.sleep(POLL)

    def look(self):
        """Raises Ends when something ended, a limit is reached or somebody asked."""
        idle = self.look_at_asked()
        for child, what in ((self.app, "the app"), (self.daemon, "its daemon"), (self.keeper, "its keeper")):
            if child is not None and child.poll() is not None:
                raise Ends("%s ended by itself (%d)" % (what, child.returncode))
        if self.core is not None and select.select([self.core], [], [], 0)[0]:
            # The connection ended, or says what nobody asked. The core may still be there.
            self.core.close()
            self.watch_core()
        self.look_at_time(idle)

    # What it is asked.

    def about(self):
        said = self.about_life()
        children = {"keeper": self.keeper, "leash": self.daemon, "app": self.app}
        said["processes"] = {name: child.pid for name, child in children.items() if child is not None}
        said["processes"]["supervisor"] = os.getpid()
        if self.waited is not None:
            said["waited_for_page_test"] = round(self.waited, 1)
        if self.seen is not None:
            said["from_app"] = self.seen
        return said

    def do(self, call):
        if call.get("op") == "picture":
            return self.picture()
        said = self.ask_app(call)
        if "answer" in said and call.get("op") == "read" and call.get("terminals"):
            said["terminals"] = self.terminals()
        return said

    def picture(self):
        """Has the app write one, of its whole window, and says where. Only the newest stay, and a try that
        makes none takes none away."""
        self.tries += 1
        said = self.ask_app({"op": "picture", "name": self.tries})
        # A file that the app doesn't speak of is no picture.
        if "width" not in said.get("answer", ()):
            return said
        try:
            self.open_picture(self.tries).close()
        except OSError as error:
            return {"answer": {"problem": "its file isn't one of the copy's: %s" % error}}
        said["picture"] = self.path("pictures", "%d.jpg" % self.tries)
        self.add_picture()
        return said

    def ask_app(self, call, limit=None):
        limit = self.limits["step"] if limit is None else limit
        end = time.monotonic() + limit
        got = b""
        try:
            path = self.path("drive.sock")
            with keeper.connect(path, self.root, self.identity, limit, self.drive) as line:
                # Sent in pieces: an app that takes nothing holds this up no longer than one that says nothing.
                line.setblocking(False)
                left = json.dumps(call).encode() + b"\n"
                while not got.endswith(b"\n"):
                    if self.now:
                        return self.about()
                    if time.monotonic() >= end:
                        return {"problem": "the app gave no answer in %d s" % limit}
                    has_more, takes_more, _ = select.select([line], [line] if left else [], [], POLL)
                    if takes_more:
                        left = left[line.send(left):]
                    if has_more:
                        more = line.recv(65536)
                        if not more:
                            raise ConnectionError("it closed the connection")
                        got += more
            return {"answer": json.loads(got)}
        except (OSError, ValueError) as error:
            # Mostly since the app is gone, which `look` finds in a moment.
            with self.changed:
                self.changed.wait_for(lambda: self.why is not None, 1)
            if self.why is not None:
                return self.about()
            return {"problem": "the app gave no answer: %s" % error}

    # Its life.

    def run(self):
        self.begin()
        try:
            if self.plan["walled"]:
                self.test_walls()
                self.start_asking()
            self.start_keeper()
            self.start_daemon()
            self.start_terminals()
            if self.plan["walled"]:
                self.wait_for_refusal()
            self.start_app()
            if self.plan["walled"]:
                self.test_parts()
            self.wait_for_space()
            with self.changed:
                self.state, self.used = "ready", time.monotonic()
                self.changed.notify_all()
            while True:
                self.look()
                time.sleep(POLL)
        except (Ends, OSError) as why:
            # A call that waits for an app that is gone has nothing to wait for.
            self.end(str(why), now=self.app is not None and self.app.poll() is not None)
        self.finish()

    def finish(self):
        print("it ends: %s" % self.why, flush=True)
        self.end_calls()
        for program in (self.asks, self.app):
            if program is None:
                continue
            self.let_go(program)
            try:
                program.wait(self.limits["quit"])
            except subprocess.TimeoutExpired:
                program.kill()
            # As long as it takes: what isn't reaped may still use the core.
            program.wait()
        if self.daemon is not None:
            self.let_go(self.daemon)
            self.daemon.wait()
        if self.core is not None:
            self.core.close()
        if not self.asked:
            try:
                self.keep_logs()
            except OSError as error:
                print("its logs aren't kept: %s" % error, flush=True)
        # `alive` closes with this process, and the keeper goes on.

    def is_over(self):
        return self.app.poll() is not None

    @staticmethod
    def let_go(child):
        try:
            child.stdin.close()
        except OSError:
            pass


if __name__ == "__main__":
    Supervisor(*sys.argv[1:]).run()
