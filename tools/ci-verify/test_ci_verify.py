"""Tests for tools/ci_verify.sh, the factory's verify: ./tools/verify run locally on HEAD's commit.

    python3 -I -B tools/ci-verify/test_ci_verify.py

Each case runs the real script in a scratch git repository whose committed tools/verify is a
stand-in: it logs where it ran, with which build directory and lease label, prints a line, and
exits with the status the case asks for (or waits for TERM). The records and checkout roots are
scratch directories, and HOME points into the scratch too, so nothing outside it is touched.
Offline.
"""

from __future__ import annotations

import os
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "ci_verify.sh"

STANDIN = """\
#!/bin/sh
printf '%s|%s|%s\\n' "$(pwd -P)" "$CARGO_TARGET_DIR" "${COMBINE_VERIFY_COLD_TRELLIS:-}" >>"$STANDIN_CALLS"
printf '%s\\n' "${MIMIR_HEAVY_LABEL-(unset)}" >>"$STANDIN_CALLS.label"
echo "stand-in verify ran"
case ${STANDIN_MODE:-} in
  refuse)
    echo "heavy_run: cannot use configured lease: no slot"
    exit 1
    ;;
  not-run)
    echo "verify: NOT RUN: 7 tests of something"
    ;;
  lock)
    git worktree lock --reason test "$PWD"
    ;;
  wait)
    trap 'echo stopped >"$STANDIN_CALLS.term"; exit 143' TERM
    : >"$STANDIN_CALLS.ready"
    while :; do sleep 0.1; done
    ;;
esac
exit "${STANDIN_STATUS:-0}"
"""

# Put first on PATH as `mkdir` or `mv` for one run: it stops before running the real tool on an
# argument containing STUB_PAUSE_ON, until the test lets it go, so a test can hold a run at one
# step while another runs.
PAUSER = """\
#!/bin/sh
for arg in "$@"; do
  case $arg in
    *"$STUB_PAUSE_ON"*)
      : >"$STUB_PAUSED"
      while [ ! -e "$STUB_GO" ]; do /bin/sleep 0.05; done
      ;;
  esac
done
exec "/bin/${0##*/}" "$@"
"""

# Put first on PATH as `git`: `git worktree list` fails as an unreadable registry would; every
# other call goes to the real git.
BROKEN_REGISTRY_GIT = """\
#!/bin/sh
if [ "$1" = worktree ] && [ "$2" = list ]; then
  echo "fatal: cannot read the worktree registry" >&2
  exit 128
fi
exec "$REAL_GIT" "$@"
"""

GIT_ID = ["-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"]


