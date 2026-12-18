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
NORMAL = {"kind": None, "target": None}
DEV = {"kind": "dev", "target": None}
BUILD = {"kind": "build", "target": None}

# A stand-in for cargo: it logs its arguments, insists on an offline, locked metadata call, and
# prints the fixture's metadata for the target (cargo-metadata/<target>.json beside the manifest).
# A cargo-fail file makes it fail with that file's text, as cargo does when crates aren't fetched.
FAKE_CARGO = """\
import sys
from pathlib import Path

args = sys.argv[1:]
root = Path(args[args.index("--manifest-path") + 1]).parent
with open(str(root / "cargo-calls.log"), "a") as log:
    log.write(" ".join(args[: args.index("--manifest-path")]) + "\\n")
if args[:3] != ["metadata", "--format-version", "1"] or "--locked" not in args or "--offline" not in args:
    sys.exit("fake cargo: unexpected call %r" % args)
fail = root / "cargo-fail"
if fail.exists():
    sys.stderr.write(fail.read_text())
    sys.exit(101)
target = args[args.index("--filter-platform") + 1]
sys.stdout.write((root / "cargo-metadata" / (target + ".json")).read_text())
"""


def load_generator():
    spec = importlib.util.spec_from_file_location("build_notices", str(SCRIPT))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class RustFixture:
    """Workspace members, crates and edges, written as per-target `cargo metadata` output.

    Each edge is (from, to, kinds, targets): cargo's --filter-platform keeps an edge only on the
    targets it applies to, so the fixture drops it on the others the same way."""

    MEMBERS = ("combined", "combine", "combine-app", "combine-protocol", "xtask")

    def __init__(self, root):
        self.root = root
        self.crates = {}
        self.edges = []
        self.reverse_packages = set()
        self.crate("serde", "1.0.0", "MIT OR Apache-2.0", files={
            "LICENSE-MIT": b"serde mit\n",
            "LICENSE-APACHE": b"serde apache, no newline",
            "NOTICE": b"serde notice\n",
            "license.json": b"{}\n",
        }, dirs=("licenses",))
        self.crate("protodep", "0.1.0", "MIT", files={"LICENSE": b"protodep\n"})
        self.crate("devonly", "1.0.0", "MIT", files={"LICENSE": b"devonly\n"})
        self.crate("cc", "1.0.0", "MIT", files={"LICENSE": b"cc\n"})
        self.crate("shlex", "1.0.0", "MIT", files={"LICENSE": b"shlex\n"})
        self.crate("both", "1.0.0", "MIT", files={"COPYING": b"both\n"})
        self.crate("helperdep", "1.0.0", "MIT", files={"LICENSE": b"helperdep\n"})
        self.crate("combine", "4.6.7", "MIT", files={"LICENSE": b"combine parser\n"})
        self.crate(
            "gtk",
            "0.1.0",
            "MIT",
            repository="https://example.com/gtk",
            authors=["First Author <first@example.com>", "Second Author", "<only@example.com>"],
        )
        self.crate("objc2", "0.6.0", "Zlib OR Apache-2.0 OR MIT")
        self.crate("oldstyle", "0.2.0", "MIT/Apache-2.0", repository="https://example.com/old")
        self.crate("bsdish", "0.4.0", "BSD-3-Clause", authors=["Bsd Author <bsd@example.com>"])
        self.crate("mplish", "0.5.0", "MPL-2.0", authors=["Mpl Author"])
        self.crate("multi", "0.9.0", "MIT", files={"LICENSE": b"multi 0.9\n"})
        self.crate("multi", "0.10.0", "MIT", files={"LICENSE": b"multi 0.10\n"})
        self.crate(
            "gitdep",
            "0.3.0",
            None,
            files={"COPYRIGHT": b"gitdep terms\n"},
            source="git+https://example.com/gitdep?rev=abc#0123abcd",
            license_file="COPYRIGHT",
        )
        self.edge("combined", "serde")
        self.edge("combined", "combine-protocol")
        self.edge("combine-protocol", "protodep")
        self.edge("combined", "devonly", [DEV])
        self.edge("combined", "cc", [BUILD])
        self.edge("cc", "shlex")
        self.edge("combined", "both", [NORMAL, BUILD])
        self.edge("combined", "oldstyle")
        self.edge("combined", "bsdish")
        self.edge("combined", "mplish")
        self.edge("combined", "multi 0.9.0")
        self.edge("combine", "combine 4.6.7")
        self.edge("combine", "multi 0.10.0")
        self.edge("combine-app", "serde")
        self.edge("combine-app", "combine-protocol")
        self.edge("combine-app", "gitdep")
        self.edge("combine-app", "gtk", [{"kind": None, "target": "cfg(target_os = \"linux\")"}], LINUX)
        self.edge("combine-app", "objc2", [{"kind": None, "target": "cfg(target_os = \"macos\")"}], MAC)
        self.edge("xtask", "helperdep")
        self.edge("xtask", "combined")

    def crate(self, name, version, license_id, files=None, dirs=(), source=CRATES_IO,
              repository=None, license_file=None, authors=()):
        crate_dir = self.root / "registry" / ("%s-%s" % (name, version))
        crate_dir.mkdir(parents=True, exist_ok=True)
        (crate_dir / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
        for file_name, data in (files or {}).items():
            (crate_dir / file_name).write_bytes(data)
        for dir_name in dirs:
            (crate_dir / dir_name).mkdir(exist_ok=True)
            (crate_dir / dir_name / "LICENSE-INNER").write_bytes(b"inner\n")
        self.crates["%s %s" % (name, version)] = {
            "name": name,
            "version": version,
            "id": "%s %s (%s)" % (name, version, source),
            "source": source,
            "license": license_id,
            "license_file": license_file,
            "repository": repository,
            "authors": list(authors),
            "manifest_path": str(crate_dir / "Cargo.toml"),
        }

    def edge(self, src, dst, kinds=None, targets=TARGETS):
        self.edges.append((src, dst, kinds or [NORMAL], targets))

    def package(self, key):
        if key in self.MEMBERS:
            return {
                "name": key,
                "version": "0.1.0",
                "id": "path+file:///ws/%s#0.1.0" % key,
                "source": None,
                "license": "BUSL-1.1",
                "license_file": None,
                "repository": None,
                "manifest_path": str(self.root / "ws" / key / "Cargo.toml"),
            }
        if key not in self.crates:
            key = next(k for k in self.crates if k.split(" ")[0] == key)
        return self.crates[key]

    def metadata(self, target):
        packages = [self.package(m) for m in self.MEMBERS] + list(self.crates.values())
        deps = {p["id"]: [] for p in packages}
        for src, dst, kinds, targets in self.edges:
            if target in targets:
                deps[self.package(src)["id"]].append(
                    {"name": dst.split(" ")[0], "pkg": self.package(dst)["id"], "dep_kinds": kinds}
                )
        if target in self.reverse_packages:
            packages = packages[::-1]
        return {
            "packages": packages,
            "workspace_members": [self.package(m)["id"] for m in self.MEMBERS],
            "resolve": {"nodes": [{"id": i, "deps": d} for i, d in deps.items()], "root": None},
            "version": 1,
        }

    def write(self):
        out = self.root / "cargo-metadata"
        out.mkdir(exist_ok=True)
        for target in TARGETS:
            (out / ("%s.json" % target)).write_text(json.dumps(self.metadata(target)), encoding="utf-8")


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

    def test_selection(self):
        # Normal edges from the three roots, through workspace members, union over the targets:
        # no dev or build-only crate (cc, and shlex behind it), nothing only xtask reaches, no
        # workspace member, and the crates.io `combine` despite sharing a member's name.
        self.assertEqual(
            self.crate_contents(self.section()),
            [
                "  both 1.0.0 (MIT)",
                "  bsdish 0.4.0 (BSD-3-Clause)",
                "  combine 4.6.7 (MIT)",
                "  gitdep 0.3.0 (see COPYRIGHT)",
                "  gtk 0.1.0 (MIT)",
                "  mplish 0.5.0 (MPL-2.0)",
                "  multi 0.9.0 (MIT)",
                "  multi 0.10.0 (MIT)",
                "  objc2 0.6.0 (Zlib OR Apache-2.0 OR MIT)",
                "  oldstyle 0.2.0 (MIT/Apache-2.0)",
                "  protodep 0.1.0 (MIT)",
                "  serde 1.0.0 (MIT OR Apache-2.0)",
            ],
        )
        section = self.section()
        for absent in ("devonly", "\ncc ", "shlex", "helperdep", "xtask", "combine-protocol 0.1.0"):
            self.assertNotIn(absent, section)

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
            "Ships in: combined, combine-app on every release target\n",
            self.block(section, "serde", "1.0.0"),
        )
        self.assertIn("Ships in: combine on every release target\n", self.block(section, "combine", "4.6.7"))

    def test_multi_license_files_verbatim_and_sorted(self):
        serde = self.block(self.section(), "serde", "1.0.0")
        self.assertIn("Source: https://crates.io/crates/serde/1.0.0\n", serde)
        order = [serde.index("-- %s --" % n) for n in ("LICENSE-APACHE", "LICENSE-MIT", "NOTICE")]
        self.assertEqual(order, sorted(order))
        self.assertIn("serde apache, no newline\n\n-- LICENSE-MIT --\n\nserde mit\n", serde)
        self.assertNotIn("license.json", serde)
        self.assertNotIn("inner", serde)
        self.assertIn("-- COPYING --\n\nboth\n", self.block(self.section(), "both", "1.0.0"))

    def test_declared_license_file_and_git_source(self):
        gitdep = self.block(self.section(), "gitdep", "0.3.0")
        self.assertIn("License: see COPYRIGHT\n", gitdep)
        self.assertIn("Source: https://example.com/gitdep?rev=abc#0123abcd\n", gitdep)
        self.assertIn("-- COPYRIGHT --\n\ngitdep terms\n", gitdep)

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

    def test_output_is_world_readable(self):
        self.generate()
        self.assertEqual(self.tree.output.stat().st_mode & 0o777, 0o644)

    def test_no_license_file_and_no_text_fails(self):
        self.tree.rust.crates["gtk 0.1.0"]["license"] = "BSD-2-Clause"
        self.tree.rust.write()
        self.assert_input_error("crate gtk 0.1.0 publishes no license file")

    def test_an_and_needs_every_text(self):
        self.tree.rust.crates["gtk 0.1.0"]["license"] = "MIT AND Zlib"
        self.tree.rust.write()
        self.assert_input_error("covers 'MIT AND Zlib'")
        (self.tree.root / "tools/notices/texts/Zlib.txt").write_bytes(b"STANDARD ZLIB TEXT\n")
        gtk = self.block(self.section(), "gtk", "0.1.0")
        self.assertIn("STANDARD MIT TEXT", gtk)
        self.assertIn("STANDARD ZLIB TEXT", gtk)

    def test_unreadable_license_expression_fails(self):
        self.tree.rust.crates["gtk 0.1.0"]["license"] = "MIT OR (Zlib"
        self.tree.rust.write()
        self.assert_input_error("crate gtk 0.1.0 publishes no license file, and its license")

    def test_no_license_declared_fails(self):
        self.tree.rust.crates["serde 1.0.0"]["license"] = None
        self.tree.rust.write()
        self.assert_input_error("crate serde 1.0.0 declares neither license nor license-file")

    def test_path_dependency_outside_the_workspace_fails(self):
        self.tree.rust.crates["protodep 0.1.0"]["source"] = None
        self.tree.rust.write()
        self.assert_input_error("protodep 0.1.0 is a path dependency outside the workspace")

    def test_missing_root_fails(self):
        self.tree.rust.edges = [e for e in self.tree.rust.edges if "combine-app" not in e[:2]]
        self.tree.rust.MEMBERS = ("combined", "combine", "combine-protocol", "xtask")
        self.tree.rust.write()
        self.assert_input_error("expected one workspace package named combine-app")

    def test_cargo_runs_offline_and_locked_once_per_target(self):
        self.generate()
        calls = (self.tree.root / "cargo-calls.log").read_text(encoding="utf-8").splitlines()
        self.assertEqual(
            calls,
            [
                "metadata --format-version 1 --locked --offline --filter-platform %s" % t
                for t in TARGETS
            ],
        )

    def test_crates_not_fetched(self):
        (self.tree.root / "cargo-fail").write_text(
            "error: failed to download `serde v1.0.0`\n", encoding="utf-8"
        )
        self.assert_input_error("cargo fetch --locked")
        result = self.tree.run()
        self.assertIn("failed to download `serde v1.0.0`", result.stderr)
        self.assertFalse(self.tree.output.exists())

    def test_package_order_does_not_change_the_output(self):
        first = self.generate()
        self.tree.rust.reverse_packages = set(TARGETS)
        self.tree.rust.write()
        self.assertEqual(self.generate(), first)

    def test_check_fails_after_a_cargo_lock_change(self):
        # A Cargo.lock bump changes what cargo metadata reports: serde 1.0.0 becomes 1.0.1.
        before = self.generate()
        del self.tree.rust.crates["serde 1.0.0"]
        self.tree.rust.crate("serde", "1.0.1", "MIT OR Apache-2.0", files={"LICENSE-MIT": b"serde mit\n"})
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


