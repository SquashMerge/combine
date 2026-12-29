"""What install-cli does about herdr-core, with stand-in programs and a scratch home. Offline.

    python3 -I -B tools/release/test_install_core.py

No real herdr-core can be reached: the copy of install-cli that runs here looks for Homebrew in the
scratch folder, and `PATH` holds the scratch tools and the system's own folders only.
"""

import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
from herdr_core_fixture import archive_files, pin_text, program
from starter_inventory import FILES

BREW = ("/opt/homebrew/bin", "/usr/local/bin", "/home/linuxbrew/.linuxbrew/bin")
OLD = "0.1.20"
PINNED = "0.1.23"
NEW = "0.2.0"


def executable(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text if isinstance(text, bytes) else text.encode("ascii"))
    path.chmod(0o755)
    return path


class Machine:
    """A scratch home, an unpacked release and the system tools install-cli asks."""

    def __init__(self, root, system, *, uid="501", signed=True):
        self.root = root
        self.home = root / "home"
        self.home.mkdir()
        self.bin = self.home / ".local/bin"
        self.tools = root / "tools"
        executable(self.tools / "uname", f"#!/bin/sh\necho {system}\n")
        executable(self.tools / "id", f"#!/bin/sh\necho {uid}\n")
        codesign = executable(
            root / "codesign",
            f'#!/bin/sh\nprintf "%s\\n" "$@" >>"{root}/signed"\nexit {0 if signed else 1}\n',
        )
        self.brew = [root / "brew" / str(index) for index in range(len(BREW))]
        self.release = root / "release"
        self.release.mkdir()
        script = (ROOT / "tools/release/install-cli").read_text(encoding="utf-8")
        for real, fake in ((folder, str(path)) for folder, path in zip(BREW, self.brew)):
            assert real in script, real
            script = script.replace(real, fake)
        assert script.count("/usr/bin/codesign") == 1
        script = script.replace("/usr/bin/codesign", str(codesign))
        executable(self.release / "install-cli", script.encode("utf-8"))
        for exe in ("combine", "combined"):
            executable(self.release / exe, "#!/bin/sh\nexit 42\n")
        for name in FILES:
            shutil.copytree(ROOT / "plugins" / name, self.release / "combine-starters" / name)
        (self.release / "herdr-core.pin").write_text(pin_text({}, PINNED), encoding="ascii")
        target = "aarch64-apple-darwin" if system == "Darwin" else "x86_64-unknown-linux-gnu"
        for name, (data, mode) in archive_files(target, PINNED).items():
            path = self.release / "herdr-core" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            path.chmod(mode)

    def install(self, path=()):
        folders = [str(self.tools), *map(str, path), "/usr/bin", "/bin"]
        return subprocess.run(
            ["/bin/sh", "./install-cli"], cwd=self.release, capture_output=True, text=True, timeout=30,
            env={"HOME": str(self.home), "PATH": os.pathsep.join(folders), "LC_ALL": "C"},
        )

    def calls(self):
        notes = self.home / "core-calls"
        return notes.read_text(encoding="ascii").splitlines() if notes.exists() else []

    def state(self):
        """Every file and link of the home folder but the notes, with its inode."""
        found = {}
        for path in sorted(self.home.rglob("*")):
            info = path.lstat()
            if path.name != "core-calls" and not stat.S_ISDIR(info.st_mode):
                found[str(path.relative_to(self.home))] = (
                    info.st_ino, os.readlink(path) if path.is_symlink() else path.read_bytes(),
                )
        return found


