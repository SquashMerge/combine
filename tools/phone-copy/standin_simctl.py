"""Stands in for Apple's `simctl` in test_phone_copy.py: devices in a file, and nothing of the simulator.

    standin_simctl.py FOLDER [--set SET] COMMAND [ARG...]

FOLDER has `devices.json` with the devices of each set ("" is the one of Xcode), `calls`, the screen as `screen.jpg`,
and what a test wants: `<command>-fails`, `<command>-hangs` and, for a call that hangs already, `<command>-hangs-on`,
`create-fails-late`, `app-quits`,
`app-quits-as-it-opens`, `app-talks`, `no-runtime`, and `all-end`, after which nothing of it goes on.
"""

import contextlib
import fcntl
import json
import os
import shutil
import subprocess
import sys
import time
import uuid
from pathlib import Path

KIND = {"name": "iPhone 17", "identifier": "kind.iphone-17", "bundlePath": "/none"}
RUNTIME = {"identifier": "ios.27", "version": "27.3", "platform": "iOS", "isAvailable": True, "supportedDeviceTypes": [KIND]}
APP = """
import json, os, sys, time
folder, its_set, device, quits = sys.argv[1:5]
print("started with", *sys.argv[5:], flush=True)
if os.path.exists(folder + "/app-talks"):
    print("x" * (3 << 20), "its last words", flush=True)
while quits == "no" and not os.path.exists(folder + "/all-end"):
    with open(folder + "/devices.json") as file:
        if json.load(file).get(its_set, {}).get(device, [0, 0])[1] != "Booted":
            break
    time.sleep(0.05)
"""


@contextlib.contextmanager
def devices(folder, its_set):
    with open(os.path.join(folder, "lock"), "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        path = os.path.join(folder, "devices.json")
        with open(path, encoding="utf-8") as file:
            there = json.load(file)
        yield there.setdefault(its_set, {})
        with open(path + ".new", "w", encoding="utf-8") as file:
            json.dump(there, file)
        os.replace(path + ".new", path)


def home(its_set, device):
    return [os.path.join(its_set, device), os.path.expanduser("~/Library/Logs/CoreSimulator/" + device)]


def main(folder, *args):
    its_set = ""
    if args[0] == "--set":
        its_set, args = args[1], args[2:]
    command, *args = args

    def wants(what):
        return os.path.exists(os.path.join(folder, what))

    with open(os.path.join(folder, "calls"), "a", encoding="utf-8") as file:
        file.write(json.dumps([its_set, command, *args]) + "\n")
    hangs = wants(command + "-hangs")
    while hangs and (wants(command + "-hangs") or wants(command + "-hangs-on")) and not wants("all-end"):
        time.sleep(0.05)
    if wants(command + "-fails"):
        sys.exit("words of simctl")
    if its_set and not os.path.isdir(its_set):
        sys.exit("Provided set path does not exist: " + its_set)
    if command == "list":
        with devices(folder, its_set) as there:
            found = [{"udid": device, "name": name, "state": state} for device, (name, state) in there.items()]
        print(json.dumps({"devices": {"ios.27": found}} if args[-1] == "devices" else {"runtimes": [] if wants("no-runtime") else [RUNTIME]}))
    elif command == "create":
        device = str(uuid.uuid4()).upper()
        for path in home(its_set, device):
            os.makedirs(path)
        with devices(folder, its_set) as there:
            there[device] = [args[0], "Shutdown"]
        if wants("create-fails-late"):
            sys.exit("words of simctl")
        print(device)
    elif command in ("boot", "shutdown"):
        with devices(folder, its_set) as there:
            there[args[0]][1] = "Booted" if command == "boot" else "Shutdown"
    elif command == "delete":
        with devices(folder, its_set) as there:
            del there[args[0]]
        shutil.rmtree(home(its_set, args[0])[0])  # The logs stay, as they do with Apple's.
    elif command == "launch":
        out, _, device, bundle, *given = args
        quits = "yes" if wants("app-quits") else "no"
        log = home(its_set, device)[0] + "/data" + out.partition("=")[2]  # as Apple's does with what is in /tmp
        os.makedirs(os.path.dirname(log), exist_ok=True)
        if wants("app-quits-as-it-opens"):
            Path(log).write_text("its last words")
            sys.exit(3)
        with open(log, "wb") as log:
            app = subprocess.Popen([sys.executable, "-I", "-c", APP, folder, its_set, device, quits, *given], stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        print("%s: %d" % (bundle, app.pid))
    elif command == "io":
        shutil.copy(os.path.join(folder, "screen.jpg"), args[-1])


if __name__ == "__main__":
    main(*sys.argv[1:])
