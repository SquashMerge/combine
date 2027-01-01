"""Tests for check_apache.py, on a made-up tree.

    python3 -I -B tools/notices/test_check_apache.py
"""

import importlib.util
import shutil
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("check_apache", HERE / "check_apache.py")
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

SPDX = "SPDX-License-Identifier: "
HEADER = "Licensed under the Apache License, Version 2.0"


class ApacheTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.write(check.FOLDER + check.NOTE, f"# It\n\n{check.SAYS}\n\n- `a.md`\n- `examples/b.jsonl`\n")
        self.write(check.FOLDER + "a.md", "A")
        self.write(check.FOLDER + "examples/b.jsonl", "{}")
        text = check.ROOT / check.FOLDER / check.TEXT
        self.write(check.FOLDER + check.TEXT, text.read_text(encoding="utf-8"))
        self.write("LICENSE", "Change License: Apache License, Version 2.0")
        self.write("Cargo.toml", '[package]\nlicense = "BUSL-1.1"\n')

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
        self.write(check.FOLDER + "examples/c.jsonl", "{}")
        self.one("examples/c.jsonl isn't named")

    def test_a_named_file_that_is_not_there(self):
        (self.root / check.FOLDER / "a.md").unlink()
        self.one("a.md is named")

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
        path = self.root / check.FOLDER / "a.md"
        path.unlink()
        path.symlink_to("../../main.rs")
        self.one("a.md isn't a document")

    def test_the_note_says_only_these(self):
        self.write(check.FOLDER + check.NOTE, "- `a.md`\n- `examples/b.jsonl`\n")
        self.one("doesn't say")

    def test_the_text_is_apaches(self):
        self.write(check.FOLDER + check.TEXT, "mine")
        self.one("isn't the text")

    def test_apache_on_a_file_elsewhere(self):
        whole = (self.root / check.FOLDER / check.TEXT).read_text(encoding="utf-8")
        for path, text in (
            ("src/main.rs", f"// {SPDX}Apache-2.0\n"),
            ("src/main.rs", f"// {SPDX}BUSL-1.1 OR Apache-2.0\n"),
            ("src/main.rs", "// " + HEADER.replace("the ", "the\n// ")),
            ("src/LICENSE-APACHE", whole),
            ("docs/more.md", "".join(f"> {line}\n" for line in whole.splitlines())),
            ("crates/a/Cargo.toml", '[package]\nlicense = "BUSL-1.1 OR Apache-2.0"\n'),
            ("web/package.json", '{\n  "license": "Apache-2.0"\n}'),
        ):
            self.write(path, text)
            self.one(f"{path} names Apache-2.0")
            (self.root / path).unlink()

    def test_third_party_notices_are_exempt_by_their_exact_path(self):
        for path in check.EXEMPT:
            self.write(path, HEADER)
        self.assertEqual(self.found(), [])
        self.write("app/THIRD-PARTY-NOTICES.txt", HEADER)
        self.one("app/THIRD-PARTY-NOTICES.txt names")


if __name__ == "__main__":
    unittest.main()
