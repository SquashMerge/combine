"""Runs a program that macOS holds responsible for itself.

    /usr/bin/python3 -I -B own.py PROGRAM [ARG...]

Without this macOS counts a program under the app that began its line of parents: for a private copy
that is the herdr-core app the agent runs in. What the owner allowed that app would hold for the copy
too, and a question of macOS would carry its name. This one becomes PROGRAM, with the same process ID and
the same open files.

The calls are Apple's own and private. They are looked for by name when they are needed, so nothing
links to them. Without them there is no copy: it couldn't be shown that it is apart.
"""

import ctypes
import os
import sys

DISCLAIM = "responsibility_spawnattrs_setdisclaim"
RESPONSIBLE = "responsibility_get_pid_responsible_for_pid"
WALLED = "sandbox_check"
SETEXEC = 0x0040  # POSIX_SPAWN_SETEXEC
CANNOT = 78


class Cannot(Exception):
    """This macOS can't do it."""


def call(name):
    try:
        found = getattr(ctypes.CDLL(None), name)
    except AttributeError:
        raise Cannot("this macOS has no %s" % name) from None
    found.restype = ctypes.c_int
    return found


def check():
    """Raises Cannot unless all three calls are there."""
    for name in (DISCLAIM, RESPONSIBLE, WALLED):
        call(name)


def responsible(pid):
    """The process macOS holds responsible for `pid`."""
    ask = call(RESPONSIBLE)
    ask.argtypes = [ctypes.c_int]
    return ask(pid)


def is_walled(pid):
    """Whether macOS has a wall around `pid`. It doesn't say which."""
    ask = call(WALLED)
    ask.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
    return ask(pid, None, 0) == 1


def become(command):
    """Doesn't come back, or raises."""
    disclaim = call(DISCLAIM)
    system = ctypes.CDLL(None)
    attributes = ctypes.c_void_p()

    def must(error, what):
        if error:
            raise Cannot("%s: %s" % (what, os.strerror(error)))

    def strings(items):
        return (ctypes.c_char_p * (len(items) + 1))(*[os.fsencode(item) for item in items], None)

    must(system.posix_spawnattr_init(ctypes.byref(attributes)), "posix_spawnattr_init")
    must(system.posix_spawnattr_setflags(ctypes.byref(attributes), ctypes.c_short(SETEXEC)), "posix_spawnattr_setflags")
    must(disclaim(ctypes.byref(attributes), 1), DISCLAIM)
    own = strings(["%s=%s" % pair for pair in os.environ.items()])
    program = os.fsencode(command[0])
    must(system.posix_spawn(None, program, None, ctypes.byref(attributes), strings(command), own), command[0])


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    try:
        become(sys.argv[1:])
    except Cannot as why:
        print("own: %s" % why, file=sys.stderr)
        sys.exit(CANNOT)
