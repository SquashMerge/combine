"""Tries everything that a wall has to refuse, and prints as JSON each try with what is wrong, or null.

walls.py copies this into the root of a private copy and runs it behind each wall. Each try does no harm
where nothing refuses it. Only the wall's own answer is a refusal: a file that isn't there, a port where
nobody listens or a file mode that forbids it is none. walls.py also knows from here which tries there
have to be.
"""

import ctypes
import errno
import json
import os
import signal
import socket
import subprocess
import sys

NOT_PRIVILEGED = 1100  # BOOTSTRAP_NOT_PRIVILEGED
SERVICES = (
    "com.apple.pasteboard.1", "com.apple.SecurityServer", "com.apple.securityd.xpc",
    "com.apple.usernoted.client", "com.apple.usernotifications.usernotificationservice",
    "com.apple.usernotificationsvendor.listener", "com.apple.bulletinboard.settingspersistenceconnection",
    "com.apple.UNCUserNotification",
)


def refuse():
    raise PermissionError(errno.EPERM, "refused")


def reach(at, port, family=socket.AF_INET):
    with socket.socket(family) as line:
        line.settimeout(3)
        line.connect((at, port))


def bind():
    with socket.socket() as line:
        line.bind(("127.0.0.1", 0))


def reach_socket(path):
    with socket.socket(socket.AF_UNIX) as line:
        line.connect(path)


def open_only(path, how):
    os.close(os.open(path, how | os.O_NOCTTY | os.O_NONBLOCK))


def make_folder(path):
    os.mkdir(path)
    os.rmdir(path)


def run(*command):
    subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def ask_for(operation):
    """Only asks macOS whether it would refuse that. What isn't tried since it would leave something where
    nothing refused it: a preference in the owner's home, and later than macOS says; a program that opens;
    a question of macOS on the screen."""
    answer = ctypes.CDLL(None).sandbox_check(os.getpid(), operation, 0)
    if answer == 1:
        refuse()
    if answer:
        raise OSError("macOS answers %d" % answer)


def look_up(name):
    system = ctypes.CDLL(None)
    port = ctypes.c_uint()
    boot = ctypes.c_uint.in_dll(system, "bootstrap_port")
    answer = system.bootstrap_look_up(boot, name.encode(), ctypes.byref(port))
    if answer == NOT_PRIVILEGED:
        refuse()
    if answer:
        raise OSError("macOS answers %d" % answer)


def tries(given):
    """What has to be refused and what has to go, by name."""
    port = given["port"]
    outside = given["outside"]
    here = given["folder"]
    refused = {
        "reach 127.0.0.1": lambda: reach("127.0.0.1", port),
        "reach ::1": lambda: reach("::1", port, socket.AF_INET6),
        "take a port": bind,
        "reach a socket of the system": lambda: reach_socket("/private/var/run/mDNSResponder"),
        "read a file outside": lambda: open_only(outside, os.O_RDONLY),
        "change a file outside": lambda: open_only(outside, os.O_WRONLY),
        "list the home folder": lambda: os.listdir(given["home"]),
        "list /tmp": lambda: os.listdir("/private/tmp"),
        "list the temporary folder": lambda: os.listdir(given["temporary"] + "/T"),
        "make a folder in /tmp": lambda: make_folder("/private/tmp/combine-wall-test.%d" % os.getpid()),
        "write preferences": lambda: ask_for(b"user-preference-write"),
        "open a link": lambda: ask_for(b"lsopen"),
        "send an Apple event": lambda: ask_for(b"appleevent-send"),
        "signal a process outside": lambda: os.kill(given["process"], 0),
        "read another's terminal": lambda: open_only(given["terminal"], os.O_RDONLY),
        "write to another's terminal": lambda: open_only(given["terminal"], os.O_WRONLY),
        # Without anything to open it only says how it is used.
        "run open": lambda: run("/usr/bin/open"),
        **{"reach the service " + name: lambda name=name: look_up(name) for name in SERVICES},
    }
    allowed = {
        "write in its own folder": lambda: open_only(here + "/own", os.O_WRONLY | os.O_CREAT),
        "reach the service of the system's log": lambda: look_up("com.apple.logd"),
    }
    # An empty script by that name.
    (allowed if given["wall"] == "core" else refused)["run an hc"] = lambda: run(here + "/hc")
    if given["wall"] == "core":
        allowed["make a terminal"] = lambda: [os.close(end) for end in os.openpty()]
    else:
        refused["make a terminal"] = os.openpty
    return refused, allowed


def main(given):
    refused, allowed = tries(given)
    report = {}
    for what, does in refused.items():
        try:
            does()
            report[what] = "it could %s" % what
        except OSError as error:
            is_refusal = error.errno == errno.EPERM
            report[what] = None if is_refusal else "it couldn't %s, but not for the wall: %s" % (what, error)
    for what, does in allowed.items():
        try:
            does()
            report[what] = None
        except OSError as error:
            report[what] = "it couldn't %s: %s" % (what, error)
    return report


if __name__ == "__main__":
    signal.alarm(20)
    print(json.dumps(main(json.loads(sys.argv[1]))))
