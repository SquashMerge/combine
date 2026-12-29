"""Tests for tools/trellis-check: which trellis failures CI retries, how often, the summary
of a report (summary.py), and the check in parts (rules_check.py).

    python3 -I -B tools/trellis-check/test_ci_check.py

Each case runs the real ci-check.sh against a stand-in `trellis` that plays back a sequence of
answers (stdout, stderr, exit status, and the seconds it took, if any), with stand-ins for
`sleep` and `date` that share a clock of their own, so that nothing really waits. The
typed cold-start answers are trellis's own output, captured on a cold daemon.
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
CI_CHECK = HERE / "ci-check.sh"

spec = importlib.util.spec_from_file_location("classify", HERE / "classify.py")
classify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(classify)

summary_spec = importlib.util.spec_from_file_location("summary", HERE / "summary.py")
summary = importlib.util.module_from_spec(summary_spec)
summary_spec.loader.exec_module(summary)

# Captured from trellis's release binaries (`trellis rules check --format json`) against a cold
# daemon of its own. Each had empty stdout and exit status 1.
# The first index outlasted the CLI's 90 s wait (0.2.2, slowed by pausing it with
# SIGSTOP/SIGCONT; 0.2.4's source has the same text):
INDEX_NOT_READY = (
    b"trellis: indexing this checkout (0s elapsed, waiting up to 90s)\n"
    b"trellis: indexing this checkout (51s elapsed, waiting up to 90s)\n"
    b"trellis: indexing this checkout (88s elapsed, waiting up to 90s)\n"
    b"Error: index_not_ready: the first index of this checkout is still running; "
    b"indexing continues in the daemon, retry shortly\n"
)
# The daemon paused during the architecture build, and again past the CLI's 60 s reply bound;
# both answered the bare code (0.2.2):
DEADLINE_EXCEEDED = b"Error: deadline_exceeded\n"
# This checkout with no index yet (0.2.4, unpaused); the second call passed:
COLD_DEADLINE_EXCEEDED = (
    b"trellis: indexing this checkout (0s elapsed, waiting up to 90s)\n"
    b"trellis: indexing this checkout (10s elapsed, waiting up to 90s)\n"
    b"trellis: indexing this checkout (20s elapsed, waiting up to 90s)\n"
    b"Error: deadline_exceeded\n"
)
# The first run after an upgrade that changed the index's format, which the self-hosted runner
# keeps between jobs. The progress lines are captured (0.2.4 over 0.2.2's index, a run that then
# passed); the last line is the one trellis's source gives when the wait runs out.
RECREATING_INDEX = (
    b"trellis: recreating index after upgrade (0s elapsed, waiting up to 90s)\n"
    b"trellis: recreating index after upgrade (10s elapsed, waiting up to 90s)\n"
    b"Error: index_not_ready: recreating index after upgrade; "
    b"indexing continues in the daemon, retry shortly\n"
)
# The retry after an index_not_ready, 20 s later (a cold factory verify on a loaded machine): the
# index was being written.
REBUILD_IN_PROGRESS = (
    b"Error: rebuild_in_progress: a publication of 1337 documents has locked the index for 40 s; "
    b"retry after it commits\n"
)
# Captured on 2026-12-29 in main's own CI run on the self-hosted runner, all of its stderr:
STORAGE_BUSY = b"Error: storage_busy: CLI read contention wait expired\n"
# A typed failure that is not retried: 0.2.2's cap on the source of a large checkout, which
# 0.2.4 no longer has.
BOUNDED_WORK = (
    b"trellis: indexing this checkout (0s elapsed, waiting up to 90s)\n"
    b"Error: bounded_work: architecture source\n"
)
# Not captured: the form trellis's source gives the architecture wait's answer
# (`ArchitectureBuilding`'s Display in src/http/architecture.rs).
DEADLINE_EXCEEDED_WITH_MESSAGE = (
    b"Error: deadline_exceeded: Architecture is being computed for this revision; retry shortly\n"
)

SUCCESS = (json.dumps({"catchingUp": False, "payload": {"counts": {"deviates": 0}}}), b"", 0)


def deviation_report(path: str) -> str:
    return json.dumps(
        {
            "catchingUp": False,
            "payload": {
                "counts": {"deviates": 1},
                "deviations": [{"source": path, "target": "crates/combined/src/adapters/fs/mod.rs"}],
            },
        }
    )


DEVIATION = (deviation_report("crates/combined/src/core/spaces.rs"), b"Error: architecture deviations\n", 1)
DEVIATION_MATCHING_PATH = (
    deviation_report("crates/combined/src/core/deadline_exceeded.rs"),
    b"Error: architecture deviations\n",
    1,
)
WRONG_CODE_IN_REPORT = (
    json.dumps(
        {
            "catchingUp": False,
            "error": {"code": "invalid_request", "message": "index_not_ready is not a rules key"},
        }
    ),
    b"Error: architecture evaluation failed\n",
    1,
)
WRONG_CODE_ON_STDERR = ("", b"Error: invalid_request: the index_not_ready flag is unknown\n", 1)
UNTYPED_STDERR = ("", b"Error: failed to open /tmp/deadline_exceeded/config\n", 1)
NOT_READY = ("", INDEX_NOT_READY, 1)
RECREATING = ("", RECREATING_INDEX, 1)
LOCKED = ("", REBUILD_IN_PROGRESS, 1)
BUILDING = ("", DEADLINE_EXCEEDED, 1)
BUILDING_WITH_MESSAGE = ("", DEADLINE_EXCEEDED_WITH_MESSAGE, 1)
OTHER_TYPED_CODE = ("", BOUNDED_WORK, 1)

STUB_TRELLIS = """#!/bin/sh
n=$(cat "$STUB/count"); n=$((n + 1)); echo "$n" >"$STUB/count"
[ -f "$STUB/$n.code" ] || n=$(cat "$STUB/last")
echo $(($(cat "$STUB/clock") + $(cat "$STUB/$n.took"))) >"$STUB/clock"
cat "$STUB/$n.out"
cat "$STUB/$n.err" >&2
exit "$(cat "$STUB/$n.code")"
"""
STUB_SLEEP = """#!/bin/sh
echo $(($(cat "$STUB/clock") + $1 + $(cat "$STUB/oversleep"))) >"$STUB/clock"
"""
STUB_DATE = """#!/bin/sh
[ "$*" = +%s ] && cat "$STUB/clock"
"""


def run_ci_check(answers: list[tuple], oversleep: int = 0) -> tuple[int, int, str]:
    """Runs ci-check.sh over `answers` (the last one repeats). Returns (status, calls, stderr)."""
    status, calls, _stdout, stderr = run_ci_check_output(answers, oversleep)
    return status, calls, stderr


def run_ci_check_output(answers: list[tuple], oversleep: int = 0) -> tuple[int, int, str, str]:
    """[`run_ci_check`], with stdout too: (status, calls, stdout, stderr)."""
    with tempfile.TemporaryDirectory() as scratch:
        stub = Path(scratch) / "stub"
        bin_dir = Path(scratch) / "bin"
        stub.mkdir()
        bin_dir.mkdir()
        for index, (out, err, code, *took) in enumerate(answers, start=1):
            (stub / f"{index}.out").write_text(out)
            (stub / f"{index}.err").write_bytes(err)
            (stub / f"{index}.code").write_text(str(code))
            (stub / f"{index}.took").write_text(str(sum(took)))
        (stub / "last").write_text(str(len(answers)))
        (stub / "count").write_text("0")
        (stub / "clock").write_text("1000")
        (stub / "oversleep").write_text(str(oversleep))
        (bin_dir / "trellis").write_text(STUB_TRELLIS)
        (bin_dir / "sleep").write_text(STUB_SLEEP)
        (bin_dir / "date").write_text(STUB_DATE)
        for tool in ("trellis", "sleep", "date"):
            (bin_dir / tool).chmod(0o755)
        env = dict(os.environ, PATH=f"{bin_dir}{os.pathsep}{os.environ['PATH']}", STUB=str(stub), TMPDIR=scratch)
        done = subprocess.run(["sh", str(CI_CHECK)], cwd=scratch, env=env, capture_output=True, timeout=60)
        calls = int((stub / "count").read_text())
        leftovers = [p.name for p in Path(scratch).iterdir() if p.name.startswith("combine-trellis")]
        assert not leftovers, f"ci-check.sh left {leftovers}"
        return (
            done.returncode,
            calls,
            done.stdout.decode("utf-8", "replace"),
            done.stderr.decode("utf-8", "replace"),
        )


class RetryLoop(unittest.TestCase):
    def check(self, answers, status, calls):
        got_status, got_calls, stderr = run_ci_check(answers)
        self.assertEqual((got_status, got_calls), (status, calls), stderr)
        return stderr

    def test_success_is_one_call(self):
        self.check([SUCCESS], 0, 1)

    def test_index_not_ready_then_success_passes(self):
        stderr = self.check([(*NOT_READY, 90), SUCCESS], 0, 2)
        self.assertIn("trellis answered index_not_ready after 90 s; retrying in 20 s", stderr)

    def test_deadline_exceeded_then_success_passes(self):
        stderr = self.check([BUILDING, SUCCESS], 0, 2)
        self.assertIn("trellis answered deadline_exceeded after 0 s", stderr)

    def test_an_index_recreated_after_an_upgrade_then_success_passes(self):
        stderr = self.check([RECREATING, SUCCESS], 0, 2)
        self.assertIn("trellis answered index_not_ready after 0 s", stderr)

    def test_every_code_then_success_passes(self):
        self.check([NOT_READY, LOCKED, BUILDING, BUILDING_WITH_MESSAGE, SUCCESS], 0, 5)

    def test_a_slow_first_index_gets_the_time_it_needs(self):
        # The index takes over 90 s, stays locked for another minute, then the build is slow.
        locked = [(*LOCKED, 10)] * 3
        self.check([(*NOT_READY, 90), *locked, (*BUILDING, 30), (*SUCCESS, 30)], 0, 6)

    def test_retries_stop_after_seven_minutes(self):
        # Calls start 20 s after the last answer, the latest at 420 s.
        for answer, took, calls, elapsed in (
            (NOT_READY, 90, 4, 420),
            (LOCKED, 10, 15, 430),
            (BUILDING, 0, 22, 420),
        ):
            with self.subTest(answer=answer):
                stderr = self.check([(*answer, took)], 1, calls)
                self.assertIn(f"still building after {elapsed} s", stderr)

    def test_no_attempt_starts_after_a_sleep_that_ran_past_the_limit(self):
        for oversleep, status, calls in ((400, 0, 2), (401, 1, 1)):
            with self.subTest(oversleep=oversleep):
                got = run_ci_check([NOT_READY, SUCCESS], oversleep)
                self.assertEqual(got[:2], (status, calls), got[2])
        self.assertIn("still building after 421 s", got[2])

    def test_another_typed_code_fails_at_once(self):
        self.check([OTHER_TYPED_CODE, SUCCESS], 1, 1)

    def test_deviation_fails_at_once(self):
        self.check([DEVIATION, SUCCESS], 1, 1)

    def test_deviation_with_a_matching_path_fails_at_once(self):
        self.check([DEVIATION_MATCHING_PATH, SUCCESS], 1, 1)

    def test_wrong_code_with_a_matching_message_fails_at_once(self):
        self.check([WRONG_CODE_IN_REPORT, SUCCESS], 1, 1)
        self.check([WRONG_CODE_ON_STDERR, SUCCESS], 1, 1)

    def test_untyped_stderr_fails_at_once(self):
        self.check([UNTYPED_STDERR, SUCCESS], 1, 1)

    def test_malformed_output_fails_at_once(self):
        malformed = [
            ("{not json", DEADLINE_EXCEEDED, 1),
            ("", b"Error: deadline_exceeded\xff\n", 1),
            ("", b"warning: something else\n" + DEADLINE_EXCEEDED, 1),
            ("", DEADLINE_EXCEEDED + b"Error: deadline_exceeded\n", 1),
            ("", b"", 1),
            ("", DEADLINE_EXCEEDED, 101),
        ]
        for answer in malformed:
            with self.subTest(answer=answer):
                self.check([answer, SUCCESS], answer[2], 1)

    def test_a_retry_after_a_non_retryable_answer_never_happens(self):
        self.check([NOT_READY, DEVIATION, SUCCESS], 1, 2)


PARTS_TRELLIS = """#!{python}
import json, os, sys
asked = sys.argv[5:]
with open(os.environ["STUB"] + "/asked", "a") as log:
    log.write(" ".join(asked) + "\\n")
