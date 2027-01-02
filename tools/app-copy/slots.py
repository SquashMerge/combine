"""The two places a private copy of the app can have on a Mac, each with a reservation on disk.

A reservation is `slot-1.json` or `slot-2.json` in the state folder. It is written before anything of
its copy starts, and only whoever has proved the end of all of it takes it away (the keeper, or
`app_copy.py recover`). So a slot whose copy ended in an unclear way stays taken: a missing process, a
restart or the time never frees one. A reservation nobody can read counts as taken too.

`<COPY>.held` beside them is locked for as long as somebody looks after that copy.
`lock` in the same folder is held only while a reservation is read or changed. It says nothing about a
slot.
"""

import contextlib
import fcntl
import json
import os
import re
import secrets
import string
import time

COUNT = 2
VERSION = 1
# What `core` says of a copy's herdr-core: none was asked for, it may run but has no known id, or its id.
NO_CORE, STARTING = None, "starting"


class Busy(Exception):
    """No slot is free. Carries what `read` gave."""

    def __init__(self, taken):
        super().__init__("both slots are taken")
        self.taken = taken


def is_copy(text):
    return isinstance(text, str) and re.fullmatch(r"[A-Za-z0-9]{6}", text) is not None


def root_of(copy):
    return "/tmp/chc." + copy


def identity(root):
    """What tells this folder from another one put in its place. OSError when there is none."""
    facts = os.lstat(root)
    return {"device": facts.st_dev, "inode": facts.st_ino}


def folder():
    return os.path.expanduser("~/.local/state/combine/app-copy")


def path(state, number):
    return os.path.join(state, "slot-%d.json" % number)


@contextlib.contextmanager
def locked(state):
    os.makedirs(state, mode=0o700, exist_ok=True)
    lock = os.open(os.path.join(state, "lock"), os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, 0o600)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield
    finally:
        os.close(lock)


def _load(file):
    """A reservation, None when there is none, or {} when it can't be read."""
    try:
        with open(file, encoding="utf-8") as text:
            entry = json.load(text)
        if entry["version"] == VERSION and is_copy(entry["copy"]) and entry["root"] == root_of(entry["copy"]):
            if isinstance(entry["device"], int) and isinstance(entry["inode"], int) and {"core", "control", "alive"} <= entry.keys():
                return entry
    except FileNotFoundError:
        return None
    except (OSError, ValueError, KeyError, TypeError):
        pass
    return {}


def _sync(state):
    at = os.open(state, os.O_RDONLY)
    try:
        os.fsync(at)
    finally:
        os.close(at)


def _store(file, entry):
    with open(file + ".new", "w", encoding="utf-8") as text:
        json.dump(entry, text)
        text.write("\n")
        text.flush()
        os.fsync(text.fileno())
    os.rename(file + ".new", file)
    _sync(os.path.dirname(file))


def read(state):
    """The taken slots: number to reservation, {} for one nobody can read."""
    with locked(state):
        found = {number: _load(path(state, number)) for number in range(1, COUNT + 1)}
    return {number: entry for number, entry in found.items() if entry is not None}


def find(state, copy):
    """The slot of a copy and its reservation, or None."""
    for number, entry in read(state).items():
        if entry.get("copy") == copy:
            return number, entry
    return None


def _held(state, copy):
    return os.path.join(state, copy + ".held")


def _hold(state, copy):
    held = os.open(_held(state, copy), os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return held
    except BlockingIOError:
        os.close(held)
        return None


def hold(state, copy):
    """An open file that says that somebody looks after the copy, for as long as anyone has it. `start`
    takes it, and its supervisor and the keeper inherit it. None when somebody has it already, LookupError
    when the copy has no slot. The file is beside the slots, not in the root, which goes first."""
    with locked(state):
        if not any((_load(path(state, number)) or {}).get("copy") == copy for number in range(1, COUNT + 1)):
            raise LookupError("%s has no slot" % copy)
        return _hold(state, copy)


def is_held(state, copy):
    """Whether somebody looks after the copy. Whoever does clears its slot before letting go."""
    try:
        held = os.open(_held(state, copy), os.O_RDWR | os.O_NOFOLLOW | os.O_CLOEXEC)
    except FileNotFoundError:
        return False
    try:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return False
    except BlockingIOError:
        return True
    finally:
        os.close(held)


def reserve(state, count=COUNT, **more):
    """Makes a root, holds it and takes a slot for it: the slot's number, the reservation and what
    `hold` gave. A crash before the reservation is written leaves a root with nothing in it. tools/phone-copy has
    slots of its own in another folder: `count` of them, with `more` in each."""
    with locked(state):
        found = {number: _load(path(state, number)) for number in range(1, count + 1)}
        free = [number for number, entry in found.items() if entry is None]
        if not free:
            raise Busy(found)
        while True:
            copy = "".join(secrets.choice(string.ascii_letters + string.digits) for _ in range(6))
            try:
                os.mkdir(root_of(copy), 0o700)
                break
            except FileExistsError:
                pass
        entry = {
            "version": VERSION,
            "copy": copy,
            "root": root_of(copy),
            **identity(root_of(copy)),
            "core": NO_CORE,
            # The identity of the supervisor's socket, once it listens.
            "control": None,
            # The identity of the pipe `alive`, before the first of its programs.
            "alive": None,
            "started_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
            **more,
        }
        held = _hold(state, copy)
        _store(path(state, free[0]), entry)
        return free[0], entry, held


def _own(file, copy):
    entry = _load(file)
    if not entry or entry["copy"] != copy:
        raise LookupError("%s isn't the reservation of %s" % (file, copy))
    return entry


def note(file, copy, **what):
    """Changes `core`, `control` or `alive` in the reservation of a copy."""
    with locked(os.path.dirname(file)):
        _store(file, {**_own(file, copy), **what})


def clear(file, copy):
    """For whoever has proved that nothing of the copy is left."""
    with locked(os.path.dirname(file)):
        _own(file, copy)
        os.unlink(file)
        with contextlib.suppress(FileNotFoundError):
            os.unlink(_held(os.path.dirname(file), copy))
        _sync(os.path.dirname(file))
