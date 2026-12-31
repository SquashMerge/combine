"""Private copies of Combine's app, for agents that try it.

    python3 -I -B tools/app-copy/app_copy.py list
    python3 -I -B tools/app-copy/app_copy.py stop COPY
    python3 -I -B tools/app-copy/app_copy.py recover COPY

COPY is the name `start` gave, new for each run. `list` shows the slots that are taken. `stop` ends a
copy and waits until nothing of it is left. `recover` is for the owner: it frees a slot whose copy ended
in an unclear way, but only after it has proved what the keeper would have. When a program of the copy
still runs, both name it under `processes`, and it has to be ended first.

`start` is for programs so far: it takes a plan with the programs to run (see supervisor.py).

Each prints one JSON object. The exit code is 0 when what was asked is so, 75 when this Mac can't have
copies, and 1 otherwise.
"""

import contextlib
import json
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.dirname(HERE)
sys.path[:0] = [HERE, os.path.join(TOOLS, "herdr-core-keeper")]

import keeper  # noqa: E402
import own  # noqa: E402
import slots  # noqa: E402
import walls  # noqa: E402

# Longer than the limits of an end add up to, a call under way included.
ENDS = 300
POLL = 0.05
# What the supervisor and the keeper get of the caller's environment, which may have keys in it.
KNOWN = ("HOME", "LANG", "LOGNAME", "PATH", "TMPDIR", "USER")
CANNOT = "cannot_separate"
ENDS_SAYS = "it ends: "  # supervisor.py


def ask(entry, operation, limit=None, **more):
    """What the supervisor of the copy with this reservation says, or None when none answers."""
    if entry["control"] is None:
        return None
    try:
        path = os.path.join(entry["root"], "control.sock")
        with keeper.connect(path, entry["root"], (entry["device"], entry["inode"]), limit, entry["control"]) as line:
            line.sendall(json.dumps({"copy": entry["copy"], "op": operation, **more}).encode() + b"\n")
            return json.loads(line.makefile("r", encoding="utf-8").readline())
    except (OSError, ValueError):
        return None


def is_its_root(entry):
    try:
        found = slots.identity(entry["root"])
    except OSError:
        return False
    return found == {name: entry[name] for name in found}


def by_hand(copy):
    return "python3 -I -B %s recover %s" % (os.path.join(HERE, "app_copy.py"), copy)


def about(number, entry, state):
    """One taken slot."""
    if not entry:
        return {"slot": number, "state": "unreadable", "file": slots.path(state, number)}
    said = {name: entry[name] for name in ("copy", "root", "started_at")}
    said["slot"] = number
    if slots.is_held(state, entry["copy"]):
        answer = ask(entry, "about", 5) or {}
        said["state"] = answer.get("state", "ending")
        if "why" in answer:
            said["why"] = answer["why"]
    elif slots.find(state, entry["copy"]) is None:
        said["state"] = "ended"  # Just now.
    else:
        said.update(state="left behind", **why_kept(entry), by_hand=by_hand(entry["copy"]))
    return said


def why_kept(entry):
    """`why`, and `processes` with the programs that have to end before `recover` can go on, if any do."""
    if not os.path.lexists(entry["root"]):
        return {"why": "its folder is gone, and nobody saw its end"}
    if not is_its_root(entry):
        return {"why": "another folder is in its place"}
    why = "nobody saw its end"
    with contextlib.suppress(OSError, IndexError):
        with open(os.path.join(entry["root"], "keeper.log"), encoding="utf-8") as file:
            why = file.read().splitlines()[-1]
    if entry["alive"] is None:
        return {"why": why}
    try:
        # Whoever holds another pipe in its place isn't the copy's.
        os.close(keeper.open_alive(entry["root"], entry["alive"]))
    except ConnectionError as error:
        return {"why": "%s; %s" % (why, error)}
    return {"why": why, **still_running(entry["root"])}


