import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import starter_inventory as starter


class StarterInventory(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="starter-inventory-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for name in starter.FILES:
            shutil.copytree(starter.ROOT / "plugins" / name, self.root / "plugins" / name)
        self.inventory = self.root / starter.INVENTORY
        self.inventory.parent.mkdir(parents=True)
        self.inventory.write_bytes(starter.inventory_bytes(starter.curated_bytes(self.root)))
        self.git("init", "-q")
        self.commit()

    def git(self, *args):
        subprocess.run(
            ["git", "-C", str(self.root), "-c", "user.name=Fixture",
             "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", *args],
            check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )

    def commit(self):
        self.git("add", ".")
        self.git("commit", "-qm", "Fixture")

    def test_exact_head_members_stage_as_regular_files(self):
        destination = self.root / starter.RESOURCE_DIR
        expected = starter.verify_head(self.root)
        self.assertEqual(len(expected), 20)
        self.assertEqual(starter.stage_head(self.root, destination), expected)
        actual = {str(path.relative_to(destination)): path.read_bytes()
                  for path in destination.glob("*/*")}
        self.assertEqual(actual, expected)
        with self.assertRaises(FileExistsError):
            starter.stage_head(self.root, destination)
        self.assertEqual({str(path.relative_to(destination)): path.read_bytes()
                          for path in destination.glob("*/*")}, expected)

    def test_head_and_checkout_are_independently_checked(self):
        resources = self.root / "plugins" / "linear"
        (resources / "README.md").write_text("changed")
        destination = self.root / starter.RESOURCE_DIR
        self.assertNotEqual(starter.verify_head(self.root)["linear/README.md"], b"changed")
        with self.assertRaisesRegex(ValueError, "disagree with HEAD"):
            starter.stage_head(self.root, destination)
        self.assertFalse(destination.exists())
        self.commit()
        with self.assertRaisesRegex(ValueError, "inventory in HEAD disagrees"):
            starter.verify_head(self.root)

    def test_extra_missing_and_linked_members_are_not_curated(self):
        resources = self.root / "plugins" / "linear"
        extra = resources / ".extra"
        extra.touch()
        with self.assertRaisesRegex(ValueError, "unexpected starter member"):
            starter.curated_bytes(self.root)
        self.commit()
        with self.assertRaisesRegex(ValueError, "unexpected starter paths in HEAD"):
            starter.verify_head(self.root)
        extra.unlink()
        path = resources / "sources.json"
        path.unlink()
        with self.assertRaisesRegex(ValueError, "missing starter paths"):
            starter.curated_bytes(self.root)
        path.symlink_to("README.md")
        with self.assertRaisesRegex(ValueError, "unexpected starter member"):
            starter.curated_bytes(self.root)
        self.commit()
        with self.assertRaisesRegex(ValueError, "nonregular starter member"):
            starter.verify_head(self.root)

    def test_a_release_has_its_starters_in_the_list_of_an_update(self):
        known = self.root / starter.RELEASED
        known.parent.mkdir(parents=True)
        # Hashed by hand: path, length and bytes of each file, in the order of the paths.
        files = {f"{name}/{file}": (self.root / "plugins" / name / file).read_bytes()
                 for name, members in starter.FILES.items() for file in members}
        tree = b"".join(b"%s\0%d\0%s" % (path.encode(), len(files[path]), files[path]) for path in sorted(files))
        digest = hashlib.sha256(tree).hexdigest()
        other = "0" * 64
        released = 'pub const STARTERS_OF_RELEASES: [&str; 2] = [\n{}];\n'
        known.write_text(released.format(f'    "{other}",\n    "{digest}",\n'))
        self.commit()
        starter.check_release(self.root)
        absent = "add this release's starters.*: [0-9a-f]{64}$"
        odd = "isn't a plain list"
        for text, why in (
            (released.format(f'    "{other}",\n'), absent),
            (f'// "{digest}"\n' + released.format(f'    "{other}",\n') + f'const OLD: &str = "{digest}";\n', absent),
            (released.format(f'    "{other}",\n    // "{digest}",\n'), absent),
            (released.format(f'    "{other}",\n    /* "{digest}", */\n'), odd),
            (released.format(f'    "{other}",\n    /* /* */\n    "{digest}",\n    */\n'), odd),
            (f'    "{digest}",\n', odd),
            ("/*\n" + released.format(f'    "{digest}",\n') + "*/\n" + released.format(f'    "{other}",\n'), "more than once"),
        ):
            known.write_text(text)
            self.commit()
            with self.subTest(text), self.assertRaisesRegex(ValueError, why):
                starter.check_release(self.root)

    def test_release_and_each_digest_come_from_file_bytes(self):
        files = starter.curated_bytes(self.root)
        original = json.loads(starter.inventory_bytes(files))
        manifest = json.loads(files["plugins/jira/plugin.json"])
        manifest["release"] = "2.1.2"
        files["plugins/jira/plugin.json"] = json.dumps(manifest).encode()
        changed = json.loads(starter.inventory_bytes(files))
        self.assertEqual(changed["starters"][1]["release"], "2.1.2")
        self.assertNotEqual(changed["starters"][1]["tree_hash"], original["starters"][1]["tree_hash"])
        self.assertEqual(changed["starters"][1]["files"], original["starters"][1]["files"])
        for index in (0, 2):
            self.assertEqual(changed["starters"][index], original["starters"][index])


if __name__ == "__main__":
    unittest.main()
