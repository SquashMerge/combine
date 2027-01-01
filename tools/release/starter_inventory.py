"""Check the CLI inventory, or stage identical checked resources from Git HEAD."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess


ROOT = Path(__file__).resolve().parents[2]
INVENTORY = "crates/combine/src/plugins/starter_resources.json"
RESOURCE_DIR = "combine-starters"
RELEASED = "crates/combine/src/setup/update.rs"
ISSUES = ("README.md", "issue-detail.js", "issue-list.js", "plugin.json", "sources.json")
FILES = {
    "github": (
        "README.md", "action-runs.js", "checks.js", "diff.js", "issue-detail.js",
        "issues.js", "plugin.json", "pr-detail.js", "pull-requests.js", "sources.json",
    ),
    "jira": ISSUES,
    "linear": ISSUES,
}
PATHS = {f"plugins/{name}/{file}" for name, files in FILES.items() for file in files}


def git(root, *args):
    return subprocess.check_output(["git", "-C", str(root), *args])


def curated_bytes(root, *, head=False):
    """Return {checkout-relative path: bytes}, refusing missing or unlisted members."""
    if head:
        listed = {}
        for entry in git(root, "ls-tree", "-rz", "HEAD", "--", *(f"plugins/{p}" for p in FILES)).split(b"\0"):
            if entry:
                header, name = entry.split(b"\t", 1)
                mode, kind, oid = header.split()
                if kind != b"blob" or mode not in (b"100644", b"100755"):
                    raise ValueError(f"nonregular starter member in HEAD: {name!r}")
                listed[os.fsdecode(name)] = oid.decode("ascii")
        if listed.keys() != PATHS:
            raise ValueError(f"unexpected starter paths in HEAD: {sorted(listed.keys() ^ PATHS)}")
        return {path: git(root, "cat-file", "blob", listed[path]) for path in sorted(PATHS)}

    found = {}
    for name in FILES:
        directory = root / "plugins" / name
        if not stat.S_ISDIR(directory.lstat().st_mode):
            raise ValueError(f"not a real starter directory: {directory}")
        for path in directory.iterdir():
            relative = path.relative_to(root).as_posix()
            if relative not in PATHS or not stat.S_ISREG(path.lstat().st_mode):
                raise ValueError(f"unexpected starter member: {relative}")
            found[relative] = path.read_bytes()
    if found.keys() != PATHS:
        raise ValueError(f"missing starter paths: {sorted(PATHS - found.keys())}")
    return found


def inventory_bytes(files):
    starters = []
    for name, paths in FILES.items():
        members = {path: files[f"plugins/{name}/{path}"] for path in paths}
        manifest = json.loads(members["plugin.json"])
        release = manifest["release"]
        if manifest["name"] != name or not re.fullmatch(r"(0|[1-9][0-9]{0,8})(\.(0|[1-9][0-9]{0,8})){2}", release):
            raise ValueError(f"invalid manifest name or release for {name}")
        if any(len(data) > 204800 for data in members.values()) or sum(map(len, members.values())) > 1048576:
            raise ValueError(f"starter exceeds plugin size limit: {name}")
        lines = "".join(f"{hashlib.sha256(data).hexdigest()}  {path}\n" for path, data in members.items())
        starters.append(dict(name=name, release=release, files=list(paths),
                             tree_hash=hashlib.sha256(lines.encode("ascii")).hexdigest()))
    return (json.dumps(dict(version=1, starters=starters), indent=2) + "\n").encode("ascii")


def verify_head(root=ROOT):
    """Return verified HEAD bytes keyed by paths relative to combine-starters/."""
    files = curated_bytes(root, head=True)
    if inventory_bytes(files) != git(root, "cat-file", "blob", f"HEAD:{INVENTORY}"):
        raise ValueError("starter inventory in HEAD disagrees with starter files in HEAD")
    return {path.removeprefix("plugins/"): data for path, data in files.items()}


def stage_head(root, destination):
    """Stage HEAD only from a matching checkout; destination must not already exist."""
    files = verify_head(root)
    working = curated_bytes(root)
    if (working != {f"plugins/{path}": data for path, data in files.items()}
            or (root / INVENTORY).read_bytes() != inventory_bytes(working)):
        raise ValueError("working starter files or inventory disagree with HEAD")
    destination.mkdir()
    for name in FILES:
        (destination / name).mkdir()
    for path, data in files.items():
        with (destination / path).open("xb") as output:
            output.write(data)
    return files


def check_release(root=ROOT):
    """An update and a removal know a release's starters by the hash of their tree, as its tree_hash makes it."""
    tree = hashlib.sha256()
    for path, data in sorted(verify_head(root).items()):
        tree.update(f"{path}\0{len(data)}\0".encode("ascii") + data)
    source = git(root, "cat-file", "blob", f"HEAD:{RELEASED}").decode()
    if len(re.findall(r"\bconst\s+STARTERS_OF_RELEASES\b", source)) > 1:
        raise ValueError(f"STARTERS_OF_RELEASES is declared more than once in {RELEASED}, comments included")
    known = re.search(r"^pub const STARTERS_OF_RELEASES: \[&str; [0-9]+\] = \[$(.*?)^\];$", source, re.M | re.S)
    body = "" if known is None else re.sub(r"//[^\n]*", "", known[1])
    # Anything else in the list isn't read, but refused.
    if not re.fullmatch(r'\s*("[0-9a-f]{64}"\s*,\s*)+', body):
        raise ValueError(f"STARTERS_OF_RELEASES in {RELEASED} isn't a plain list of hashes, each with a comma")
    members = re.findall(r'"([0-9a-f]{64})"', body)
    if tree.hexdigest() not in members:
        raise ValueError(f"add this release's starters to STARTERS_OF_RELEASES in {RELEASED}: {tree.hexdigest()}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--write", action="store_true")
    action.add_argument("--check", action="store_true")
    action.add_argument("--check-head", action="store_true")
    action.add_argument("--check-release", action="store_true")
    action.add_argument("--stage-head", type=Path, metavar="COMBINE-STARTERS")
    args = parser.parse_args()
    try:
        if args.check_head:
            verify_head()
        elif args.check_release:
            check_release()
        elif args.stage_head:
            stage_head(ROOT, args.stage_head)
        else:
            generated = inventory_bytes(curated_bytes(ROOT))
            path = ROOT / INVENTORY
            if args.write:
                path.write_bytes(generated)
            elif path.read_bytes() != generated:
                raise ValueError("starter inventory drift; run starter_inventory.py --write")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"starter inventory: {error}\n")


if __name__ == "__main__":
    main()
