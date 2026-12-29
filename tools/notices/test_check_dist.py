"""Tests for check_dist.py, run against fixture artifacts built in a temp dir.

    python3 -I -B tools/notices/test_check_dist.py
"""

import gzip
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SCRIPT = HERE / "check_dist.py"
sys.path.insert(0, str(ROOT / "tools/release"))
from herdr_core_fixture import archive_files, fixture_release
from starter_inventory import RESOURCE_DIR, stage_head, verify_head

PELE = b"Pele MIT text\nLucide ISC text\n"
LICENSE = b"Business Source License 1.1\n"
NOTICES = b"Third-party notices\n\n" + PELE + b"\nmore\n"
SCRIPT_BODY = b"#!/bin/sh\ntouch ran-marker\n"
MARKER = "ran-marker"
TARGET = "aarch64-apple-darwin"
TOP = f"combined-1.0.0-{TARGET}"
STARTER = f"{RESOURCE_DIR}/jira/sources.json"


def add_members(tar, prefix, files):
    for name, data in files.items():
        info = tarfile.TarInfo(f"{prefix}/{name}")
        info.size = len(data)
        info.mode = 0o755 if name in ("combine", "combined", "install-cli") or name.endswith("/herdr-core") else 0o644
        tar.addfile(info, io.BytesIO(data))


def member(path, kind):
    info = tarfile.TarInfo(path)
    info.type = kind
    if kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
        info.linkname = "elsewhere"
    return info


def add_extra(tar, entries):
    for entry in entries:
        if isinstance(entry, tuple):
            info, data = entry
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
        else:
            tar.addfile(entry)