class InstallCoreTest(unittest.TestCase):
    def machine(self, system="Linux", **options):
        scratch = tempfile.TemporaryDirectory(prefix="combine-core-")
        self.addCleanup(scratch.cleanup)
        return Machine(Path(scratch.name).resolve(), system, **options)

    def assert_installed(self, result):
        self.assertEqual(result.returncode, 0, result)
        self.assertIn("Installed combine, combined and starter plugins in", result.stdout)

    def assert_only_asked(self, machine):
        """No program was asked for anything but its version (and the bundle's own install)."""
        for call in machine.calls():
            self.assertTrue(call == "--version" or call.startswith("--hc-install-bundle "), call)

    def test_none_on_linux(self):
        machine = self.machine()
        result = machine.install()
        self.assert_installed(result)
        self.assertIn(f"Installed herdr-core {PINNED} in", result.stdout)
        core = machine.bin / "herdr-core"
        self.assertEqual(core.read_bytes(), program(PINNED))
        self.assertEqual(stat.S_IMODE(core.lstat().st_mode), 0o755)
        self.assertEqual(os.readlink(machine.bin / "hc"), "herdr-core")
        self.assertEqual(set(machine.calls()), {"--version"})
        self.assertFalse(list(machine.bin.glob(".combine-install*")))

    def test_none_on_macos(self):
        machine = self.machine("Darwin")
        self.assert_installed(machine.install())
        core = machine.bin / "herdr-core"
        app = machine.home / ".local/share/herdr-core/active/Herdr Core.app"
        self.assertEqual(core.resolve(), app / "Contents/MacOS/herdr-core")
        self.assertTrue((machine.bin / "hc").is_symlink())
        source = machine.release / "herdr-core/Herdr Core.app"
        self.assertIn(f"--hc-install-bundle {source}/Contents/MacOS/herdr-core {core}", machine.calls())
        self.assert_only_asked(machine)
        signed = (machine.root / "signed").read_text(encoding="ascii")
        self.assertIn('certificate leaf[subject.OU] = "2W9652Q7QR"', signed)
        self.assertTrue(signed.endswith(f"{source}\n"), signed)

    def test_root_on_macos_gets_the_plain_program(self):
        machine = self.machine("Darwin", uid="0")
        self.assert_installed(machine.install())
        self.assertFalse((machine.bin / "herdr-core").is_symlink())
        self.assertEqual(set(machine.calls()), {"--version"})

    def test_a_copy_herdr_did_not_sign_is_refused(self):
        for uid in ("501", "0"):
            machine = self.machine("Darwin", uid=uid, signed=False)
            result = machine.install()
            self.assertEqual(result.returncode, 1, result)
            self.assertIn("isn't signed by Herdr", result.stderr)
            self.assertIn("Combine itself is installed", result.stderr)
            self.assertEqual(machine.calls(), [], "an unsigned program was run")
            self.assertFalse((machine.bin / "herdr-core").exists())
            self.assertTrue((machine.bin / "combined").exists())

    def test_a_second_run_changes_nothing_of_it(self):
        for system in ("Linux", "Darwin"):
            with self.subTest(system=system):
                machine = self.machine(system)
                self.assert_installed(machine.install())
                before = machine.state()
                result = machine.install()
                self.assert_installed(result)
                self.assertIn(f"Using the installed herdr-core {PINNED}", result.stdout)
                core = {k: v for k, v in machine.state().items() if "combine" not in k}
                self.assertEqual(core, {k: v for k, v in before.items() if "combine" not in k})
                self.assert_only_asked(machine)

    def test_a_new_enough_one_is_used(self):
        for place in ("path", "home", "brew"):
            for version in (PINNED, NEW, "0.1.100"):
                with self.subTest(place=place, version=version):
                    machine = self.machine("Darwin")
                    folder = {"path": machine.root / "own", "home": machine.bin, "brew": machine.brew[0]}[place]
                    executable(folder / "herdr-core", program(version))
                    result = machine.install(path=[folder] if place == "path" else [])
                    self.assert_installed(result)
                    self.assertIn(f"Using the installed herdr-core {version} ({folder}/herdr-core)", result.stdout)
                    self.assertEqual((folder / "herdr-core").read_bytes(), program(version))
                    self.assertEqual(machine.calls(), ["--version"])
                    self.assertFalse((machine.bin / "hc").exists())
                    self.assertEqual((machine.bin / "herdr-core").exists(), place == "home")
                    # The daemon doesn't look in a folder that only this shell's PATH has.
                    self.assertEqual("ln -s" in result.stderr, place == "path")

    def test_one_that_is_too_old_is_named_and_left(self):
        machine = self.machine()
        core = executable(machine.bin / "herdr-core", program(OLD))
        result = machine.install()
        self.assert_installed(result)
        self.assertIn(f"{core} is herdr-core {OLD}; Combine needs {PINNED} or newer", result.stderr)
        self.assertIn(f"to update it: {core} update\n", result.stderr)
        self.assertEqual(core.read_bytes(), program(OLD))
        self.assertEqual(machine.calls(), ["--version"])

    def test_an_old_one_from_a_package_manager(self):
        for place, command in (
            ("Cellar/herdr-core/0.1.20/bin", "brew upgrade herdr-core"),
            ("mise/installs/herdr-core/0.1.20", "mise upgrade herdr-core"),
        ):
            with self.subTest(place=place):
                machine = self.machine("Darwin")
                real = executable(machine.root / place / "herdr-core", program(OLD))
                machine.brew[0].mkdir(parents=True)
                (machine.brew[0] / "herdr-core").symlink_to(real)
                result = machine.install()
                self.assert_installed(result)
                self.assertIn(f"to update it: {command}\n", result.stderr)
                self.assertEqual(real.read_bytes(), program(OLD))
                self.assertEqual(machine.calls(), ["--version"])

    def test_a_version_that_cannot_be_read_is_left(self):
        machine = self.machine()
        core = executable(machine.bin / "herdr-core", "#!/bin/sh\necho something else\n")
        result = machine.install()
        self.assert_installed(result)
        self.assertIn(f"can't read the version of {core}", result.stderr)

    def test_a_broken_entry_is_not_replaced(self):
        machine = self.machine()
        machine.bin.mkdir(parents=True)
        (machine.bin / "herdr-core").symlink_to("gone")
        result = machine.install()
        self.assertEqual(result.returncode, 1, result)
        self.assertIn("isn't a program; remove it first", result.stderr)
        self.assertEqual(os.readlink(machine.bin / "herdr-core"), "gone")

    def test_an_app_without_its_link_is_left(self):
        for place in ("active/Herdr Core.app", "Herdr Core.app"):
            with self.subTest(place=place):
                machine = self.machine("Darwin")
                app = machine.home / ".local/share/herdr-core" / place
                core = executable(app / "Contents/MacOS/herdr-core", program(NEW))
                before = machine.state()
                result = machine.install()
                self.assertEqual(result.returncode, 1, result)
                self.assertIn("nothing in", result.stderr)
                self.assertIn(f'left as it is. To use it: ln -s "{core}" "{machine.bin}/herdr-core"', result.stderr)
                self.assertTrue(core.exists())
                after = {k: v for k, v in machine.state().items() if "combine" not in k}
                self.assertEqual(after, before)
                self.assertEqual(machine.calls(), [])

    def test_one_that_appears_while_the_copy_is_checked_is_used(self):
        machine = self.machine()
        theirs = machine.root / "theirs"
        executable(theirs, program(NEW))
        # The staged copy says its version just before it is published.
        executable(
            machine.release / "herdr-core/herdr-core",
            program(PINNED).replace(b"#!/bin/sh\n", f'#!/bin/sh\ncp "{theirs}" "$HOME/.local/bin/herdr-core"\n'.encode()),
        )
        result = machine.install()
        self.assert_installed(result)
        self.assertIn(f"Using the installed herdr-core {NEW}", result.stdout)
        self.assertEqual((machine.bin / "herdr-core").read_bytes(), program(NEW))
        self.assertFalse(list(machine.bin.glob(".combine-install*")))

    def test_a_folder_that_appears_gets_nothing_put_inside(self):
        for system, uid in (("Linux", "501"), ("Darwin", "0")):
            for name in ("herdr-core", "hc"):
                with self.subTest(system=system, name=name):
                    machine = self.machine(system, uid=uid)
                    late = f'#!/bin/sh\n[ -d "$HOME/.local/bin/{name}" ] || mkdir "$HOME/.local/bin/{name}"\n'
                    executable(
                        machine.release / "herdr-core/herdr-core",
                        program(PINNED).replace(b"#!/bin/sh\n", late.encode()),
                    )
                    result = machine.install()
                    self.assertEqual(list((machine.bin / name).iterdir()), [])
                    if name == "hc":
                        self.assert_installed(result)
                    else:
                        self.assertEqual(result.returncode, 1, result)
                        self.assertIn("isn't a program; remove it first", result.stderr)

    def test_a_prerelease_of_the_minimum_is_too_old(self):
        for version, old in (
            (f"{PINNED}-beta.1", True), (f"{PINNED}+build.5", False), ("0.1.24-beta.1", False), ("0.1.22-rc.1", True),
        ):
            with self.subTest(version=version):
                machine = self.machine()
                executable(machine.bin / "herdr-core", program(version))
                result = machine.install()
                self.assert_installed(result)
                self.assertEqual("Combine needs" in result.stderr, old, result)
                self.assertEqual(f"Using the installed herdr-core {version}" in result.stdout, not old, result)

    def test_an_app_that_appears_while_the_signature_is_checked_is_used(self):
        machine = self.machine("Darwin")
        theirs = machine.root / "theirs"
        executable(theirs, program(NEW))
        executable(machine.root / "codesign", f'#!/bin/sh\ncp "{theirs}" "$HOME/.local/bin/herdr-core"\n')
        result = machine.install()
        self.assert_installed(result)
        self.assertIn(f"Using the installed herdr-core {NEW}", result.stdout)
        self.assertEqual((machine.bin / "herdr-core").read_bytes(), program(NEW))
        self.assertEqual(set(machine.calls()), {"--version"})

    def test_a_new_one_after_an_old_one_is_used(self):
        machine = self.machine("Darwin")
        executable(machine.bin / "herdr-core", program(OLD))
        executable(machine.brew[1] / "herdr-core", program(NEW))
        result = machine.install()
        self.assert_installed(result)
        self.assertIn(f"Using the installed herdr-core {NEW}", result.stdout)
        self.assertEqual(result.stderr, "")

    def test_the_link_hint_when_another_one_is_in_the_way(self):
        machine = self.machine()
        executable(machine.bin / "herdr-core", program(OLD))
        own = executable(machine.root / "own/herdr-core", program(NEW))
        result = machine.install(path=[own.parent])
        self.assert_installed(result)
        self.assertNotIn("ln -s", result.stderr)
        self.assertIn(f"there is another one at {machine.bin}/herdr-core", result.stderr)

    def test_a_copy_that_does_not_run_here_is_not_installed(self):
        machine = self.machine()
        executable(machine.release / "herdr-core/herdr-core", "#!/bin/sh\nexit 1\n")
        result = machine.install()
        self.assertEqual(result.returncode, 1, result)
        self.assertIn("doesn't run on this machine", result.stderr)
        self.assertFalse((machine.bin / "herdr-core").exists())
        self.assertFalse(list(machine.bin.glob(".combine-install*")))

    def test_another_hc_is_left_alone(self):
        machine = self.machine()
        other = executable(machine.root / "own/hc", "#!/bin/sh\nexit 0\n")
        self.assert_installed(machine.install(path=[other.parent]))
        self.assertFalse((machine.bin / "hc").exists())

    def test_a_release_without_it_changes_nothing(self):
        for name in ("herdr-core.pin", "herdr-core/LICENSE"):
            with self.subTest(name=name):
                machine = self.machine()
                (machine.release / name).unlink()
                result = machine.install()
                self.assertEqual(result.returncode, 1, result)
                self.assertIn("unpack a fresh release", result.stderr)
                self.assertFalse(machine.bin.exists())

    @unittest.skipUnless(sys.platform == "darwin", "codesign is macOS's")
    def test_the_real_codesign_refuses_a_stand_in(self):
        machine = self.machine("Darwin")
        script = machine.release / "install-cli"
        text = script.read_text(encoding="utf-8")
        script.write_text(text.replace(str(machine.root / "codesign"), "/usr/bin/codesign"), encoding="utf-8")
        result = machine.install()
        self.assertEqual(result.returncode, 1, result)
        self.assertIn("isn't signed by Herdr", result.stderr)
        self.assertEqual(machine.calls(), [])


class InstallGuideTest(unittest.TestCase):
    def test_the_guide_fits_the_release_it_names(self):
        """0.2.1's archive has no herdr-core. From 0.3.0 on it has, and the guide gets shorter."""
        guide = (ROOT / "docs/install.md").read_text(encoding="utf-8")
        named = re.search(r"^version=(\d+)\.(\d+)\.\d+$", guide, re.M)
        first = "curl -fsSL https://releases.herdr.dev/core/install.sh | sh"
        if (int(named[1]), int(named[2])) < (0, 3):
            self.assertIn(first, guide)
        else:
            self.assertNotIn(first, guide, "take out what docs/install.md says about 0.2.1")


if __name__ == "__main__":
    unittest.main()
