"""What the life of every copy has that a supervisor here or in tools/phone-copy looks after: its socket and its
calls, its limits, its pictures and the logs that stay. What it starts and how that ends is each one's own.
"""

import contextlib
import json
import os
import shutil
import signal
import socket
import stat
import threading
import time

import keeper
import slots

POLL = 0.05
LOGS_KEPT = 5
PICTURES_KEPT = 20
RECORD = "copy.json"  # in a folder with logs


class Ends(Exception):
    """The copy can't go on."""


class Life:
    """Whoever takes this up has `about`, `do` for a call, and `is_over`: whether calls wait for nothing."""

    def __init__(self, root, slot, held, limits):
        self.root, self.slot, self.held = root, slot, int(held)
        self.identity = keeper.identity(root)
        self.copy = root.rsplit(".", 1)[1]
        self.state_folder = os.path.dirname(slot)
        with open(self.path("plan.json"), encoding="utf-8") as file:
            self.plan = json.load(file)
        self.limits = {**limits, **self.plan.get("limits", {})}
        self.began = self.used = time.monotonic()
        self.state = "starting"
        # Why it ends. `asked`: somebody wanted it to. `now`: calls under way don't hold it.
        self.why, self.asked, self.now = None, False, False
        self.told = False
        self.calls = 0
        self.tries = 0  # at a picture, each with its number as its name
        self.made = []  # the numbers of those that are there, the newest last
        self.changed = threading.Condition()
        self.one_call = threading.Lock()

    def path(self, *names):
        return os.path.join(self.root, *names)

    def end(self, why, asked=False, now=False):
        """Asks for the end. The first reason stays."""
        with self.changed:
            if self.why is None:
                self.why, self.asked = why, asked
            self.now = self.now or now
            self.changed.notify_all()

    def log(self, name):
        return open(self.path("logs", name), "ab")

    def begin(self):
        """Before it starts anything."""
        # Handlers rather than SIG_IGN, which its programs would inherit.
        for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            signal.signal(number, self.on_signal)
        os.mkdir(self.path("logs"), 0o700)
        self.listen()
        os.mkfifo(self.path("alive"), 0o600)
        self.alive = os.open(self.path("alive"), os.O_RDWR | os.O_CLOEXEC)
        slots.note(self.slot, self.copy, alive=keeper.identity(self.path("alive")))

    def on_signal(self, *_):
        self.told = True

    def look_at_asked(self):
        """Raises Ends when somebody asked for the end, and gives the seconds without a call."""
        if self.told:
            self.end("it was told to end", asked=True)
        with self.changed:
            if self.why is not None:
                raise Ends(self.why)
            return self.state == "ready" and not self.calls and time.monotonic() - self.used

    def look_at_time(self, idle):
        if time.monotonic() - self.began >= self.limits["total"]:
            self.end("it ran for %d s, the longest it may" % self.limits["total"], now=True)
        elif idle and idle >= self.limits["idle"]:
            self.end("nobody used it for %d s" % self.limits["idle"])

    def listen(self):
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(self.path("control.sock"))
        listener.listen(16)
        slots.note(self.slot, self.copy, control=keeper.identity(self.path("control.sock")))
        threading.Thread(target=self.accept, args=(listener,), daemon=True).start()

    def accept(self, listener):
        while True:
            client, _ = listener.accept()
            threading.Thread(target=self.serve, args=(client,), daemon=True).start()

    def serve(self, client):
        with client:
            try:
                client.settimeout(10)
                asked = json.loads(client.makefile("r", encoding="utf-8").readline())
                client.settimeout(None)
                said = self.answer(asked)
            except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
                said = {"problem": "this is no call: %s" % error}
            try:
                client.sendall(json.dumps(said).encode() + b"\n")
            except OSError:
                pass  # It didn't wait.

    def answer(self, asked):
        if asked.get("copy") != self.copy:
            return {"state": "ended", "why": "this is another copy"}
        operation = asked["op"]
        if operation == "stop":
            self.end("it was asked to stop", asked=True)
        elif operation == "ready":
            with self.changed:
                self.changed.wait_for(lambda: self.state != "starting" or self.why is not None)
        elif operation == "call":
            return self.call(asked["call"])
        elif operation != "about":
            return {"problem": "there is no %r" % operation}
        return self.about()

    def about_life(self):
        with self.changed:
            said = {"state": "ending", "why": self.why} if self.why is not None else {"state": self.state}
            said["calls"] = self.calls  # under way
        return said

    def call(self, call):
        """Does a call, one at a time, and gives its answer."""
        with self.changed:
            if self.why is not None:
                return self.about()
            if self.state != "ready":
                return {"problem": "it isn't ready yet"}
            self.calls += 1
        try:
            with self.one_call:
                if self.why is not None:
                    return self.about()  # It waited for another, and the end came first.
                return self.do(call)
        finally:
            with self.changed:
                self.calls -= 1
                self.used = time.monotonic()
                self.changed.notify_all()

    def end_calls(self):
        """Lets the calls under way finish or reach their limits."""
        end = self.began + self.limits["total"]
        with self.changed:
            while self.calls and not self.now:
                self.changed.wait(POLL)
                if self.is_over() or time.monotonic() >= end:
                    self.now = True

    def add_picture(self):
        """The one of this try is there. Only the newest stay."""
        self.made.append(self.tries)
        if len(self.made) > PICTURES_KEPT:
            with contextlib.suppress(OSError), self.pictures() as folder:
                os.unlink("%d.jpg" % self.made.pop(0), dir_fd=folder)

    @contextlib.contextmanager
    def pictures(self):
        """Their folder, which the app makes. No link is followed to it, nor from it: this isn't behind its wall."""
        folder = os.open(self.path("pictures"), os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
        try:
            yield folder
        finally:
            os.close(folder)

    def open_picture(self, number):
        with self.pictures() as folder:
            # A pipe there would have it wait.
            flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC
            file = os.fdopen(os.open("%d.jpg" % number, flags, dir_fd=folder), "rb")
        if not stat.S_ISREG(os.fstat(file.fileno()).st_mode):
            file.close()
            raise OSError("it is no plain file")
        return file

    def keep_logs(self):
        state = self.state_folder
        kept = os.path.join(state, self.copy)
        shutil.copytree(self.path("logs"), kept)
        # The last thing that somebody saw of it.
        if self.made:
            with contextlib.suppress(OSError), self.open_picture(self.made[-1]) as picture:
                with open(os.path.join(kept, "last.jpg"), "wb") as file:
                    shutil.copyfileobj(picture, file)
        with open(os.path.join(kept, "why"), "w", encoding="utf-8") as file:
            file.write(self.why + "\n")
        with open(os.path.join(kept, RECORD), "w", encoding="utf-8") as file:
            json.dump({"logs_of_copy": self.copy, "folder": keeper.identity(kept)}, file)
        runs = [(os.path.join(state, name), record) for name in os.listdir(state) if (record := log_record(state, name))]
        runs.sort(key=lambda run: os.path.getmtime(run[0]), reverse=True)
        for old, record in runs[LOGS_KEPT:]:
            keeper.remove(old, record["folder"])


def log_record(state, name):
    """What a folder with the logs of a copy says of itself. None for any other, whatever its name."""
    try:
        with open(os.path.join(state, name, RECORD), encoding="utf-8") as file:
            record = json.load(file)
        if record["logs_of_copy"] == name and keeper.is_same(os.path.join(state, name), record["folder"]):
            return record
    except (OSError, ValueError, KeyError, TypeError):
        pass
    return None
