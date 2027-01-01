#!@PYTHON@ -I
"""A stand-in for `hc` and its core, for the tests of the keeper and of tools/app-copy.

A test copies it into a folder of its own. `hc server start` is all it knows as `hc`. The core is a
detached process that holds the session's socket, as launchd's is: no signal to its starter reaches it.
It answers `server.status`, `server.stop` and three calls about terminals, one JSON object a line, and stops only on a connection that
asked for its status before. Files beside the script steer it:
start-delay (seconds before the core is up), next-id (the id it gives), mute (it answers nothing), all-end (it ends).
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
RAN = []  # the names of its terminals, which are only noted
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
    # A keeper that asked on another connection may have asked another core.
    said_who = False
    with client, client.makefile("rw") as both:
        for line in both:
            call = json.loads(line)
            if os.path.exists(os.path.join(here, "mute")):
                continue
            stops = call["method"] == "server.stop"
            if stops and not said_who:
                log("other stop-without-status")
                continue
            said_who = True
            if stops:
                log("stop " + path)
                os.unlink(path)
                result = {"stopped": True}
            elif call["method"] == "terminal.run":
                if words := read("no-terminal", None):
                    error = {"code": -32000, "message": words, "data": {"kind": "spawn_failed", "detail": words}}
                    both.write(json.dumps({"jsonrpc": "2.0", "id": call["id"], "error": error}) + "\n")
                    both.flush()
                    continue
                log("terminal %s" % call["params"]["name"])
                RAN.append(call["params"]["name"])
                result = {}
            elif call["method"] == "terminal.list":
                result = {"terminals": [{"name": name, "address": "t1"} for name in RAN]}
            elif call["method"] == "terminal.read":
                result = {"text": "the screen of " + call["params"]["terminal"]}
                if kind := read("no-screen", None):
                    both.write(json.dumps({"jsonrpc": "2.0", "id": call["id"], "error": {"code": -32000, "message": kind, "data": {"kind": kind}}}) + "\n")
                    both.flush()
                    continue
            else:
                result = {"core": {"id": read("next-id", "a" * 32), "name": "stand-in"}, "pid": os.getpid()}
            both.write(json.dumps({"jsonrpc": "2.0", "id": call["id"], "result": result}) + "\n")
            both.flush()
            if stops:
                os._exit(0)


def is_over():
    """Whether the test said so, or its folder is gone. Any other error says nothing."""
    try:
        return "all-end" in os.listdir(here)
    except FileNotFoundError:
        return True
    except OSError:
        return False


def until_all_end():
    while not is_over():
        time.sleep(0.1)
    os._exit(0)


def core():
    threading.Thread(target=until_all_end, daemon=True).start()
    # Not the root: when that is gone already, this one came too late.
    for folder in (os.environ["XDG_RUNTIME_DIR"], os.path.dirname(path)):
        try:
            os.mkdir(folder)
        except FileExistsError:
            pass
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
        if is_over():
            sys.exit("the test is over")
        time.sleep(0.02)
    print("{}")


if sys.argv[1:] == ["core"]:
    core()
elif sys.argv[1:3] == ["server", "start"]:
    start()
else:
    log("other %s" % " ".join(sys.argv[1:]))
    sys.exit("the stand-in doesn't know this")
