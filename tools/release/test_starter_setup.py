"""Exercise the installed CLI from a single checked native release, offline."""

import argparse
import filecmp
import hashlib
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile

import herdr_core
from starter_inventory import RESOURCE_DIR, ROOT, git, verify_head
from starter_setup_pty import PROMPT, assert_linear_install, isolated_env, run_pty

sys.path.insert(0, str(ROOT / "tools/notices"))
from check_dist import EXECUTABLES, PIN_NAME, RESOURCE_NAMES, core_files, inspect_tarball


def digest(path):
    sha = hashlib.sha256()
    with path.open("rb") as source:
        for data in iter(lambda: source.read(1024 * 1024), b""):
            sha.update(data)
    return sha.hexdigest()


def checked_archive(dist, target):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], cwd=ROOT,
    ))
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "combined")
    name = f"combined-{version}-{target}.tar.gz"
    app = f"Combine-{version}-{target}"
    expected = {name, f"{app}.app.zip"} if target.endswith("apple-darwin") else {name, f"{app}.deb", f"{app}.AppImage"}
    assert {p.name for p in dist.iterdir()} == expected | {"SHA256SUMS"}
    for entry in dist.iterdir():
        assert stat.S_ISREG(entry.lstat().st_mode), entry
    sums = {}
    for line in (dist / "SHA256SUMS").read_text(encoding="ascii").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64}) [ *]([^/]+)", line)
        assert match, line
        sha, filename = match.groups()
        assert filename not in sums, filename
        sums[filename] = sha
    assert sums.keys() == expected, sums
    for filename, sha in sums.items():
        assert digest(dist / filename) == sha, filename
    return dist / name


def unpack_for_install(archive, target, scratch, starters):
    refs = {name: git(ROOT, "cat-file", "blob", f"HEAD:{name}") for name in RESOURCE_NAMES}
    refs[PIN_NAME] = git(ROOT, "cat-file", "blob", f"HEAD:{herdr_core.PIN}")
    pin = herdr_core.parse_pin(refs[PIN_NAME].decode("ascii"))
    core_dir = scratch / "herdr-core-archive"
    core_dir.mkdir()
    herdr_core.fetch(pin, target, core_dir)
    core = core_files(archive.name, core_dir, refs)
    with tarfile.open(archive, "r:gz") as tar:
        top, members = inspect_tarball(tar, archive.name, refs, starters, core)
        executables = {f"{top}/{name}" for name in EXECUTABLES}
        # The bundled herdr-core stays packed: the cases below have a stand-in installed, so that
        # no real one is ever run here.
        wanted = executables | {f"{top}/{PIN_NAME}"} | {f"{top}/{RESOURCE_DIR}/{name}" for name in starters}
        # Only these validated regular files can be written, with fixed modes in private scratch.
        for name in sorted(wanted, key=lambda name: members[name].offset_data):
            member = members[name]
            path = scratch / name
            path.parent.mkdir(parents=True, exist_ok=True)
            with tar.extractfile(member) as source, path.open("xb") as output:
                shutil.copyfileobj(source, output)
            path.chmod(0o755 if name in executables else 0o644)
    extracted = scratch / top
    assert (extracted / "install-cli").read_bytes() == git(ROOT, "cat-file", "blob", "HEAD:tools/release/install-cli")
    return extracted


def snapshot(config):
    return {
        str(path.relative_to(config)): (path.stat().st_ino, path.stat().st_mtime_ns, path.read_bytes())
        for path in config.rglob("*") if path.is_file()
    }


def installed_case(root, extracted, starters, *, replace):
    home = root / "home"
    home.mkdir()
    cwd = root / "unrelated"
    cwd.mkdir()
    config = root / "config"
    prefix = home / ".local/bin"
    tree = prefix / RESOURCE_DIR
    if replace:
        (tree / "linear").mkdir(parents=True)
        (tree / "linear/stale-extra").write_text("old tree", encoding="ascii")
        for exe in ("combine", "combined"):
            (prefix / exe).write_text("#!/bin/sh\nexit 42\n", encoding="ascii")
            (prefix / exe).chmod(0o755)

    prefix.mkdir(parents=True, exist_ok=True)
    stand_in = prefix / "herdr-core"
    stand_in.write_text("#!/bin/sh\n[ \"$*\" = --version ] && echo 'hc 999.0.0'\n", encoding="ascii")
    stand_in.chmod(0o755)
    env = isolated_env(home)
    result = subprocess.run(
        ["/bin/sh", "./install-cli"], cwd=extracted, env=env, capture_output=True, timeout=30,
    )
    assert result.returncode == 0, result
    assert {p.name for p in home.iterdir()} == {".local"} and not config.exists()
    assert {p.name for p in prefix.iterdir()} == {"combine", "combined", "herdr-core", RESOURCE_DIR}
    for exe in ("combine", "combined"):
        assert filecmp.cmp(prefix / exe, extracted / exe, shallow=False), exe
        assert stat.S_IMODE((prefix / exe).lstat().st_mode) == 0o755, exe
    providers = {name.split("/", 1)[0] for name in starters}
    assert {p.relative_to(tree).as_posix() for p in tree.rglob("*")} == providers | starters.keys()
    for directory in [tree, *(tree / name for name in providers)]:
        assert stat.S_ISDIR(directory.lstat().st_mode), directory
    for name, data in starters.items():
        path = tree / name
        assert stat.S_ISREG(path.lstat().st_mode) and path.read_bytes() == data, name

    argv = [str(prefix / "combine"), "plugin", "setup", "linear", "--config", str(config / "daemon.json")]
    code, output = run_pty(argv, cwd=cwd, env=env)
    assert code == 0 and b"timeout: 8000 ms" in output and b"LINEAR_API_KEY" in output, (code, output)
    assert b"Plugin installed/updated; source settings updated" in output, output
    linear = {name.split("/", 1)[1]: data for name, data in starters.items() if name.startswith("linear/")}
    assert_linear_install(config, linear)
    saved = snapshot(config)

    def without_terminal():
        result = subprocess.run(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
        assert PROMPT not in result.stdout + result.stderr, result
        assert snapshot(config) == saved
        return result

    noop = without_terminal()
    assert noop.returncode == 0 and b"Up to date: linear 1.1.0" in noop.stdout, noop
    tree.rename(prefix / "removed-starters")
    # Even a valid starter tree at cwd cannot substitute for the installed one.
    shutil.copytree(extracted / RESOURCE_DIR, cwd / RESOURCE_DIR)
    missing = without_terminal()
    assert missing.returncode == 2 and b"install the matching Combine release archive" in missing.stderr, missing


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dist", type=Path)
    parser.add_argument("target")
    args = parser.parse_args()
    archive = checked_archive(args.dist, args.target)
    starters = verify_head(ROOT)
    with tempfile.TemporaryDirectory(prefix="combine-installed-") as scratch:
        root = Path(scratch)
        extracted = unpack_for_install(archive, args.target, root, starters)
        for i in range(20):
            replace = i % 2 == 1
            with tempfile.TemporaryDirectory(dir=root) as case:
                installed_case(Path(case), extracted, starters, replace=replace)
            print(
                f"installed starter {i + 1}/20: {'replacement' if replace else 'fresh'}, approval, no-op, missing tree",
                flush=True,
            )


if __name__ == "__main__":
    main()