def still_running(root):
    """The processes that have the pipe `alive` in this root open, which must be the noted one: the app, the
    daemon and what those started, and never the herdr-core. Only named: ending them is up to the owner."""
    # It finds no pipe by its path, so it is asked for all that this account's programs have open.
    try:
        opened = subprocess.run(
            ["/usr/sbin/lsof", "-nPw", "-u", str(os.getuid()), "-F", "pn"],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=30,
        ).stdout.decode(errors="replace").splitlines()
        pid, seen, name = None, set(), "n" + os.path.join(os.path.realpath(root), "alive")
        for line in opened:
            if line.startswith("p"):
                pid = line[1:]
            elif line == name:
                seen.add(pid)
        if not seen:
            return {}
        found = subprocess.run(
            ["/bin/ps", "-ww", "-o", "pid=,command=", "-p", ",".join(sorted(seen))],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        ).stdout.decode(errors="replace").splitlines()
    except (OSError, subprocess.TimeoutExpired):
        return {}
    return {"processes": [{"pid": int(pid), "command": command} for pid, command in (line.split(None, 1) for line in found)]}


def listed(state):
    return {"slots": [about(number, entry, state) for number, entry in slots.read(state).items()]}


def why_not():
    """Why a copy couldn't be kept apart here, or None."""
    try:
        own.check()
    except own.Cannot as why:
        return str(why)
    return walls.why_none()


def start(plan, state, walled=True):
    """Starts a copy and waits until it can be used, or says `busy` when no slot is free. `plan` gives
    the plan for the root and the slot's number it is called with. Only stand-ins run without walls."""
    why = why_not()
    if why is not None:
        return {"state": CANNOT, "why": "a copy can't be kept apart from the rest here: " + why}
    try:
        number, entry, held = slots.reserve(state)
    except slots.Busy as busy:
        return {"state": "busy", "slots": [about(number, it, state) for number, it in busy.taken.items()]}
    copy, root = entry["copy"], entry["root"]
    try:
        with open(os.path.join(root, "plan.json"), "x", encoding="utf-8") as file:
            json.dump({**plan(root, number), "walled": walled}, file)
        with open(os.path.join(root, "supervisor.log"), "xb") as log:
            supervisor = subprocess.Popen(
                [
                    walls.PYTHON, "-I", "-B", os.path.join(HERE, "own.py"),
                    sys.executable, "-I", "-B", os.path.join(HERE, "supervisor.py"),
                    root, slots.path(state, number), str(held),
                ],
                env={name: os.environ[name] for name in KNOWN if name in os.environ},
                stdin=subprocess.DEVNULL, stdout=log, stderr=log, pass_fds=(held,), start_new_session=True,
            )
    except BaseException:
        os.close(held)
        recover(copy, state)
        raise
    os.close(held)
    while True:
        is_gone = supervisor.poll() is not None
        found = slots.find(state, copy)
        said = ask(found[1], "ready") if found is not None else None
        if said is not None and said.get("state") == "ready":
            return {"state": "ready", "copy": copy, "root": root}
        if said is not None or is_gone:
            break
        time.sleep(POLL)
    # One that ends before it has started anything may be gone before it answers.
    why = (said or {}).get("why") or last_words(root) or "its supervisor ended by itself"
    ended = wait_for_end(copy, state)
    found = slots.find(state, copy)
    if ended["state"] == "kept" and found is not None and found[1]["core"] is slots.NO_CORE:
        # It went before there was a keeper, and nothing but this knows of the root.
        ended = recover(copy, state)
    if "why" in ended:
        why += "; " + ended["why"]
    return {**ended, "why": why}


def last_words(root):
    """Why a supervisor said that it ends, if it did."""
    with contextlib.suppress(OSError):
        with open(os.path.join(root, "supervisor.log"), encoding="utf-8") as file:
            for line in file:
                if line.startswith(ENDS_SAYS):
                    return line[len(ENDS_SAYS):].strip()
    return None


