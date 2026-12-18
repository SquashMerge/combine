"""Checks that finished artifacts carry LICENSE and THIRD-PARTY-NOTICES.txt.

    python3 -I -B tools/notices/check_dist.py --ref DIR ARTIFACT...

DIR holds the reference files: LICENSE, THIRD-PARTY-NOTICES.txt and pele-LICENSE (the Pele
notice). An ARTIFACT is a macOS Combine.app directory, a combined-*.tar.gz or a .deb. Each must
hold LICENSE and the notices file as regular files, byte-equal to the references, and the
notices file must contain the Pele notice. In an app they sit in Contents/Resources (both real
directories inside the app); in a .deb, in usr/lib/Combine/ of its one data archive; in an
archive, each required path must appear exactly once.

The checker only reads files: it never runs an artifact and never extracts an archive. An
AppImage is refused, since reading it means running it.

Exit status: 0 every artifact passed, 1 some artifact failed, 2 a usage problem.

Standard library only, and Python 3.9 compatible.
"""

import argparse
import io
import os
import posixpath
import stat
import sys
import tarfile
from pathlib import Path

RESOURCE_NAMES = ("LICENSE", "THIRD-PARTY-NOTICES.txt")
# Tauri's Debian bundler copies resources to usr/lib/<productName>/ (tauri.conf.json).
DEB_RESOURCE_DIR = "usr/lib/Combine"
REF_NAMES = ("LICENSE", "THIRD-PARTY-NOTICES.txt", "pele-LICENSE")


class UsageError(Exception):
    pass


class Problem(Exception):
    pass


def archive_path(name):
    """The member path as extraction resolves it: `./a//b/./c` and `a/b/c` are the same file."""
    return posixpath.normpath("/" + name).lstrip("/")


def tar_files(mode, wanted, path=None, data=None):
    """A name to bytes map of the members named in `wanted`, read without extracting.

    A wanted name must appear exactly once, as a regular file: a second entry at the same path
    (which would replace the first when extracted) or a link, directory or other non-regular
    entry there is a problem. Other members are ignored.
    """
    try:
        with tarfile.open(path, mode, fileobj=io.BytesIO(data) if data is not None else None) as tar:
            files = {}
            problems = []
            for member in tar:
                name = archive_path(member.name)
                if name not in wanted:
                    continue
                if name in files:
                    problems.append("%s appears more than once" % name)
                    continue
                if not member.isreg():
                    problems.append("%s is not a regular file" % name)
                    files[name] = None
                    continue
                handle = tar.extractfile(member)
                files[name] = handle.read() if handle else b""
    except (tarfile.TarError, OSError, EOFError) as err:
        raise Problem("can't read the archive: %s" % err)
    if problems:
        raise Problem("; ".join(problems))
    return files


def check_app(path):
    shipped = {}
    for rel in ("Contents", "Contents/Resources"):
        try:
            mode = os.lstat(os.path.join(path, rel)).st_mode
        except OSError:
            raise Problem("%s is missing" % rel)
        if not stat.S_ISDIR(mode):
            raise Problem("%s is not a directory inside the app" % rel)
    plist = os.path.join(path, "Contents", "Info.plist")
    if not os.path.isfile(plist):
        raise Problem("Contents/Info.plist is missing")
    for name in RESOURCE_NAMES:
        rel = "Contents/Resources/%s" % name
        full = os.path.join(path, rel)
        try:
            mode = os.lstat(full).st_mode
        except OSError:
            raise Problem("%s is missing" % rel)
        if not stat.S_ISREG(mode):
            raise Problem("%s is not a regular file" % rel)
        with open(full, "rb") as handle:
            shipped[name] = handle.read()
    return shipped, None


