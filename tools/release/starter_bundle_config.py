"""Emit the Tauri overlay for the verified release-only starter stage, and on macOS the daemon archive."""

import argparse
import json
from pathlib import Path
import stat
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from starter_inventory import RESOURCE_DIR, ROOT, verify_head

# The folder of Combine.app's resources that holds the daemon archive (check_dist.py checks it).
DAEMON_DIR = "daemon"


def release_config(root, staged, daemon=None):
    expected = verify_head(root)
    if not stat.S_ISDIR(staged.lstat().st_mode):
        raise ValueError(f"not a real starter directory: {staged}")
    staged = staged.resolve()
    config = json.loads((root / "app/src-tauri/tauri.conf.json").read_text(encoding="utf-8"))
    resources = dict(config["bundle"]["resources"])
    providers = {name.split("/", 1)[0] for name in expected}
    if {p.name for p in staged.iterdir()} != providers:
        raise ValueError(f"unexpected starter directories in {staged}")
    for provider in sorted(providers):
        directory = staged / provider
        if not stat.S_ISDIR(directory.lstat().st_mode):
            raise ValueError(f"not a real starter directory: {directory}")
        paths = {p.name: p for p in directory.iterdir()}
        wanted = {name.split("/")[1]: data for name, data in expected.items() if name.startswith(provider + "/")}
        if paths.keys() != wanted.keys():
            raise ValueError(f"unexpected starter files in {directory}")
        for name, data in wanted.items():
            path = paths[name]
            if not stat.S_ISREG(path.lstat().st_mode) or path.read_bytes() != data:
                raise ValueError(f"staged starter does not match HEAD: {path}")
            resources[str(path)] = f"{RESOURCE_DIR}/{provider}/{name}"
    if daemon is not None:
        if not stat.S_ISREG(daemon.lstat().st_mode):
            raise ValueError(f"not a regular file: {daemon}")
        resources[str(daemon.resolve())] = f"{DAEMON_DIR}/{daemon.name}"
    return {"bundle": {"resources": resources}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", type=Path, metavar="COMBINE-STARTERS")
    parser.add_argument("--daemon", type=Path, metavar="ARCHIVE", help="the daemon archive that Combine.app carries")
    args = parser.parse_args()
    try:
        print(json.dumps(release_config(ROOT, args.stage, args.daemon), indent=2))
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as err:
        parser.exit(1, f"starter bundle config: {err}\n")


if __name__ == "__main__":
    main()