class ReleaseTargetsTest(unittest.TestCase):
    def test_the_generator_covers_the_release_targets(self):
        build = (REPO / "tools" / "release" / "build").read_text(encoding="utf-8")
        listed = set()
        for line in build.splitlines():
            match = re.search(r"\btargets=\"?([a-z0-9_ -]+?)\"?\s*;;", line)
            if match:
                listed.update(match.group(1).split())
        self.assertEqual(listed, set(TARGETS))
        self.assertEqual(load_generator().RUST_TARGETS, TARGETS)

    def test_the_committed_standard_texts(self):
        texts = REPO / "tools" / "notices" / "texts"
        self.assertEqual(
            sorted(p.name for p in texts.iterdir()), ["BSD-3-Clause.txt", "MIT.txt", "MPL-2.0.txt"]
        )
        for path in texts.iterdir():
            data = path.read_bytes()
            self.assertTrue(data.endswith(b"\n") and not data.endswith(b"\n\n"), path.name)
            self.assertNotIn(b" \n", data, path.name)
        # The generator fills in these template lines; MPL-2.0 has none.
        self.assertIn(b"\nCopyright (c) <year> <copyright holders>\n", (texts / "MIT.txt").read_bytes())
        self.assertTrue((texts / "BSD-3-Clause.txt").read_bytes().startswith(b"Copyright (c) <year> <owner>.\n"))
        self.assertNotIn(b"<year>", (texts / "MPL-2.0.txt").read_bytes())


if __name__ == "__main__":
    unittest.main()
