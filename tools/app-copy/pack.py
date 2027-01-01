"""What a private copy of the app is made of: its folders, its programs behind their walls, and what each
gets to know. `plan` gives all that to the supervisor."""

import json
import os
import plistlib
import subprocess

import walls

HERE = os.path.dirname(os.path.abspath(__file__))
IDENTIFIER = "com.squashmerge.combine-copy-%s"
FOLDERS = ("app", "config", "config/herdr-core", "daemon", "home", "project", "run", "state", "tmp", "zdot")


STAND_INS = ("screen", "agent", "agent-asks", "diagram", "records", "web-page")  # agent.py


def plan(root, number, parts, size=None, scheme=None, stand_ins=()):
    """`parts` has the paths of `hc`, `combined`, `combine` and `app` (programs) and of `page` (a folder).
    `size` and `scheme` are the window's, where they aren't the app's and the Mac's own. Each of `stand_ins` gets a terminal."""
    # As macOS calls it: /tmp is a link, and the app takes no path with one. The core's socket is the exception:
    # its terminals name it as it was started, and the daemon knows a caller's terminal only by the same spelling.
    given, root = root, os.path.realpath(root)
    identifier = IDENTIFIER % number
    session = "c" + root.rsplit(".", 1)[1]
    for name in FOLDERS:
        os.mkdir(os.path.join(root, name), 0o700)
    walls.put_up(root, identifier, parts["hc"])
    write(root, "config/herdr-core/config.toml", 'headless = "200x120"\nnotes = false\n')
    write(root, "zdot/.zshrc", "PS1='%# '\nprint -r -- combine-shell-ready\n")
    write(root, "hc", hc(root, parts["hc"]), 0o700)

    # Copies, so that a build that comes later changes nothing here.
    for name in ("combined", "combine"):
        clone(parts[name], os.path.join(root, name))
    wire = os.path.join(root, "daemon", "wire.sock")
    write(root, "daemon/daemon.json", json.dumps({
        "version": 1, "backend": "herdr-core",
        "herdr_core_socket": os.path.join(given, "run", "herdr-core", session + ".sock"),
        "data_dir": os.path.join(root, "daemon", "data"), "socket": wire,
    }))

    data = os.path.join(root, "home", "Library", "Application Support", identifier)
    os.makedirs(data, 0o700)
    write(data, "hosts.json", json.dumps({"version": 1, "hosts": [{"name": "Copy", "socket": wire}]}))
    clone(parts["page"], os.path.join(root, "page"))
    app = bundle(root, identifier, parts["app"])

    known = {**environment(root), "HC_SESSION": session}
    looks = {name: value for name, value in (("COPY_SIZE", size), ("COPY_SCHEME", scheme)) if value is not None}
    project = os.path.join(root, "project")
    terminals = [{"name": "shell", "argv": ["/bin/zsh"], "cwd": project}]
    if stand_ins:
        clone(os.path.join(HERE, "agent.py"), os.path.join(root, "agent.py"))
    for name in stand_ins:
        run = [walls.PYTHON, "-I", "-B", os.path.join(root, "agent.py"), root, name]
        terminals.append({"name": name, "argv": run, "cwd": project})
    return {
        "hc": os.path.join(root, "hc"),
        "daemon": {
            "run": walls.behind(root, walls.APP, [
                os.path.join(root, "combined"), "serve", "--config", os.path.join(root, "daemon", "daemon.json"),
            ]),
            "env": known, "ready": "daemon/wire.sock",
        },
        "app": {
            "run": walls.behind(root, walls.APP, [app]),
            "env": {**environment(root), "COPY_ROOT": root, "COPY_DAEMON": wire, **looks},
        },
        # Never an agent. The folder they are in is the space.
        "terminals": terminals,
        "space": project,
    }


def environment(root):
    """All that a program of a copy gets to know, so nothing of whoever started it."""
    user = os.environ.get("USER", "")
    home = os.path.join(root, "home")
    return {
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "en_US.UTF-8", "USER": user, "LOGNAME": user,
        "HOME": home, "CFFIXED_USER_HOME": home, "TMPDIR": os.path.join(root, "tmp"),
    }


def hc(root, program):
    """A script in the place of `hc`, which runs the real one behind the core's wall, and for the copy's
    own core whatever its caller's environment says. The keeper calls it, and so may others."""
    # Named as the keeper names them, without the link followed.
    lane = root[len("/private"):] if root.startswith("/private/tmp/") else root
    session = "c" + root.rsplit(".", 1)[1]
    known = {
        **environment(root), "HC_SESSION": session, "SHELL": "/bin/zsh", "ZDOTDIR": lane + "/zdot",
        "XDG_STATE_HOME": lane + "/state", "XDG_CONFIG_HOME": lane + "/config", "XDG_RUNTIME_DIR": lane + "/run",
    }
    at = "%s/run/herdr-core/%s.sock" % (lane, session)
    command = walls.behind(root, walls.CORE, [os.path.realpath(program)])
    for part in (*command, *known.values()):
        if "'" in part:
            raise ValueError("a path of a copy has a quote: %s" % part)
    environ = " ".join("%s='%s'" % pair for pair in known.items())
    run = " ".join("'%s'" % part for part in command)
    # `server start` finds its socket by the session. Any other call is told it, and so starts no core.
    return """#!/bin/sh
socket=HC_SOCKET='%s'
[ "$1 $2" != "server start" ] || socket=HC_SESSION='%s'
exec /usr/bin/env -i %s "$socket" %s "$@"
""" % (at, session, environ, run)


def bundle(root, identifier, program):
    """An app of its own identifier around the program, which it gives the path of."""
    contents = os.path.join(root, "app", "Copy.app", "Contents")
    os.makedirs(os.path.join(contents, "MacOS"))
    with open(os.path.join(contents, "Info.plist"), "wb") as file:
        plistlib.dump({
            "CFBundleIdentifier": identifier, "CFBundleName": "Combine copy", "CFBundleExecutable": "app_copy",
            "CFBundlePackageType": "APPL", "CFBundleVersion": "0", "CFBundleShortVersionString": "0",
            "LSUIElement": True, "NSHighResolutionCapable": True,
        }, file)
    inside = os.path.join(contents, "MacOS", "app_copy")
    clone(program, inside)
    # The compiler's signature has another name with each build, and WebKit names its folders by it.
    subprocess.run(
        ["/usr/bin/codesign", "--force", "--sign", "-", "--identifier", identifier, os.path.dirname(contents)],
        check=True, capture_output=True,
    )
    return inside


def clone(source, target):
    """A copy that takes no room on the disk where the disk can do that."""
    subprocess.run(["/bin/cp", "-Rc", source, target], check=True)


def write(folder, name, text, mode=0o600):
    with open(os.open(os.path.join(folder, name), os.O_WRONLY | os.O_CREAT | os.O_EXCL, mode), "w", encoding="utf-8") as file:
        file.write(text)