answers = json.load(open(os.environ["STUB"] + "/answers"))
report, error, status = answers[asked[1] if asked else ""]
sys.stdout.write(json.dumps(report) if report else "")
sys.stderr.write(error)
sys.stdout.flush()
if status < 0:
    os.kill(os.getpid(), -status)
sys.exit(status)
"""


def part(conforms: int, deviates: int = 0, unassigned: tuple = ()) -> dict:
    counts = {"conforms": conforms, "deviates": deviates, "excepted": 0, "unknown": 1}
    return {
        "catchingUp": False,
        "payload": {
            "counts": counts,
            "testCounts": {"conforms": 1, "deviates": 0, "excepted": 0, "unknown": 0},
            "indexGeneration": "gen",
            "indexRevision": 7,
            "instances": [{"status": "conforms"}] + [{"status": "deviates", "rule": "core"}] * deviates,
            "testOnly": [],
            "unassigned": [{"kind": "file", "path": path} for path in unassigned],
            "unassignedFileCount": len(unassigned),
        },
    }


class Parts(unittest.TestCase):
    """rules_check.py when the whole answer is too large."""

    LARGE = (None, "Error: response_too_large\n", 1)

    def check(self, answers: dict, untracked: tuple = (), cwd: str = "") -> tuple[subprocess.CompletedProcess, list[str]]:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for name in ("a/x.rs", "b/one/y.rs", "b/two/z.rs", "b/lib.rs", "Cargo.toml"):
                (root / "repo" / name).parent.mkdir(parents=True, exist_ok=True)
                (root / "repo" / name).write_text("")
            for command in (["init", "-q"], ["add", "."]):
                subprocess.run(["git", *command], cwd=root / "repo", check=True)
            (root / "repo" / ".git" / "info" / "exclude").write_text("late/\n")
            (root / "repo" / "a" / ".gitignore").write_text("out/\n")
            for name in untracked:
                (root / "repo" / name).parent.mkdir(parents=True, exist_ok=True)
                (root / "repo" / name).write_text("")
            (root / "bin").mkdir()
            stub = root / "bin" / "trellis"
            stub.write_text(PARTS_TRELLIS.replace("{python}", sys.executable))
            stub.chmod(0o755)
            (root / "answers").write_text(json.dumps(answers))
            env = {**os.environ, "STUB": temp, "PATH": f"{root / 'bin'}:{os.environ['PATH']}"}
            done = subprocess.run(
                [sys.executable, "-I", "-B", str(HERE / "rules_check.py")],
                cwd=root / "repo" / cwd, env=env, capture_output=True, text=True,
            )
            return done, (root / "asked").read_text().splitlines()

    def test_a_whole_answer_is_passed_on(self):
        for answer in ((part(3), "", 0), (part(3, 1), "Error: deviations\n", 1), (None, "Error: x\n", 1)):
            done, asked = self.check({"": answer})
            self.assertEqual((done.returncode, done.stderr, asked), (answer[2], answer[1], [""]))
            self.assertEqual(done.stdout, json.dumps(answer[0]) if answer[0] else "")

    def test_every_file_is_in_one_part_and_the_parts_are_one_report(self):
        done, asked = self.check({
            "": self.LARGE,
            "Cargo.toml": (part(0), "", 0),
            "a/**": (part(2, unassigned=("a/x.rs",)), "", 0),
            "b/**": self.LARGE,
            "b/lib.rs": (part(3, unassigned=("a/x.rs", "b/lib.rs")), "", 0),
            "b/one/**": (part(4), "", 0),
            "b/two/**": (part(5), "", 0),
        })
        self.assertEqual(done.returncode, 0, done.stderr)
        pinned = " --pin gen:7"
        self.assertEqual(asked, [
            "", "--path Cargo.toml", "--path a/**" + pinned, "--path b/**" + pinned,
            "--path b/lib.rs" + pinned, "--path b/one/**" + pinned, "--path b/two/**" + pinned,
        ])
        self.assertEqual(summary.summarize(json.loads(done.stdout)), [
            "trellis: production: 14 conform, 0 deviate, 0 excepted, 5 unknown",
            "trellis: test only: 5 conform, 0 deviate, 0 excepted, 0 unknown",
            "trellis: 2 unassigned files, 0 unassigned external packages",
            "  a/x.rs",
            "  b/lib.rs",
        ])

    def test_a_deviation_in_one_part_fails(self):
        done, asked = self.check({
            "": self.LARGE,
            "Cargo.toml": (part(0), "", 0),
            "a/**": (part(2, 1), "Error: architecture deviations\n", 1),
            "b/**": (part(9), "", 0),
        })
        self.assertEqual((done.returncode, len(asked)), (1, 4))
        payload = json.loads(done.stdout)["payload"]
        self.assertEqual(payload["counts"]["deviates"], 1)
        self.assertEqual(payload["deviating"], [{"status": "deviates", "rule": "core"}])

    def test_a_part_that_a_signal_ended_after_its_report_fails(self):
        done, _ = self.check({
            "": self.LARGE,
            "Cargo.toml": (part(0), "", 0),
            "a/**": (part(2), "", -15),
            "b/**": (part(9), "", 0),
        })
        self.assertEqual(done.returncode, 143)

    def test_all_that_is_on_disk_is_asked_for_from_any_folder(self):
        answers = {"": self.LARGE, **{name: (part(1), "", 0) for name in ("Cargo.toml", "a/**", "b/**")}}
        new = {"new/**": (part(1, 1), "Error: architecture deviations\n", 1), "new.rs": (part(1), "", 0), "late/**": (part(1), "", 0),
               ".hidden/**": (part(1), "", 0)}
        done, asked = self.check(answers | new, untracked=("new/deep/x.rs", "new.rs", "a/out/x.rs", "late/x.rs", ".hidden/x.rs"),
                                 cwd="b/one")
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertEqual([each.split()[1] for each in asked[1:]], [".hidden/**", "Cargo.toml", "a/**", "b/**", "late/**", "new.rs", "new/**"])

    def test_only_the_exact_answer_leads_to_parts(self):
        for error, status in (("Error: response_too_large_x\n", 1), ("Error: response_too_large\n", 2)):
            done, asked = self.check({"": (None, error, status)})
            self.assertEqual((done.returncode, asked), (status, [""]))

    def test_an_error_of_a_part_is_the_answer_and_can_be_retried(self):
        error = "Error: deadline_exceeded\n"
        done, _ = self.check({"": self.LARGE, "Cargo.toml": (part(0), "", 0), "a/**": (None, error, 1)})
        self.assertEqual((done.returncode, done.stdout, done.stderr), (1, "", error))
        self.assertEqual(classify.classify(1, b"", done.stderr.encode())[0], "deadline_exceeded")

    def test_a_single_file_that_is_too_large_fails(self):
        done, _ = self.check({"": self.LARGE, "Cargo.toml": self.LARGE})
        self.assertEqual((done.returncode, done.stdout), (1, ""))


class Classify(unittest.TestCase):
    def code(self, status, stdout, stderr):
        return classify.classify(status, stdout, stderr)[0]

    def test_the_captured_answers_are_retried(self):
        self.assertEqual(self.code(1, b"", INDEX_NOT_READY), "index_not_ready")
        self.assertEqual(self.code(1, b"", RECREATING_INDEX), "index_not_ready")
        self.assertEqual(self.code(1, b"", DEADLINE_EXCEEDED), "deadline_exceeded")
        self.assertEqual(self.code(1, b"", REBUILD_IN_PROGRESS), "rebuild_in_progress")
        self.assertEqual(self.code(1, b"", STORAGE_BUSY), "storage_busy")
        self.assertEqual(self.code(1, b"", COLD_DEADLINE_EXCEEDED), "deadline_exceeded")
        self.assertEqual(self.code(1, b"", DEADLINE_EXCEEDED_WITH_MESSAGE), "deadline_exceeded")
        self.assertIsNone(self.code(1, b"", BOUNDED_WORK))

    def test_a_bare_code_is_retried(self):
        self.assertEqual(self.code(1, b"\n", b"Error: index_not_ready\n\n"), "index_not_ready")

    def test_near_misses_are_not_retried(self):
        for stderr in (
            b"Error: index_not_ready_soon: no\n",
            b"Error: rules: deadline_exceeded: wrapped\n",
            b"error: deadline_exceeded\n",
            b"Error:  deadline_exceeded\n",
            b"Error: deadline_exceeded:no space\n",
            b"Error: deadline_exceeded\nCaused by: something\n",
            b"trellis: recreating something else (0s elapsed, waiting up to 90s)\nError: deadline_exceeded\n",
        ):
            with self.subTest(stderr=stderr):
                self.assertIsNone(self.code(1, b"", stderr))

    def test_any_stdout_is_not_retried(self):
        self.assertIsNone(self.code(1, b"{}", DEADLINE_EXCEEDED))

    def test_success_is_not_a_retry(self):
        self.assertIsNone(self.code(0, b"", DEADLINE_EXCEEDED))

    def test_usage_errors_fail(self):
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(classify.main(["classify.py"]), 2)
            self.assertEqual(classify.main(["classify.py", "x", "a", "b"]), 2)


# The shape of trellis 0.2.4's report, cut down: the fields summary.py reads.
FULL_REPORT = {
    "catchingUp": False,
    "payload": {
        "counts": {"comparable": 9, "conforms": 6, "deviates": 1, "excepted": 0, "unknown": 2},
        "testCounts": {"comparable": 5, "conforms": 4, "deviates": 0, "excepted": 0, "unknown": 1},
        "unassigned": [
            {"language": "typescript", "path": "app/web/vite.config.ts", "sid": "sid:v1:b"},
            {"language": "rust", "path": "app/src-tauri/build.rs", "sid": "sid:v1:a"},
            {"kind": "externalPackage", "language": "javascript", "package": "@xterm/headless"},
        ],
        "unassignedFileCount": 2,
    },
}
FULL_SUMMARY = [
    "trellis: production: 6 conform, 1 deviate, 0 excepted, 2 unknown",
    "trellis: test only: 4 conform, 0 deviate, 0 excepted, 1 unknown",
    "trellis: 2 unassigned files, 1 unassigned external packages",
    "  app/src-tauri/build.rs",
    "  app/web/vite.config.ts",
]


class Summary(unittest.TestCase):
    def test_counts_and_unassigned_files(self):
        self.assertEqual(summary.summarize(FULL_REPORT), FULL_SUMMARY)

    def test_missing_parts_count_as_none(self):
        self.assertEqual(
            summary.summarize({"payload": {"counts": {"deviates": 0}}}),
            [
                "trellis: production: 0 conform, 0 deviate, 0 excepted, 0 unknown",
                "trellis: 0 unassigned files, 0 unassigned external packages",
            ],
        )

    def test_a_file_without_a_report_is_refused(self):
        for text in ("", "{not json", json.dumps({"error": {"code": "invalid_request"}}), "[]"):
            with self.subTest(text=text), tempfile.TemporaryDirectory() as scratch:
                path = Path(scratch) / "report.json"
                path.write_text(text)
                err = io.StringIO()
                with contextlib.redirect_stderr(err):
                    self.assertEqual(summary.main(["summary.py", str(path)]), 1)
                self.assertIn("trellis: no summary:", err.getvalue())

    def test_ci_check_prints_the_summary_on_success(self):
        status, calls, stdout, _ = run_ci_check_output([(json.dumps(FULL_REPORT), b"", 0)])
        self.assertEqual((status, calls), (0, 1))
        self.assertEqual(stdout.splitlines(), FULL_SUMMARY)

    def test_ci_check_prints_the_summary_of_a_deviation_and_still_fails(self):
        answer = (json.dumps(FULL_REPORT), b"Error: architecture deviations\n", 1)
        status, calls, stdout, _ = run_ci_check_output([answer, SUCCESS])
        self.assertEqual((status, calls), (1, 1))
        self.assertEqual(stdout.splitlines(), FULL_SUMMARY)

    def test_the_summary_never_changes_the_status(self):
        # SUCCESS has no testCounts or unassigned list; an error report has no counts at all.
        self.check_status([SUCCESS], 0)
        self.check_status([WRONG_CODE_IN_REPORT, SUCCESS], 1)

    def check_status(self, answers, status):
        got, _, _, stderr = run_ci_check_output(answers)
        self.assertEqual(got, status, stderr)


if __name__ == "__main__":
    result = unittest.main(exit=False, verbosity=1).result
    sys.exit(0 if result.wasSuccessful() else 1)
