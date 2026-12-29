"""Check finished artifacts for the license, notices, shipped starters and bundled herdr-core.

    python3 -I -B tools/notices/check_dist.py --ref DIR [--daemon ARCHIVE] ARTIFACT...

DIR holds LICENSE, THIRD-PARTY-NOTICES.txt, pele-LICENSE and herdr-core.pin from the built
commit, and for a daemon/CLI tarball herdr-core's own archive for its target, whose files the
tarball must hold unchanged. ARCHIVE is the release's daemon/CLI tarball for the target of an
.app, which must carry exactly that file; an .app can't be checked without it.
Starter references come from the checked inventory and blobs in Git HEAD. An artifact
is an unpacked .app, a daemon/CLI .tar.gz or a .deb. This checker never runs an artifact
or extracts an archive. AppImages are not inspected.

Exit status: 0 all passed, 1 some artifact failed, 2 a usage or reference problem.
"""

import argparse
import filecmp
import io
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tarfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "release"))
import herdr_core
from starter_bundle_config import DAEMON_DIR
from starter_inventory import RESOURCE_DIR, ROOT, verify_head

RESOURCE_NAMES = ("LICENSE", "THIRD-PARTY-NOTICES.txt")
PIN_NAME = "herdr-core.pin"
REF_NAMES = (*RESOURCE_NAMES, "pele-LICENSE", PIN_NAME)
EXECUTABLES = ("combined", "combine", "install-cli")
# Tauri's Debian bundler copies resources to usr/lib/<productName>/ (tauri.conf.json).
DEB_RESOURCE_DIR = "usr/lib/Combine"
ARCHIVE_NAME = re.compile(
    r"combined-[0-9]+\.[0-9]+\.[0-9]+-((?:aarch64|x86_64)-(apple-darwin|unknown-linux-gnu))\.tar\.gz"
)


class UsageError(Exception):
    pass


class Problem(Exception):
    pass


def parents(name):
    parts = name.split("/")
    return {"/".join(parts[:i]) for i in range(1, len(parts))}


def tar_path(member, *, deb):
    name = member.name
    if deb and name == "." and member.isdir():
        return ""
    if deb and name.startswith("./"):
        name = name[2:]
    if member.isdir():
        name = name.removesuffix("/")
    if any(part in ("", ".", "..") for part in name.split("/")) or "\\" in name:
        raise Problem(f"{member.name!r} is not a canonical archive path")
    return name


def check_header(tar, member, name, *, deb):
    # Checked names fit in ordinary headers. Don't use tarfile's normalized spelling
    # for name overrides: PAX and GNU headers can hide trailing slashes.
    header_offset = member.offset_data - tarfile.BLOCKSIZE
    if member.offset != header_offset or {"path", "GNU.sparse.name"} & member.pax_headers.keys():
        raise Problem(f"{name or '.'} is not a canonical archive header (extended name or header)")
    tar.fileobj.seek(header_offset)
    header = tar.fileobj.read(tarfile.BLOCKSIZE)
    raw_name = header[:100].split(b"\0", 1)[0]
    if header[257:265] == tarfile.POSIX_MAGIC:
        raw_prefix = header[345:500].split(b"\0", 1)[0]
        if raw_prefix:
            raw_name = raw_prefix + b"/" + raw_name
    physical = name.encode("ascii") if name else b"."
    spellings = {physical}
    if deb and name:
        spellings.add(b"./" + physical)
    if member.isdir():
        spellings |= {path + b"/" for path in spellings}
    if raw_name not in spellings:
        raise Problem(f"{name or '.'} is not a canonical archive header")
    if member.isdir() and header[156:157] != tarfile.DIRTYPE:
        raise Problem(f"{name or '.'} is not a real directory header")


def tar_members(tar, wanted, expected, *, deb=False, starter_dir=None):
    """Check names and types, returning metadata for exactly the required files."""
    required = set(wanted) | expected.keys()
    directories = set().union(*(parents(name) for name in required))
    seen = set()
    files = {}
    for member in tar:
        name = tar_path(member, deb=deb)
        if name in seen:
            raise Problem(f"{name} appears more than once")
        seen.add(name)
        if name in directories or (deb and name == ""):
            if not member.isdir() or member.size != 0:
                raise Problem(f"{name or '.'} is not a directory")
            check_header(tar, member, name, deb=deb)
        elif name in required:
            if member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE) or member.issparse():
                raise Problem(f"{name} is not a regular file")
            check_header(tar, member, name, deb=deb)
            if wanted.get(name, False) and not member.mode & 0o111:
                raise Problem(f"{name} is not executable")
            if name in expected:
                data = expected[name]
                if member.size != len(data):
                    raise Problem(f"{name} differs from the reference")
                with tar.extractfile(member) as handle:
                    if handle.read() != data:
                        raise Problem(f"{name} differs from the reference")
            files[name] = member
        elif not deb or name.startswith(starter_dir + "/"):
            raise Problem(f"unexpected archive member: {name}")
        elif re.match(r"usr/lib/[^/]+/", name):
            # Do not accept a second placement for any of the distribution resources.
            resource = name.split("/", 3)[3].split("/", 1)[0]
            if resource in (*RESOURCE_NAMES, RESOURCE_DIR):
                raise Problem(f"unexpected resource location: {name}")
    missing = sorted(required - files.keys())
    if missing:
        raise Problem("; ".join(f"{name} is missing" for name in missing))
    # tarfile stops at the first zero or unreadable header. Require a real terminator,
    # with no second payload that a reader ignoring zero blocks could see.
    tar.fileobj.seek(tar.offset)
    if tar.fileobj.read(2 * tarfile.BLOCKSIZE) != bytes(2 * tarfile.BLOCKSIZE):
        raise Problem("missing archive terminator")
    if any(block.strip(b"\0") for block in iter(lambda: tar.fileobj.read(65536), b"")):
        raise Problem("unexpected data after the archive terminator")
    return files


