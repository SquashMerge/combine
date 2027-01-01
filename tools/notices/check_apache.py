"""Checks that only the files in docs/client-interface/ are offered under Apache-2.0.

    python3 -I -B tools/notices/check_apache.py

Everything else of Combine's own is under BUSL-1.1 only. This is against an accident: a file put in
that folder that its note doesn't name, one that isn't a document or an example, or Apache's text or
a line that names it on a file elsewhere.
"""

import hashlib
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FOLDER = "docs/client-interface/"
NOTE = "README.md"
TEXT = "LICENSE-APACHE-2.0.txt"
TEXT_SHA256 = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
SAYS = "Only these files, also under Apache-2.0; everything else in this repository stays under BUSL-1.1:"
KINDS = (".md", ".json", ".jsonl")
# Other people's licenses, and the tools that look for such a text, with their tests.
EXEMPT = {
    "THIRD-PARTY-NOTICES.txt",
    "tools/notices/texts/aws-lc-sys@0.47.0.s2n-bignum.LICENSE",
    "tools/notices/build_notices.py",
    "tools/notices/test_build_notices.py",
    "tools/notices/check_apache.py",
    "tools/notices/test_check_apache.py",
}
APACHE = (
    re.compile(r"SPDX-License-Identifier:[^\n]*Apache", re.I),
    re.compile(r"Apache\W+License\W+Version\W+2\.0\W+January\W+2004", re.I),
    re.compile(r"Licensed\W+under\W+the\W+Apache\W+License", re.I),
    re.compile(r"TERMS\W+AND\W+CONDITIONS\W+FOR\W+USE,\W+REPRODUCTION,\W+AND\W+DISTRIBUTION"),
)
# The license field of a package.
FIELD = re.compile(r"""^\s*"?license"?\s*[:=]\s*["'][^"'\n]*Apache""", re.I | re.M)
PACKAGES = ("Cargo.toml", "package.json", "plugin.json", "pyproject.toml")


def problems(root, paths):
    """What is wrong with the files at `paths`, all those of the repository at `root`."""
    found = []
    here = {path.removeprefix(FOLDER) for path in paths if path.startswith(FOLDER)}
    note = (root / FOLDER / NOTE).read_text(encoding="utf-8") if NOTE in here else ""
    named = set(re.findall(r"^- `([^`]+)`$", note, re.M))
    if SAYS not in note.splitlines():
        found.append(f"{FOLDER}{NOTE} doesn't say: {SAYS}")
    found += [f"{FOLDER}{name} isn't named in its {NOTE}" for name in here - named - {NOTE, TEXT}]
    found += [f"{FOLDER}{name} is named in its {NOTE}, but isn't there" for name in named - here]
    for name in here:
        path = root / FOLDER / name
        if path.is_symlink() or not (name == TEXT or name.endswith(KINDS)):
            found.append(f"{FOLDER}{name} isn't a document or an example")
    text = root / FOLDER / TEXT
    if TEXT not in here or hashlib.sha256(text.read_bytes()).hexdigest() != TEXT_SHA256:
        found.append(f"{FOLDER}{TEXT} isn't the text of Apache-2.0")
    for path in paths:
        if path.startswith(FOLDER) or path in EXEMPT or not (root / path).is_file():
            continue
        text = (root / path).read_bytes().decode("utf-8", "replace")
        if any(each.search(text) for each in APACHE) or (
            path.rsplit("/", 1)[-1] in PACKAGES and FIELD.search(text)
        ):
            found.append(f"{path} names Apache-2.0 as its license, and only {FOLDER} may")
    return sorted(found)


def main():
    listed = subprocess.run(
        ["git", "-C", str(ROOT), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        capture_output=True, text=True, check=True,
    ).stdout
    paths = sorted({path for path in listed.split("\0") if (ROOT / path).is_file() or (ROOT / path).is_symlink()})
    found = problems(ROOT, paths)
    for each in found:
        print(f"apache: {each}", file=sys.stderr)
    print(f"apache: {len(paths)} files, {len(found)} problems")
    return 1 if found or not paths else 0


if __name__ == "__main__":
    sys.exit(main())
