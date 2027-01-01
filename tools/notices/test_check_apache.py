"""Tests for check_apache.py, on a made-up tree.

    python3 -I -B tools/notices/test_check_apache.py
"""

import importlib.util
import json
import re
import shutil
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("check_apache", HERE / "check_apache.py")
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

# The real files with passages that are listed, and what is beside them.
REAL = (*check.PASSAGES, *check.COUNTS, *check.THIRD_PARTY, check.FOLDER + check.TEXT)


class ApacheTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        for path in REAL:
            self.write(path, (check.ROOT / path).read_text(encoding="utf-8"))
        for name in re.findall(r"^- `([^`]+)`$", self.read(check.FOLDER + check.NOTE), re.M):
            self.write(check.FOLDER + name, "{}")
        self.write("docs/daemon.md", "# The daemon\n")
        self.write("web/package.json", '{"license":"BUSL-1.1"}')

    def read(self, path):
        return (self.root / path).read_text(encoding="utf-8")

    def write(self, path, text):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text, encoding="utf-8")

    def found(self):
        files = (path for path in self.root.rglob("*") if path.is_symlink() or path.is_file())
        return check.problems(self.root, [str(path.relative_to(self.root)) for path in files])

    def one(self, words):
        found = self.found()
        self.assertEqual(len(found), 1, found)
        self.assertIn(words, found[0])

    def test_all_is_well(self):
        self.assertEqual(self.found(), [])

    def test_a_file_that_the_note_does_not_name(self):
        self.write(check.FOLDER + "examples/new.jsonl", "{}")
        self.one("examples/new.jsonl isn't named")

    def test_a_named_file_that_is_not_there(self):
        (self.root / check.FOLDER / "interface.md").unlink()
        self.one("interface.md is named")

    def test_another_kind_of_file(self):
        for name in ("run.py", "client.rs", "run"):
            note = self.root / check.FOLDER / check.NOTE
            before = note.read_text(encoding="utf-8")
            note.write_text(f"{before}- `{name}`\n", encoding="utf-8")
            self.write(check.FOLDER + name, "x")
            self.one(f"{name} isn't a document")
            (self.root / check.FOLDER / name).unlink()
            note.write_text(before, encoding="utf-8")

    def test_a_link_to_code(self):
        self.write("main.rs", "x")
        path = self.root / check.FOLDER / "interface.md"
        path.unlink()
        path.symlink_to("../../main.rs")
        self.one("interface.md isn't a document")

    def test_the_note_says_only_these(self):
        path = check.FOLDER + check.NOTE
        self.write(path, self.read(path).replace("Only these files", "These files"))
        self.assertIn("doesn't say", self.found()[0])

    def test_the_text_is_apaches(self):
        self.write(check.FOLDER + check.TEXT, "mine")
        self.one("isn't the text")

    def test_the_word_elsewhere_however_it_is_said(self):
        whole = self.read(check.FOLDER + check.TEXT)
        for path, text in (
            ("docs/daemon.md", "This document is also under Apache-2.0.\n"),
            ("README.md", "Combine is available under the Apache License, Version 2.0.\n"),
            ("SPEC.md", "This spec is also under Apache-2.0.\n"),
            ("docs/install.md", "This guide is under the APACHE license.\n"),
            ("LICENSE", "Change License:       Apache License, Version 2.0\n"),
            ("src/main.rs", "// License: Apache-2.0\n"),
            ("src/main.rs", "// SPDX-License-Identifier: BUSL-1.1 OR Apache-2.0\n"),
            ("src/main.rs", "// Licensed under the\n// Apache\n// License\n"),
            ("app/src-tauri/tauri.conf.json", '"license": "Apache-2.0",\n'),
            ("other/package.json", '{"name":"x","license":"Apache-2.0"}'),
            ("crates/a/Cargo.toml", '[package]\nlicense = "BUSL-1.1 OR Apache-2.0"\n'),
            ("src/LICENSE-2.0", whole),
            ("src/LICENSE-APACHE", ""),
            ("app/THIRD-PARTY-NOTICES.txt", "Apache-2.0"),
            ("tools/notices/check_apache.py", "# License: Apache-2.0\n"),
            (check.FOLDER + "interface.md", "All of Combine is under Apache-2.0.\n"),
        ):
            with self.subTest(path=path, text=text[:60]):
                there = self.root / path
                before = there.read_text(encoding="utf-8") if there.exists() else None
                self.write(path, (before or "") + text)
                self.one(f"{path} has")
                there.unlink() if before is None else self.write(path, before)
                self.assertEqual(self.found(), [])

    def test_a_listed_passage_that_is_gone(self):
        self.write("README.md", "# Combine\n")
        self.one("README.md has")

    def test_the_license_of_our_package_in_the_lock(self):
        lock = json.loads(self.read(check.LOCK))
        lock["packages"][""]["license"] = "Apache-2.0"
        self.write(check.LOCK, json.dumps(lock))
        self.one("gives Combine's own package")


if __name__ == "__main__":
    unittest.main()