class CiVerify(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.dir = Path(os.path.realpath(scratch.name))
        self.repo = self.dir / "repo"
        self.records = self.dir / "records"
        self.root = self.dir / "root"
        self.home = self.dir / "home"
        self.calls = self.dir / "calls"
        self.home.mkdir()
        self.repo.mkdir()
        (self.repo / "tools").mkdir()
        verify = self.repo / "tools" / "verify"
        verify.write_text(STANDIN)
        verify.chmod(0o755)
        (self.repo / "README").write_text("scratch\n")
        self.git("init", "-q")
        self.git("add", ".")
        self.git(*GIT_ID, "commit", "-q", "-m", "scratch")
        self.sha = self.git("rev-parse", "HEAD").strip()
        self.work = self.root / self.sha[:12]

    def env(self, **extra):
        env = {
            k: v
            for k, v in os.environ.items()
            if not k.startswith(("COMBINE_FACTORY_VERIFY_", "GIT_", "STANDIN_", "MIMIR_", "STUB_"))
            and k not in ("CARGO_TARGET_DIR", "RUSTC_WRAPPER", "COMBINE_VERIFY_COLD_TRELLIS")
        }
        env.update(
            HOME=str(self.home),
            COMBINE_FACTORY_VERIFY_DIR=str(self.records),
            COMBINE_FACTORY_VERIFY_ROOT=str(self.root),
            STANDIN_CALLS=str(self.calls),
        )
        env.update(extra)
        return env

    def git(self, *args):
        return subprocess.run(
            ["git", *args], cwd=self.repo, env=self.env(), check=True, capture_output=True, text=True
        ).stdout

    def verify(self, cwd=None, **extra):
        return subprocess.run(
            ["sh", str(SCRIPT)],
            cwd=cwd or self.repo,
            env=self.env(**extra),
            capture_output=True,
            text=True,
            timeout=60,
        )

    def runs(self):
        if not self.calls.exists():
            return []
        return [line.split("|") for line in self.calls.read_text().splitlines()]

    def assert_cleaned_up(self, result):
        self.assertFalse(self.work.exists(), f"{self.work} is left:\n{result.stderr}")
        if self.root.is_dir():
            self.assertEqual(sorted(os.listdir(self.root)), [], result.stderr)
        worktrees = [
            line for line in self.git("worktree", "list", "--porcelain").splitlines() if line.startswith("worktree ")
        ]
        self.assertEqual(worktrees, [f"worktree {self.repo}"], result.stderr)

    def assert_log_names_the_sha(self):
        log = self.records / f"{self.sha}.log"
        self.assertTrue(log.is_file())
        text = log.read_text()
        self.assertTrue(text.startswith(f"ci-verify: {self.sha}\nstarted: "), text)
        self.assertIn("stand-in verify ran", text)
        return text

    @property
    def pass_record(self):
        return self.records / f"{self.sha}.pass"

    # -- passes

    def test_a_pass_writes_the_record_and_exits_0(self):
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.pass_record.read_text().splitlines()[0], self.sha)
        self.assertRegex(self.pass_record.read_text().splitlines()[1], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        self.assertIn(f"passed: {self.sha}", result.stderr)
        self.assertIn("stand-in verify ran", result.stderr, "the log's last lines are printed")
        self.assert_log_names_the_sha()
        self.assert_cleaned_up(result)

    def test_a_pass_without_every_test_is_no_answer(self):
        for run in (1, 2):
            result = self.verify(STANDIN_MODE="not-run")
            self.assertEqual(result.returncode, 75, result.stderr)
            self.assertIn("verify: NOT RUN: 7 tests of something", result.stderr)
            self.assertIn("can't run here now", result.stderr)
            self.assertFalse(self.pass_record.exists())
            self.assertEqual(len(self.runs()), run)
            self.assert_cleaned_up(result)

    def test_verify_runs_in_a_fresh_checkout_with_its_own_build_directory(self):
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.runs(), [[str(self.work / "checkout"), str(self.work / "target"), "1"]])

    def labels(self):
        return Path(f"{self.calls}.label").read_text().splitlines()

    def test_verify_sees_a_lease_label_naming_the_commit(self):
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.labels(), [f"combine factory-verify {self.sha[:12]}"])

    def test_a_lease_label_already_set_is_passed_on(self):
        result = self.verify(MIMIR_HEAVY_LABEL="gh:run 7")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.labels(), ["gh:run 7"])

    def test_a_recorded_pass_is_reused_without_running(self):
        self.assertEqual(self.verify().returncode, 0)
        result = self.verify(STANDIN_STATUS="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("reused", result.stderr)
        self.assertEqual(len(self.runs()), 1, "the second run did not run verify")
        self.assert_cleaned_up(result)

    def test_an_empty_pass_record_is_not_reused(self):
        self.records.mkdir()
        self.pass_record.write_text("")
        result = self.verify(STANDIN_STATUS="1")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertNotIn("reused", result.stderr)
        self.assertEqual(len(self.runs()), 1)
        self.assert_cleaned_up(result)

    def test_a_pass_record_naming_another_commit_is_not_reused(self):
        self.records.mkdir()
        self.pass_record.write_text("0" * 40 + "\n")
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("reused", result.stderr)
        self.assertEqual(len(self.runs()), 1)
        self.assertEqual(self.pass_record.read_text().splitlines()[0], self.sha)

    def test_a_linked_pass_record_is_not_reused_or_written_through(self):
        self.records.mkdir()
        target = self.dir / "elsewhere"
        target.write_text(f"{self.sha}\n")
        self.pass_record.symlink_to(target)
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("cannot write record", result.stderr)
        self.assertEqual(len(self.runs()), 1)
        self.assertEqual(target.read_text(), f"{self.sha}\n")
        self.assert_cleaned_up(result)

    def test_a_pass_record_that_is_a_directory_gives_75(self):
        self.pass_record.mkdir(parents=True)
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("cannot write record", result.stderr)
        self.assertNotIn("passed:", result.stderr)
        self.assertEqual(len(self.runs()), 1)
        self.assertEqual(list(self.pass_record.iterdir()), [])
        self.assert_cleaned_up(result)

    # -- failures

    def test_a_failure_exits_1_without_a_pass_record(self):
        for status in ("1", "2", "101"):
            with self.subTest(status=status):
                result = self.verify(STANDIN_STATUS=status)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertFalse(self.pass_record.exists())
                self.assertIn(f"exited {status}", result.stderr)
                self.assertIn(f"exit {status}", self.assert_log_names_the_sha())
                self.assert_cleaned_up(result)

    def test_a_dirty_tracked_tree_exits_1_without_running(self):
        (self.repo / "README").write_text("changed\n")
        result = self.verify()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("tracked tree has changes", result.stderr)
        self.assertEqual(len(result.stderr.strip().splitlines()), 1, result.stderr)
        self.assertEqual(self.runs(), [])
        self.assertFalse(self.pass_record.exists())
        self.assert_cleaned_up(result)

    def test_a_staged_change_is_dirty_too(self):
        (self.repo / "README").write_text("changed\n")
        self.git("add", "README")
        result = self.verify()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(self.runs(), [])

    def test_a_staged_change_undone_on_disk_is_dirty_too(self):
        (self.repo / "README").write_text("changed\n")
        self.git("add", "README")
        (self.repo / "README").write_text("scratch\n")
        self.assertEqual(self.git("status", "--porcelain").strip(), "MM README")
        result = self.verify()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("tracked tree has changes", result.stderr)
        self.assertEqual(self.runs(), [])

    def test_an_untracked_file_is_not_dirty(self):
        (self.repo / "scratch.txt").write_text("untracked\n")
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)

    # -- no answer

    def test_a_lease_timeout_or_wrapper_failure_exits_75(self):
        for status in ("124", "125", "137"):
            with self.subTest(status=status):
                result = self.verify(STANDIN_STATUS=status)
                self.assertEqual(result.returncode, 75, result.stderr)
                self.assertIn("no answer", result.stderr)
                self.assertFalse(self.pass_record.exists())
                self.assert_log_names_the_sha()
                self.assert_cleaned_up(result)

    def test_a_lease_refusal_exits_75(self):
        result = self.verify(STANDIN_MODE="refuse")
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("refused", result.stderr)
        self.assertFalse(self.pass_record.exists())
        self.assert_cleaned_up(result)

    def test_a_worktree_that_cannot_be_added_exits_75(self):
        git_dir = self.repo / ".git"
        git_dir.chmod(0o500)
        self.addCleanup(git_dir.chmod, 0o755)
        result = self.verify()
        git_dir.chmod(0o755)
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("cannot add a worktree", result.stderr)
        self.assertEqual(self.runs(), [])
        self.assert_cleaned_up(result)

    def test_a_root_that_cannot_be_made_exits_75(self):
        self.root.write_text("not a directory\n")
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertEqual(self.runs(), [])
        self.assertTrue(self.root.is_file(), "the blocking file is left alone")

    def test_a_relative_root_exits_75(self):
        result = self.verify(COMBINE_FACTORY_VERIFY_ROOT="relative/root")
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertEqual(self.runs(), [])
        self.assertFalse((self.repo / "relative").exists())

    def start(self, **extra):
        proc = subprocess.Popen(
            ["sh", str(SCRIPT)],
            cwd=self.repo,
            env=self.env(**extra),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        def stop():
            if proc.poll() is None:
                proc.kill()
                proc.communicate()

        self.addCleanup(stop)
        return proc

    def wait_for(self, path, proc, what):
        deadline = time.monotonic() + 30
        while not path.exists():
            self.assertIsNone(proc.poll(), f"the script ended before {what}")
            self.assertLess(time.monotonic(), deadline, f"never {what}")
            time.sleep(0.05)

    def start_waiting_run(self):
        """Starts a run whose stand-in verify waits for TERM; returns once verify is running."""
        proc = self.start(STANDIN_MODE="wait")
        self.wait_for(Path(f"{self.calls}.ready"), proc, "verify started")
        return proc

    def start_paused_run(self, tool, pause_on):
        """Starts a run that stops before running `tool` on an argument containing `pause_on`.
        Returns the run and the file that lets it go on."""
        stubs = self.dir / f"stub-{tool}"
        stubs.mkdir()
        (stubs / tool).write_text(PAUSER)
        (stubs / tool).chmod(0o755)
        paused, go = self.dir / f"{tool}.paused", self.dir / f"{tool}.go"
        proc = self.start(
            PATH=f"{stubs}{os.pathsep}{os.environ['PATH']}",
            STUB_PAUSE_ON=pause_on,
            STUB_PAUSED=str(paused),
            STUB_GO=str(go),
        )
        self.wait_for(paused, proc, f"paused at {tool}")
        return proc, go

    def dead_claim(self):
        """A claim left by a run killed outright, with a registered checkout."""
        self.work.mkdir(parents=True)
        self.git("worktree", "add", "--quiet", "--detach", str(self.work / "checkout"), "HEAD")
        (self.work / "owner").write_text("999999999\n")

    def test_term_stops_verify_cleans_up_and_exits_75(self):
        proc = self.start_waiting_run()
        self.assertEqual((self.work / "owner").read_text(), f"{proc.pid}\n")
        verify_pid = int((self.work / "verify").read_text())
        os.kill(verify_pid, 0)  # the recorded verify is the live one
        proc.send_signal(signal.SIGTERM)
        _, stderr = proc.communicate(timeout=30)
        self.assertEqual(proc.returncode, 75, stderr)
        self.assertEqual(Path(f"{self.calls}.term").read_text(), "stopped\n", "verify got TERM")
        self.assertFalse(self.pass_record.exists())
        self.assertTrue((self.records / f"{self.sha}.log").is_file())
        self.assert_cleaned_up(subprocess.CompletedProcess([], 75, "", stderr))

    def test_an_overlapping_run_on_the_same_commit_gives_75_and_leaves_the_first_alone(self):
        first = self.start_waiting_run()
        checkout = self.work / "checkout"
        self.assertTrue(checkout.is_dir())
        second = self.verify()
        self.assertEqual(second.returncode, 75, second.stderr)
        self.assertIn("another run", second.stderr)
        self.assertTrue(checkout.is_dir(), "the second run left the first run's checkout")
        self.assertEqual(len(self.runs()), 1)
        first.send_signal(signal.SIGTERM)
        _, stderr = first.communicate(timeout=30)
        self.assertEqual(first.returncode, 75, stderr)
        self.assert_cleaned_up(subprocess.CompletedProcess([], 75, "", stderr))

    def test_two_runs_reclaiming_one_dead_claim_never_clear_each_others(self):
        self.dead_claim()
        # A has found the claim dead and stops before taking the reclaim lock.
        a, a_go = self.start_paused_run("mkdir", f"/.reclaim.{self.sha[:12]}")
        # B clears it, claims it and is inside verify.
        b = self.start_waiting_run()
        sentinel = self.work / "checkout" / "sentinel"
        sentinel.write_text("b's\n")
        a_go.write_text("")
        _, a_err = a.communicate(timeout=30)
        self.assertEqual(a.returncode, 75, a_err)
        self.assertIn("another run", a_err)
        self.assertEqual(sentinel.read_text(), "b's\n", "A deleted B's live checkout")
        self.assertEqual(len(self.runs()), 1)
        b.send_signal(signal.SIGTERM)
        _, b_err = b.communicate(timeout=30)
        self.assertEqual(b.returncode, 75, b_err)
        self.assert_cleaned_up(subprocess.CompletedProcess([], 75, "", b_err))

    def test_a_run_finding_a_dead_claim_being_cleared_gives_75(self):
        self.dead_claim()
        # A holds the reclaim lock and stops before moving the claim aside.
        a, a_go = self.start_paused_run("mv", f"/.stale.{self.sha[:12]}.")
        b = self.verify()
        self.assertEqual(b.returncode, 75, b.stderr)
        self.assertIn("another run is clearing", b.stderr)
        self.assertEqual(self.runs(), [])
        a_go.write_text("")
        _, a_err = a.communicate(timeout=30)
        self.assertEqual(a.returncode, 0, a_err)
        self.assertEqual(len(self.runs()), 1)
        self.assert_cleaned_up(subprocess.CompletedProcess([], 0, "", a_err))

    # -- leftovers

    def test_a_dead_runs_leftovers_are_cleared_first(self):
        stale = self.work / "target"
        stale.mkdir(parents=True)
        (self.work / "owner").write_text("999999999\n")
        (self.work / "verify").write_text("999999998\n")
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("clearing", result.stderr)
        self.assertEqual(len(self.runs()), 1)
        self.assert_cleaned_up(result)

    def test_a_dead_runs_leftover_checkout_is_removed_and_made_again(self):
        self.work.mkdir(parents=True)
        self.git("worktree", "add", "--quiet", "--detach", str(self.work / "checkout"), "HEAD")
        (self.work / "checkout" / "untracked").write_text("left\n")
        (self.work / "owner").write_text("999999999\n")
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("clearing", result.stderr)
        self.assert_cleaned_up(result)

    def test_a_locked_checkout_in_a_dead_claim_gives_75_and_is_kept(self):
        self.dead_claim()
        checkout = self.work / "checkout"
        sentinel = checkout / "sentinel"
        sentinel.write_text("keep\n")
        self.git("worktree", "lock", "--reason", "test", str(checkout))
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn(f"cannot remove {checkout}; remove by hand", result.stderr)
        self.assertEqual(sentinel.read_text(), "keep\n")
        self.assertIn(f"worktree {checkout}", self.git("worktree", "list", "--porcelain"))
        self.assertEqual(sorted(os.listdir(self.root)), [self.sha[:12]], "no lock or moved claim left")
        self.assertEqual(self.runs(), [])

    def test_a_checkout_locked_during_the_run_is_kept_and_reported(self):
        result = self.verify(STANDIN_MODE="lock")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.pass_record.is_file())
        checkout = self.work / "checkout"
        self.assertIn(f"could not remove the worktree {checkout}", result.stderr)
        self.assertIn(f"could not remove the worktree {checkout}", self.assert_log_names_the_sha())
        self.assertTrue((checkout / "tools" / "verify").is_file(), "the locked checkout was deleted")
        self.assertIn(f"worktree {checkout}", self.git("worktree", "list", "--porcelain"))

    def test_another_clones_locked_checkout_is_never_removed(self):
        # The first clone's run passes but leaves its checkout locked, so its claim stays.
        first = self.verify(STANDIN_MODE="lock")
        self.assertEqual(first.returncode, 0, first.stderr)
        checkout = self.work / "checkout"
        notes = checkout / "notes"
        notes.write_text("keep\n")
        self.pass_record.unlink()
        second_clone = self.dir / "clone2"
        subprocess.run(
            ["git", "clone", "-q", str(self.repo), str(second_clone)], env=self.env(), check=True, capture_output=True
        )
        result = self.verify(cwd=second_clone)
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn(f"cannot confirm who owns {checkout}; remove by hand", result.stderr)
        self.assertEqual(notes.read_text(), "keep\n")
        self.assertIn(f"worktree {checkout}", self.git("worktree", "list", "--porcelain"))
        self.assertEqual(sorted(os.listdir(self.root)), [self.sha[:12]], "no lock or moved claim left")
        self.assertEqual(len(self.runs()), 1, "the second clone ran no verify")

    def test_an_unreadable_registry_never_removes_a_checkout(self):
        self.dead_claim()
        notes = self.work / "checkout" / "notes"
        notes.write_text("keep\n")
        stubs = self.dir / "stub-git"
        stubs.mkdir()
        (stubs / "git").write_text(BROKEN_REGISTRY_GIT)
        (stubs / "git").chmod(0o755)
        result = self.verify(PATH=f"{stubs}{os.pathsep}{os.environ['PATH']}", REAL_GIT=shutil.which("git"))
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn(f"cannot confirm who owns {self.work / 'checkout'}; remove by hand", result.stderr)
        self.assertEqual(notes.read_text(), "keep\n")
        self.assertIn(f"worktree {self.work / 'checkout'}", self.git("worktree", "list", "--porcelain"))
        self.assertEqual(self.runs(), [])

    def test_a_dead_claims_checkout_without_git_metadata_is_cleared(self):
        (self.work / "checkout").mkdir(parents=True)
        (self.work / "checkout" / "partial").write_text("left\n")
        (self.work / "owner").write_text("999999999\n")
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("clearing", result.stderr)
        self.assert_cleaned_up(result)

    def test_a_claim_with_no_owner_gives_75_and_is_left_alone(self):
        (self.work / "target").mkdir(parents=True)
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("starting", result.stderr)
        self.assertTrue((self.work / "target").is_dir())
        self.assertEqual(self.runs(), [])

    def test_a_dead_owner_with_a_live_verify_gives_75_and_is_left_alone(self):
        (self.work / "target").mkdir(parents=True)
        (self.work / "owner").write_text("999999999\n")
        (self.work / "verify").write_text(f"{os.getpid()}\n")
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("still running", result.stderr)
        self.assertTrue((self.work / "target").is_dir())
        self.assertEqual(self.runs(), [])

    def test_a_linked_claim_gives_75_and_deletes_nothing(self):
        outside = self.dir / "outside"
        outside.mkdir()
        self.git("worktree", "add", "--quiet", "--detach", str(outside / "checkout"), "HEAD")
        sentinel = outside / "checkout" / "sentinel"
        sentinel.write_text("keep\n")
        (outside / "owner").write_text("999999999\n")
        self.root.mkdir()
        self.work.symlink_to(outside)
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("not a real directory", result.stderr)
        self.assertEqual(sentinel.read_text(), "keep\n")
        self.assertTrue(self.work.is_symlink())
        self.assertIn(f"worktree {outside / 'checkout'}", self.git("worktree", "list", "--porcelain"))
        self.assertEqual(self.runs(), [])

    def test_a_linked_checkout_in_a_dead_claim_gives_75_and_deletes_nothing(self):
        outside = self.dir / "outside"
        self.git("worktree", "add", "--quiet", "--detach", str(outside), "HEAD")
        sentinel = outside / "sentinel"
        sentinel.write_text("keep\n")
        self.work.mkdir(parents=True)
        (self.work / "owner").write_text("999999999\n")
        (self.work / "checkout").symlink_to(outside)
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("is a link", result.stderr)
        self.assertEqual(sentinel.read_text(), "keep\n")
        self.assertIn(f"worktree {outside}", self.git("worktree", "list", "--porcelain"))

    def test_a_linked_root_gives_75(self):
        real = self.dir / "real-root"
        real.mkdir()
        self.root.symlink_to(real)
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertEqual(self.runs(), [])
        self.assertEqual(list(real.iterdir()), [])

    def test_a_live_run_on_the_same_commit_gives_75_and_is_left_alone(self):
        self.work.mkdir(parents=True)
        (self.work / "owner").write_text(f"{os.getpid()}\n")
        result = self.verify()
        self.assertEqual(result.returncode, 75, result.stderr)
        self.assertIn("another run", result.stderr)
        self.assertTrue((self.work / "owner").exists())
        self.assertEqual(self.runs(), [])


if __name__ == "__main__":
    unittest.main()
