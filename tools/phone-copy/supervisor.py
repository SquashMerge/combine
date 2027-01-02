"""Runs one device of the iPhone simulator from its start to its end.

    python3 -I -B supervisor.py ROOT SLOT-FILE HELD

`phone_copy.start` runs this in a session of its own, with the plan in ROOT/plan.json. It outlives that call and
answers on ROOT/control.sock (tools/app-copy/life.py). It starts the remover first, then makes the device, boots
it, and installs and opens the app. When it is asked to, when the device ends or when a limit is reached, it ends
the calls under way and then itself. The remover deletes the device, also when this one is killed.
"""

import contextlib
import os
import re
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.dirname(HERE)
sys.path[:0] = [HERE, os.path.join(TOOLS, "app-copy"), os.path.join(TOOLS, "herdr-core-keeper")]

import keeper  # noqa: E402
import life  # noqa: E402
import remover  # noqa: E402
import sim  # noqa: E402
import slots  # noqa: E402
from life import Ends  # noqa: E402

LIMITS = {
    "ready": 600,  # the first boot of a new device, on a Mac that is busy
    "create": 120,
    "call": 120,  # any other call of simctl
    "picture": 30,
    "idle": 600,  # without a call
    "total": 3600,
    "calls": remover.CALLS,
    "settle": 3,  # seconds the app has to run before the copy is ready
}
LOOKS = 5  # seconds between two looks at whether the device runs
AGAIN = 0.5  # seconds before the second look for an app that the first one missed
LOG_KEPT = 1 << 20  # bytes of the app's log that stay after the copy, its last ones


def is_running(pid, device):
    """Whether this process is there and is one of the device's: its command or its folder names it."""
    if pid is None:
        return False
    seen = subprocess.run(["/bin/ps", "-ww", "-o", "stat=,command=", "-p", str(pid)], stdout=subprocess.PIPE).stdout.decode(errors="replace")
    return device in seen and not seen.startswith("Z")


