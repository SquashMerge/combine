"""Tests for herdr_core.py: the pin, the download and what is taken from the archive. Offline.

    python3 -I -B tools/release/test_herdr_core.py
"""

import os
from pathlib import Path
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import herdr_core
from herdr_core_fixture import archive_files, archive_name, fixture_release, pin_text, write_archive

MAC = "aarch64-apple-darwin"
LINUX = "x86_64-unknown-linux-gnu"


class PinTest(unittest.TestCase):
    def refuses(self, text, fragment):
        with self.assertRaisesRegex(herdr_core.PinError, fragment):
            herdr_core.parse_pin(text)

    def test_the_committed_pin(self):
        pin = herdr_core.check(herdr_core.ROOT)
        self.assertEqual(set(pin.archives), set(herdr_core.TARGETS))

    def test_a_pin_the_suite_did_not_run_on(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            for name in (herdr_core.PIN, herdr_core.FIXTURE_META):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / herdr_core.PIN).write_text(pin_text({}, "0.1.24"), encoding="ascii")
            (root / herdr_core.FIXTURE_META).write_text('{"herdr_core_version": "0.1.23"}', encoding="ascii")
            with self.assertRaisesRegex(herdr_core.PinError, "fixtures are of 0.1.23"):
                herdr_core.check(root)

    def test_bad_pins(self):
        good = pin_text({})
        herdr_core.parse_pin(good)
        lines = good.splitlines(keepends=True)
        self.refuses("".join(lines[:-1]), "missing: aarch64-unknown-linux-gnu")
        self.refuses(good + lines[-1], "repeated target")
        self.refuses(good + "surprise x\n", "unexpected line")
        self.refuses(good + "version 0.1.23\n", "unexpected line")
        self.refuses(good.replace("https:", "http:"), "url must be https")
        self.refuses(good.replace("/core/0.1.23/", "/core/0.1.22/"), "url must be https and end with")
        self.refuses(pin_text({}, "0.1.23", "0.1.24"), "newer than the pinned")
        self.refuses(pin_text({MAC: "0" * 63}), "not a SHA-256")
        self.refuses(pin_text({MAC: "a" * 64, LINUX: "a" * 64}), "same archive")


class ArchiveTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def pin(self):
        return herdr_core.load_pin(self.root / "herdr-core.pin")

    def codesign(self, status):
        """A stand-in that notes its arguments."""
        path = self.root / "codesign"
        path.write_text(f'#!/bin/sh\nprintf "%s\\n" "$@" >>"{self.root}/signed"\nexit {status}\n', encoding="ascii")
        path.chmod(0o755)
        return str(path)

    def test_stage_keeps_every_file_and_mode(self):
        for target in (MAC, LINUX):
            with self.subTest(target=target):
                fixture_release(self.root, target)
                out = self.root / f"out-{target}"
                herdr_core.stage(self.pin(), target, self.root, out, self.codesign(0))
                found = {
                    path.relative_to(out).as_posix(): (path.read_bytes(), stat.S_IMODE(path.lstat().st_mode))
                    for path in out.rglob("*") if path.is_file()
                }
                self.assertEqual(found, archive_files(target, "0.1.23"))
        signed = (self.root / "signed").read_text(encoding="ascii").splitlines()
        for path in (herdr_core.APP, "herdr-core"):
            self.assertIn(str(self.root / f"out-{MAC}" / path), signed)
        self.assertEqual(signed.count(herdr_core.REQUIREMENT), 2)

    def test_stage_refuses_a_signature_that_does_not_hold(self):
        fixture_release(self.root, MAC)
        with self.assertRaises(subprocess.CalledProcessError):
            herdr_core.stage(self.pin(), MAC, self.root, self.root / "out", self.codesign(1))

    def test_another_archive_is_refused(self):
        path = fixture_release(self.root, LINUX)
        path.write_bytes(path.read_bytes() + b"x")
        with self.assertRaisesRegex(herdr_core.PinError, "not the pinned"):
            herdr_core.contents(path, self.pin(), LINUX)

    def test_unexpected_members_are_refused(self):
        def member(name, kind=tarfile.REGTYPE):
            info = tarfile.TarInfo(name)
            info.type, info.linkname = kind, "/etc/passwd" if kind == tarfile.SYMTYPE else ""
            return info

        for target, extra, fragment in (
            (LINUX, member("more"), "unexpected file"),
            (LINUX, member("../up"), "unexpected path"),
            (LINUX, member("/abs"), "unexpected path"),
            (LINUX, member("LICENSE"), "not one plain file"),
            (LINUX, member(f"{herdr_core.APP}/x"), "unexpected file"),
            (MAC, member(f"{herdr_core.APP}/link", tarfile.SYMTYPE), "not one plain file"),
            (MAC, member(f"{herdr_core.APP} 2/x"), "unexpected file"),
        ):
            with self.subTest(name=extra.name):
                path = fixture_release(self.root, target, extra=(extra,))
                with self.assertRaisesRegex(herdr_core.PinError, fragment):
                    herdr_core.contents(path, self.pin(), target)

    def test_a_missing_or_plain_program_is_refused(self):
        for change, fragment in (
            (lambda files: files.pop("LICENSE"), "lacks LICENSE"),
            (lambda files: files.update({"herdr-core": (b"x", 0o644)}), "isn't executable"),
        ):
            files = archive_files(LINUX, "0.1.23")
            change(files)
            path = self.root / archive_name(LINUX)
            sha = write_archive(path, files)
            with self.assertRaisesRegex(herdr_core.PinError, fragment):
                herdr_core.contents(path, herdr_core.parse_pin(pin_text({LINUX: sha})), LINUX)

    def test_fetch_keeps_only_the_pinned_bytes(self):
        served = self.root / "served"
        served.mkdir()
        archive = fixture_release(served, LINUX)
        tools = self.root / "tools"
        tools.mkdir()
        curl = tools / "curl"
        curl.write_text(
            '#!/bin/sh\nprintf "%s\\n" "$*" >>"$NOTES"\n'
            'while [ "$1" != -o ]; do shift; done\ncp "$SERVED" "$2"\n', encoding="ascii",
        )
        curl.chmod(0o755)
        out = self.root / "out"
        out.mkdir()

        def fetch(source):
            return subprocess.run(
                [sys.executable, "-I", "-B", str(HERE / "herdr_core.py"), "fetch",
                 "--pin", str(served / "herdr-core.pin"), "--target", LINUX, "--out", str(out)],
                env={"PATH": f"{tools}{os.pathsep}/usr/bin{os.pathsep}/bin", "SERVED": str(source),
                     "NOTES": str(self.root / "notes")},
                capture_output=True, text=True, timeout=30,
            )

        other = self.root / "other"
        other.write_bytes(b"not it")
        refused = fetch(other)
        self.assertEqual(refused.returncode, 1, refused)
        self.assertIn("not the pinned", refused.stderr)
        self.assertEqual(list(out.iterdir()), [])
        kept = fetch(archive)
        self.assertEqual(kept.returncode, 0, kept)
        self.assertEqual((out / archive.name).read_bytes(), archive.read_bytes())
        notes = (self.root / "notes").read_text(encoding="ascii")
        self.assertIn(f"https://releases.example/core/0.1.23/{archive.name}", notes)
        self.assertIn("--proto =https", notes)


if __name__ == "__main__":
    unittest.main()