class Fixture:
    starters = {f"{RESOURCE_DIR}/{name}": data for name, data in verify_head(ROOT).items()}

    def __init__(self, base):
        self.base = Path(base)
        self.cwd = self.base / "cwd"
        self.cwd.mkdir()
        self.ref = self.base / "ref"
        self.ref.mkdir()
        (self.ref / "LICENSE").write_bytes(LICENSE)
        (self.ref / "THIRD-PARTY-NOTICES.txt").write_bytes(NOTICES)
        (self.ref / "pele-LICENSE").write_bytes(PELE)
        fixture_release(self.ref, TARGET)
        self.core = {f"herdr-core/{name}": data for name, (data, _) in archive_files(TARGET, "0.1.23").items()}
        self.art = self.base / "art"
        self.art.mkdir()
        self.deb_version = b"2.0\n"
        self.daemon = None

    def app(self, name="Combine.app", license_bytes=LICENSE, notices=NOTICES, symlink=False):
        app = self.art / name
        (app / "Contents" / "MacOS").mkdir(parents=True)
        (app / "Contents" / "Resources").mkdir()
        (app / "Contents" / "Info.plist").write_bytes(b"<plist/>")
        binary = app / "Contents" / "MacOS" / "combine-app"
        binary.write_bytes(SCRIPT_BODY)
        binary.chmod(0o755)
        if license_bytes is not None:
            (app / "Contents" / "Resources" / "LICENSE").write_bytes(license_bytes)
        if notices is not None:
            target = app / "Contents" / "Resources" / "THIRD-PARTY-NOTICES.txt"
            if symlink:
                real = self.art / "real-notices"
                real.write_bytes(notices)
                target.symlink_to(real)
            else:
                target.write_bytes(notices)
        for rel, data in self.starters.items():
            path = app / "Contents" / "Resources" / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        self.daemon = self.base / f"{TOP}.tar.gz"
        self.daemon.write_bytes(b"the daemon archive")
        inside = app / "Contents" / "Resources" / "daemon"
        inside.mkdir()
        (inside / self.daemon.name).write_bytes(self.daemon.read_bytes())
        return app

    def tarball(self, top=TOP, license_bytes=LICENSE, notices=NOTICES, binary=True, extra=(), starters=None, core=None):
        path = self.art / f"{TOP}.tar.gz"
        with tarfile.open(str(path), "w:gz") as tar:
            members = {"combine": SCRIPT_BODY, "install-cli": SCRIPT_BODY, "com.squashmerge.combined.plist": b"<plist/>"}
            if license_bytes is not None:
                members["LICENSE"] = license_bytes
            if notices is not None:
                members["THIRD-PARTY-NOTICES.txt"] = notices
            if binary:
                members["combined"] = SCRIPT_BODY
            members["herdr-core.pin"] = (self.ref / "herdr-core.pin").read_bytes()
            members.update(self.core if core is None else core)
            members.update(self.starters if starters is None else starters)
            add_members(tar, top, members)
            add_extra(tar, extra)
        return path

    def deb(self, dirs=None, license_bytes=LICENSE, notices=NOTICES, compression="gz", members=None, extra=(), starters=None):
        if dirs is None:
            dirs = {"Combine": ("LICENSE", "THIRD-PARTY-NOTICES.txt")}
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w") as tar:
            for folder, names in dirs.items():
                for name in names:
                    data = license_bytes if name == "LICENSE" else notices
                    if data is None:
                        continue
                    info = tarfile.TarInfo("./usr/lib/%s/%s" % (folder, name))
                    info.size = len(data)
                    tar.addfile(info, io.BytesIO(data))
            add_members(tar, "./usr/lib/Combine", self.starters if starters is None else starters)
            add_extra(tar, extra)
        if compression == "gz":
            data_name, data = "data.tar.gz", gzip.compress(raw.getvalue())
        else:
            data_name, data = "data.tar.zst", b"\x28\xb5\x2f\xfd" + raw.getvalue()
        path = self.art / "combine_1.0.0_arm64.deb"
        out = b"!<arch>\n"
        parts = {
            "debian-binary": self.deb_version,
            "control.tar.gz": gzip.compress(b""),
            "data": (data_name, data),
        }
        order = members if members is not None else ("debian-binary", "control.tar.gz", "data")
        for key in order:
            name, body = parts[key] if key == "data" else (key, parts[key])
            header = ("%-16s%-12s%-6s%-6s%-8s%-10d`\n" % (name + "/", "0", "0", "0", "100644", len(body)))
            out += header.encode("ascii") + body + (b"\n" if len(body) % 2 else b"")
        path.write_bytes(out)
        return path

    def run(self, *artifacts, timeout=60):
        return subprocess.run(
            [sys.executable, "-I", "-B", str(SCRIPT), "--ref", str(self.ref)]
            + (["--daemon", str(self.daemon)] if self.daemon else [])
            + [str(a) for a in artifacts],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            universal_newlines=True,
            cwd=str(self.cwd),
            timeout=timeout,
        )


class CheckDistTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.fx = Fixture(self.tmp)

    def tearDown(self):
        self.assertEqual(list(self.fx.cwd.iterdir()), [], "an artifact was run")
        self.assertFalse(list(Path(self.tmp).rglob(MARKER)))

    def assert_ok(self, artifact):
        result = self.fx.run(artifact)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("check_dist: ok %s" % artifact, result.stdout)

    def assert_fails(self, artifact, fragment):
        result = self.fx.run(artifact)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(fragment, result.stderr)

    def test_each_type_passes(self):
        self.assert_ok(self.fx.app())
        self.assert_ok(self.fx.tarball())
        self.assert_ok(self.fx.deb())

    def test_deb_reports_its_resource_dir(self):
        result = self.fx.run(self.fx.deb())
        self.assertIn("usr/lib/Combine/", result.stdout)

    def test_each_type_fails_on_a_missing_license(self):
        self.assert_fails(self.fx.app(license_bytes=None), "Resources/LICENSE is missing")
        self.assert_fails(self.fx.tarball(license_bytes=None), "/LICENSE is missing")
        self.assert_fails(self.fx.deb(license_bytes=None), "usr/lib/Combine/LICENSE is missing")

    def test_each_type_fails_on_a_license_off_by_one_byte(self):
        off = LICENSE[:-1] + b"!"
        self.assert_fails(self.fx.app(license_bytes=off), "LICENSE differs")
        self.assert_fails(self.fx.tarball(license_bytes=off), "LICENSE differs")
        self.assert_fails(self.fx.deb(license_bytes=off), "LICENSE differs")

    def test_each_type_fails_on_a_missing_notices_file(self):
        self.assert_fails(self.fx.app(notices=None), "THIRD-PARTY-NOTICES.txt is missing")
        self.assert_fails(self.fx.tarball(notices=None), "THIRD-PARTY-NOTICES.txt is missing")
        self.assert_fails(self.fx.deb(notices=None), "usr/lib/Combine/THIRD-PARTY-NOTICES.txt is missing")

    def test_each_type_fails_on_a_differing_notices_file(self):
        other = NOTICES + b"x"
        self.assert_fails(self.fx.app(notices=other), "THIRD-PARTY-NOTICES.txt differs")
        self.assert_fails(self.fx.tarball(notices=other), "THIRD-PARTY-NOTICES.txt differs")
        self.assert_fails(self.fx.deb(notices=other), "THIRD-PARTY-NOTICES.txt differs")

    def test_each_type_fails_without_the_pele_notice(self):
        bare = b"Third-party notices\n"
        (self.fx.ref / "THIRD-PARTY-NOTICES.txt").write_bytes(bare)
        self.assert_fails(self.fx.app(notices=bare), "does not contain the Pele notice")
        self.assert_fails(self.fx.tarball(notices=bare), "does not contain the Pele notice")
        self.assert_fails(self.fx.deb(notices=bare), "does not contain the Pele notice")

    def test_app_fails_on_a_symlinked_notices_file(self):
        self.assert_fails(self.fx.app(symlink=True), "is not a regular file")

    def test_app_fails_without_info_plist(self):
        app = self.fx.app()
        (app / "Contents" / "Info.plist").unlink()
        self.assert_fails(app, "Info.plist is missing")

    def test_app_carries_the_release_s_daemon_archive_and_nothing_beside_it(self):
        app = self.fx.app()
        inside = app / "Contents/Resources/daemon"
        archive = inside / self.fx.daemon.name
        (inside / "more").write_bytes(b"")
        self.assert_fails(app, "unexpected entries in daemon")
        (inside / "more").unlink()
        archive.write_bytes(b"the daemon archivE")
        self.assert_fails(app, "isn't the release's archive")
        archive.unlink()
        self.assert_fails(app, "is missing")
        archive.symlink_to(self.fx.daemon)
        self.assert_fails(app, "is not a regular file")
        shutil.rmtree(inside)
        self.assert_fails(app, "daemon is missing")
        self.fx.daemon = None
        result = self.fx.run(app)
        self.assertEqual(result.returncode, 2, result)
        self.assertIn("--daemon must name", result.stderr)

    def test_tarball_fails_when_top_does_not_match_the_file_name(self):
        self.assert_fails(self.fx.tarball(top="other"), "unexpected archive member: other/")

    def test_tarball_fails_without_combined(self):
        self.assert_fails(self.fx.tarball(binary=False), f"{TOP}/combined is missing")

    def test_deb_fails_when_files_sit_in_different_dirs(self):
        deb = self.fx.deb(dirs={"One": ("LICENSE",), "Two": ("THIRD-PARTY-NOTICES.txt",)})
        self.assert_fails(deb, "unexpected resource location: usr/lib/One/LICENSE")

    def test_deb_fails_when_the_files_sit_outside_the_app_dir(self):
        deb = self.fx.deb(dirs={"Unrelated": ("LICENSE", "THIRD-PARTY-NOTICES.txt")})
        self.assert_fails(deb, "unexpected resource location: usr/lib/Unrelated/LICENSE")

    def test_deb_fails_when_it_is_not_a_debian_package(self):
        self.assert_fails(self.fx.deb(members=("data",)), "not a Debian package")
        self.assert_fails(self.fx.deb(members=("debian-binary", "data")), "not a Debian package")
        self.assert_fails(
            self.fx.deb(members=("debian-binary", "data", "control.tar.gz")), "not a Debian package"
        )

    def test_deb_fails_on_a_wrong_format_marker(self):
        self.fx.deb_version = b"9.9\n"
        self.assert_fails(self.fx.deb(), "not a Debian package")

    def test_deb_with_a_negative_member_size_fails_without_hanging(self):
        deb = self.fx.deb()
        raw = deb.read_bytes()
        header = raw[8:68]
        bad = header[:48] + b"%-10s" % b"-60" + header[58:]
        deb.write_bytes(raw[:8] + bad + raw[68:])
        result = self.fx.run(deb, timeout=20)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("corrupt ar member size", result.stderr)

    def test_deb_fails_on_a_member_running_past_the_end(self):
        deb = self.fx.deb()
        deb.write_bytes(deb.read_bytes()[:-40])
        self.assert_fails(deb, "check_dist:")

    def test_deb_fails_on_a_later_symlink_at_a_required_path(self):
        link = tarfile.TarInfo("usr/lib/Combine/THIRD-PARTY-NOTICES.txt")
        link.type = tarfile.SYMTYPE
        link.linkname = "../../../nowhere"
        self.assert_fails(self.fx.deb(extra=(link,)), "appears more than once")

    def test_a_missing_deb_is_reported_with_the_other_artifacts(self):
        good = self.fx.tarball()
        missing = self.fx.art / "combine_9.9.9_arm64.deb"
        result = self.fx.run(good, missing)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("check_dist: ok %s" % good, result.stdout)
        self.assertIn("check_dist: %s: can't read the package" % missing, result.stderr)
        self.assertNotIn("Traceback", result.stderr)

    def test_tarball_fails_on_a_later_symlink_at_a_required_path(self):
        link = tarfile.TarInfo(f"{TOP}/THIRD-PARTY-NOTICES.txt")
        link.type = tarfile.SYMTYPE
        link.linkname = "../nowhere"
        self.assert_fails(self.fx.tarball(extra=(link,)), "appears more than once")

    def test_tarball_fails_on_an_alternate_spelling_of_a_required_path(self):
        link = tarfile.TarInfo(f"{TOP}/./THIRD-PARTY-NOTICES.txt")
        link.type = tarfile.SYMTYPE
        link.linkname = "../nowhere"
        self.assert_fails(self.fx.tarball(extra=(link,)), "not a canonical archive path")
        twin = tarfile.TarInfo(f"{TOP}//LICENSE")
        twin.size = len(LICENSE)
        tar = self.fx.tarball()
        with tarfile.open(str(tar), "r:gz") as src:
            members = [(m, src.extractfile(m).read() if m.isreg() else None) for m in src]
        with tarfile.open(str(tar), "w:gz") as out:
            for m, data in members:
                out.addfile(m, io.BytesIO(data) if data is not None else None)
            out.addfile(twin, io.BytesIO(LICENSE))
        self.assert_fails(tar, "not a canonical archive path")

    def test_tarball_fails_on_a_symlink_at_a_required_path(self):
        link = tarfile.TarInfo(f"{TOP}/THIRD-PARTY-NOTICES.txt")
        link.type = tarfile.SYMTYPE
        link.linkname = "../nowhere"
        self.assert_fails(self.fx.tarball(notices=None, extra=(link,)), "is not a regular file")

    def test_app_fails_on_a_symlinked_resources_dir(self):
        app = self.fx.app()
        resources = app / "Contents" / "Resources"
        outside = self.fx.art / "outside"
        shutil.move(str(resources), str(outside))
        resources.symlink_to(outside)
        self.assert_fails(app, "Contents/Resources is not a directory inside the app")

    def test_app_fails_on_a_symlinked_contents_dir(self):
        app = self.fx.app()
        outside = self.fx.art / "outside-contents"
        shutil.move(str(app / "Contents"), str(outside))
        (app / "Contents").symlink_to(outside)
        self.assert_fails(app, "Contents is not a directory inside the app")

    def test_deb_fails_on_an_unreadable_compression(self):
        self.assert_fails(self.fx.deb(compression="zst"), "data.tar.zst")

    def test_appimage_is_refused(self):
        image = self.fx.art / "Combine.AppImage"
        image.write_bytes(SCRIPT_BODY)
        result = self.fx.run(image)
        self.assertEqual(result.returncode, 2)
        self.assertIn("not inspected: reading an AppImage needs running it", result.stderr)

    def test_a_missing_reference_file_is_a_usage_error(self):
        (self.fx.ref / "pele-LICENSE").unlink()
        result = self.fx.run(self.fx.tarball())
        self.assertEqual(result.returncode, 2)

    def test_one_good_and_one_bad_artifact_report_both(self):
        good = self.fx.tarball()
        bad = self.fx.app(notices=None)
        result = self.fx.run(good, bad)
        self.assertEqual(result.returncode, 1)
        self.assertIn("check_dist: ok %s" % good, result.stdout)
        self.assertIn("check_dist: %s:" % bad, result.stderr)

    def test_the_tarball_holds_the_pinned_herdr_core(self):
        core = self.fx.core
        name = "herdr-core/Herdr Core.app/Contents/_CodeSignature/CodeResources"
        changed = core | {name: b"!" + core[name][1:]}
        self.assert_fails(self.fx.tarball(core=changed), f"{name} differs from the reference")
        missing = {key: data for key, data in core.items() if key != "herdr-core/THIRD-PARTY-NOTICES"}
        self.assert_fails(self.fx.tarball(core=missing), "herdr-core/THIRD-PARTY-NOTICES is missing")
        self.assert_fails(self.fx.tarball(core=core | {"herdr-core/extra": b"x"}), "unexpected archive member")
        self.assert_fails(self.fx.tarball(core={}), "herdr-core/herdr-core is missing")

    def test_the_reference_herdr_core_must_be_the_pinned_one(self):
        archive = next(self.fx.ref.glob("herdr-core-*.tar.gz"))
        archive.write_bytes(archive.read_bytes() + b"x")
        result = self.fx.run(self.fx.tarball())
        self.assertEqual(result.returncode, 2)
        self.assertIn("not the pinned", result.stderr)

    def test_starter_tar(self):
        self.assert_ok(self.fx.tarball())
        data = self.fx.starters[STARTER]
        changed = self.fx.starters | {STARTER: b"!" + data[1:]}
        self.assert_fails(self.fx.tarball(starters=changed), f"{STARTER} differs from the reference")

    def test_starter_tar_headers(self):
        top = member(f"{TOP}/", tarfile.DIRTYPE)
        starter_root = member(f"{TOP}/{RESOURCE_DIR}/", tarfile.DIRTYPE)
        self.assert_ok(self.fx.tarball(extra=(top, starter_root)))
        self.assert_fails(self.fx.tarball(extra=(top, top)), f"{TOP} appears more than once")
        for name, kind, message in (
            (TOP, tarfile.SYMTYPE, "is not a directory"),
            (f"{TOP}/{RESOURCE_DIR}/jira", tarfile.FIFOTYPE, "is not a directory"),
            (f"{TOP}/{RESOURCE_DIR}//", tarfile.DIRTYPE, "not a canonical archive header"),
            (f"./{TOP}/{RESOURCE_DIR}", tarfile.DIRTYPE, "not a canonical archive path"),
            (f"/{TOP}/{RESOURCE_DIR}", tarfile.DIRTYPE, "not a canonical archive path"),
            (f"{TOP}/elsewhere/../{RESOURCE_DIR}", tarfile.DIRTYPE, "not a canonical archive path"),
            (f"{TOP}/{RESOURCE_DIR}/jira/unexpected", tarfile.DIRTYPE, "unexpected archive member"),
            (f"{TOP}/.DS_Store", tarfile.REGTYPE, "unexpected archive member"),
        ):
            with self.subTest(name=name, kind=kind):
                self.assert_fails(self.fx.tarball(extra=(member(name, kind),)), message)
        missing = {name: data for name, data in self.fx.starters.items() if name != STARTER}
        self.assert_fails(self.fx.tarball(starters=missing), f"{STARTER} is missing")
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.FIFOTYPE, tarfile.DIRTYPE):
            with self.subTest(kind=kind):
                wrong = member(f"{TOP}/{STARTER}", kind)
                self.assert_fails(self.fx.tarball(starters=missing, extra=(wrong,)), "is not a regular file")

    def test_starter_tar_rejects_hidden_members(self):
        rel = f"{TOP}/{STARTER}"
        fake = member(f"{TOP}/unexpected", tarfile.REGTYPE)
        fake.pax_headers = {"path": rel}
        missing = {name: data for name, data in self.fx.starters.items() if name != STARTER}
        self.assert_fails(self.fx.tarball(starters=missing, extra=(fake,)), "not a canonical archive header")

        archive = self.fx.tarball()
        raw = gzip.decompress(archive.read_bytes())
        archive.write_bytes(gzip.compress(raw + fake.tobuf()))
        self.assert_fails(archive, "unexpected data after the archive terminator")

    def test_starter_file_rejects_pax_path_with_trailing_slash(self):
        missing = {name: data for name, data in self.fx.starters.items() if name != STARTER}
        for build, prefix in ((self.fx.tarball, TOP), (self.fx.deb, "./usr/lib/Combine")):
            with self.subTest(prefix=prefix):
                path = f"{prefix}/{STARTER}"
                file = member(path, tarfile.REGTYPE)
                file.pax_headers = {"path": path + "/"}
                self.assert_fails(
                    build(starters=missing, extra=((file, self.fx.starters[STARTER]),)),
                    "not a canonical archive header",
                )

    def test_starter_ancestor_rejects_gnu_directory_with_double_slash(self):
        for build, prefix in ((self.fx.tarball, TOP), (self.fx.deb, "./usr/lib/Combine")):
            with self.subTest(prefix=prefix):
                path = f"{prefix}/{RESOURCE_DIR}/jira"
                longname = member("././@LongLink", tarfile.GNUTYPE_LONGNAME)
                directory = member(path, tarfile.DIRTYPE)
                self.assert_fails(
                    build(extra=((longname, (path + "//\0").encode("ascii")), directory)),
                    "not a canonical archive header",
                )

    def test_starter_tar_needs_an_executable_installer(self):
        for absent in ("combine", "install-cli"):
            with self.subTest(absent=absent):
                path = self.fx.tarball()
                with tarfile.open(path, "r:gz") as tar:
                    files = [(m, tar.extractfile(m).read()) for m in tar]
                with tarfile.open(path, "w:gz") as out:
                    for m, data in files:
                        if m.name != f"{TOP}/{absent}":
                            out.addfile(m, io.BytesIO(data))
                self.assert_fails(path, f"{TOP}/{absent} is missing")
                with tarfile.open(path, "w:gz") as out:
                    for m, data in files:
                        if m.name == f"{TOP}/{absent}":
                            m.mode = 0o644
                        out.addfile(m, io.BytesIO(data))
                self.assert_fails(path, f"{TOP}/{absent} is not executable")

    def test_starter_app(self):
        app = self.fx.app()
        self.assert_ok(app)
        starter = app / "Contents/Resources" / STARTER
        data = starter.read_bytes()
        starter.write_bytes(b"!" + data[1:])
        self.assert_fails(app, f"{STARTER} differs from the reference")
        starter.unlink()
        self.assert_fails(app, f"{STARTER} is missing")
        real = self.fx.art / "real-sources"
        real.write_bytes(data)
        starter.symlink_to(real)
        self.assert_fails(app, f"{STARTER} is not a regular file")
        starter.unlink()
        os.link(real, starter)
        self.assert_fails(app, f"{STARTER} is not a regular file")
        starter.unlink()
        wrong_case = starter.with_name("SOURCES.json")
        wrong_case.write_bytes(data)
        self.assert_fails(app, "unexpected entries in jira")

    def test_starter_app_requires_real_ancestors(self):
        for name in (RESOURCE_DIR, f"{RESOURCE_DIR}/jira"):
            with self.subTest(name=name):
                app = self.fx.app(name=f"Case-{name.rsplit('/', 1)[-1]}.app")
                tree = app / "Contents/Resources" / name
                outside = self.fx.art / f"real-{tree.name}"
                tree.rename(outside)
                tree.symlink_to(outside)
                self.assert_fails(app, "is not a directory inside the app")
        app = self.fx.app()
        linked = self.fx.art / "Linked.app"
        linked.symlink_to(app)
        self.assert_fails(linked, "app is not a real directory")
        (app / "Contents/Resources" / RESOURCE_DIR / "extra").mkdir()
        self.assert_fails(app, f"unexpected entries in {RESOURCE_DIR}")

    def test_starter_deb(self):
        prefix = "usr/lib/Combine"
        ancestor = member(f"./{prefix}/", tarfile.DIRTYPE)
        self.assert_ok(self.fx.deb(extra=(member("./", tarfile.DIRTYPE), ancestor)))
        self.assert_fails(
            self.fx.deb(extra=(ancestor, member(prefix, tarfile.DIRTYPE))),
            f"{prefix} appears more than once",
        )
        changed = self.fx.starters | {STARTER: b"!" + self.fx.starters[STARTER][1:]}
        self.assert_fails(self.fx.deb(starters=changed), f"{STARTER} differs from the reference")
        missing = {name: data for name, data in self.fx.starters.items() if name != STARTER}
        self.assert_fails(self.fx.deb(starters=missing), f"{STARTER} is missing")
        for path, kind, message in (
            ("usr", tarfile.SYMTYPE, "usr is not a directory"),
            (prefix, tarfile.LNKTYPE, f"{prefix} is not a directory"),
            (f"{prefix}/{RESOURCE_DIR}/jira", tarfile.FIFOTYPE, "is not a directory"),
            (f"{prefix}/{STARTER}", tarfile.LNKTYPE, "is not a regular file"),
            (f"././{prefix}/{STARTER}", tarfile.REGTYPE, "not a canonical archive path"),
            (f"{prefix}/./{STARTER}", tarfile.REGTYPE, "not a canonical archive path"),
            (f"{prefix}/{RESOURCE_DIR}/.cache", tarfile.DIRTYPE, "unexpected archive member"),
            (f"usr/lib/Unrelated/{RESOURCE_DIR}", tarfile.DIRTYPE, "unexpected resource location"),
        ):
            with self.subTest(path=path, kind=kind):
                self.assert_fails(self.fx.deb(starters=missing, extra=(member(path, kind),)), message)

    def test_starter_resources_match_tauri_map(self):
        spec = importlib.util.spec_from_file_location("check_dist", str(SCRIPT))
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        conf = json.loads((ROOT / "app/src-tauri/tauri.conf.json").read_text(encoding="utf-8"))
        resources = conf["bundle"]["resources"]
        self.assertEqual(
            resources,
            {"../../LICENSE": "LICENSE", "../../THIRD-PARTY-NOTICES.txt": "THIRD-PARTY-NOTICES.txt"},
        )
        self.assertEqual(tuple(resources.values()), module.RESOURCE_NAMES)
        self.assertEqual(module.DEB_RESOURCE_DIR, "usr/lib/%s" % conf["productName"])
        stage = self.fx.base / RESOURCE_DIR
        starters = stage_head(ROOT, stage)
        self.assertEqual(len(starters), 20)
        command = [sys.executable, "-I", "-B", ROOT / "tools/release/starter_bundle_config.py", stage]
        overlay = json.loads(subprocess.check_output(command, timeout=10))
        self.assertEqual(overlay, {"bundle": {"resources": resources | {
            str(stage.resolve() / name): f"{RESOURCE_DIR}/{name}" for name in starters
        }}})
        # On macOS the daemon archive joins them, unchanged and under its own name.
        archive = self.fx.base / f"{TOP}.tar.gz"
        archive.write_bytes(b"the daemon archive")
        with_daemon = json.loads(subprocess.check_output([*command, "--daemon", archive], timeout=10))
        overlay["bundle"]["resources"][str(archive.resolve())] = f"daemon/{archive.name}"
        self.assertEqual(with_daemon, overlay)
        # Keep the path/destination mapping for the real release, not the repo plugin folders.
        for name, data in starters.items():
            self.assertEqual((stage / name).read_bytes(), data)
        changed = stage / "jira/sources.json"
        changed.write_bytes(b"not the HEAD sidecar")
        result = subprocess.run(command, capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 1, result)
        self.assertIn("does not match HEAD", result.stderr)


if __name__ == "__main__":
    unittest.main()
