"""Stands in for Apple's `simctl` in test_phone_copy.py: devices in a file, and nothing of the simulator.

    standin_simctl.py FOLDER COMMAND [ARG...]

FOLDER has `devices.json`, `calls`, the screen as `screen.jpg`, and what a test wants: `<command>-fails` and
`<command>-hangs`, `app-quits`, `app-quits-as-it-opens`, and `all-end`, after which nothing of it goes on.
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
folder, device, quits = sys.argv[1:4]
print("started with", *sys.argv[4:], flush=True)
while quits == "no" and not os.path.exists(folder + "/all-end"):
    with open(folder + "/devices.json") as file:
        if json.load(file).get(device, [0, 0])[1] != "Booted":
            break
    time.sleep(0.05)
"""


@contextlib.contextmanager
def devices(folder):
    with open(os.path.join(folder, "lock"), "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        path = os.path.join(folder, "devices.json")
        with open(path, encoding="utf-8") as file:
            there = json.load(file)
        yield there
        with open(path + ".new", "w", encoding="utf-8") as file:
            json.dump(there, file)
        os.replace(path + ".new", path)


def home(device):
    return [os.path.expanduser("~/Library/%s/%s" % (part, device)) for part in ("Developer/CoreSimulator/Devices", "Logs/CoreSimulator")]


def main(folder, command, *args):
    def wants(what):
        return os.path.exists(os.path.join(folder, what))

    with open(os.path.join(folder, "calls"), "a", encoding="utf-8") as file:
        file.write(json.dumps([command, *args]) + "\n")
    while wants(command + "-hangs") and not wants("all-end"):
        time.sleep(0.05)
    if wants(command + "-fails"):
        sys.exit("words of simctl")
    if command == "list":
        with devices(folder) as there:
            found = [{"udid": device, "name": name, "state": state} for device, (name, state) in there.items()]
        print(json.dumps({"devices": {"ios.27": found}} if args[-1] == "devices" else {"runtimes": [RUNTIME]}))
    elif command == "create":
        device = str(uuid.uuid4()).upper()
        for path in home(device):
            os.makedirs(path)
        with devices(folder) as there:
            there[device] = [args[0], "Shutdown"]
        print(device)
    elif command in ("boot", "shutdown"):
        with devices(folder) as there:
            there[args[0]][1] = "Booted" if command == "boot" else "Shutdown"
    elif command == "delete":
        with devices(folder) as there:
            del there[args[0]]
        shutil.rmtree(home(args[0])[0])  # The logs stay, as they do with Apple's.
    elif command == "launch":
        out, _, device, bundle, *given = args
        quits = "yes" if wants("app-quits") else "no"
        log = home(device)[0] + "/data" + out.partition("=")[2]  # as Apple's does with what is in /tmp
        os.makedirs(os.path.dirname(log), exist_ok=True)
        if wants("app-quits-as-it-opens"):
            Path(log).write_text("its last words")
            sys.exit(3)
        with open(log, "wb") as log:
            app = subprocess.Popen([sys.executable, "-I", "-c", APP, folder, device, quits, *given], stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        print("%s: %d" % (bundle, app.pid))
    elif command == "io":
        shutil.copy(os.path.join(folder, "screen.jpg"), args[-1])


if __name__ == "__main__":
    main(*sys.argv[1:])