def resource_refs(refs, starters):
    return {name: refs[name] for name in RESOURCE_NAMES} | {
        f"{RESOURCE_DIR}/{name}": data for name, data in starters.items()
    }


def core_files(filename, ref_dir, refs):
    """The pinned herdr-core's files for the tarball `filename`, from the archive in `ref_dir`."""
    match = ARCHIVE_NAME.fullmatch(filename)
    if not match:
        raise Problem("expected a combined-<version>-<target>.tar.gz filename")
    try:
        pin = herdr_core.parse_pin(refs[PIN_NAME].decode("ascii"))
        return herdr_core.contents(Path(ref_dir) / pin.archives[match[1]][0], pin, match[1])
    except (herdr_core.PinError, OSError, ValueError, tarfile.TarError, EOFError) as err:
        raise UsageError(f"the reference herdr-core: {err}") from err


def inspect_tarball(tar, filename, refs, starters, core):
    match = ARCHIVE_NAME.fullmatch(filename)
    if not match:
        raise Problem("expected a combined-<version>-<target>.tar.gz filename")
    top = filename.removesuffix(".tar.gz")
    service = "com.squashmerge.combined.plist" if match[2] == "apple-darwin" else "combined.service"
    expected = {f"{top}/{rel}": data for rel, data in resource_refs(refs, starters).items()}
    expected[f"{top}/{PIN_NAME}"] = refs[PIN_NAME]
    wanted = {f"{top}/{exe}": True for exe in EXECUTABLES}
    for name, (data, mode) in core.items():
        path = f"{top}/{herdr_core.FOLDER}/{name}"
        expected[path] = data
        wanted[path] = bool(mode & 0o100)
    wanted[f"{top}/{service}"] = False
    members = tar_members(tar, wanted, expected)
    return top, members


def check_tarball(path, refs, starters, ref_dir):
    if not stat.S_ISREG(path.lstat().st_mode):
        raise Problem("tarball is not a regular file")
    core = core_files(path.name, ref_dir, refs)
    with tarfile.open(path, "r:gz") as tar:
        inspect_tarball(tar, path.name, refs, starters, core)


def app_entry(path, rel, *, directory=False):
    parent, _, name = rel.rpartition("/")
    folder = path / parent
    spellings = {entry.name for entry in folder.iterdir() if entry.name.casefold() == name.casefold()}
    if not spellings:
        raise Problem(f"{rel} is missing")
    if spellings != {name}:
        raise Problem(f"{rel} has an unexpected spelling: {sorted(spellings)}")
    entry = folder / name
    info = entry.lstat()
    if directory and not stat.S_ISDIR(info.st_mode):
        raise Problem(f"{rel} is not a directory inside the app")
    if not directory and (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1):
        raise Problem(f"{rel} is not a regular file without links")
    return entry


def check_app(path, refs, starters, daemon):
    if not stat.S_ISDIR(path.lstat().st_mode):
        raise Problem("app is not a real directory")
    app_entry(path, "Contents", directory=True)
    app_entry(path, "Contents/Info.plist")
    app_entry(path, "Contents/Resources", directory=True)
    resources = path / "Contents/Resources"
    stage = app_entry(resources, RESOURCE_DIR, directory=True)
    providers = {name.split("/", 1)[0] for name in starters}
    require_no_extras(stage, providers)
    for provider in sorted(providers):
        directory = app_entry(stage, provider, directory=True)
        require_no_extras(directory, {name.split("/")[1] for name in starters if name.startswith(provider + "/")})
    for name, data in resource_refs(refs, starters).items():
        entry = app_entry(path, f"Contents/Resources/{name}")
        with entry.open("rb") as handle:
            if handle.read(len(data) + 1) != data:
                raise Problem(f"{name} differs from the reference")
    require_no_extras(app_entry(resources, DAEMON_DIR, directory=True), {daemon.name})
    rel = f"Contents/Resources/{DAEMON_DIR}/{daemon.name}"
    if not filecmp.cmp(app_entry(path, rel), daemon, shallow=False):
        raise Problem(f"{rel} isn't the release's archive")


