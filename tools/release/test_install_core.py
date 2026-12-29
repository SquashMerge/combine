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
        # The rename that replaces nothing is macOS's own; elsewhere this stands in for it.
        assert script.count("/usr/bin/osascript") == 1
        self.rename = Path("/usr/bin/osascript")
        if sys.platform != "darwin":
            self.rename = executable(
                root / "rename", '#!/bin/sh\n[ ! -e "$6" ] && [ ! -L "$6" ] && mv "$5" "$6" && echo 0\n',
            )
        osascript = executable(root / "osascript", f'#!/bin/sh\nexec "{self.rename}" "$@"\n')
        script = script.replace("/usr/bin/osascript", str(osascript))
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

    def install(self, *options, path=()):
        folders = [str(self.tools), *map(str, path), "/usr/bin", "/bin"]
        return subprocess.run(
            ["/bin/sh", "./install-cli", *options], cwd=self.release, capture_output=True, text=True, timeout=30,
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


class MachineTest(unittest.TestCase):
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


class InstallCoreTest(MachineTest):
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


class SetupModeTest(MachineTest):
    """`combine setup`'s own way to run it. The tests above are for the way by hand."""

    def ours(self, machine):
        """What is there of Combine, by its inode."""
        return {name: value for name, value in machine.state().items() if "bin/combine" in name}

    def test_what_is_missing_is_added_and_the_rest_stays(self):
        parts = ("combine", "combined", "combine-starters")
        for gone in (parts, ("combine",), ("combined", "combine-starters"), ("combine-starters",), ()):
            with self.subTest(gone=gone):
                machine = self.machine("Darwin")
                self.assert_installed(machine.install("--setup", "bundled"))
                core = str(machine.bin / "herdr-core")
                for name in gone:
                    path = machine.bin / name
                    shutil.rmtree(path) if path.is_dir() else path.unlink()
                before = machine.state()
                result = machine.install("--setup", core)
                self.assert_installed(result)
                self.assertIn(f"Using the installed herdr-core {PINNED}", result.stdout)
                after = machine.state()
                self.assertEqual({k: v for k, v in after.items() if k in before}, before)
                for name in ("combine", "combined"):
                    self.assertEqual((machine.bin / name).read_bytes(), (machine.release / name).read_bytes())
                self.assertEqual(len(list((machine.bin / "combine-starters").iterdir())), 3)
                self.assertFalse(list(machine.bin.glob(".combine-install*")))

    def test_what_differs_stops_it_before_anything_is_written(self):
        def foreign(path):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("foreign", encoding="ascii")

        for name, change in (
            ("combined", foreign),
            ("combine", lambda path: (path.parent.mkdir(parents=True), path.symlink_to("nowhere"))),
            ("combine-starters", lambda path: path.mkdir(parents=True)),
            ("combine-starters", foreign),
        ):
            with self.subTest(name=name):
                machine = self.machine("Darwin")
                change(machine.bin / name)
                before = machine.state()
                result = machine.install("--setup", "bundled")
                self.assertEqual(result.returncode, 1, result)
                self.assertRegex(result.stderr, "isn't this release's|is not a re")
                self.assertEqual(machine.state(), before)
        # In a tree of ours: a file that differs, one more, one less, a link.
        for change in (
            lambda tree: (tree / "jira/plugin.json").write_text("x", encoding="ascii"),
            lambda tree: (tree / "jira/more").write_text("x", encoding="ascii"),
            lambda tree: (tree / "jira/plugin.json").unlink(),
            lambda tree: (
                (tree / "jira/plugin.json").rename(tree.parent / "moved"),
                (tree / "jira/plugin.json").symlink_to(tree.parent / "moved"),
            ),
        ):
            machine = self.machine("Darwin")
            self.assert_installed(machine.install("--setup", "bundled"))
            change(machine.bin / "combine-starters")
            before = machine.state()
            result = machine.install("--setup", str(machine.bin / "herdr-core"))
            self.assertEqual(result.returncode, 1, result)
            self.assertIn("combine-starters isn't this release's", result.stderr)
            self.assertEqual(machine.state(), before)

    def test_what_appears_after_the_staging_is_never_replaced(self):
        for name, make in (
            ("combined", 'echo theirs >"$HOME/.local/bin/combined"'),
            ("combine", 'mkdir "$HOME/.local/bin/combine"'),
            ("combine-starters", 'mkdir "$HOME/.local/bin/combine-starters"; echo x >"$HOME/.local/bin/combine-starters/theirs"'),
            # A plain rename would replace an empty folder.
            ("combine-starters", 'mkdir "$HOME/.local/bin/combine-starters"'),
        ):
            # `ln` and the rename stand in for a program that comes at the last moment.
            for late in ("ln", "osascript"):
                with self.subTest(name=name, late=late):
                    machine = self.machine("Darwin")
                    folder, real = (machine.tools, "/bin/ln") if late == "ln" else (machine.root, machine.rename)
                    executable(
                        folder / late,
                        f'#!/bin/sh\n[ -e "$HOME/.local/bin/{name}" ] || {{ {make}; }}\nexec "{real}" "$@"\n',
                    )
                    result = machine.install("--setup", "bundled")
                    path = machine.bin / name
                    if name == "combine-starters" and late == "ln":
                        # The tree was in place already.
                        self.assert_installed(result)
                        continue
                    self.assertEqual(result.returncode, 1, result)
                    self.assertRegex(result.stderr, "appeared during installation|isn't this release's")
                    if name == "combined":
                        self.assertEqual(path.read_text(encoding="ascii"), "theirs\n")
                    else:
                        self.assertTrue(set(os.listdir(path)) <= {"theirs"}, os.listdir(path))

    def test_the_callers_herdr_core_is_kept_or_nothing_happens(self):
        # The bundled one was decided, and one is there by now.
        machine = self.machine("Darwin")
        executable(machine.brew[0] / "herdr-core", program(NEW))
        result = machine.install("--setup", "bundled")
        self.assertEqual(result.returncode, 1, result)
        self.assertIn("is there by now", result.stderr)
        self.assertFalse(machine.bin.exists())
        # An installed one was decided, and it is gone, too old or something else.
        for content in (None, program(OLD), b"#!/bin/sh\necho what\n"):
            machine = self.machine("Darwin")
            core = machine.root / "own/herdr-core"
            if content:
                executable(core, content)
            result = machine.install("--setup", str(core))
            self.assertEqual(result.returncode, 1, result)
            self.assertIn("can't be used any more", result.stderr)
            self.assertFalse(machine.bin.exists())
        # One that appears while the bundled one is checked is left alone, and not used.
        machine = self.machine("Darwin")
        theirs = machine.root / "theirs"
        executable(theirs, program(NEW))
        executable(machine.root / "codesign", f'#!/bin/sh\ncp "{theirs}" "$HOME/.local/bin/herdr-core"\n')
        result = machine.install("--setup", "bundled")
        self.assertEqual(result.returncode, 1, result)
        self.assertIn("appeared meanwhile", result.stderr)
        self.assertEqual((machine.bin / "herdr-core").read_bytes(), program(NEW))

    def test_lock_held_flag(self):
        lock = ".combine-install.lock"
        machine = self.machine("Darwin")
        result = machine.install("--lock-held", "--setup", "bundled")
        self.assertEqual(result.returncode, 1, result)
        self.assertIn("nobody holds", result.stderr)
        (machine.bin / lock).mkdir()
        self.assert_installed(machine.install("--lock-held", "--setup", "bundled"))
        self.assertTrue((machine.bin / lock).is_dir(), "the caller's lock is gone")
        # Without the option a lock that is held refuses, in both ways.
        for options in ((), ("--setup", str(machine.bin / "herdr-core"))):
            result = machine.install(*options)
            self.assertEqual(result.returncode, 1, result)
            self.assertIn("another install may be running", result.stderr)
        self.assertTrue((machine.bin / lock).is_dir())

    def test_other_options_are_refused(self):
        for options in (("--setup",), ("--setup", "relative"), ("--setup", ""), ("--force",), ("x",),
                        ("--setup", "bundled", "--setup", "bundled")):
            machine = self.machine("Darwin")
            result = machine.install(*options)
            self.assertEqual(result.returncode, 1, result)
            self.assertFalse(machine.bin.exists())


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