def wait_for_end(copy, state):
    """Waits until the keeper is done with a copy. `kept` when it couldn't prove the end."""
    end = time.monotonic() + ENDS
    while True:
        found = slots.find(state, copy)
        if found is None:
            return {"state": "ended", "copy": copy}
        entry = found[1]
        if not slots.is_held(state, copy):
            # The keeper lets go only after it has cleared the slot, if it could.
            if slots.find(state, copy) is None:
                return {"state": "ended", "copy": copy}
            said = {"state": "kept", "copy": copy, "root": entry["root"]}
            return {**said, **why_kept(entry), "by_hand": by_hand(copy)}
        if time.monotonic() >= end:
            return {"state": "ending", "copy": copy, "root": entry["root"]}
        time.sleep(POLL)


def stop(copy, state):
    """Ends a copy, and waits until it has. One that isn't there has ended."""
    found = slots.find(state, copy)
    if found is None:
        return {"state": "ended", "copy": copy}
    if is_its_root(found[1]):
        ask(found[1], "stop", 10)
    return wait_for_end(copy, state)


def recover(copy, state):
    """Frees the slot of a copy nobody looks after any more, if its end can be proved."""
    root = slots.root_of(copy)

    def kept(why, **more):
        return {"state": "kept", "copy": copy, "root": root, "why": why, **more}

    try:
        held = slots.hold(state, copy)
    except LookupError:
        return {"state": "ended", "copy": copy}
    if held is None:
        return kept("somebody still looks after it")
    try:
        # Read only now: until it let go, whoever had it before could change it.
        found = slots.find(state, copy)
        if found is None:
            return {"state": "ended", "copy": copy}
        number, entry = found
        slot, core = slots.path(state, number), entry["core"]
        if not os.path.lexists(root):
            if uses(root):
                return kept("its folder is gone, but a process still uses it")
            slots.clear(slot, copy)
            return {"state": "ended", "copy": copy}
        if not is_its_root(entry):
            return kept("another folder is in its place")
        if core == slots.STARTING:
            return kept("its herdr-core may run, and nobody knows its ID; SPEC.md has the steps by hand")
        session = "c" + copy
        at = os.path.join(root, "run", "herdr-core", session + ".sock")
        library = os.path.join(TOOLS, "herdr-core-lane.sh")
        # Nothing restarts the core by now, so it needn't be given long to answer.
        own = json.dumps({"slot": slot, "copy": copy, "back": 5})
        last = keeper.Keeper(library, os.getppid(), root, session, at, "", "", own)
        last.prepare()
        # It is noted before anything is started.
        if entry["alive"] is not None or core is not slots.NO_CORE:
            try:
                alive = keeper.open_alive(root, entry["alive"] or ())
            except ConnectionError as why:
                return kept("nobody can tell whether its programs still run: %s" % why)
            try:
                has_ended = last.ended(alive)
            finally:
                os.close(alive)
            if not has_ended:
                return kept("a program of its still runs; end it first", **still_running(root))
        last.pin, last.started = core, core is not slots.NO_CORE
        if last.clean_up() == 0:
            return {"state": "ended", "copy": copy}
        return kept("; ".join(last.keep))
    finally:
        os.close(held)


def uses(root):
    """Whether a process of this account has `root` in its command or its environment, as all of a
    copy's have."""
    seen = subprocess.run(["/bin/ps", "-axEww", "-o", "command="], stdout=subprocess.PIPE, check=True)
    return root.encode() in seen.stdout


def main(args):
    state = slots.folder()
    if args == ["list"]:
        said = listed(state)
    elif len(args) == 2 and args[0] in ("stop", "recover") and slots.is_copy(args[1]):
        said = {"stop": stop, "recover": recover}[args[0]](args[1], state)
    else:
        sys.exit(__doc__)
    print(json.dumps(said, indent=2))
    return exit_code(said)


def exit_code(said):
    return {"ended": 0, "ready": 0, CANNOT: 75}.get(said.get("state", "ended"), 1)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
