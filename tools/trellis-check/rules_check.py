"""Run `trellis rules check --format json`, folder by folder when the whole answer is too large.

    python3 -I -B tools/trellis-check/rules_check.py

Trellis refuses an answer over its size limit with `response_too_large`, and the report of this
whole repository is about as large as that. The rules are then checked for each folder at the top
of the repository, and for the folders in one whose own answer is too large: `--path` limits only
the files whose references are judged, not what they refer to, so the parts together judge what
the whole would. The parts are what is on disk, all of it but `.git`: which of it trellis reads is
trellis's to say, and a part it reads nothing of has no references. All parts are asked of one
index revision.

Any other answer is passed on as it is: stdout, stderr and exit status. So is a part's error, with
nothing on stdout, which ci-check.sh retries or not as it would the whole's. Otherwise the parts'
reports are printed as one, with what summary.py reads and every reference that deviates, and the
exit status is the first part's that isn't 0, a part's death by a signal included.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys

COMMAND = ("trellis", "rules", "check", "--format", "json")
TOO_LARGE = re.compile(rb"Error: response_too_large(?:: .*)?")
GLOB = set("*?[]{}!\\")


def ask(*more: str) -> subprocess.CompletedProcess:
    return subprocess.run([*COMMAND, *more], stdin=subprocess.DEVNULL, capture_output=True)


def too_large(answer: subprocess.CompletedProcess) -> bool:
    lines = answer.stderr.strip().splitlines()
    silent = answer.returncode == 1 and not answer.stdout.strip()
    return silent and bool(lines) and TOO_LARGE.fullmatch(lines[-1]) is not None


def parts_of(root: str, folder: str) -> list[str]:
    """What is directly in `folder` ("" or "a/b/"): a folder as `a/b/c/`, anything else as `a/b/c`."""
    with os.scandir(os.path.join(root, folder)) as entries:
        return sorted(
            folder + entry.name + ("/" if entry.is_dir(follow_symlinks=False) else "")
            for entry in entries
            if entry.name != ".git"
        )


def merge(reports: list[dict]) -> dict:
    counts: dict = {}
    test_counts: dict = {}
    unassigned: dict = {}
    deviating = []
    for report in reports:
        payload = report["payload"]
        for total, part in ((counts, payload["counts"]), (test_counts, payload["testCounts"])):
            for key, count in part.items():
                total[key] = total.get(key, 0) + count
        for entry in payload["unassigned"]:
            unassigned[json.dumps(entry, sort_keys=True)] = entry
        for name in ("instances", "testOnly"):
            deviating += [each for each in payload[name] if each.get("status") == "deviates"]
    entries = list(unassigned.values())
    files = {entry["path"] for entry in entries if isinstance(entry.get("path"), str)}
    return {
        "payload": {
            "counts": counts,
            "testCounts": test_counts,
            "unassigned": entries,
            "unassignedFileCount": len(files),
            "deviating": deviating,
        }
    }


def pass_on(answer: subprocess.CompletedProcess) -> int:
    sys.stdout.buffer.write(answer.stdout)
    sys.stdout.flush()
    sys.stderr.buffer.write(answer.stderr)
    sys.stderr.flush()
    return failed(answer)


def failed(answer: subprocess.CompletedProcess) -> int:
    """The exit status, as a shell gives it for a process that a signal ended (128 and its number)."""
    return answer.returncode if answer.returncode >= 0 else 128 - answer.returncode


def main() -> int:
    whole = ask()
    if not too_large(whole):
        return pass_on(whole)
    top = ["git", "rev-parse", "--show-toplevel"]
    root = os.fsdecode(subprocess.run(top, stdout=subprocess.PIPE, check=True).stdout).rstrip("\n")
    todo = parts_of(root, "")
    pin: list[str] = []
    reports = []
    status = 0
    while todo:
        part = todo.pop(0)
        if GLOB & set(part):
            print(f"verify: can't ask trellis for {part}: its name is a pattern", file=sys.stderr)
            return 2
        folder = part.endswith("/")
        answer = ask("--path", part + "**" if folder else part, *pin)
        if folder and too_large(answer):
            todo = parts_of(root, part) + todo
            continue
        try:
            report = json.loads(answer.stdout)
            payload = report["payload"]
            pin = ["--pin", f"{payload['indexGeneration']}:{payload['indexRevision']}"]
        except (ValueError, KeyError, TypeError):
            # No report: an error, which is the answer of them all.
            sys.stderr.buffer.write(answer.stderr)
            sys.stderr.flush()
            return failed(answer) or 1
        reports.append(report)
        status = status or failed(answer)
    print("verify: trellis's whole answer was too large; its rules were checked in "
          f"{len(reports)} parts", file=sys.stderr)
    json.dump(merge(reports), sys.stdout)
    print()
    return status


if __name__ == "__main__":
    sys.exit(main())
