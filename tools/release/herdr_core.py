"""The herdr-core release that Combine's daemon archives carry (herdr-core.pin).

    python3 -I -B tools/release/herdr_core.py check
    python3 -I -B tools/release/herdr_core.py fetch --pin PIN --target TARGET --out DIR
    python3 -I -B tools/release/herdr_core.py stage --pin PIN --target TARGET --archives DIR --out NEW-DIR

`check` reads the committed pin only and needs no network. `fetch` downloads herdr-core's own
archive for a target and keeps it only when its SHA-256 is the pinned one. `stage` checks that
again and writes the archive's contents, unchanged, into a new folder; for macOS it also checks
Herdr's signature. Nothing from the archive is ever run.
"""

import argparse
import hashlib
from io import BytesIO
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[2]
PIN = "tools/release/herdr-core.pin"
FIXTURE_META = "crates/combined/src/adapters/herdr_core/fixtures/meta.json"
TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
)
# The folder in Combine's archive, and what is in it.
FOLDER = "herdr-core"
PROGRAM = "herdr-core"
NOTICES = ("LICENSE", "THIRD-PARTY-NOTICES")
APP = "Herdr Core.app"
APP_PROGRAM = f"{APP}/Contents/MacOS/herdr-core"
# As herdr-core's own installer checks it; install-cli checks the same.
REQUIREMENT = (
    '=identifier "dev.herdr.core" and anchor apple generic and '
    'certificate leaf[subject.OU] = "2W9652Q7QR"'
)
MAX_BYTES = 64 * 1024 * 1024
VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")


class PinError(Exception):
    pass


class Pin(NamedTuple):
    version: str
    minimum: str
    url: str
    archives: dict  # target -> (file name, SHA-256)


def version_key(version):
    return tuple(int(part) for part in version.split("."))


def parse_pin(text):
    single = {}
    archives = {}
    for line in text.splitlines():
        if not line or line.startswith("#"):
            continue
        key, *values = line.split(" ")
        if key == "archive" and len(values) == 3:
            target, name, sha = values
            if target not in TARGETS or target in archives:
                raise PinError(f"unknown or repeated target: {line}")
            if not re.fullmatch(r"herdr-core-[a-z0-9_-]+\.tar\.gz", name):
                raise PinError(f"not an archive name: {name}")
            if not re.fullmatch(r"[0-9a-f]{64}", sha):
                raise PinError(f"not a SHA-256: {sha}")
            archives[target] = (name, sha)
        elif key in ("version", "minimum", "url") and len(values) == 1 and key not in single:
            single[key] = values[0]
        else:
            raise PinError(f"unexpected line: {line}")
    missing = [key for key in ("version", "minimum", "url") if key not in single]
    missing += [target for target in TARGETS if target not in archives]
    if missing:
        raise PinError(f"missing: {', '.join(missing)}")
    for column in zip(*archives.values()):
        if len(set(column)) != len(TARGETS):
            raise PinError("two targets have the same archive")
    pin = Pin(single["version"], single["minimum"], single["url"], archives)
    for version in (pin.version, pin.minimum):
        if not VERSION.fullmatch(version):
            raise PinError(f"not a version: {version}")
    if version_key(pin.minimum) > version_key(pin.version):
        raise PinError(f"minimum {pin.minimum} is newer than the pinned {pin.version}")
    if not re.fullmatch(r"https://[a-z0-9.-]+/(?:[a-z0-9.-]+/)*", pin.url) or not pin.url.endswith(f"/{pin.version}/"):
        raise PinError(f"url must be https and end with /{pin.version}/: {pin.url}")
    return pin


def load_pin(path):
    return parse_pin(Path(path).read_text(encoding="ascii"))


def check(root):
    pin = load_pin(root / PIN)
    tested = json.loads((root / FIXTURE_META).read_text(encoding="utf-8"))["herdr_core_version"]
    if tested != pin.version:
        raise PinError(f"pinned {pin.version}, but the herdr-core run's fixtures are of {tested}")
    return pin