class Supervisor(life.Life):
    def __init__(self, root, slot, held):
        super().__init__(root, slot, held, LIMITS)
        self.simctl = sim.in_set(self.plan["simctl"], root)
        self.device = self.pid = self.remover = None
        self.looked = time.monotonic()

    def start_remover(self):
        with open(self.path("remover.log"), "ab") as log:
            self.remover = subprocess.Popen(
                [sys.executable, "-I", "-B", os.path.join(HERE, "remover.py"), self.root, self.slot, str(self.held)],
                stdin=subprocess.PIPE, stdout=log, stderr=log, pass_fds=(self.held,),
            )
        end = time.monotonic() + self.limits["call"]
        while remover.SAYS + "ready" not in self.remover_says():
            self.look()
            if time.monotonic() >= end:
                raise Ends("its remover didn't start")
            time.sleep(life.POLL)

    def remover_says(self):
        with open(self.path("remover.log"), encoding="utf-8", errors="replace") as file:
            return file.read()

    def run_simctl(self, *args, limit=None, keep=False):
        """What a call says. It holds `alive`, so the remover waits for it. `keep`: an end waits for it as well,
        and at its limit it goes on by itself, as what it asked for would still come."""
        limit = self.limits[limit or "call"]
        end = time.monotonic() + limit
        with tempfile.TemporaryFile() as said, tempfile.TemporaryFile() as wrong:
            child = subprocess.Popen(
                [*self.simctl, *args], env=sim.environment(), stdin=subprocess.DEVNULL, stdout=said, stderr=wrong, pass_fds=(self.alive,),
            )
            try:
                while child.poll() is None:
                    if not keep and self.now:
                        raise Ends(self.why)
                    if not keep and self.state == "starting":
                        self.look()
                    if time.monotonic() >= end:
                        raise Ends("simctl %s took more than %d s" % (args[0], limit))
                    time.sleep(life.POLL)
            finally:
                if child.poll() is None and not keep:
                    child.kill()
                    child.wait()
            said.seek(0)
            wrong.seek(0)
            if child.returncode:
                words = wrong.read().decode(errors="replace")
                with self.log("simctl.log") as log:
                    log.write(("simctl %s failed (%d): %s\n" % (args[0], child.returncode, words)).encode())
                raise sim.Failed("simctl %s failed (%d); logs/simctl.log has its words" % (args[0], child.returncode))
            return said.read().decode(errors="replace").strip()

    def start_device(self):
        plan = self.plan
        device = self.run_simctl("create", "combine-" + self.copy, plan["kind"], plan["runtime"], limit="create", keep=True)
        if not sim.is_id(device):
            raise Ends("simctl create gave no ID")
        slots.note(self.slot, self.copy, device_id=device)
        self.device = device
        self.run_simctl("boot", device)
        # It says so once the device can be used.
        self.run_simctl("bootstatus", device, limit="ready")
        if plan.get("scheme"):
            self.run_simctl("ui", device, "appearance", plan["scheme"])

    def start_app(self):
        plan = self.plan
        self.run_simctl("install", self.device, plan["app"])
        # `simctl` puts what is in /tmp into the device's own folder of that name.
        log = "/tmp/combine-app.log"
        try:
            said = self.run_simctl("launch", "--stdout=" + log, "--stderr=" + log, self.device, plan["bundle"], *plan["args"])
        except sim.Failed as why:
            raise Ends("the app didn't open, or ended as it did: %s" % why) from why
        finally:
            in_device = os.path.join(sim.set_of(self.root), self.device, "data" + log)
            if os.path.isfile(in_device):
                os.symlink(in_device, self.path("logs", "app.log"))
        found = re.fullmatch(re.escape(plan["bundle"]) + r": (\d+)", said)
        if found is None:
            raise Ends("simctl launch gave no process")
        self.pid = int(found[1])
        end = time.monotonic() + self.limits["settle"]
        misses = 0
        while misses or time.monotonic() < end:
            self.look()
            # Once may be before the process has become the app's program.
            misses = 0 if is_running(self.pid, self.device) else misses + 1
            if misses == 2:
                raise Ends("the app ended by itself within %d s of its start" % self.limits["settle"])
            time.sleep(AGAIN if misses else life.POLL)

    # What `life` asks for.

    def look(self):
        """Raises Ends when something ended, a limit is reached or somebody asked."""
        idle = self.look_at_asked()
        if self.remover.poll() is not None:
            raise Ends("its remover ended by itself (%d)" % self.remover.returncode)
        if not (keeper.is_same(self.root, self.identity) and keeper.is_same(sim.set_of(self.root), self.set)):
            raise Ends("its folder is gone")
        if self.state == "ready" and time.monotonic() - self.looked >= LOOKS:
            self.looked = time.monotonic()
            with contextlib.suppress(sim.Failed):  # One that gives no answer says nothing about the device.
                if sim.devices(self.simctl, holds=(self.alive,)).get(self.device, (None, None))[1] != "Booted":
                    raise Ends("its device isn't running any more")
        self.look_at_time(idle)

    def about(self):
        said = self.about_life()
        if self.device is not None:
            said["device"] = self.device
        if self.pid is not None:
            said["app_running"] = is_running(self.pid, self.device)
        said["processes"] = {"supervisor": os.getpid(), **({"remover": self.remover.pid} if self.remover else {})}
        return said

    def is_over(self):
        return False

    def do(self, call):
        if call.get("op") != "picture":
            return {"problem": "there is no call %r" % call.get("op")}
        try:
            return self.picture()
        except (Ends, sim.Failed) as why:
            return self.about() if self.why is not None else {"problem": str(why)}

    def picture(self):
        """The device's screen, made as small as its points: a place in it is one on the screen."""
        self.tries += 1
        whole, made = self.path("whole.jpg"), self.path("pictures", "%d.jpg" % self.tries)
        try:
            self.run_simctl("io", self.device, "screenshot", "--type=jpeg", whole, limit="picture")
            wide, high = (max(1, round(side / self.plan["scale"])) for side in self.size_of(whole))
            self.sips("--resampleHeightWidth", str(high), str(wide), whole, "--out", made)
        finally:
            with contextlib.suppress(FileNotFoundError):
                os.unlink(whole)
        if self.size_of(made) != [wide, high]:
            raise sim.Failed("its picture couldn't be made smaller")
        self.add_picture()
        return {"picture": made, "width": wide, "height": high, "app_running": is_running(self.pid, self.device)}

    def sips(self, *args):
        """What macOS's own tool for pictures says."""
        try:
            said = subprocess.run(["/usr/bin/sips", *args], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=self.limits["picture"])
        except subprocess.TimeoutExpired as error:
            raise sim.Failed("sips took too long") from error
        if said.returncode:
            raise sim.Failed("sips failed: %s" % said.stderr.strip()[-200:])
        return said.stdout

    def size_of(self, picture):
        """Its width and height."""
        found = re.findall(r"pixel(?:Width|Height): (\d+)", self.sips("-g", "pixelWidth", "-g", "pixelHeight", picture))
        if len(found) != 2:
            raise sim.Failed("sips can't read the picture")
        return [int(side) for side in found]

    def keep_logs(self):
        """The app's log is a link into the device, and may be as long as the app likes. Its end stays."""
        log = self.path("logs", "app.log")
        if os.path.islink(log):
            last = b""
            # The app could have put a pipe there.
            with contextlib.suppress(OSError), open(os.open(log, os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC), "rb") as file:
                file.seek(max(0, os.fstat(file.fileno()).st_size - LOG_KEPT))
                last = file.read(LOG_KEPT)
            os.unlink(log)
            with open(log, "xb") as file:
                file.write(last)
        super().keep_logs()

    def run(self):
        self.begin()
        os.mkdir(self.path("pictures"), 0o700)
        os.mkdir(sim.set_of(self.root), 0o700)
        self.set = keeper.identity(sim.set_of(self.root))
        slots.note(self.slot, self.copy, set=self.set)
        try:
            self.start_remover()
            self.start_device()
            self.start_app()
            with self.changed:
                self.state, self.used = "ready", time.monotonic()
                self.changed.notify_all()
            while True:
                self.look()
                time.sleep(life.POLL)
        except (Ends, sim.Failed, OSError) as why:
            self.end(str(why))
        print("it ends: %s" % self.why, flush=True)
        self.end_calls()
        if not self.asked:
            try:
                self.keep_logs()
            except OSError as error:
                print("its logs aren't kept: %s" % error, flush=True)
        # `alive` and the remover's input close with this process, and the remover goes on.


if __name__ == "__main__":
    Supervisor(*sys.argv[1:]).run()
