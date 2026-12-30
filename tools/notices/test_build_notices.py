"""Tests for build_notices.py, run against a scratch tree and a stand-in cargo.

    python3 -I -B tools/notices/test_build_notices.py
"""

import importlib.util
import json
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "build_notices.py"
REPO = Path(__file__).resolve().parents[2]
PELE_LICENSE = b"MIT text for pele\n\nISC text for lucide\n"
VENDOR = "crates/combined/src/adapters/loader/vendor"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
MAC = ("aarch64-apple-darwin", "x86_64-apple-darwin")
LINUX = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")
TARGETS = MAC + LINUX
MIT_TEMPLATE = b"MIT License\n\nCopyright (c) <year> <copyright holders>\n\nSTANDARD MIT TEXT\n"
BSD_TEMPLATE = b"Copyright (c) <year> <owner>.\n\nSTANDARD BSD TEXT\n"
MIT_BODY = (
    b"Permission is hereby granted, free of charge, to any person obtaining a copy\n"
    b"of this software ... The above copyright notice and this permission notice shall be\n"
    b"included in all copies.\n"
)
APACHE_BODY = b"Apache License\nTERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION\n"
DAEMON = ("combined", "combine@0.3.0")
APP = ("combine-app",)

# A stand-in for cargo: it logs its arguments, insists on --frozen, and prints the fixture's
# `cargo metadata` (cargo-metadata.json) or `cargo tree` output (cargo-tree/<build>-<target>.txt)
# beside the manifest. A cargo-fail file makes it fail with that file's text, as cargo does when
# crates aren't fetched. It refuses to run unless the generator turned colour off.
FAKE_CARGO = """\
import os
import sys
from pathlib import Path

args = sys.argv[1:]
manifest = args.index("--manifest-path")
root = Path(args[manifest + 1]).parent
args = args[:manifest]
with open(str(root / "cargo-calls.log"), "a") as log:
    log.write(" ".join(args) + "\\n")
if "--frozen" not in args:
    sys.exit("fake cargo: not --frozen: %r" % args)
# CI sets CARGO_TERM_COLOR=always, and real `cargo tree` then colours its output.
if os.environ.get("CARGO_TERM_COLOR") != "never":
    sys.exit("fake cargo: colour not turned off: %r" % os.environ.get("CARGO_TERM_COLOR"))
fail = root / "cargo-fail"
if fail.exists():
    sys.stderr.write(fail.read_text())
    sys.exit(101)
if args[0] == "metadata":
    sys.stdout.write((root / "cargo-metadata.json").read_text())
elif args[0] == "tree":
    specs = tuple(args[i + 1] for i, a in enumerate(args) if a == "-p")
    build = {("combined", "combine@0.3.0"): "daemon", ("combine-app",): "app"}[specs]
    target = args[args.index("--target") + 1]
    lines = (root / "cargo-tree" / ("%s-%s.txt" % (build, target))).read_text().splitlines(True)
    if "no-proc-macro" in args[args.index("-e") + 1].split(","):
        lines = [line for line in lines if "(proc-macro)" not in line]
    sys.stdout.write("".join(lines))
else:
    sys.exit("fake cargo: unexpected call %r" % args)
"""