def check_tarball(path):
    top = os.path.basename(path)[: -len(".tar.gz")]
    wanted = {"%s/%s" % (top, name) for name in RESOURCE_NAMES + ("combined",)}
    files = tar_files("r:gz", wanted, path=path)
    problems = []
    for name in RESOURCE_NAMES + ("combined",):
        if "%s/%s" % (top, name) not in files:
            problems.append("%s/%s is missing" % (top, name))
    if problems:
        raise Problem("; ".join(problems))
    return {name: files["%s/%s" % (top, name)] for name in RESOURCE_NAMES}, None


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
        name = header[:16].decode("ascii", "replace").strip().rstrip("/")
        members.append((name, data[start : start + size]))
        pos = start + size + (size % 2)
    return members


def check_deb(path):
    try:
        with open(path, "rb") as handle:
            members = ar_members(handle.read())
    except OSError as err:
        raise Problem("can't read the package: %s" % err)
    names = [name for name, _ in members]
    # A Debian binary package: debian-binary ("2.x"), then control.tar*, then data.tar*.
    if (
        len(members) != 3
        or names[0] != "debian-binary"
        or not members[0][1].startswith(b"2.")
        or not names[1].startswith("control.tar")
        or not names[2].startswith("data.tar")
    ):
        raise Problem(
            "not a Debian package: expected debian-binary (2.x), control.tar*, data.tar*; found %s"
            % (", ".join(names) or "no members")
        )
    name, body = members[2]
    wanted = {"%s/%s" % (DEB_RESOURCE_DIR, n) for n in RESOURCE_NAMES}
    try:
        files = tar_files("r:*", wanted, data=body)
    except Problem as err:
        raise Problem("%s: %s" % (name, err))
    missing = sorted(w for w in wanted if w not in files)
    if missing:
        raise Problem("%s: %s missing" % (name, ", ".join(missing)))
    return {n: files["%s/%s" % (DEB_RESOURCE_DIR, n)] for n in RESOURCE_NAMES}, DEB_RESOURCE_DIR + "/"


def load_refs(ref_dir):
    refs = {}
    for name in REF_NAMES:
        try:
            refs[name] = (Path(ref_dir) / name).read_bytes()
        except OSError:
            raise UsageError("reference file %s is missing in %s" % (name, ref_dir))
    return refs


def check(artifact, refs):
    """Returns the list of problems and a note for the success line."""
    base = os.path.basename(artifact.rstrip("/"))
    if base.endswith(".AppImage"):
        raise UsageError("%s: not inspected: reading an AppImage needs running it" % artifact)
    if base.endswith(".app") and os.path.isdir(artifact):
        reader = check_app
    elif base.endswith(".tar.gz"):
        reader = check_tarball
    elif base.endswith(".deb"):
        reader = check_deb
    else:
        raise UsageError("%s: unknown artifact type" % artifact)
    try:
        shipped, note = reader(artifact.rstrip("/"))
    except Problem as err:
        return [str(err)], None
    problems = []
    if shipped["LICENSE"] != refs["LICENSE"]:
        problems.append("LICENSE differs from the reference")
    notices = shipped["THIRD-PARTY-NOTICES.txt"]
    if notices != refs["THIRD-PARTY-NOTICES.txt"]:
        problems.append("THIRD-PARTY-NOTICES.txt differs from the reference")
    if refs["pele-LICENSE"] not in notices:
        problems.append("THIRD-PARTY-NOTICES.txt does not contain the Pele notice")
    return problems, note


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--ref", required=True, help="dir with LICENSE, notices and pele-LICENSE")
    parser.add_argument("artifacts", nargs="+", metavar="ARTIFACT")
    args = parser.parse_args(argv)
    try:
        refs = load_refs(args.ref)
        results = [(a, check(a, refs)) for a in args.artifacts]
    except UsageError as err:
        print("check_dist: %s" % err, file=sys.stderr)
        return 2
    failed = False
    for artifact, (problems, note) in results:
        if problems:
            failed = True
            for problem in problems:
                print("check_dist: %s: %s" % (artifact, problem), file=sys.stderr)
        else:
            print("check_dist: ok %s%s" % (artifact, " (%s)" % note if note else ""))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