def require_no_extras(directory, expected):
    extra = {entry.name for entry in directory.iterdir()} - expected
    if extra:
        raise Problem(f"unexpected entries in {directory.name}: {sorted(extra)}")


def ar_members(data):
    if not data.startswith(b"!<arch>\n"):
        raise Problem("not an ar archive")
    members = []
    pos = 8
    while pos < len(data):
        header = data[pos : pos + 60]
        if len(header) != 60 or header[58:60] != b"`\n":
            raise Problem("corrupt ar header at byte %d" % pos)
        field = header[48:58].decode("ascii", "replace").strip()
        if not field.isdigit():
            raise Problem("corrupt ar member size at byte %d" % pos)
        size = int(field)
        start = pos + 60
        if start + size > len(data):
            raise Problem("ar member at byte %d runs past the end" % pos)
        name = header[:16].decode("ascii", "replace").strip().removesuffix("/")
        members.append((name, data[start : start + size]))
        pos = start + size
        if size % 2:
            if data[pos:pos + 1] != b"\n":
                raise Problem("missing ar padding at byte %d" % pos)
            pos += 1
    return members


def check_deb(path, refs, starters):
    try:
        if not stat.S_ISREG(path.lstat().st_mode):
            raise Problem("Debian package is not a regular file")
        members = ar_members(path.read_bytes())
    except OSError as err:
        raise Problem(f"can't read the package: {err}") from err
    names = [name for name, _ in members]
    if (
        len(members) != 3
        or names[0] != "debian-binary"
        or members[0][1] != b"2.0\n"
        or not re.fullmatch(r"control\.tar(?:\.(?:gz|xz|bz2|lzma|zst))?", names[1])
        or not re.fullmatch(r"data\.tar(?:\.(?:gz|xz|bz2|lzma|zst))?", names[2])
    ):
        raise Problem("not a Debian package: expected debian-binary (2.0), control.tar*, data.tar*")
    name, body = members[2]
    expected = {f"{DEB_RESOURCE_DIR}/{rel}": data for rel, data in resource_refs(refs, starters).items()}
    try:
        with tarfile.open(fileobj=io.BytesIO(body), mode="r:*") as tar:
            tar_members(tar, {}, expected, deb=True, starter_dir=f"{DEB_RESOURCE_DIR}/{RESOURCE_DIR}")
    except (Problem, tarfile.TarError, OSError, EOFError) as err:
        raise Problem(f"{name}: {err}") from err
    return f"{DEB_RESOURCE_DIR}/"


def load_refs(ref_dir):
    refs = {}
    for name in REF_NAMES:
        try:
            refs[name] = (ref_dir / name).read_bytes()
        except OSError as err:
            raise UsageError(f"reference file {name} is missing in {ref_dir}") from err
    if refs["pele-LICENSE"] not in refs["THIRD-PARTY-NOTICES.txt"]:
        raise Problem("THIRD-PARTY-NOTICES.txt does not contain the Pele notice")
    return refs


def check(artifact, refs, starters, ref_dir, daemon=None):
    if artifact.name.endswith(".AppImage"):
        raise UsageError(f"{artifact}: not inspected: reading an AppImage needs running it")
    if artifact.name.endswith(".app"):
        if daemon is None or not ARCHIVE_NAME.fullmatch(daemon.name) or not daemon.is_file():
            raise UsageError(f"{artifact}: --daemon must name the release's daemon archive for its target")
        return check_app(artifact, refs, starters, daemon)
    elif artifact.name.endswith(".tar.gz"):
        return check_tarball(artifact, refs, starters, ref_dir)
    elif artifact.name.endswith(".deb"):
        return check_deb(artifact, refs, starters)
    else:
        raise UsageError(f"{artifact}: unknown artifact type")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--ref", required=True, type=Path, help="dir with the reference files")
    parser.add_argument("--daemon", type=Path, metavar="ARCHIVE", help="the daemon archive an .app must carry")
    parser.add_argument("artifacts", nargs="+", type=Path, metavar="ARTIFACT")
    args = parser.parse_args(argv)
    try:
        refs = load_refs(args.ref)
        starters = verify_head(ROOT)
    except (UsageError, OSError, ValueError, KeyError, subprocess.CalledProcessError) as err:
        parser.exit(2, f"check_dist: {err}\n")
    except Problem as err:
        parser.exit(1, f"check_dist: {err}\n")
    failed = False
    for artifact in args.artifacts:
        try:
            note = check(artifact, refs, starters, args.ref, args.daemon)
        except UsageError as err:
            parser.exit(2, f"check_dist: {err}\n")
        except (Problem, tarfile.TarError, OSError, EOFError) as err:
            failed = True
            print(f"check_dist: {artifact}: {err}", file=sys.stderr)
        else:
            print(f"check_dist: ok {artifact}" + (f" ({note})" if note else ""))
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