def load_generator():
    spec = importlib.util.spec_from_file_location("build_notices", str(SCRIPT))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class RustFixture:
    """Workspace members and crates, written as `cargo metadata` output and as the `cargo tree`
    output of each release build and target. A crate lists the builds and targets whose tree has
    it; one with none is in the metadata only, as a crate that feature unification, a dev or a
    build dependency, or another platform brings into the resolve but no release build compiles."""

    MEMBERS = ("combined", "combine", "combine-app", "combine-protocol", "xtask")

    def __init__(self, root):
        self.root = root
        self.crates = {}
        self.members = list(self.MEMBERS)
        self.decisions = {}
        self.reverse = False
        everywhere = {"daemon": TARGETS, "app": TARGETS}
        self.crate("serde", "1.0.0", "MIT OR Apache-2.0", everywhere, files={
            "LICENSE-MIT": b"serde mit\n" + MIT_BODY,
            "LICENSE-APACHE": APACHE_BODY + b"serde apache, no newline",
            "NOTICE": b"serde notice\n",
            "license.json": b"{}\n",
            "src/license.rs": b"// code\n",
            "tests/LICENSE": b"test fixture license\n",
            "benches/data/COPYING": b"bench data\n",
        })
        self.crate("protodep", "0.1.0", "MIT", everywhere, files={"LICENSE": MIT_BODY})
        self.crate("both", "1.0.0", "MIT", {"daemon": TARGETS}, files={"COPYING": b"both\n" + MIT_BODY})
        self.crate("derive", "1.0.0", "MIT", everywhere, files={"LICENSE": MIT_BODY}, proc_macro=True)
        self.crate("combine", "4.6.7", "MIT", {"daemon": TARGETS}, files={"LICENSE": MIT_BODY})
        self.crate("unified", "1.0.0", "MIT", {}, files={"LICENSE": MIT_BODY})
        self.crate("devonly", "1.0.0", "MIT", {}, files={"LICENSE": MIT_BODY})
        self.crate(
            "gtk", "0.1.0", "MIT", {"app": LINUX},
            repository="https://example.com/gtk",
            authors=["First Author <first@example.com>", "Second Author", "<only@example.com>"],
        )
        self.crate(
            "gtkcopy", "0.2.0", "MIT", {"app": LINUX},
            authors=["Gtk Author"],
            files={"LICENSE": b"Copyright (c) 2020 the gtkcopy developers\n" + MIT_BODY,
                   "COPYRIGHT": b"The gtkcopy developers hold the copyright.\n"},
        )
        self.crate("objc2", "0.6.0", "Zlib OR Apache-2.0 OR MIT", {"app": MAC})
        self.crate("oldstyle", "0.2.0", "MIT/Apache-2.0", {"daemon": TARGETS},
                   repository="https://example.com/old")
        self.crate("bsdish", "0.4.0", "BSD-3-Clause", {"daemon": TARGETS},
                   authors=["Bsd Author <bsd@example.com>"])
        self.crate("mplish", "0.5.0", "MPL-2.0", {"app": TARGETS}, authors=["Mpl Author"])
        self.crate("multi", "0.9.0", "MIT", {"daemon": TARGETS}, files={"LICENSE": b"0.9\n" + MIT_BODY})
        self.crate("multi", "0.10.0", "MIT", {"app": TARGETS}, files={"LICENSE": b"0.10\n" + MIT_BODY})
        self.crate(
            "gitdep", "0.3.0", None, {"app": TARGETS},
            files={"legal/TERMS": b"gitdep terms\n"},
            source="git+https://example.com/gitdep?rev=abc#0123abcd",
            license_file="legal/TERMS",
        )
        self.crate("vendored", "1.0.0", "MIT AND BSD-3-Clause", {"daemon": TARGETS}, files={
            "LICENSE": MIT_BODY,
            "third/LICENSE": b"third party\nRedistribution and use in source and binary forms\n"
                             b"... endorse or promote products ...\n",
            "vendor/COPYING": b"vendored, not compiled\n",
        })
        self.decisions["vendored@1.0.0"] = {
            "include": {"third/LICENSE": "compiled in"},
            "ignore": {"vendor/COPYING": "not compiled"},
            "supplements": {"vendored@1.0.0.extra.LICENSE": ["upstream extra/LICENSE", "left out"]},
        }
        (self.root / "tools" / "notices" / "texts").mkdir(parents=True, exist_ok=True)
        (self.root / "tools" / "notices" / "texts" / "vendored@1.0.0.extra.LICENSE").write_bytes(
            b"extra upstream text\n"
        )

    def crate(self, name, version, license_id, builds, files=None, source=CRATES_IO,
              repository=None, license_file=None, authors=(), proc_macro=False):
        crate_dir = self.root / "registry" / ("%s-%s" % (name, version))
        crate_dir.mkdir(parents=True, exist_ok=True)
        (crate_dir / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        for file_name, data in (files or {}).items():
            (crate_dir / file_name).parent.mkdir(parents=True, exist_ok=True)
            (crate_dir / file_name).write_bytes(data)
        self.crates["%s %s" % (name, version)] = {
            "package": {
                "name": name,
                "version": version,
                "id": "%s %s (%s)" % (name, version, source),
                "source": source,
                "license": license_id,
                "license_file": license_file,
                "repository": repository,
                "authors": list(authors),
                "manifest_path": str(crate_dir / "Cargo.toml"),
            },
            "builds": builds,
            "proc_macro": proc_macro,
        }

    def member(self, name):
        return {
            "name": name,
            "version": "0.3.0",
            "id": "path+file:///ws/%s#0.3.0" % name,
            "source": None,
            "license": "BUSL-1.1",
            "license_file": None,
            "repository": None,
            "authors": [],
            "manifest_path": str(self.root / "ws" / name / "Cargo.toml"),
        }

    def metadata(self):
        packages = [self.member(m) for m in self.members]
        packages += [c["package"] for c in self.crates.values()]
        if self.reverse:
            packages = packages[::-1]
        return {
            "packages": packages,
            "workspace_members": [self.member(m)["id"] for m in self.members],
            "resolve": {"nodes": [{"id": p["id"], "deps": []} for p in packages], "root": None},
            "version": 1,
        }

    def tree(self, build, target):
        roots = {"daemon": ("combined", "combine"), "app": ("combine-app",)}[build]
        lines = []
        for root_name in roots:
            lines.append("%s v0.3.0 (/ws/%s)" % (root_name, root_name))
            lines.append("combine-protocol v0.3.0 (/ws/combine-protocol)")
            for crate in self.crates.values():
                if target in crate["builds"].get(build, ()):
                    package = crate["package"]
                    line = "%s v%s" % (package["name"], package["version"])
                    source = package["source"]
                    if source is None:
                        line += " (/elsewhere/%s)" % package["name"]
                    elif source.startswith("git+"):
                        line += " (%s)" % source[len("git+"):]
                    if crate["proc_macro"]:
                        line += " (proc-macro)"
                    lines.append(line)
                    lines.append(line + " (*)")
            lines.append("")
        if self.reverse:
            lines = lines[::-1]
        return "\n".join(lines) + "\n"

    def write(self):
        (self.root / "cargo-metadata.json").write_text(json.dumps(self.metadata()), encoding="utf-8")
        trees = self.root / "cargo-tree"
        trees.mkdir(exist_ok=True)
        for build in ("daemon", "app"):
            for target in TARGETS:
                (trees / ("%s-%s.txt" % (build, target))).write_text(
                    self.tree(build, target), encoding="utf-8"
                )
        (self.root / "decisions.json").write_text(json.dumps(self.decisions), encoding="utf-8")


def lock_entry(version, license_id="MIT", **extra):
    entry = {"version": version, "resolved": "https://registry.example/%s.tgz" % version}
    if license_id is not None:
        entry["license"] = license_id
    entry.update(extra)
    return entry


class Scratch:
    """A tree with the lockfile, installed packages and vendored Pele the generator reads."""

    def __init__(self, base):
        self.root = Path(base)
        self.packages = {
            "node_modules/alpha": lock_entry("1.0.0"),
            "node_modules/beta": lock_entry("2.0.0", "MIT OR Apache-2.0"),
            "node_modules/beta/node_modules/gamma": lock_entry("3.0.0", "ISC"),
            "node_modules/devonly": lock_entry("4.0.0", dev=True),
            "node_modules/@types/trusted-types": lock_entry("2.0.7", optional=True),
            "node_modules/@types/react": lock_entry("19.0.0", devOptional=True),
            "node_modules/csstype": lock_entry("3.0.0", devOptional=True),
            "node_modules/pele": lock_entry("9.9.9"),
        }
        self.write_package("node_modules/alpha", "1.0.0", {"LICENSE": b"alpha license\n"})
        self.write_package(
            "node_modules/beta",
            "2.0.0",
            {
                "LICENSE_MIT": b"beta mit\n",
                "LICENSE_APACHE-2.0": b"beta apache, no newline",
                "NOTICE": b"beta notice\n",
                "license.js": b"module.exports = 1\n",
            },
        )
        self.write_package(
            "node_modules/beta/node_modules/gamma", "3.0.0", {"LICENSE.txt": b"gamma\n"}
        )
        self.write_package("node_modules/pele", "9.9.9", {"LICENSE": PELE_LICENSE})
        vendor = self.root / VENDOR
        vendor.mkdir(parents=True)
        (vendor / "LICENSE").write_bytes(PELE_LICENSE)
        (vendor / "pele-9.9.9.global.js").write_bytes(b"/* pele */\n")
        self.write_lock()
        (self.root / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        self.cargo = self.root / "fake-cargo"
        self.cargo.write_text("#!%s -I\n%s" % (sys.executable, FAKE_CARGO), encoding="utf-8")
        self.cargo.chmod(0o755)
        pin = self.root / "tools" / "release" / "herdr-core.pin"
        pin.parent.mkdir(parents=True)
        shutil.copyfile(REPO / "tools" / "release" / "herdr-core.pin", pin)
        texts = self.root / "tools" / "notices" / "texts"
        texts.mkdir(parents=True)
        (texts / "MIT.txt").write_bytes(MIT_TEMPLATE)
        (texts / "BSD-3-Clause.txt").write_bytes(BSD_TEMPLATE)
        (texts / "MPL-2.0.txt").write_bytes(b"STANDARD MPL TEXT\n")
        self.rust = RustFixture(self.root)
        self.rust.write()

    def write_lock(self):
        web = self.root / "app" / "web"
        web.mkdir(parents=True, exist_ok=True)
        lock = {"lockfileVersion": 3, "packages": {"": {"name": "x"}, **self.packages}}
        (web / "package-lock.json").write_text(json.dumps(lock), encoding="utf-8")

    def write_package(self, key, version, files):
        pkg = self.root / "app" / "web" / key
        pkg.mkdir(parents=True, exist_ok=True)
        (pkg / "package.json").write_text(json.dumps({"version": version}), encoding="utf-8")
        for name, data in files.items():
            (pkg / name).write_bytes(data)

    def run(self, *args):
        return subprocess.run(
            [
                sys.executable,
                "-I",
                "-B",
                str(SCRIPT),
                "--root",
                str(self.root),
                "--cargo",
                str(self.cargo),
                "--decisions",
                str(self.root / "decisions.json"),
                *args,
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            universal_newlines=True,
            cwd=str(self.root),
        )

    @property
    def output(self):
        return self.root / "THIRD-PARTY-NOTICES.txt"


class ScratchTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.tree = Scratch(self.tmp)

    def generate(self):
        result = self.tree.run()
        self.assertEqual(result.returncode, 0, result.stderr)
        return self.tree.output.read_bytes()

    def assert_input_error(self, fragment):
        result = self.tree.run()
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn(fragment, result.stderr)


class BuildNoticesTest(ScratchTest):
    def test_entries_order_and_verbatim_texts(self):
        text = self.generate().decode("utf-8")
        contents = text.split("Contents\n\n", 1)[1].split("\n\n", 1)[0].splitlines()
        npm = text.split("\nRust crates\n===========\n", 1)[0]
        self.assertEqual(
            contents,
            [
                "  alpha 1.0.0 (MIT)",
                "  beta 2.0.0 (MIT OR Apache-2.0)",
                "  gamma 3.0.0 (ISC)",
                "  pele 9.9.9 (MIT)",
            ],
        )
        self.assertNotIn("devonly", npm)
        self.assertNotIn("trusted-types", text)
        beta = text.split("\nbeta 2.0.0\n", 1)[1].split("=" * 80, 1)[0]
        order = [beta.index("-- %s --" % n) for n in ("LICENSE_APACHE-2.0", "LICENSE_MIT", "NOTICE")]
        self.assertEqual(order, sorted(order))
        self.assertNotIn("license.js", beta)
        self.assertNotIn("module.exports", beta)
        self.assertIn("beta mit\n", beta)
        self.assertIn("beta apache, no newline\n\n-- LICENSE_MIT --", beta)
        self.assertIn("-- LICENSE.txt --\n\ngamma\n", text)
        self.assertNotIn("not yet listed", text)
        self.assertIn("The npm packages come first,\nthen the Rust crates compiled into the binaries.", text)
        core = text.split("\nherdr-core 0.1.23\n", 1)[1].split("\nRust crates\n", 1)[0]
        self.assertIn("License: Apache-2.0\n", core)
        self.assertIn("https://releases.herdr.dev/core/0.1.23/\n", core)
        self.assertTrue(text.endswith("\n") and not text.endswith("\n\n"))
        self.assertLess(text.index("\npele 9.9.9\n"), text.index("\nRust crates\n===========\n"))

    def test_pele_names_both_builds(self):
        text = self.generate().decode("utf-8")
        pele = text.split("\npele 9.9.9\n", 1)[1]
        self.assertIn("dist/pele.js, the ESM build", pele)
        self.assertIn("dist/pele.global.js, the global build", pele)
        self.assertIn("%s/pele-9.9.9.global.js" % VENDOR, pele)
        self.assertIn(PELE_LICENSE.decode(), pele)
        self.assertIn("Ships in: the desktop app\n", text.split("\nbeta 2.0.0\n", 1)[1])

    def test_two_runs_give_identical_bytes(self):
        first = self.generate()
        self.assertEqual(self.generate(), first)

    def test_check_passes_when_current(self):
        self.generate()
        self.assertEqual(self.tree.run("--check").returncode, 0)

    def test_check_fails_after_a_one_byte_edit(self):
        data = bytearray(self.generate())
        data[-3] ^= 1
        self.tree.output.write_bytes(bytes(data))
        result = self.tree.run("--check")
        self.assertEqual(result.returncode, 1)
        self.assertIn("differs", result.stderr)
        self.assertIn("run: npm ci --prefix app/web --ignore-scripts", result.stderr)
        self.assertIn("cargo fetch --locked", result.stderr)

    def test_check_fails_when_the_file_is_missing(self):
        result = self.tree.run("--check")
        self.assertEqual(result.returncode, 1)
        self.assertIn("THIRD-PARTY-NOTICES.txt is missing", result.stderr)
        self.assertIn("run: npm ci --prefix app/web --ignore-scripts", result.stderr)
        self.assertFalse(self.tree.output.exists())

    def test_unknown_optional_entry(self):
        self.tree.packages["node_modules/extra"] = lock_entry("1.0.0", devOptional=True)
        self.tree.write_lock()
        self.assert_input_error("node_modules/extra is optional")

    def test_stale_exclusion(self):
        del self.tree.packages["node_modules/@types/trusted-types"]
        self.tree.write_lock()
        self.assert_input_error("EXCLUDED lists node_modules/@types/trusted-types")

    def test_no_license_file(self):
        (self.tree.root / "app/web/node_modules/alpha/LICENSE").unlink()
        self.assert_input_error("no license file for alpha@1.0.0")

    def test_installed_version_mismatch(self):
        self.tree.write_package("node_modules/alpha", "1.0.1", {})
        self.assert_input_error("installed version 1.0.1 differs")

    def test_pele_license_differs(self):
        (self.tree.root / VENDOR / "LICENSE").write_bytes(PELE_LICENSE + b"x")
        self.assert_input_error("differs from the installed pele LICENSE")

    def test_pele_global_build_missing(self):
        (self.tree.root / VENDOR / "pele-9.9.9.global.js").unlink()
        self.assert_input_error("pele-9.9.9.global.js is missing")

    def test_missing_license_field(self):
        self.tree.packages["node_modules/alpha"] = lock_entry("1.0.0", None)
        self.tree.write_lock()
        self.assert_input_error("alpha@1.0.0 has no license field")



class RustCratesTest(ScratchTest):
    def section(self):
        return self.generate().decode("utf-8").split("\nRust crates\n===========\n", 1)[1]

    def crate_contents(self, section):
        return section.split("Contents\n\n", 1)[1].split("\n\n", 1)[0].splitlines()

    def block(self, section, name, version):
        return section.split("\n%s %s\n" % (name, version), 1)[1].split("=" * 80, 1)[0]

    def test_selection_is_what_the_release_builds_compile(self):
        # The union of the release builds' trees over the targets: no crate the metadata alone
        # has (unified, devonly), no workspace member, and the crates.io `combine` despite
        # sharing a member's name; a crate in several trees, or marked (*), is listed once.
        self.assertEqual(
            self.crate_contents(self.section()),
            [
                "  both 1.0.0 (MIT)",
                "  bsdish 0.4.0 (BSD-3-Clause)",
                "  combine 4.6.7 (MIT)",
                "  gitdep 0.3.0 (see legal/TERMS)",
                "  gtk 0.1.0 (MIT)",
                "  gtkcopy 0.2.0 (MIT)",
                "  mplish 0.5.0 (MPL-2.0)",
                "  multi 0.9.0 (MIT)",
                "  multi 0.10.0 (MIT)",
                "  objc2 0.6.0 (Zlib OR Apache-2.0 OR MIT)",
                "  oldstyle 0.2.0 (MIT/Apache-2.0)",
                "  protodep 0.1.0 (MIT)",
                "  serde 1.0.0 (MIT OR Apache-2.0)",
                "  vendored 1.0.0 (MIT AND BSD-3-Clause)",
            ],
        )
        section = self.section()
        for absent in ("unified", "devonly", "derive", "xtask", "combine-protocol 0.3.0", "\ncombined 0.3.0"):
            self.assertNotIn(absent, section)

    def test_cargo_calls_mirror_the_release_builds(self):
        self.generate()
        calls = (self.tree.root / "cargo-calls.log").read_text(encoding="utf-8").splitlines()
        tree = "tree --frozen -e normal,no-proc-macro --target %s --prefix none --format {p} %s"
        self.assertEqual(
            calls,
            ["metadata --format-version 1 --frozen "
             + " ".join("--filter-platform %s" % t for t in TARGETS)]
            + [tree % (t, "-p combined -p combine@0.3.0") for t in TARGETS]
            + [tree % (t, "-p combine-app") for t in TARGETS],
        )

    def test_platform_union_and_ships_in(self):
        section = self.section()
        self.assertIn(
            "Ships in: combine-app on x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu\n",
            self.block(section, "gtk", "0.1.0"),
        )
        self.assertIn(
            "Ships in: combine-app on aarch64-apple-darwin, x86_64-apple-darwin\n",
            self.block(section, "objc2", "0.6.0"),
        )
        self.assertIn(
            "Ships in: combined, combine on every release target; "
            "combine-app on every release target\n",
            self.block(section, "serde", "1.0.0"),
        )
        self.assertIn(
            "Ships in: combined, combine on every release target\n",
            self.block(section, "combine", "4.6.7"),
        )

    def test_multi_license_files_verbatim_and_sorted(self):
        serde = self.block(self.section(), "serde", "1.0.0")
        self.assertIn("Source: https://crates.io/crates/serde/1.0.0\n", serde)
        order = [serde.index("-- %s --" % n) for n in ("LICENSE-APACHE", "LICENSE-MIT", "NOTICE")]
        self.assertEqual(order, sorted(order))
        self.assertIn("serde apache, no newline\n\n-- LICENSE-MIT --\n\nserde mit\n", serde)
        # Code files and the skipped test and bench directories are never looked at.
        for absent in ("license.json", "license.rs", "test fixture license", "bench data"):
            self.assertNotIn(absent, serde)
        self.assertIn("-- COPYING --\n\nboth\n", self.block(self.section(), "both", "1.0.0"))

    def test_copyright_files_are_reproduced(self):
        gtkcopy = self.block(self.section(), "gtkcopy", "0.2.0")
        self.assertIn("-- COPYRIGHT --\n\nThe gtkcopy developers hold the copyright.\n", gtkcopy)
        self.assertIn("-- LICENSE --\n\nCopyright (c) 2020 the gtkcopy developers\n", gtkcopy)
        # Its own upstream text: never the standard text and its generated copyright line.
        self.assertNotIn("standard text", gtkcopy)
        self.assertNotIn("the gtkcopy authors", gtkcopy)

    def test_declared_license_file_and_git_source(self):
        gitdep = self.block(self.section(), "gitdep", "0.3.0")
        self.assertIn("License: see legal/TERMS\n", gitdep)
        self.assertIn("Source: https://example.com/gitdep?rev=abc#0123abcd\n", gitdep)
        self.assertIn("-- legal/TERMS --\n\ngitdep terms\n", gitdep)

    def test_nested_files_and_supplements_follow_the_decision(self):
        vendored = self.block(self.section(), "vendored", "1.0.0")
        order = [
            vendored.index("-- LICENSE --"),
            vendored.index("-- third/LICENSE --\n\nthird party\n"),
            vendored.index(
                "-- upstream extra/LICENSE (not in the package; "
                "tools/notices/texts/vendored@1.0.0.extra.LICENSE) --\n\nextra upstream text\n"
            ),
        ]
        self.assertEqual(order, sorted(order))
        self.assertNotIn("vendored, not compiled", vendored)

    def test_an_undecided_nested_license_file_fails(self):
        nested = self.tree.root / "registry" / "serde-1.0.0" / "src" / "unicode" / "LICENSE-DATA"
        nested.parent.mkdir(parents=True)
        nested.write_bytes(b"data\n")
        self.assert_input_error("crate serde 1.0.0 has src/unicode/LICENSE-DATA below its top")

    def test_a_decision_for_a_missing_file_fails(self):
        self.tree.rust.decisions["vendored@1.0.0"]["ignore"]["vendor/GONE"] = "gone"
        self.tree.rust.write()
        self.assert_input_error("names vendor/GONE, which the crate doesn't have")

    def test_a_decision_for_a_crate_no_build_compiles_fails(self):
        self.tree.rust.decisions["unified@1.0.0"] = {"ignore": {}}
        self.tree.rust.write()
        self.assert_input_error("RUST_DECISIONS lists unified@1.0.0, which no release build compiles")

    def test_a_missing_supplement_fails(self):
        (self.tree.root / "tools/notices/texts/vendored@1.0.0.extra.LICENSE").unlink()
        self.assert_input_error("the supplement tools/notices/texts/vendored@1.0.0.extra.LICENSE")

    def test_license_files_that_do_not_cover_the_expression_need_a_decision(self):
        self.tree.rust.crates["protodep 0.1.0"]["package"]["license"] = "MIT AND Zlib"
        self.tree.rust.write()
        self.assert_input_error("crate protodep 0.1.0: its license files show MIT, which doesn't cover")
        self.tree.rust.decisions["protodep@0.1.0"] = {"covered": "reviewed: the Zlib part is ..."}
        self.tree.rust.write()
        self.assertIn("\nprotodep 0.1.0\n", self.section())

    def test_a_covered_decision_that_is_not_needed_fails(self):
        self.tree.rust.decisions["protodep@0.1.0"] = {"covered": "no longer needed"}
        self.tree.rust.write()
        self.assert_input_error("says covered, but the license files evidently cover 'MIT'")

    def test_standard_text_when_the_crate_has_no_license_file(self):
        section = self.section()
        heading = (
            "-- MIT (standard text, tools/notices/texts/MIT.txt: "
            "the crate publishes no license file) --\n\nMIT License\n\n"
        )
        # Authors present: named, their email addresses stripped, an address-only entry dropped.
        gtk = self.block(section, "gtk", "0.1.0")
        self.assertIn("Repository: https://example.com/gtk\n", gtk)
        self.assertIn(
            heading + "Copyright (c) the gtk authors: First Author, Second Author\n\n"
            "STANDARD MIT TEXT\n",
            gtk,
        )
        self.assertNotIn("@example.com", gtk)
        self.assertNotIn("<year>", section)
        # No authors: point at the repository, else the crates.io page. One choice of an OR is
        # enough; only the texts that are committed are included.
        objc2 = self.block(section, "objc2", "0.6.0")
        self.assertIn(
            heading + "Copyright (c) the objc2 authors (see https://crates.io/crates/objc2/0.6.0)\n",
            objc2,
        )
        self.assertEqual(objc2.count("standard text"), 1)
        self.assertIn(
            heading + "Copyright (c) the oldstyle authors (see https://example.com/old)\n",
            self.block(section, "oldstyle", "0.2.0"),
        )

    def test_bsd_copyright_line_and_mpl_unchanged(self):
        section = self.section()
        self.assertIn(
            "\n\nCopyright (c) the bsdish authors: Bsd Author\n\nSTANDARD BSD TEXT\n",
            self.block(section, "bsdish", "0.4.0"),
        )
        self.assertIn(
            "the crate publishes no license file) --\n\nSTANDARD MPL TEXT\n",
            self.block(section, "mplish", "0.5.0"),
        )

    def test_every_committed_text_of_an_or_is_included(self):
        texts = self.tree.root / "tools" / "notices" / "texts"
        (texts / "Zlib.txt").write_bytes(b"STANDARD ZLIB TEXT\n")
        objc2 = self.block(self.section(), "objc2", "0.6.0")
        self.assertLess(objc2.index("-- MIT (standard"), objc2.index("-- Zlib (standard"))

    def test_no_license_file_and_no_text_fails(self):
        self.tree.rust.crates["gtk 0.1.0"]["package"]["license"] = "BSD-2-Clause"
        self.tree.rust.write()
        self.assert_input_error("crate gtk 0.1.0 publishes no license file")

    def test_an_and_needs_every_text(self):
        self.tree.rust.crates["gtk 0.1.0"]["package"]["license"] = "MIT AND Zlib"
        self.tree.rust.write()
        self.assert_input_error("covers 'MIT AND Zlib'")
        (self.tree.root / "tools/notices/texts/Zlib.txt").write_bytes(b"STANDARD ZLIB TEXT\n")
        gtk = self.block(self.section(), "gtk", "0.1.0")
        self.assertIn("STANDARD MIT TEXT", gtk)
        self.assertIn("STANDARD ZLIB TEXT", gtk)

    def test_unreadable_license_expression_fails(self):
        self.tree.rust.crates["gtk 0.1.0"]["package"]["license"] = "MIT OR (Zlib"
        self.tree.rust.write()
        self.assert_input_error("crate gtk 0.1.0 publishes no license file, and its license")

    def test_no_license_declared_fails(self):
        self.tree.rust.crates["serde 1.0.0"]["package"]["license"] = None
        self.tree.rust.write()
        self.assert_input_error("crate serde 1.0.0 declares neither license nor license-file")

    def test_path_dependency_outside_the_workspace_fails(self):
        self.tree.rust.crates["protodep 0.1.0"]["package"]["source"] = None
        self.tree.rust.crates["protodep 0.1.0"]["package"]["id"] = "path+file:///elsewhere#0.1.0"
        self.tree.rust.write()
        self.assert_input_error("protodep 0.1.0 is a path dependency outside the workspace")

    def test_a_tree_crate_the_metadata_lacks_fails(self):
        del self.tree.rust.crates["unified 1.0.0"]
        self.tree.rust.crates["devonly 1.0.0"]["builds"] = {"daemon": MAC}
        self.tree.rust.write()
        metadata = json.loads((self.tree.root / "cargo-metadata.json").read_text(encoding="utf-8"))
        metadata["packages"] = [p for p in metadata["packages"] if p["name"] != "devonly"]
        (self.tree.root / "cargo-metadata.json").write_text(json.dumps(metadata), encoding="utf-8")
        self.assert_input_error("cargo tree lists devonly 1.0.0, which cargo metadata has 0 of")

    def test_missing_workspace_combine_fails(self):
        self.tree.rust.members.remove("combine")
        self.tree.rust.write()
        self.assert_input_error("expected one workspace package named combine")

    def test_crates_not_fetched(self):
        (self.tree.root / "cargo-fail").write_text(
            "error: failed to download `serde v1.0.0`\n", encoding="utf-8"
        )
        self.assert_input_error("cargo fetch --locked")
        result = self.tree.run()
        self.assertIn("failed to download `serde v1.0.0`", result.stderr)
        self.assertFalse(self.tree.output.exists())

    def test_input_order_does_not_change_the_output(self):
        first = self.generate()
        self.tree.rust.reverse = True
        self.tree.rust.write()
        self.assertEqual(self.generate(), first)

    def test_output_is_world_readable(self):
        self.generate()
        self.assertEqual(self.tree.output.stat().st_mode & 0o777, 0o644)

    def test_check_fails_after_a_cargo_lock_change(self):
        # A Cargo.lock bump changes what cargo reports: serde 1.0.0 becomes 1.0.1.
        before = self.generate()
        builds = self.tree.rust.crates.pop("serde 1.0.0")["builds"]
        self.tree.rust.crate("serde", "1.0.1", "MIT OR Apache-2.0", builds, files={"LICENSE-MIT": MIT_BODY})
        self.tree.rust.write()
        result = self.tree.run("--check")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("differs", result.stderr)
        self.assertIn("cargo fetch --locked", result.stderr)
        self.assertEqual(self.tree.output.read_bytes(), before)
        self.assertIn("\nserde 1.0.1\n", self.section())
        self.assertEqual(self.tree.run("--check").returncode, 0)


class LicenseExpressionTest(unittest.TestCase):
    def setUp(self):
        self.gen = load_generator()

    def test_parse(self):
        parse = self.gen.parse_license
        self.assertEqual(parse("MIT"), ("id", "MIT"))
        self.assertEqual(parse("MIT/Apache-2.0"), ("OR", [("id", "MIT"), ("id", "Apache-2.0")]))
        self.assertEqual(
            parse("ISC AND (Apache-2.0 OR ISC)"),
            ("AND", [("id", "ISC"), ("OR", [("id", "Apache-2.0"), ("id", "ISC")])]),
        )
        self.assertEqual(
            parse("MIT OR Apache-2.0 AND Zlib"),
            ("OR", [("id", "MIT"), ("AND", [("id", "Apache-2.0"), ("id", "Zlib")])]),
        )
        self.assertEqual(
            parse("Apache-2.0 WITH LLVM-exception"),
            ("WITH", ("id", "Apache-2.0"), ("id", "LLVM-exception")),
        )
        for bad in ("", "MIT OR", "(MIT", "MIT)", "AND MIT", "MIT WITH", "MIT; Zlib"):
            with self.assertRaises(ValueError, msg=bad):
                parse(bad)

    def test_satisfied(self):
        tree = self.gen.parse_license("(MIT OR Apache-2.0) AND Unicode-3.0")
        self.assertFalse(self.gen.satisfied(tree, {"MIT"}))
        self.assertTrue(self.gen.satisfied(tree, {"MIT", "Unicode-3.0"}))
        tree = self.gen.parse_license("Apache-2.0 WITH LLVM-exception")
        self.assertFalse(self.gen.satisfied(tree, {"Apache-2.0"}))

    def test_recognised_licenses(self):
        recognise = self.gen.recognised_licenses
        isc = (
            b"// Copyright 2015 Someone.\n//\n// Permission to use, copy, modify, and/or distribute"
            b" this software for any\n// purpose with or without fee is hereby granted, provided"
            b" that the above\n// copyright notice and this permission notice appear in all copies.\n"
        )
        self.assertEqual(recognise(isc), {"ISC"})
        self.assertEqual(recognise(MIT_BODY), {"MIT"})
        self.assertEqual(recognise(APACHE_BODY + MIT_BODY), {"Apache-2.0", "MIT"})
        # Naming a license is not carrying its text.
        self.assertEqual(recognise(b"Licensed under Apache-2.0 or MIT, at your option.\n"), set())
        self.assertEqual((self.gen.TEXTS, (REPO / self.gen.TEXTS).is_dir()), ("tools/notices/texts", True))
        for name in ("MIT.txt", "BSD-3-Clause.txt", "MPL-2.0.txt"):
            spdx = name[: -len(".txt")]
            self.assertIn(spdx, recognise((REPO / self.gen.TEXTS / name).read_bytes()), name)


class ReleaseTargetsTest(unittest.TestCase):
    def setUp(self):
        self.gen = load_generator()
        self.build = (REPO / "tools" / "release" / "build").read_text(encoding="utf-8")

    def test_the_generator_covers_the_release_targets(self):
        listed = set()
        for line in self.build.splitlines():
            match = re.search(r"\btargets=\"?([a-z0-9_ -]+?)\"?\s*;;", line)
            if match:
                listed.update(match.group(1).split())
        self.assertEqual(listed, set(TARGETS))
        self.assertEqual(self.gen.RUST_TARGETS, TARGETS)

    def test_the_generator_mirrors_the_release_builds(self):
        # The packages cargo selects are the ones the generator gives `cargo tree`: without them
        # cargo would resolve features across the whole workspace, combine-app's included.
        builds = [line.split() for line in self.build.splitlines() if re.match(r"\s*cargo build\b", line)]
        self.assertEqual(len(builds), 1, builds)
        packages = [builds[0][i + 1].strip('"') for i, word in enumerate(builds[0]) if word == "-p"]
        daemon = [spec.format(version="$version") for spec in self.gen.RUST_BUILDS[0][1]]
        self.assertEqual(packages, daemon)
        self.assertNotIn("--workspace", builds[0])
        self.assertIn('--bin combined --bin combine </dev/null', " ".join(builds[0]))
        self.assertIn('tauri build --target "$target"', self.build)
        self.assertEqual(
            self.gen.RUST_BUILDS,
            (("combined, combine", ("combined", "combine@{version}")), ("combine-app", ("combine-app",))),
        )

    def test_the_reviewed_decisions_are_complete(self):
        for key, decision in self.gen.RUST_DECISIONS.items():
            self.assertTrue(set(decision) <= {"include", "ignore", "supplements", "covered"}, key)
            for kind in ("include", "ignore"):
                for path, reason in decision.get(kind, {}).items():
                    self.assertTrue(reason.strip(), (key, path))
            for name, (upstream, reason) in decision.get("supplements", {}).items():
                self.assertTrue(upstream.strip() and reason.strip(), (key, name))
                self.assertTrue((REPO / self.gen.TEXTS / name).is_file(), name)

    def test_the_committed_texts(self):
        texts = REPO / "tools" / "notices" / "texts"
        self.assertEqual(
            sorted(p.name for p in texts.iterdir()),
            [
                "BSD-3-Clause.txt",
                "MIT.txt",
                "MPL-2.0.txt",
                "aws-lc-sys@0.47.0.jitterentropy.LICENSE",
                "aws-lc-sys@0.47.0.s2n-bignum.LICENSE",
            ],
        )
        for path in texts.glob("*.txt"):
            data = path.read_bytes()
            self.assertTrue(data.endswith(b"\n") and not data.endswith(b"\n\n"), path.name)
            self.assertNotIn(b" \n", data, path.name)
        # The generator fills in these template lines; MPL-2.0 has none.
        self.assertIn(b"\nCopyright (c) <year> <copyright holders>\n", (texts / "MIT.txt").read_bytes())
        self.assertTrue((texts / "BSD-3-Clause.txt").read_bytes().startswith(b"Copyright (c) <year> <owner>.\n"))
        self.assertNotIn(b"<year>", (texts / "MPL-2.0.txt").read_bytes())


if __name__ == "__main__":
    unittest.main()
