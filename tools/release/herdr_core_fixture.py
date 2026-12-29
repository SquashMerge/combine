"""Stand-ins for herdr-core's release archives, for tests. The programs are shell scripts."""

import hashlib
import io
import tarfile

import herdr_core

# Answers --version, and on macOS installs itself as herdr-core's own bundle installer does. Every
# call is noted, so a test sees that nothing was started, stopped or updated.
PROGRAM = """#!/bin/sh
printf '%s\\n' "$*" >>"$HOME/core-calls"
case $1 in
  --version) echo "hc VERSION" ;;
  --hc-install-bundle)
    app=${2%/Contents/MacOS/herdr-core}
    share=$HOME/.local/share/herdr-core
    mkdir -p "$share/active"
    cp -R "$app" "$share/active/"
    ln -s "$share/active/Herdr Core.app/Contents/MacOS/herdr-core" "$3"
    [ -e "${3%/*}/hc" ] || command -v hc >/dev/null 2>&1 || ln -s herdr-core "${3%/*}/hc"
    ;;
  *) exit 64 ;;
esac
"""


def program(version):
    return PROGRAM.replace("VERSION", version).encode("ascii")


def archive_files(target, version):
    files = {
        "herdr-core": (program(version), 0o755),
        "LICENSE": (b"Apache License\n", 0o644),
        "THIRD-PARTY-NOTICES": (b"their notices\n", 0o644),
    }
    if target.endswith("-apple-darwin"):
        app = f"{herdr_core.APP}/Contents"
        files |= {
            f"{app}/MacOS/herdr-core": (program(version), 0o755),
            f"{app}/Info.plist": (b"<plist/>\n", 0o644),
            f"{app}/_CodeSignature/CodeResources": (b"<seal/>\n", 0o600),
        }
    return files


def write_archive(path, files, extra=()):
    """Writes `files` ({name: (bytes, mode)}) and further members; returns the SHA-256."""
    with tarfile.open(path, "w:gz") as tar:
        for name, (data, mode) in files.items():
            info = tarfile.TarInfo(name)
            info.size, info.mode = len(data), mode
            tar.addfile(info, io.BytesIO(data))
        for info in extra:
            tar.addfile(info)
    return hashlib.sha256(path.read_bytes()).hexdigest()


def pin_text(shas, version="0.1.23", minimum="0.1.23"):
    """A pin file; a target that isn't in `shas` gets a SHA-256 nothing has."""
    lines = [f"version {version}", f"minimum {minimum}", f"url https://releases.example/core/{version}/"]
    for index, target in enumerate(herdr_core.TARGETS):
        sha = shas.get(target, f"{index:064x}")
        lines.append(f"archive {target} {archive_name(target)} {sha}")
    return "\n".join(lines) + "\n"


def archive_name(target):
    return f"herdr-core-{target.split('-')[2]}-{target.split('-')[0]}.tar.gz"


def fixture_release(folder, target, version="0.1.23", extra=()):
    """Writes an archive for `target` and `herdr-core.pin` into `folder`; returns the archive."""
    path = folder / archive_name(target)
    sha = write_archive(path, archive_files(target, version), extra)
    (folder / "herdr-core.pin").write_text(pin_text({target: sha}, version), encoding="ascii")
    return path
