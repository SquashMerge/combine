"""Tests for how a simulated iPhone of an agent's begins and ends, with a stand-in for `simctl`.

    python3 -I -B tools/phone-copy/test_phone_copy.py [CLASS.CASE...]

No simulator runs and no Xcode is needed. The reservations and the devices' folders are in a folder of the test.
Every signal goes to a process that these tests started. test_real.py has the real thing.
"""

import contextlib
import io
import json
import os
import plistlib
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import phone_copy  # noqa: E402
import remover  # noqa: E402
import sim  # noqa: E402
import slots  # noqa: E402

STRANGERS = {
    "11111111-AAAA-4AAA-8AAA-111111111111": ["someone's", "Booted"],
    "22222222-AAAA-4AAA-8AAA-222222222222": ["combine-other", "Shutdown"],
}


@unittest.skipUnless(sys.platform == "darwin", "the simulator is for macOS only")
class PhoneTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="phone-copy-test."))
        self.addCleanup(shutil.rmtree, self.dir, True)
        for folder in ("home", "sim"):
            (self.dir / folder).mkdir()
        home = mock.patch.dict(os.environ, {"HOME": str(self.dir / "home")})
        home.start()
        self.addCleanup(home.stop)
        self.state = phone_copy.folder()
        self.put("devices.json", json.dumps(STRANGERS))
        # A picture of 1206 x 2622 pixels, as an iPhone 17 has, from a small one.
        small = self.dir / "small.bmp"
        small.write_bytes(b"BM" + (58).to_bytes(4, "little") + bytes(4) + (54).to_bytes(4, "little") + (40).to_bytes(4, "little")
                          + (1).to_bytes(4, "little") * 2 + (1).to_bytes(2, "little") + (24).to_bytes(2, "little") + bytes(24) + b"\0\xcc\xff\0")
        subprocess.run(["/usr/bin/sips", "--resampleHeightWidth", "2622", "1206", "-s", "format", "jpeg", str(small), "--out", str(self.dir / "sim/screen.jpg")],
                       check=True, capture_output=True)
        self.app = self.dir / "Try.app"
        self.app.mkdir()
        self.info = {"CFBundleExecutable": "Try", "CFBundleIdentifier": "test.try", "CFBundleSupportedPlatforms": ["iPhoneSimulator"]}
        self.write_info()
        (self.app / "Try").write_text("program")
        self.simctl = (sys.executable, "-I", "-B", str(HERE / "standin_simctl.py"), str(self.dir / "sim"))
        self.limits = {"settle": 0.2}
        self.addCleanup(self.stop_leftovers)

    def stop_leftovers(self):
        """The stand-ins end by themselves, and then the supervisors and removers do."""
        self.put("all-end")
        for entry in slots.read(self.state).values():
            if entry:
                if slots.is_held(self.state, entry["copy"]):
                    phone_copy.app_copy.ask(entry, "stop", 10)
                self.until(lambda entry=entry: not slots.is_held(self.state, entry["copy"]))
                phone_copy.keeper.remove(entry["root"], (entry["device"], entry["inode"]))

    def write_info(self):
        with open(self.app / "Info.plist", "wb") as file:
            plistlib.dump(self.info, file)

    def put(self, name, text=""):
        (self.dir / "sim" / name).write_text(text)

    def take(self, name):
        (self.dir / "sim" / name).unlink()

    def until(self, what, limit=30):
        self.assertTrue(sim.until(what, limit), "it took too long")

    def calls(self, command=None):
        with open(self.dir / "sim/calls", encoding="utf-8") as file:
            found = [json.loads(line) for line in file]
        return [call[1:] for call in found if call[0] == command] if command else found

    def devices(self):
        return json.loads((self.dir / "sim/devices.json").read_text())

    def start(self, *args, **more):
        limits = self.limits
        begin = phone_copy.start
        with mock.patch.object(phone_copy, "start", lambda plan, *rest: begin({**plan, "limits": limits}, *rest)), \
                mock.patch.object(phone_copy.app_copy, "measures", lambda: None):
            return phone_copy.start_app(self.state, str(self.app), args=args, simctl=self.simctl, **more)

    def ready(self, *args, **more):
        said = self.start(*args, **more)
        self.assertEqual(said["state"], "ready", said)
        self.assertEqual(oct(os.stat(said["root"]).st_mode & 0o777), "0o700")
        return said

    def while_it_starts(self, command):
        """Starts a copy whose `command` hangs: the entry, and how to wait for what `start` says."""
        said = []
        self.put(command + "-hangs")
        starts = threading.Thread(target=lambda: said.append(self.start()))
        starts.start()
        self.until(lambda: os.path.exists(self.dir / "sim/calls") and self.calls(command))

        def result():
            starts.join(60)
            return said[0]

        return slots.read(self.state)[1], result

    def processes(self, entry):
        return phone_copy.app_copy.ask(entry, "about", 5)["processes"]

    def assert_nothing_left(self, entry):
        """The device, its folders, the root and the slot are gone, and the devices of others are as they were."""
        self.assertEqual(self.devices(), STRANGERS)
        for path in (sim.DEVICES, sim.LOGS):
            with contextlib.suppress(FileNotFoundError):
                self.assertEqual(os.listdir(os.path.expanduser(path)), [])
        self.assertFalse(os.path.lexists(entry["root"]))
        self.assertEqual(phone_copy.listed(self.state), {"slots": []})
        named = {arg for command in ("boot", "shutdown", "delete", "install", "launch", "io") for call in self.calls(command) for arg in call}
        self.assertFalse(named & {*STRANGERS, "booted", "all"})

    # What it does.

    def test_a_copy_from_its_start_to_its_stop(self):
        said = self.ready("--list", "a b", scheme="dark")
        self.assertEqual((said["kind"], said["ios"], said["app_running"], said["app"]["bundle"]), ("iPhone 17", "27.3", True, "test.try"))
        self.assertIn("with your files", said["no_walls"])
        device = said["device"]
        self.assertEqual(self.devices()[device], ["combine-" + said["copy"], "Booted"])
        self.assertEqual(self.calls("ui"), [[device, "appearance", "dark"]])
        self.assertEqual(self.calls("launch")[0][2:], [device, "test.try", "--list", "a b"])
        log = Path(said["root"], "logs/app.log")
        self.until(lambda: log.read_text() == "started with --list a b\n")
        there, = phone_copy.listed(self.state)["slots"]
        self.assertEqual((there["copy"], there["state"], there["device"]), (said["copy"], "ready", device))
        self.assertEqual(phone_copy.stop(said["copy"], self.state), {"state": "ended", "copy": said["copy"]})
        self.assert_nothing_left(said)
        self.assertFalse(os.path.exists(os.path.join(self.state, said["copy"])))
        self.assertEqual(phone_copy.stop(said["copy"], self.state)["state"], "ended")

    def test_a_picture_has_a_pixel_for_each_point(self):
        said = self.ready()
        taken = phone_copy.picture(said["copy"], self.state)
        self.assertEqual((taken["width"], taken["height"], taken["app_running"]), (402, 874, True))
        facts = subprocess.run(["/usr/bin/sips", "-g", "pixelWidth", "-g", "format", taken["picture"]], capture_output=True, text=True).stdout
        self.assertIn("pixelWidth: 402", facts)
        self.assertIn("format: jpeg", facts)
        self.assertEqual(self.calls("io"), [[said["device"], "screenshot", "--type=jpeg", said["root"] + "/whole.jpg"]])
        self.assertFalse(os.path.exists(said["root"] + "/whole.jpg"))

    def test_the_newest_twenty_pictures_stay(self):
        said = self.ready()
        for _ in range(21):
            self.assertIn("picture", phone_copy.picture(said["copy"], self.state))
        kept = {int(name.split(".")[0]) for name in os.listdir(said["root"] + "/pictures")}
        self.assertEqual(kept, set(range(2, 22)))

    def test_a_picture_that_fails_is_told_and_ends_nothing(self):
        said = self.ready()
        self.put("io-fails")
        told = phone_copy.picture(said["copy"], self.state)
        self.assertEqual(phone_copy.exit_code(told, "picture"), 1)
        self.assertIn("simctl io failed", told["problem"])
        self.assertNotIn("words of simctl", json.dumps(told))
        self.take("io-fails")
        self.put("screen.jpg", "no picture")
        self.assertIn("sips", phone_copy.picture(said["copy"], self.state)["problem"])
        self.assertEqual(phone_copy.listed(self.state)["slots"][0]["state"], "ready")

    def test_an_app_that_ends_by_itself_is_told_and_its_copy_stays(self):
        self.put("app-quits")
        said = self.start()
        self.assertEqual((said["state"], said["app_running"], phone_copy.exit_code(said, "start")), ("ready", False, 1))
        self.assertIn("app.log", said["problem"])
        self.assertFalse(phone_copy.picture(said["copy"], self.state)["app_running"])

    def test_an_app_that_ends_as_it_opens_leaves_its_log(self):
        self.put("app-quits-as-it-opens")
        said = self.start()
        self.assertEqual((said["state"], phone_copy.exit_code(said, "start")), ("ended", 1))
        self.assertIn("ended as it did", said["why"])
        self.assertEqual(Path(said["logs"], "app.log").read_text(), "its last words")
        self.assert_nothing_left({"root": "/tmp/chc." + said["copy"]})

    def test_one_at_a_time(self):
        said = self.ready()
        busy = self.start()
        self.assertEqual((busy["state"], busy["slots"][0]["copy"]), ("busy", said["copy"]))
        self.assertEqual(len(self.calls("create")), 1)

    # How it ends.

    def test_every_step_that_fails_leaves_nothing(self):
        for command in ("create", "boot", "bootstatus", "install", "launch"):
            with self.subTest(command):
                self.put(command + "-fails")
                said = self.start()
                self.assertEqual(said["state"], "ended")
                self.assertIn("simctl %s failed" % command, said["why"])
                self.assertEqual(phone_copy.exit_code(said, "start"), 1)
                self.assertIn("words of simctl", Path(said["logs"], "simctl.log").read_text())
                self.assert_nothing_left({"root": "/tmp/chc." + said["copy"]})
                self.take(command + "-fails")

    def test_limits(self):
        for limits, why in (({"idle": 1}, "nobody used it"), ({"total": 2}, "the longest it may")):
            with self.subTest(why):
                self.limits = {"settle": 0.2, **limits}
                said = self.ready()
                self.until(lambda said=said: not phone_copy.listed(self.state)["slots"])
                self.assert_nothing_left(said)
                self.assertIn(why, Path(self.state, said["copy"], "why").read_text())

    def test_a_call_that_hangs_reaches_its_limit(self):
        self.limits = {"settle": 0.2, "ready": 1}
        self.put("bootstatus-hangs")
        said = self.start()
        self.assertIn("simctl bootstatus took more than 1 s", said["why"])
        self.assert_nothing_left({"root": "/tmp/chc." + said["copy"]})

    def test_a_stop_while_it_starts(self):
        entry, result = self.while_it_starts("bootstatus")
        self.assertEqual(phone_copy.stop(entry["copy"], self.state)["state"], "ended")
        self.assertEqual(result()["state"], "ended")
        self.assert_nothing_left(entry)

    def test_a_device_that_ends_by_itself_ends_its_copy(self):
        said = self.ready()
        there = self.devices()
        there[said["device"]][1] = "Shutdown"
        self.put("devices.json", json.dumps(there))
        self.until(lambda: not phone_copy.listed(self.state)["slots"])
        self.assert_nothing_left(said)
        told = phone_copy.picture(said["copy"], self.state)
        self.assertEqual(told["state"], "ended")
        self.assertIn("isn't running", Path(told["logs"], "why").read_text())
        self.assertEqual(Path(told["logs"], "app.log").read_text(), "started with\n")

    def test_a_killed_supervisor_leaves_nothing(self):
        said = self.ready()
        entry = slots.read(self.state)[1]
        os.kill(self.processes(entry)["supervisor"], signal.SIGKILL)
        self.assertEqual(phone_copy.wait_for_end(said["copy"], self.state)["state"], "ended")
        self.assert_nothing_left(said)

    def test_a_supervisor_killed_while_the_device_is_made(self):
        entry, result = self.while_it_starts("create")
        self.assertEqual(slots.read(self.state)[1]["device_id"], remover.MAKING)
        os.kill(self.processes(entry)["supervisor"], signal.SIGKILL)
        time.sleep(0.5)
        self.assertEqual(len(slots.read(self.state)), 1)  # It waits for the call: that still makes one.
        self.take("create-hangs")
        self.assertEqual(result()["state"], "ended")
        self.assertEqual(len(self.calls("delete")), 1)
        self.assert_nothing_left(entry)

    def test_a_create_that_never_ends_keeps_its_slot_until_recover(self):
        self.limits = {"settle": 0.2, "calls": 1}
        entry, result = self.while_it_starts("create")
        os.kill(self.processes(entry)["supervisor"], signal.SIGKILL)
        said = result()
        self.assertEqual(said["state"], "kept")
        self.assertIn("still runs", said["why"])
        self.assertIn("still runs", phone_copy.recover(entry["copy"], self.state, self.simctl)["why"])
        there, = phone_copy.listed(self.state)["slots"]
        self.assertEqual(there["state"], "left behind")
        self.assertIn("recover " + entry["copy"], there["next"])
        self.take("create-hangs")
        self.until(lambda: len(self.devices()) == 3)
        self.until(lambda: phone_copy.recover(entry["copy"], self.state, self.simctl)["state"] == "ended")
        self.assert_nothing_left(entry)

    def test_both_killed_is_left_for_recover(self):
        said = self.ready()
        entry = slots.read(self.state)[1]
        self.assertIn("somebody still looks after it", phone_copy.recover(said["copy"], self.state, self.simctl)["why"])
        both = self.processes(entry)
        os.kill(both["supervisor"], signal.SIGSTOP)  # So that it can't end by itself first.
        os.kill(both["remover"], signal.SIGKILL)
        os.kill(both["supervisor"], signal.SIGKILL)
        self.assertEqual(phone_copy.stop(said["copy"], self.state)["state"], "kept")
        self.assertEqual(self.devices()[said["device"]][1], "Booted")
        self.assertEqual(phone_copy.recover(said["copy"], self.state, self.simctl)["state"], "ended")
        self.assert_nothing_left(said)

    def test_a_killed_remover_ends_the_copy(self):
        said = self.ready()
        os.kill(self.processes(slots.read(self.state)[1])["remover"], signal.SIGKILL)
        self.assertEqual(phone_copy.wait_for_end(said["copy"], self.state)["state"], "kept")
        self.assertEqual(phone_copy.recover(said["copy"], self.state, self.simctl)["state"], "ended")
        self.assert_nothing_left(said)

    def test_a_device_that_cant_be_deleted_keeps_its_slot(self):
        said = self.ready()
        self.put("delete-fails")
        told = phone_copy.stop(said["copy"], self.state)
        self.assertEqual((told["state"], phone_copy.exit_code(told, "stop")), ("kept", 1))
        self.assertIn("simctl delete failed", told["why"])
        self.assertEqual(self.start()["state"], "busy")
        self.take("delete-fails")
        self.assertEqual(phone_copy.recover(said["copy"], self.state, self.simctl)["state"], "ended")
        self.assert_nothing_left(said)

    def test_only_a_device_with_the_copys_name_is_deleted(self):
        said = self.ready()
        there = self.devices()
        there[said["device"]][0] = "mine now"
        self.put("devices.json", json.dumps(there))
        told = phone_copy.stop(said["copy"], self.state)
        self.assertIn("isn't named combine-%s any more" % said["copy"], told["why"])
        self.assertEqual((self.calls("shutdown"), self.calls("delete")), ([], []))

    def test_a_device_whose_id_was_never_noted_is_found_by_its_name_alone(self):
        name, mine = "combine-abc123", "33333333-AAAA-4AAA-8AAA-333333333333"
        entry = {"copy": "abc123", "device_id": remover.MAKING}
        self.put("devices.json", json.dumps({**STRANGERS, mine: [name, "Shutdown"]}))
        os.makedirs(os.path.expanduser(sim.DEVICES + "/" + mine))
        remover.remove_device(self.simctl, entry)
        self.assertEqual((self.calls("delete"), self.devices()), ([[mine]], STRANGERS))
        remover.remove_device(self.simctl, entry)  # There is none.
        self.put("devices.json", json.dumps({mine: [name, "Shutdown"], "4" + mine[1:]: [name, "Shutdown"]}))
        with self.assertRaisesRegex(remover.Kept, "2 devices"):
            remover.remove_device(self.simctl, entry)
        for wrong in ("booted", "all", mine.lower(), mine[:8]):
            with self.assertRaisesRegex(remover.Kept, "full ID"):
                remover.remove_device(self.simctl, {**entry, "device_id": wrong})
        self.assertEqual(len(self.calls("delete")), 1)

    def test_another_folder_in_the_roots_place_is_left_alone(self):
        said = self.ready()
        pid = self.processes(slots.read(self.state)[1])["supervisor"]
        root, moved = Path(said["root"]), self.dir / "moved"
        root.rename(moved)
        root.mkdir(0o700)
        self.addCleanup(lambda: root.exists() and root.rmdir())
        os.kill(pid, signal.SIGTERM)
        told = phone_copy.wait_for_end(said["copy"], self.state)
        self.assertIn("another folder is in the place", phone_copy.recover(said["copy"], self.state, self.simctl)["why"])
        self.assertEqual(told["state"], "kept")
        self.assertTrue(root.is_dir())
        self.assertEqual(self.calls("delete"), [])

    # What isn't started.

    def test_what_is_no_app_for_the_simulator_makes_no_device(self):
        self.info["CFBundleSupportedPlatforms"] = ["iPhoneOS"]
        self.write_info()
        self.assertIn("isn't built for the simulator", self.start()["why"])
        self.info["CFBundleIdentifier"] = "--all"
        self.info["CFBundleSupportedPlatforms"] = ["iPhoneSimulator"]
        self.write_info()
        self.assertIn("no identifier", self.start()["why"])
        (self.app / "Info.plist").unlink()
        said = self.start()
        self.assertEqual((said["state"], phone_copy.exit_code(said, "start")), ("no_app", 1))
        self.assertFalse((self.dir / "sim/calls").exists())

    def test_what_this_mac_cant_have(self):
        said = self.start(device="Nokia 3310")
        self.assertEqual((said["state"], said["devices"]), ("no_device", ["iPhone 17"]))
        self.put("list-fails")
        said = self.start()
        self.assertEqual((said["state"], phone_copy.exit_code(said, "start")), (phone_copy.app_copy.NOT_HERE, 75))
        self.take("list-fails")
        with mock.patch.object(phone_copy.app_copy, "measures", lambda: "a job"):
            said = phone_copy.start_app(self.state, str(self.app), patience=0, simctl=self.simctl)
        self.assertEqual((said["state"], phone_copy.exit_code(said, "start")), (phone_copy.app_copy.NOT_NOW, 75))
        self.assertEqual(self.calls("create"), [])

    def test_a_call_gets_nothing_of_the_callers_secrets(self):
        got = sim.environment({"HOME": "/h", "PATH": "/p", "API_KEY": "x", "SIMCTL_CHILD_A": "x"})
        self.assertEqual(got, {"HOME": "/h", "PATH": "/p", "DEVELOPER_DIR": sim.XCODE})
        self.assertEqual(sim.environment({"DEVELOPER_DIR": "/x"}), {"DEVELOPER_DIR": "/x"})

    def test_the_hash_tells_another_build_apart(self):
        first = phone_copy.hash_of(self.app)
        again = self.dir / "Again.app"
        shutil.copytree(self.app, again)
        self.assertEqual(phone_copy.hash_of(again), first)
        (again / "Try").write_text("program!")
        self.assertNotEqual(phone_copy.hash_of(again), first)
        shutil.copy(self.app / "Try", again / "Try")
        (again / "link").symlink_to("Try")
        self.assertNotEqual(phone_copy.hash_of(again), first)

    def test_what_follows_the_dashes_is_the_apps(self):
        asked = phone_copy.arguments(["start", "--app", "A.app", "--", "--device", "x", "--"])
        self.assertEqual((asked.device, asked.args), ("iPhone 17", ["--device", "x", "--"]))
        for wrong in (["list", "--", "x"], ["stop", "../x"], ["start"]):
            with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
                phone_copy.arguments(wrong)


if __name__ == "__main__":
    unittest.main(warnings="ignore")  # A supervisor outlives who started it.
