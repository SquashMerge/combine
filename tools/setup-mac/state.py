"""Prints what is on a Mac of Combine and around it: state.py kept|all <home> <terminal>.

`kept` is what neither an update nor a removal touches: the daemon's data, its settings, the app's,
the project, a shell file, herdr-core's programs and the core's terminals. `all` adds what they do
change: the programs, the service and its process, and the app's list. A file is its hash, a link its
target. Anything that is missing or can't be read ends it with an error, and so does a core without the
terminal <terminal>, so two prints that are the same say that all of it is the same.
"""

import hashlib
import json
import os
from pathlib import Path
import re
import socket
import stat
import subprocess
import sys

LABEL = "com.squashmerge.combined"
DAEMON = f"Library/Application Support/{LABEL}"
CLIENT = "Library/Application Support/com.squashmerge.combine"
# Each has something in it that must stay.
KEPT = (DAEMON, CLIENT, ".config/combine", "first", ".local/share/herdr-core", ".zprofile",
        ".local/bin/herdr-core", ".local/bin/hc")
CHANGED = (".local/bin", "Library/LaunchAgents", f"{CLIENT}/hosts.json", f"{DAEMON}/ids.json")
# The daemon writes it at each start; an older one has none.
NOTE = ".config/combine/client.json"
# Each start of a daemon takes the next numbers of ids.json.
OTHERS = {NOTE, f"{CLIENT}/hosts.json", f"{DAEMON}/ids.json", f"{DAEMON}/scratch"}


def files(home, path):
    """Yields each file and link at `path`, with what it is. A lock's and a socket's content is none."""
    kind = (home / path).lstat().st_mode
    if stat.S_ISLNK(kind):
        yield path, f"link to {os.readlink(home / path)}"
    elif stat.S_ISDIR(kind):
        for name in sorted(os.listdir(home / path)):
            if f"{path}/{name}" not in OTHERS:
                yield from files(home, f"{path}/{name}")
    elif stat.S_ISREG(kind) and not path.endswith(".lock"):
        yield path, hashlib.sha256((home / path).read_bytes()).hexdigest()


def under(home, path):
    found = list(files(home, path))
    if not found:
        sys.exit(f"state: nothing is in {path}")
    return found


def terminals(home, wanted):
    """Name, process and when that began. It asks the core's socket, since `hc` would start a core that
    has stopped, and a core that was started again keeps its ID."""
    with socket.socket(socket.AF_UNIX) as core:
        core.settimeout(10)
        core.connect(str(home / ".local/state/herdr-core/default/default.sock"))
        core.sendall(b'{"jsonrpc":"2.0","id":0,"method":"hello","params":{"generation":1}}\n'
                     b'{"jsonrpc":"2.0","id":1,"method":"terminal.list","params":{}}\n')
        replies = core.makefile()
        replies.readline()
        listed = json.loads(replies.readline())["result"]["terminals"]
    found = []
    for terminal in listed:
        began = subprocess.run(["/bin/ps", "-o", "lstart=", "-p", str(terminal["pid"])],
                               capture_output=True, text=True, check=True).stdout.strip()
        found.append((f"terminal {terminal['address']}", f"{terminal['pid']} {began}"))
    if f"terminal {wanted.removeprefix('hc:')}" not in dict(found):
        sys.exit(f"state: the core has no terminal {wanted}: {found}")
    return found


def service():
    """The process of the service, or that launchd has none."""
    shown = subprocess.run(["/bin/launchctl", "print", f"gui/{os.getuid()}/{LABEL}"], capture_output=True, text=True)
    # 113: launchd doesn't know it.
    if shown.returncode not in (0, 113):
        sys.exit(f"state: launchctl: {shown.returncode} {shown.stderr}")
    pid = re.search(r"^\tpid = ([0-9]+)$", shown.stdout, re.M)
    return f"process {pid[1]}" if pid else "no process" if shown.returncode == 0 else "none"


def main(what, home, terminal):
    home = Path(home)
    found = [entry for path in KEPT for entry in under(home, path)] + terminals(home, terminal)
    if what == "all":
        # A removed Combine has no programs, but herdr-core's are still there.
        changed = CHANGED + ((NOTE,) if (home / NOTE).exists() else ())
        found += [entry for path in changed for entry in files(home, path)] + [("service", service())]
    elif what != "kept":
        sys.exit("state: kept or all")
    for path, content in found:
        print(f"{content}  {path}")


if __name__ == "__main__":
    main(*sys.argv[1:])
