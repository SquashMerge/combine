"""Tests for the license text: the licensor and contact, and what the docs tell an installer.

    python3 -I -B tools/notices/test_license_text.py
"""

import hashlib
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# The sha256 of LICENSE as of f73ee474 with lines 8 (Licensor) and 35 (contact) removed: the
# grants, Change Date, Change License, Terms and copyright line must not change.
UNCHANGED_SHA256 = "8012ea417229fd41a190d335b244e380cd18c0ff45443c6cb0e3e284bfec2d2a"
ADDRESS = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+")


def stripped_lines(name):
    return [line.strip() for line in (ROOT / name).read_text(encoding="utf-8").splitlines()]


class LicenseTextTest(unittest.TestCase):
    def setUp(self):
        self.lines = (ROOT / "LICENSE").read_bytes().splitlines(keepends=True)

    def test_line_count(self):
        self.assertEqual(len(self.lines), 104)

    def test_licensor(self):
        self.assertEqual(self.lines[7], ("Licensor:".ljust(22) + "squashmerge.ai\n").encode())

    def test_contact(self):
        self.assertEqual(self.lines[34], b"Work, please contact support@squashmerge.ai.\n")

    def test_rest_of_the_license_is_unchanged(self):
        rest = list(self.lines)
        del rest[34]
        del rest[7]
        self.assertEqual(hashlib.sha256(b"".join(rest)).hexdigest(), UNCHANGED_SHA256)

    def test_readme_names_the_licensor_and_the_notices(self):
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        self.assertIn(
            "The licensor is squashmerge.ai; for commercial licensing, contact support@squashmerge.ai.",
            readme,
        )
        self.assertIn("[THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt)", readme)

    def test_the_only_address_is_the_support_address(self):
        for name in ("LICENSE", "README.md"):
            text = (ROOT / name).read_text(encoding="utf-8")
            self.assertEqual(set(ADDRESS.findall(text)), {"support@squashmerge.ai"}, name)

    def test_daemon_doc_installs_the_notices(self):
        lines = stripped_lines("docs/daemon.md")
        self.assertIn("mkdir -p /opt/homebrew/share/doc/combined", lines)
        self.assertIn(
            "install -m 0644 LICENSE THIRD-PARTY-NOTICES.txt /opt/homebrew/share/doc/combined/",
            lines,
        )

    def test_install_doc_installs_the_notices(self):
        lines = stripped_lines("docs/install.md")
        self.assertIn("mkdir -p ~/.local/bin ~/.local/share/doc/combined", lines)
        self.assertIn(
            'install -m 0644 "combined-$version-$target/LICENSE" '
            '"combined-$version-$target/THIRD-PARTY-NOTICES.txt" ~/.local/share/doc/combined/',
            lines,
        )


if __name__ == "__main__":
    unittest.main()
