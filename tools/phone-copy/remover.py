"""Takes a copy's device away once the copy has ended, whatever way it did.

    python3 -I -B remover.py ROOT SLOT-FILE HELD

The supervisor starts this before there is a device. Its standard input ends when the supervisor does, also when
that is killed. Then it waits for the calls of `simctl` that were under way, which hold ROOT/alive, shuts the
device down, deletes it, removes ROOT and clears the slot. `phone_copy.py recover` does the same where this one
was killed too.

It deletes one device by its full ID: the one the slot names, and only while that still has the name that the
tool gave it, `combine-<COPY>`. The slot says `making` before `simctl create` is called. Where the ID was never
noted, the name tells: it has the copy's random name in it, and there must be exactly one.
"""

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

MAKING = "making"
SAYS = "remover: "
CALLS = 90  # seconds for the calls under way, once the supervisor is gone
SHUTDOWN, DELETE = 90, 90


class Kept(Exception):
    """Its end can't be proved, so the slot stays."""


def name_of(copy):
    return "combine-" + copy


def has_ended(alive, limit):
    """Whether the last of those that hold the pipe is gone."""
    def is_over():
        try:
            return os.read(alive, 64) == b""
        except BlockingIOError:
            return False

    return sim.until(is_over, limit)


def remove_device(simctl, entry):
    """Leaves nothing of the device of this reservation."""
    if entry["device_id"] is None:
        return
    name = name_of(entry["copy"])
    there = sim.devices(simctl)
    if entry["device_id"] == MAKING:
        named = [device for device, (its_name, _) in there.items() if its_name == name]
        if len(named) > 1:
            raise Kept("there are %d devices named %s" % (len(named), name))
        if not named:
            return
        device = named[0]
    else:
        device = entry["device_id"]
    if not sim.is_id(device):
        raise Kept("%r is no device's full ID" % device)
    if device in there:
        if there[device][0] != name:
            raise Kept("the device %s isn't named %s any more" % (device, name))
        if there[device][1] != "Shutdown":
            try:
                sim.ask(simctl, "shutdown", device, limit=SHUTDOWN)
            except sim.Failed as why:
                # It may have been going down already. The list decides.
                print(SAYS + str(why), flush=True)
            if not sim.until(lambda: sim.devices(simctl).get(device, (name, "Shutdown"))[1] == "Shutdown", SHUTDOWN):
                raise Kept("the device %s doesn't shut down" % device)
        sim.ask(simctl, "delete", device, limit=DELETE)
        if device in sim.devices(simctl):
            raise Kept("the device %s is still there" % device)
    folder = os.path.join(os.path.expanduser(sim.DEVICES), device)
    if not sim.until(lambda: not os.path.lexists(folder), DELETE):
        raise Kept("the device's folder is still there: %s" % folder)
    logs = os.path.join(os.path.expanduser(sim.LOGS), device)
    if os.path.isdir(logs) and not os.path.islink(logs) and not keeper.remove(logs, keeper.identity(logs)):
        raise Kept("the device's logs are still there: %s" % logs)


def clean_up(simctl, slot, entry):
    """Why the slot stays, or None when all is gone."""
    root = entry["root"]
    noted = (entry["device"], entry["inode"])
    if os.path.lexists(root) and not keeper.is_same(root, noted):
        return "another folder is in the place of %s" % root
    try:
        remove_device(simctl, entry)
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
    # Read again: the ID came after this one.
    if not has_ended(alive, limit):
        _, entry = slots.find(state, copy)
        if entry["device_id"] == MAKING:
            # It could still make one that nobody would know of.
            print(SAYS + "a call of simctl that makes the device still runs", flush=True)
            return 1
        print(SAYS + "a call of simctl still runs; it goes on without it", flush=True)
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