def verified(path, pin, target):
    """The bytes of the archive at `path`, which must be the pinned one."""
    name, sha = pin.archives[target]
    with Path(path).open("rb") as source:
        data = source.read(MAX_BYTES + 1)
    if len(data) > MAX_BYTES:
        raise PinError(f"{name} is over {MAX_BYTES} bytes")
    found = hashlib.sha256(data).hexdigest()
    if found != sha:
        raise PinError(f"{name} has SHA-256 {found}, not the pinned {sha}")
    return data


def fetch(pin, target, out):
    name, _ = pin.archives[target]
    path = Path(out) / name
    part = path.with_name(name + ".part")
    try:
        subprocess.run(
            ["curl", "-fsSL", "--proto", "=https", "--retry", "3", "--connect-timeout", "20",
             "--max-time", "600", "--max-filesize", str(MAX_BYTES), "-o", str(part), pin.url + name],
            check=True, stdin=subprocess.DEVNULL,
        )
        verified(part, pin, target)
        part.replace(path)
    finally:
        part.unlink(missing_ok=True)
    return path


def contents(path, pin, target):
    """The checked archive's files, as {name: (bytes, mode)}. Only plain files and folders with
    the names herdr-core ships are accepted."""
    files = {}
    with tarfile.open(fileobj=BytesIO(verified(path, pin, target)), mode="r:gz") as tar:
        for member in tar:
            name = member.name.removesuffix("/") if member.isdir() else member.name
            if any(part in ("", ".", "..") for part in name.split("/")) or "\\" in name or not name.isascii():
                raise PinError(f"unexpected path in the archive: {member.name!r}")
            inside_app = target.endswith("-apple-darwin") and (name == APP or name.startswith(APP + "/"))
            if member.isdir() and inside_app:
                continue
            if not member.isreg() or member.issparse() or name in files:
                raise PinError(f"not one plain file: {name}")
            if not inside_app and name not in (PROGRAM, *NOTICES):
                raise PinError(f"unexpected file in the archive: {name}")
            with tar.extractfile(member) as source:
                files[name] = (source.read(), member.mode & 0o777)
    programs = [PROGRAM] + ([APP_PROGRAM] if target.endswith("-apple-darwin") else [])
    missing = [name for name in (*programs, *NOTICES) if name not in files]
    if missing:
        raise PinError(f"the archive lacks {', '.join(missing)}")
    for name in programs:
        if not files[name][1] & 0o100:
            raise PinError(f"{name} isn't executable")
    return files


def check_signature(path, codesign="/usr/bin/codesign"):
    subprocess.run([codesign, "--verify", "--strict", "-R", REQUIREMENT, str(path)], check=True)


def stage(pin, target, archives, out, codesign="/usr/bin/codesign"):
    name, _ = pin.archives[target]
    files = contents(Path(archives) / name, pin, target)
    out = Path(out)
    out.mkdir(mode=0o755)
    for file, (data, mode) in files.items():
        path = out / file
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as handle:
            handle.write(data)
        path.chmod(mode)
    if target.endswith("-apple-darwin"):
        # A user gets the app and root the plain program: install-cli checks the one it installs.
        check_signature(out / APP, codesign)
        check_signature(out / "herdr-core", codesign)


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("check")
    for name in ("fetch", "stage"):
        command = commands.add_parser(name)
        command.add_argument("--pin", type=Path, required=True)
        command.add_argument("--target", choices=TARGETS, required=True)
        command.add_argument("--out", type=Path, required=True)
        if name == "stage":
            command.add_argument("--archives", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        if args.command == "check":
            pin = check(ROOT)
            print(f"herdr-core.pin: {pin.version}, oldest supported {pin.minimum}")
        elif args.command == "fetch":
            print(f"herdr-core: checked {fetch(load_pin(args.pin), args.target, args.out).name}")
        else:
            stage(load_pin(args.pin), args.target, args.archives, args.out)
    except (PinError, OSError, ValueError, KeyError, tarfile.TarError, EOFError, subprocess.CalledProcessError) as error:
        print(f"herdr_core: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
