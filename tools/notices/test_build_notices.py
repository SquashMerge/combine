"""Tests for build_notices.py, run against a scratch tree.

    python3 -I -B tools/notices/test_build_notices.py
"""

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "build_notices.py"
PELE_LICENSE = b"MIT text for pele\n\nISC text for lucide\n"
VENDOR = "crates/combined/src/adapters/loader/vendor"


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
            [sys.executable, "-I", "-B", str(SCRIPT), "--root", str(self.root), *args],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            universal_newlines=True,
            cwd=str(self.root),
        )

    @property
    def output(self):
        return self.root / "THIRD-PARTY-NOTICES.txt"


class BuildNoticesTest(unittest.TestCase):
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

    def test_entries_order_and_verbatim_texts(self):
        text = self.generate().decode("utf-8")
        contents = text.split("Contents\n\n", 1)[1].split("\n\n", 1)[0].splitlines()
        self.assertEqual(
            contents,
            [
                "  alpha 1.0.0 (MIT)",
                "  beta 2.0.0 (MIT OR Apache-2.0)",
                "  gamma 3.0.0 (ISC)",
                "  pele 9.9.9 (MIT)",
            ],
        )
        self.assertNotIn("devonly", text)
        self.assertNotIn("trusted-types", text)
        beta = text.split("\nbeta 2.0.0\n", 1)[1].split("=" * 80, 1)[0]
        order = [beta.index("-- %s --" % n) for n in ("LICENSE_APACHE-2.0", "LICENSE_MIT", "NOTICE")]
        self.assertEqual(order, sorted(order))
        self.assertNotIn("license.js", beta)
        self.assertNotIn("module.exports", beta)
        self.assertIn("beta mit\n", beta)
        self.assertIn("beta apache, no newline\n\n-- LICENSE_MIT --", beta)
        self.assertIn("-- LICENSE.txt --\n\ngamma\n", text)
        self.assertIn("Rust crates compiled into the\nbinaries are not yet listed here.", text)
        self.assertTrue(text.endswith("\n") and not text.endswith("\n\n"))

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


if __name__ == "__main__":
    unittest.main()
