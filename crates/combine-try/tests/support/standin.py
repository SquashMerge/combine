"""Stands in for Apple's programs in life.rs: phones in a file of their device set, and nothing of a simulator.

    standin.py FOLDER PROGRAM [ARG...]

FOLDER has `calls`, what each call was given, and what a test wants: `<command>-fails`, `<command>-hangs`,
`app-quits`, `app-quits-as-it-opens`, `app-stays`, `big-system`,
`launch-gives-no-answer` and `launch-gives-no-number` (the app runs all the same), `no-first-start`, `no-system`, `free` (KiB), and `all-end`, after which
nothing of it goes on.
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

FOLDER, PROGRAM, ARGS = sys.argv[1], sys.argv[2], sys.argv[3:]
LOGS = os.path.join(os.environ["HOME"], "Library/Logs/CoreSimulator")
APP = """
import json, os, sys, time
folder, devices, device, quits = sys.argv[1:5]
print("started with", *sys.argv[5:], flush=True)
while quits != "yes" and os.path.isdir(folder) and not os.path.exists(folder + "/all-end"):
    time.sleep(0.02)
    if quits == "stays":
        continue
    try:
        with open(devices) as file:
            if json.load(file).get(device) != ["Booted", os.getpid()]:
                break
    except FileNotFoundError:
        break
"""


def wants(what):
    return os.path.exists(os.path.join(FOLDER, what))


def kind(name, family="iPhone"):
    return {"name": name, "identifier": "kind." + name.replace(" ", "-"), "bundlePath": "/none", "productFamily": family}


RUNTIMES = [
    {"identifier": "ios.26", "name": "iOS 26.4", "version": "26.4", "platform": "iOS", "isAvailable": True,
     "supportedDeviceTypes": [kind("iPhone 12"), kind("iPhone 17")]},
    {"identifier": "ios.27", "name": "iOS 27.3", "version": "27.3", "platform": "iOS", "isAvailable": True,
     "supportedDeviceTypes": [kind("iPhone 17"), kind("iPhone 18 Pro"), kind("iPad Air", "iPad")]},
]


@contextlib.contextmanager
def phones(folder):
    """Each phone of a set: its state and the process of its app."""
    with open(os.path.join(folder, "standin.lock"), "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        path = os.path.join(folder, "phones.json")
        there = {}
        with contextlib.suppress(FileNotFoundError), open(path, encoding="utf-8") as file:
            there = json.load(file)
        before = json.dumps(there)
        yield there
        if json.dumps(there) == before:
            return
        with open(path + ".new", "w", encoding="utf-8") as file:
            json.dump(there, file)
        os.replace(path + ".new", path)


def simctl(args):
    found = None
    if args[0] == "--set":
        found, args = args[1], args[2:]
    command, *args = args
    while wants(command + "-hangs") and not wants("all-end"):
        time.sleep(0.02)
    if wants(command + "-fails"):
        sys.exit("words of simctl")
    if command == "list" and args[-1] == "runtimes":
        print(json.dumps({"runtimes": [] if wants("no-system") else [{**it, "name": it["name"] + "x" * 1100000 * wants("big-system")} for it in RUNTIMES]}))
        return
    with phones(found) as there:
        if command == "list":
            print(json.dumps({"devices": {"ios.27": [{"udid": it, "name": "any", "state": state} for it, (state, _) in there.items()]}}))
        elif command == "create":
            it = str(uuid.uuid4()).upper()
            os.makedirs(os.path.join(found, it, "data/tmp"))
            os.makedirs(os.path.join(LOGS, it))
            there[it] = ["Shutdown", 0]
            print(it)
        elif command in ("boot", "shutdown"):
            if args[0] not in there:
                sys.exit("Invalid device")
            there[args[0]] = ["Booted" if command == "boot" else "Shutdown", 0]
        elif command == "delete":
            del there[args[0]]
            shutil.rmtree(os.path.join(found, args[0]))  # The logs stay, as they do with Apple's.
        elif command == "terminate":
            if not there[args[0]][1]:
                sys.exit("nothing runs")
            there[args[0]][1] = 0
        elif command == "launch":
            out, _, it, bundle, *given = args
            with open(os.path.join(found, it, "data") + out.partition("=")[2], "wb") as log:
                if wants("app-quits-as-it-opens"):
                    log.write(b"its last words")
                    sys.exit(3)
                app = subprocess.Popen(
                    [sys.executable, "-I", "-c", APP, FOLDER, os.path.join(found, "phones.json"), it, "yes" if wants("app-quits") else "stays" if wants("app-stays") else "no", *given],
                    stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True,
                )
            there[it][1] = app.pid
            if not wants("launch-gives-no-answer"):
                print("%s: %s" % (bundle, "any" if wants("launch-gives-no-number") else app.pid))
        elif command == "io":
            with open(args[-1], "w") as file:
                file.write("1206x2622")
    while command == "launch" and wants("launch-gives-no-answer") and not wants("all-end"):
        time.sleep(0.02)


def sips(args):
    if args[0] == "-g":
        with open(args[-1]) as file:
            wide, high = file.read().split("x")
        print("%s\n  pixelWidth: %s\n  pixelHeight: %s" % (args[-1], wide, high))
    else:
        at = args.index("--resampleHeightWidth")
        with open(args[-1], "w") as file:
            file.write("%sx%s" % (args[at + 2], args[at + 1]))


def main():
    with open(os.path.join(FOLDER, "calls"), "a", encoding="utf-8") as file:
        file.write(json.dumps({"program": PROGRAM, "args": ARGS, "env": dict(os.environ)}) + "\n")
    if PROGRAM == "xcode-select":
        print(os.path.join(FOLDER, "developer"))
    elif PROGRAM == "xcodebuild":
        if ARGS == ["-version"]:
            print("Xcode 27.3\nBuild version 27C47")
        elif wants("no-first-start"):
            sys.exit(69)
    elif PROGRAM == "df":
        free = 99000000
        with contextlib.suppress(FileNotFoundError), open(os.path.join(FOLDER, "free")) as file:
            free = int(file.read())
        print("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk1 999999999 1 %d 1%% /" % free)
    elif PROGRAM == "sips":
        sips(ARGS)
    elif PROGRAM == "xcrun" and ARGS[0] == "simctl":
        simctl(ARGS[1:])
    else:
        sys.exit("no stand-in for %s %s" % (PROGRAM, ARGS))


main()
