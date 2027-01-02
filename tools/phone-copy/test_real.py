"""Tests simulated iPhones of an agent's with Apple's simulator and a small app of our own (try_app).

    sh tools/verify-phone-copy [CASE...]

That builds the app. Each case makes a device of its own, which is deleted after it. No window appears, no setting
of Xcode changes, and no device of Xcode's own set is touched: that is checked.
"""

import os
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

import phone_copy  # noqa: E402
import sim  # noqa: E402
import slots  # noqa: E402

APP = os.environ.get("COMBINE_TRY_APP", "")


def others():
    """The devices in Xcode's own set. A copy's is never among them. Whether one runs is its owner's."""
    return {device: name for device, (name, _) in sim.devices(sim.SIMCTL).items()}


def logs():
    """Whose device has left logs."""
    return set(os.listdir(os.path.expanduser(sim.LOGS)))


class RealTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="phone-copy-real."))
        self.addCleanup(shutil.rmtree, self.dir, True)
        self.state = str(self.dir / "state")
        self.others = others()
        self.addCleanup(self.end_all)

    def end_all(self):
        for entry in slots.read(self.state).values():
            if phone_copy.stop(entry["copy"], self.state)["state"] != "ended":
                phone_copy.recover(entry["copy"], self.state)

    def start(self, *args, **more):
        began = time.monotonic()
        said = phone_copy.start_app(self.state, APP, args=args, **more)
        self.assertEqual(said["state"], "ready", said)
        print("ready after %.0f s, load %.0f" % (time.monotonic() - began, os.getloadavg()[0]), flush=True)
        return said

    def assert_nothing_left(self, device, root):
        self.assertNotIn(device, logs())
        self.assertFalse(os.path.lexists(root))
        self.assertTrue(sim.until(lambda: subprocess.run(["/usr/bin/pgrep", "-f", device], capture_output=True).returncode == 1, 20))
        self.assertEqual(slots.read(self.state), {})
        self.assertEqual(others(), self.others)

    def colour(self, picture):
        """Of the point a fifth down in the middle."""
        small = self.dir / "small.bmp"
        subprocess.run(["/usr/bin/sips", "--resampleHeightWidth", "5", "1", "-s", "format", "bmp", picture, "--out", str(small)], check=True, capture_output=True)
        data = small.read_bytes()
        at, deep, high = int.from_bytes(data[10:14], "little"), data[28] // 8, int.from_bytes(data[22:26], "little", signed=True)
        row = (-(-deep // 4) * 4) * (1 if high < 0 else 3)
        blue, green, red = data[at + row:at + row + 3]
        return red, green, blue

    def test_it_shows_the_app_and_leaves_nothing(self):
        said = self.start("hello", "--dark", scheme="dark")
        device, root = said["device"], said["root"]
        self.assertEqual(sim.devices(sim.in_set(sim.SIMCTL, root)), {device: ("combine-" + said["copy"], "Booted")})
        self.assertEqual(others(), self.others)
        # Nobody else's device can be named in that set.
        for other in self.others:
            with self.assertRaisesRegex(sim.Failed, "Invalid device"):
                sim.ask(sim.in_set(sim.SIMCTL, root), "getenv", other, "HOME")
        log = Path(root, "logs/app.log")
        self.assertTrue(sim.until(lambda: log.read_text() == "started with hello --dark\n", 10), log.read_text())
        began = time.monotonic()
        taken = phone_copy.picture(said["copy"], self.state)
        print("a picture took %.1f s" % (time.monotonic() - began), flush=True)
        self.assertEqual((taken["width"], taken["height"], taken["app_running"]), (402, 874, True))
        red, green, blue = self.colour(taken["picture"])
        self.assertTrue(blue > 100 and red < 60 and green < 60, (red, green, blue))
        self.assertEqual(phone_copy.stop(said["copy"], self.state)["state"], "ended")
        self.assert_nothing_left(device, root)

    def test_an_app_that_ends_as_it_opens_leaves_its_log(self):
        before = logs()
        said = phone_copy.start_app(self.state, APP, args=["--quit"])
        self.assertEqual(said["state"], "ended", said)
        # iOS may open such an app a second time by itself.
        self.assertEqual(set(Path(said["logs"], "app.log").read_text().splitlines()), {"started with --quit"})
        self.assertEqual((slots.read(self.state), logs() - before, others()), ({}, set(), self.others))

    def test_a_killed_supervisor_leaves_nothing(self):
        said = self.start()
        entry, = slots.read(self.state).values()
        os.kill(phone_copy.app_copy.ask(entry, "about", 5)["processes"]["supervisor"], signal.SIGKILL)
        self.assertEqual(phone_copy.wait_for_end(said["copy"], self.state)["state"], "ended")
        self.assert_nothing_left(said["device"], said["root"])

    def test_all_killed_as_it_boots_is_recovered(self):
        starts = threading.Thread(target=phone_copy.start_app, args=(self.state, APP))
        starts.start()
        found = []
        self.assertTrue(sim.until(lambda: found.extend(it for it in slots.read(self.state).values() if sim.is_id(it["device_id"])) or found, 200))
        entry = found[0]
        both = phone_copy.app_copy.ask(entry, "about", 5)["processes"]
        os.kill(both["supervisor"], signal.SIGSTOP)
        os.kill(both["remover"], signal.SIGKILL)
        os.kill(both["supervisor"], signal.SIGKILL)
        starts.join(60)
        said = {}
        # A call of simctl may still run.
        self.assertTrue(sim.until(lambda: said.update(phone_copy.recover(entry["copy"], self.state)) or said["state"] == "ended", 120), said)
        self.assert_nothing_left(entry["device_id"], entry["root"])


if __name__ == "__main__":
    if not os.path.isdir(APP):
        sys.exit("run sh tools/verify-phone-copy, which builds the app")
    unittest.main(verbosity=2, warnings="ignore")  # A supervisor outlives who started it.
