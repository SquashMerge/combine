"""Takes a copy's device away once the copy has ended, whatever way it did.

    python3 -I -B remover.py ROOT SLOT-FILE HELD

The supervisor starts this before there is a device. Its standard input ends when the supervisor does, also when
that is killed. Then it waits for the calls of `simctl` that were under way, which hold ROOT/alive, shuts the
device down, deletes it, removes ROOT and clears the slot. `phone_copy.py recover` does the same where this one
was killed too.

It deletes what is in the copy's own device set, ROOT/devices, where only the copy makes devices. It asks for no
other set, so a device that somebody else has is out of its reach, also one with the same name.
"""

import contextlib
import json
import os
import signal
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.dirname(HERE)
sys.path[:0] = [HERE, os.path.join(TOOLS, "app-copy"), os.path.join(TOOLS, "herdr-core-keeper")]

import keeper  # noqa: E402
import sim  # noqa: E402
import slots  # noqa: E402

SAYS = "remover: "
WAITS = SAYS + "a call of simctl still runs; the device goes and the slot is free once it is over"
CALLS = 90  # seconds for the calls under way, once the supervisor is gone, before it says so
SHUTDOWN, DELETE = 90, 90


class Kept(Exception):
    """Its end can't be proved, so the slot stays."""


def has_ended(alive, limit):
    """Whether the last of those that hold the pipe is gone."""
    def is_over():
        try:
            return os.read(alive, 64) == b""
        except BlockingIOError:
            return False

    return sim.until(is_over, limit)


def shut_down(simctl, device):
    try:
        sim.ask(simctl, "shutdown", device, limit=SHUTDOWN)
    except sim.Failed as why:
        # It may have been going down already. The list decides.
        print(SAYS + str(why), flush=True)


def is_named(*texts):
    """Whether another process has one of these in its command, as all of a device have its ID and its set."""
    seen = subprocess.run(["/bin/ps", "-axww", "-o", "pid=,command="], stdout=subprocess.PIPE, check=True).stdout.decode(errors="replace")
    others = (line for line in seen.splitlines() if line.split()[0] != str(os.getpid()))
    return any(text in line for line in others for text in texts)


def remove_devices(simctl, entry):
    """Leaves nothing of what is in the set of this reservation."""
    folder = sim.set_of(entry["root"])
    try:
        is_empty = not os.listdir(folder)
    except FileNotFoundError:
        # `simctl` reaches no device without its set, but what runs of one goes on.
        if is_named(entry["root"], *filter(None, [entry["device_id"]])):
            raise Kept("the folder of its device is gone, but a process of it still runs") from None
        is_empty = True
    simctl = sim.in_set(simctl, entry["root"])
    there = {} if is_empty else sim.devices(simctl)
    for device, (_, state) in there.items():
        if not sim.is_id(device):
            raise Kept("%r is no device's full ID" % device)
        if state != "Shutdown":
            shut_down(simctl, device)
            if not sim.until(lambda device=device: sim.devices(simctl).get(device, (None, "Shutdown"))[1] == "Shutdown", SHUTDOWN):
                raise Kept("the device %s doesn't shut down" % device)
        sim.ask(simctl, "delete", device, limit=DELETE)
        if not sim.until(lambda device=device: not os.path.lexists(os.path.join(folder, device)), DELETE):
            raise Kept("the device's folder is still there: %s" % os.path.join(folder, device))
    if there and (left := sim.devices(simctl)):
        raise Kept("there is still a device: %s" % ", ".join(left))
    # `simctl delete` leaves these. The slot has the ID for when the device went in an earlier try.
    for device in filter(sim.is_id, {*there, entry["device_id"]}):
        logs = os.path.join(os.path.expanduser(sim.LOGS), device)
        if os.path.isdir(logs) and not os.path.islink(logs) and not keeper.remove(logs, keeper.identity(logs)):
            raise Kept("the device's logs are still there: %s" % logs)


def clean_up(simctl, slot, entry):
    """Why the slot stays, or None when all is gone."""
    root = entry["root"]
    noted = (entry["device"], entry["inode"])
    if os.path.lexists(root) and not keeper.is_same(root, noted):
        return "another folder is in the place of %s" % root
    its_set = sim.set_of(root)
    # The supervisor may have been killed before it noted the folder. There is no device yet then.
    is_new = entry["set"] is None and os.path.isdir(its_set) and not os.path.islink(its_set) and not os.listdir(its_set)
    if os.path.lexists(its_set) and not is_new and not keeper.is_same(its_set, entry["set"] or ()):
        return "another folder is in the place of %s" % its_set
    try:
        remove_devices(simctl, entry)
    except (Kept, sim.Failed) as why:
        return str(why)
    if not keeper.remove(root, noted):
        return "%s could not be removed" % root
    slots.clear(slot, entry["copy"])
    return None


def main(root, slot, _held):
    os.setsid()
    # Handlers rather than SIG_IGN, which `simctl` would inherit.
    for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(number, lambda *_: None)
    os.chdir("/")
    with open(os.path.join(root, "plan.json"), encoding="utf-8") as file:
        plan = json.load(file)
    state, copy = os.path.dirname(slot), root.rsplit(".", 1)[1]
    _, entry = slots.find(state, copy)
    alive = keeper.open_alive(root, entry["alive"])
    print(SAYS + "ready", flush=True)
    while os.read(0, 64):
        pass
    limit = plan.get("limits", {}).get("calls", CALLS)
    if not has_ended(alive, limit):
        print(WAITS, flush=True)
        # One that waits for the device to do something may end with it.
        with contextlib.suppress(sim.Failed):
            simctl = sim.in_set(plan["simctl"], root)
            for device, (_, now) in sim.devices(simctl).items():
                if now != "Shutdown":
                    shut_down(simctl, device)
        while not has_ended(alive, limit):
            pass
    # Read again: the ID came after this one.
    _, entry = slots.find(state, copy)
    why = clean_up(plan["simctl"], slot, entry)
    if why is not None:
        print(SAYS + why, flush=True)
    return int(why is not None)


if __name__ == "__main__":
    try:
        sys.exit(main(*sys.argv[1:]))
    except (OSError, ConnectionError, subprocess.SubprocessError, TypeError) as error:
        sys.exit(SAYS + str(error))
