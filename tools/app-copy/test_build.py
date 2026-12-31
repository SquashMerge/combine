"""Tests for the build of a private copy, with stand-ins for `cargo` and `npm` in a small repository.

    python3 -I -B tools/app-copy/test_build.py
"""

import fcntl
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import build  # noqa: E402

# Builds a program whose text is app.rs, and leaves an older one of the same name that it doesn't name.
CARGO = """#!/bin/sh
echo "cargo $*" >>"$CARGO_TARGET_DIR/calls"
case "$*" in *test-support*) name=combined ;; *crates/combine/*) name=combine ;; *) name=app_copy ;; esac
if [ -f break ]; then echo "error: made up" >&2; exit 101; fi
if [ -f edit ]; then echo changed >app.rs; fi
mkdir -p "$CARGO_TARGET_DIR/deps"
{ echo "$name"; cat app.rs; } >"$CARGO_TARGET_DIR/deps/$name-1"
echo old >"$CARGO_TARGET_DIR/deps/$name-2"
echo "no JSON"
echo '{"reason":"compiler-artifact","target":{"name":"other"},"executable":"/nowhere"}'
echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":null}'
echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$CARGO_TARGET_DIR/deps/$name-1'"}'
"""
NPM = """#!/bin/sh
echo "npm $*" >>"$CARGO_TARGET_DIR/calls"
case "$*" in
  ci*) rm -rf app/web/node_modules; mkdir app/web/node_modules; cp app/web/package-lock.json app/web/node_modules/packages; cp app/web/package-lock.json app/web/node_modules/.package-lock.json ;;
  *) while [ "$1" != --outDir ]; do shift; done; mkdir "$2"; cat app/web/main.ts app/web/node_modules/packages >"$2/index.html" ;;
esac
"""


class BuildTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="app-copy-build."))
        self.addCleanup(shutil.rmtree, self.dir, True)
        self.repo, self.target = self.dir / "repo", self.dir / "target"
        (self.repo / "app/web").mkdir(parents=True)
        (self.dir / "bin").mkdir()
        for name, text in (("cargo", CARGO), ("npm", NPM)):
            (self.dir / "bin" / name).write_text(text)
            (self.dir / "bin" / name).chmod(0o755)
        self.put("app.rs", "one")
        self.put("app/web/main.ts", "page one")
        self.put("app/web/package-lock.json", "{}")
        self.put(".gitignore", "node_modules\ndist\nbreak\nedit\n")
        env = {
            "PATH": "%s:%s" % (self.dir / "bin", os.environ["PATH"]), "CARGO_TARGET_DIR": str(self.target),
            "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null",
        }
        patch = mock.patch.dict(os.environ, env)
        patch.start()
        self.addCleanup(patch.stop)
        self.git("init", "-q")
        self.git("add", ".")
        self.git("-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-qm", "one")

    def git(self, *args):
        subprocess.run(["git", "-C", self.repo, *args], check=True)

    def put(self, name, text):
        (self.repo / name).write_text(text)

    def build(self):
        with mock.patch.object(sys, "stderr", open(os.devnull, "w")) as quiet:
            with quiet:
                return build.build(str(self.repo))

    def parts(self):
        with build.finished(str(self.repo)) as (parts, what):
            return {name: (Path(at) / "index.html" if name == "page" else Path(at)).read_text() for name, at in parts.items()}, what

    def isnt_there(self, state):
        with self.assertRaises(build.NotThere) as raised:
            self.parts()
        self.assertEqual(raised.exception.state, state)

    def test_a_start_takes_only_a_build_of_these_files(self):
        self.isnt_there("not built")
        self.assertEqual(self.build()["dirty"], False)
        parts, what = self.parts()
        self.assertEqual(parts, {"combined": "combined\none", "combine": "combine\none", "app": "app_copy\none", "page": "page one{}"})
        self.assertEqual(what["dirty"], False)
        for change in (
            lambda: self.put("app.rs", "two"), lambda: self.put("new.rs", "not in git"),
            lambda: (self.repo / "app.rs").chmod(0o755), lambda: (self.repo / "app.rs").unlink(),
        ):
            change()
            self.isnt_there("stale")
            if (self.repo / "app.rs").exists():
                self.assertEqual(self.build()["dirty"], True)
                self.parts()
        self.git("checkout", "-q", "app.rs")
        self.isnt_there("stale")

    def test_a_later_cargo_changes_nothing(self):
        self.build()
        for path in (self.target / "deps").iterdir():
            path.write_text("another build")
        self.assertNotIn("another build", self.parts()[0].values())

    def test_a_page_built_beside_it_is_not_taken(self):
        dist = self.repo / "app/web/dist"
        make = build.program

        def while_another_builds(*args):
            dist.mkdir(exist_ok=True)
            (dist / "index.html").write_text("another build")
            return make(*args)

        with mock.patch.object(build, "program", while_another_builds):
            self.build()
        self.assertEqual(self.parts()[0]["page"], "page one{}")

    def test_a_part_that_changed_is_no_build(self):
        for name in build.PARTS:
            with self.subTest(name):
                self.build()
                self.parts()
                part = self.target / "app-copy" / name
                (part / "index.html" if name == "page" else part).write_text("another")
                self.isnt_there("not built")
        self.build()
        (self.target / "app-copy/combine").unlink()
        self.isnt_there("not built")

    def test_no_copy_is_made_while_a_file_changes(self):
        self.build()
        with self.assertRaisesRegex(build.NotThere, "while the copy was made"), build.finished(str(self.repo)):
            self.put("app.rs", "two")

    def test_a_build_that_fails_is_none(self):
        self.build()
        self.put("app.rs", "two")
        self.put("break", "")
        with self.assertRaises(build.Failed), mock.patch.object(build, "run", self.quiet(build.run)):
            self.build()
        self.isnt_there("stale")
        # And files that change meanwhile make one that nobody can name.
        (self.repo / "break").unlink()
        self.put("edit", "")
        with self.assertRaisesRegex(build.Failed, "changed while"):
            self.build()
        self.isnt_there("stale")

    @staticmethod
    def quiet(run):
        return lambda *args, **more: run(*args, **{**more, "stderr": subprocess.DEVNULL})

    def test_packages_come_when_they_changed(self):
        def installs():
            return (self.target / "calls").read_text().count("npm ci")

        self.build()
        self.build()
        self.assertEqual(installs(), 1)
        self.put("app/web/package-lock.json", '{"new": 1}')
        self.build()
        self.assertEqual(installs(), 2)
        self.assertIn('{"new": 1}', self.parts()[0]["page"])

    def test_a_page_never_has_the_packages_of_another_lockfile(self):
        self.build()
        self.put("app/web/package-lock.json", '{"new": 1}')
        self.put("break", "")
        with self.assertRaises(build.Failed), mock.patch.object(build, "run", self.quiet(build.run)):
            self.build()
        (self.repo / "break").unlink()
        self.put("app/web/package-lock.json", "{}")
        self.build()
        self.assertEqual(self.parts()[0]["page"], "page one{}")
        # Nor when somebody adds one with `npm install`, which leaves the note.
        packages = self.repo / "app/web/node_modules"
        (packages / "packages").write_text("one more")
        (packages / ".package-lock.json").write_text("one more")
        self.build()
        self.assertEqual(self.parts()[0]["page"], "page one{}")
        # Nor when somebody else installed them.
        shutil.rmtree(packages)
        packages.mkdir()
        (packages / "packages").write_text("another")
        self.build()
        self.assertEqual(self.parts()[0]["page"], "page one{}")

    def test_a_start_and_a_build_wait_for_each_other(self):
        self.build()
        built = threading.Thread(target=self.build)
        with build.finished(str(self.repo)):
            built.start()
            time.sleep(0.5)
            self.assertTrue(built.is_alive())
            with build.finished(str(self.repo)):
                pass  # Two starts don't wait.
        built.join(20)
        self.assertFalse(built.is_alive())
        done = []
        start = threading.Thread(target=lambda: done.append(self.parts()))
        with build.locked(str(self.target), fcntl.LOCK_EX):
            start.start()
            time.sleep(0.3)
            self.assertEqual(done, [])
        start.join(20)
        self.assertEqual(len(done), 1)

    def test_the_first_build_waits_in_the_long_line(self):
        home = self.dir / "home"
        lease = home / build.LEASE[2:]
        lease.mkdir(parents=True)
        for size in ("small", "medium"):
            (lease / ("heavy-%s.sh" % size)).write_text("#!/bin/sh\n")
            (lease / ("heavy-%s.sh" % size)).chmod(0o755)
        with mock.patch.dict(os.environ, {"HOME": str(home)}):
            os.environ.pop("MIMIR_HEAVY_LOCK_HELD", None)
            self.assertEqual(os.path.basename(build.lease(str(self.repo))), "heavy-medium.sh")
            self.build()
            self.assertEqual(os.path.basename(build.lease(str(self.repo))), "heavy-small.sh")
            os.environ["MIMIR_HEAVY_LOCK_HELD"] = "1"
            self.assertIsNone(build.lease(str(self.repo)))


if __name__ == "__main__":
    unittest.main(verbosity=2, warnings="ignore")
