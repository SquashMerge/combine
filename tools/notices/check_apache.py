"""Checks that only the files in docs/client-interface/ are offered under Apache-2.0.

    python3 -I -B tools/notices/check_apache.py

Everything else of Combine's own is under BUSL-1.1 only. This is against an accident. There are many
ways to say that a file is under a license, so the word itself is refused, in every tracked file but
for third-party texts and the passages below. Who needs another one adds it here, for a review.
"""

import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORD = "apache"
FOLDER = "docs/client-interface/"
NOTE = "README.md"
TEXT = "LICENSE-APACHE-2.0.txt"
TEXT_SHA256 = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
KINDS = (".md", ".json", ".jsonl")
LOCK = "app/web/package-lock.json"
# Other people's licenses.
THIRD_PARTY = {"THIRD-PARTY-NOTICES.txt", LOCK, "tools/notices/texts/aws-lc-sys@0.47.0.s2n-bignum.LICENSE"}
SAYS = (
    "Only these files, also under Apache-2.0; everything else of Combine's own in this repository "
    "stays under BUSL-1.1:"
)
CHANGE = "available under the Apache License 2.0 three years after it was first publicly distributed."
HERDR_CORE = "herdr-core is by Herdr, under the Apache License 2.0."
# What Combine's own files say with the word, each once.
PASSAGES = {
    "LICENSE": ("Change License:       Apache License, Version 2.0\n",),
    "README.md": ("Each version converts to the\nApache License 2.0 three years after",),
    "docs/install.md": (f"Each version becomes {CHANGE}",),
    "app/web/src/model/license.ts": (f"'Each version becomes {CHANGE}'",),
    "app/web/test/model/license.test.ts": ("under this License. Change License: Apache License, Version 2.0 For",),
    "app/web/src/shell/SetUpMac.tsx": (f"<p>{HERDR_CORE}</p>",),
    "app/web/test/shell/SetUpMac.test.tsx": (f"toContain('{HERDR_CORE}')", "not.toContain('Apache')"),
    "docs/m9-shadcn-app-spike.md": ("| 43 more: 40 MIT, 1 ISC, 1 Apache-2.0, 1 0BSD |",),
    "SPEC.md": (
        "- **The interface's description and examples are also under Apache-2.0,** and nothing else is",
        "The generator recognises the license texts in a crate's files (MIT, MIT-0, Apache-2.0, ISC,",
        "`docs/client-interface/` names, which are also under Apache-2.0; third-party material keeps",
        "`tools/notices/check_apache.py` fails on another file in that folder, and on the word “Apache” in",
    ),
    "tools/verify": (
        "# is offered under Apache-2.0. The real",
        "python3 -I -B tools/notices/test_check_apache.py\n",
        "python3 -I -B tools/notices/check_apache.py\n",
    ),
    "tools/release/herdr_core_fixture.py": ('"LICENSE": (b"Apache License\\n", 0o644)',),
    "tools/notices/build_notices.py": ("License: Apache-2.0\n", 'found.add("Apache-2.0")'),
    FOLDER + NOTE: (
        SAYS,
        "at your choice under the Apache License, Version 2.0, whose text is in `LICENSE-APACHE-2.0.txt`.",
    ),
}
# The tools that are about such texts: how often they have the word.
COUNTS = {
    "tools/notices/test_build_notices.py": 35,
    "tools/notices/check_apache.py": 32,
    "tools/notices/test_check_apache.py": 23,
}


def unlisted(path, text):
    """Whether `text`, that of the file at `path`, has the word where it may not."""
    if path in COUNTS:
        return text.lower().count(WORD) != COUNTS[path]
    for passage in PASSAGES.get(path, ()):
        if text.count(passage) != 1:
            return True
        text = text.replace(passage, "")
    return WORD in text.lower()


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
        if (root / FOLDER / name).is_symlink() or not (name == TEXT or name.endswith(KINDS)):
            found.append(f"{FOLDER}{name} isn't a document or an example")
    text = root / FOLDER / TEXT
    if TEXT not in here or hashlib.sha256(text.read_bytes()).hexdigest() != TEXT_SHA256:
        found.append(f"{FOLDER}{TEXT} isn't the text of Apache-2.0")
    for path in sorted(set(paths) - THIRD_PARTY - {FOLDER + TEXT}):
        # Of a link, where it leads.
        at = root / path
        text = str(at.readlink()) if at.is_symlink() else at.read_bytes().decode("utf-8", "replace")
        if unlisted(path, text) or (WORD in path.lower() and path not in COUNTS):
            found.append(f"{path} has “Apache” where tools/notices/check_apache.py doesn't list it")
    if LOCK in paths and WORD in str(json.loads((root / LOCK).read_text())["packages"][""].get("license")).lower():
        found.append(f"{LOCK} gives Combine's own package another license")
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
