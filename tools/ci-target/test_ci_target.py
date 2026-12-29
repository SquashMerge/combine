"""Tests for tools/ci_target.sh, which empties the build directory of verify.yml's macOS job.

    python3 -I -B tools/ci-target/test_ci_target.py

Each case runs the real script with a scratch home. Stand-ins for `du` and `df` say the sizes, so
nothing big is written and this machine's disk doesn't matter.
"""

from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools/ci_target.sh"
GIB = 1024 * 1024  # in KiB, as du and df count


class CiTargetTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        # On macOS the temporary directory's own path has a link in it.
        self.dir = Path(scratch.name).resolve()
        self.home = self.dir / "a home"
        self.target = self.home / "ci-targets/combine"
        self.other = self.home / "ci-targets/other"
        self.outside = self.dir / "outside"
        self.bin = self.dir / "bin"
        for folder in (self.target / "debug/deps", self.other, self.outside, self.bin):
            folder.mkdir(parents=True)
        for file in (self.target / "debug/deps/x", self.other / "x", self.outside / "x"):
            file.write_text("x")

    def stand_in(self, name: str, says: str, status: int = 0):
        path = self.bin / name
        path.write_text(f"#!/bin/sh\ncat <<'END'\n{says}\nEND\nexit {status}\n")
        path.chmod(0o755)

    def run_script(self, used=1 * GIB, free=500 * GIB, **env):
        self.stand_in("du", f"{used}\t{self.target}")
        self.stand_in(
            "df",
            "Filesystem 1024-blocks Used Available Capacity Mounted on\n"
            f"/dev/disk0 971298980 1 {free} 78% /",
        )
        return self.run_with_stand_ins(**env)

    def run_with_stand_ins(self, **env):
        given = {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "HOME": str(self.home),
            "CARGO_TARGET_DIR": str(self.target),
            "GITHUB_ACTIONS": "true",
            "RUNNER_ENVIRONMENT": "self-hosted",
        } | env
        given = {name: value for name, value in given.items() if value is not None}
        done = subprocess.run(
            ["/bin/sh", str(SCRIPT)],
            env=given,
            cwd=self.dir,
            capture_output=True,
            text=True,
            timeout=30,
        )
        # Whatever it does, nothing else goes.
        self.assertTrue((self.other / "x").exists())
        self.assertTrue((self.outside / "x").exists())
        return done

    def assert_kept(self, done, status=0):
        self.assertEqual(done.returncode, status, done.stdout + done.stderr)
        self.assertTrue((self.target / "debug/deps/x").exists())

    def test_only_a_big_folder_or_a_full_disk_deletes_it(self):
        for used, free, deleted in [
            (30 * GIB, 210 * GIB, False),
            (30 * GIB + 1, 210 * GIB, True),
            (30 * GIB, 210 * GIB - 1, True),
            (95 * GIB, 100 * GIB, True),
        ]:
            with self.subTest(used=used, free=free):
                (self.target / "debug/deps").mkdir(parents=True, exist_ok=True)
                (self.target / "debug/deps/x").write_text("x")
                done = self.run_script(used, free)
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertEqual(self.target.exists(), not deleted)
                self.assertIn("deleting" if deleted else "keeping", done.stdout)

    def test_links_inside_are_deleted_and_not_followed(self):
        (self.target / "debug/link").symlink_to(self.outside)
        self.assertEqual(self.run_script(used=95 * GIB).returncode, 0)
        self.assertFalse(self.target.exists())

    def test_a_stopped_run_leaves_no_half_folder(self):
        old = self.target.with_name("combine.old")
        # `rm` is stopped before it has done anything.
        self.stand_in("rm", "", status=1)
        self.assertEqual(self.run_script(used=95 * GIB).returncode, 1)
        self.assertFalse(self.target.exists())
        self.assertTrue((old / "debug/deps/x").exists())
        # The next run finishes, also with no new folder yet or with a small one.
        (self.bin / "rm").unlink()
        self.assertEqual(self.run_script().returncode, 0)
        self.assertFalse(old.exists())
        old.mkdir()
        (self.target / "debug/deps").mkdir(parents=True)
        (self.target / "debug/deps/x").write_text("x")
        self.assert_kept(self.run_script())
        self.assertFalse(old.exists())
        old.symlink_to(self.outside)
        self.assert_kept(self.run_script(), status=1)

    def test_a_folder_through_a_link_is_refused(self):
        for link in (self.target, self.target.parent, self.home):
            with self.subTest(link=link):
                link.rename(self.dir / "moved")
                link.symlink_to(self.dir / "moved")
                self.assert_kept(self.run_script(used=95 * GIB), status=1)
                link.unlink()
                (self.dir / "moved").rename(link)

        # One that leads nowhere too.
        self.target.rename(self.dir / "moved")
        self.target.symlink_to(self.dir / "nowhere")
        self.assertEqual(self.run_script(used=95 * GIB).returncode, 1)
        self.assertTrue(self.target.is_symlink())

    def test_another_place_or_runner_is_refused(self):
        for env in [
            {"CARGO_TARGET_DIR": None},
            {"CARGO_TARGET_DIR": ""},
            {"CARGO_TARGET_DIR": str(self.other)},
            {"CARGO_TARGET_DIR": f"{self.target}/"},
            {"HOME": None},
            {"HOME": ""},
            {"HOME": "", "CARGO_TARGET_DIR": "/ci-targets/combine"},
            {"HOME": "a home", "CARGO_TARGET_DIR": "a home/ci-targets/combine"},
            {"RUNNER_ENVIRONMENT": None},
            {"RUNNER_ENVIRONMENT": "github-hosted"},
            {"GITHUB_ACTIONS": None},
        ]:
            with self.subTest(env=env):
                done = self.run_script(used=95 * GIB, **env)
                self.assert_kept(done, status=1)
                self.assertIn("ci_target: ", done.stderr)

    def test_a_path_that_changes_meanwhile_changes_nothing(self):
        # While `du` measures, the folder above becomes a link to another one with a `combine`.
        other = self.dir / "elsewhere"
        (other / "combine").mkdir(parents=True)
        (other / "combine/x").write_text("x")
        self.run_script()
        parent, moved = self.target.parent, self.dir / "moved"
        (self.bin / "du").write_text(
            f"#!/bin/sh\nmv '{parent}' '{moved}' && ln -s '{other}' '{parent}'\necho {95 * GIB}\n"
        )
        env = {"PATH": f"{self.bin}:/usr/bin:/bin", "HOME": str(self.home), "CARGO_TARGET_DIR": str(self.target),
               "GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "self-hosted"}
        done = subprocess.run(["/bin/sh", str(SCRIPT)], env=env, cwd=self.dir, capture_output=True, timeout=30)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue((other / "combine/x").exists())
        self.assertFalse((moved / "combine").exists())

    def test_no_folder_yet(self):
        self.target.rename(self.dir / "moved")
        done = self.run_script(used=95 * GIB, free=0)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_an_unknown_size_deletes_nothing(self):
        self.run_script()
        self.stand_in("du", "du: no", status=1)
        self.assert_kept(self.run_with_stand_ins(), status=1)
        self.run_script()
        self.stand_in("df", "", status=1)
        self.assert_kept(self.run_with_stand_ins(), status=1)

    def test_this_systems_own_du_and_df_are_understood(self):
        done = self.run_with_stand_ins()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertRegex(done.stdout, r"\(0 GiB, \d+ GiB free on its disk")

    def test_the_macos_job_calls_it_before_it_builds(self):
        workflow = (ROOT / ".github/workflows/verify.yml").read_text()
        self.assertEqual(workflow.count("sh tools/ci_target.sh"), 1)
        at = [
            workflow.index(text)
            for text in (
                "CARGO_TARGET_DIR=$HOME/ci-targets/combine",
                "run: sh tools/ci_target.sh",
                "run: ./tools/verify\n",
                "\n  linux:\n",
            )
        ]
        self.assertEqual(at, sorted(at))


if __name__ == "__main__":
    unittest.main()
