#!@PYTHON@ -I
"""A stand-in for `hc` and its core, for the tests of the keeper and of tools/app-copy.

A test copies it into a folder of its own. `hc server start` is all it knows as `hc`. The core is a
detached process that holds the session's socket, as launchd's is: no signal to its starter reaches it.
It answers `server.status` and `server.stop`, one JSON object a line. Files beside the script steer it:
start-delay (seconds before the core is up), next-id (the id it gives), mute (it answers nothing).
calls.log has a line for each start and stop, with the socket, and each core's process.
"""
import json
import os
import socket
import subprocess
import sys
import threading
import time

here = os.path.dirname(os.path.abspath(__file__))
path = os.path.join(os.environ["XDG_RUNTIME_DIR"], "herdr-core", os.environ["HC_SESSION"] + ".sock")


def read(name, default=""):
    try:
        with open(os.path.join(here, name)) as file:
            return file.read().strip()
    except FileNotFoundError:
        return default


def log(text):
    with open(os.path.join(here, "calls.log"), "a") as file:
        file.write(text + "\n")


def serve(client):
    with client, client.makefile("rw") as both:
        for line in both:
            call = json.loads(line)
            if os.path.exists(os.path.join(here, "mute")):
                continue
            stops = call["method"] == "server.stop"
            if stops:
                log("stop " + path)
                os.unlink(path)
                result = {"stopped": True}
            else:
                result = {"core": {"id": read("next-id", "a" * 32), "name": "stand-in"}, "pid": os.getpid()}
            both.write(json.dumps({"jsonrpc": "2.0", "id": call["id"], "result": result}) + "\n")
            both.flush()
            if stops:
                os._exit(0)


def core():
    os.makedirs(os.path.dirname(path), exist_ok=True)
    listener = socket.socket(socket.AF_UNIX)
    if os.path.lexists(path):
        os.unlink(path)  # One that crashed before.
    listener.bind(path)
    listener.listen()
    while True:
        client, _ = listener.accept()
        threading.Thread(target=serve, args=(client,), daemon=True).start()


def start():
    log("start " + path)
    child = subprocess.Popen(
        [sys.executable, "-I", os.path.abspath(__file__), "core"], start_new_session=True,
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    log("core %d" % child.pid)
    time.sleep(float(read("start-delay", "0")))
    while not os.path.exists(path):
        time.sleep(0.02)
    print("{}")


if sys.argv[1:] == ["core"]:
    core()
elif sys.argv[1:3] == ["server", "start"]:
    start()
else:
    log("other %s" % " ".join(sys.argv[1:]))
    sys.exit("the stand-in doesn't know this")
