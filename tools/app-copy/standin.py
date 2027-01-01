"""Stands in for the app or its daemon in the tests of a private copy.

    standin.py app|daemon FOLDER SOCKET

It notes its start and its end in FOLDER/calls.log, where the stand-in core notes its own. Files there
steer it: `<role>-dies` (it ends at once), `<role>-late` (it never makes its socket), `<role>-stays` (it
doesn't end when it is asked to). `page-text` has what its page shows, and `spaces` the folders it lists. With `draws` it writes a picture, which lacks the pages named there. `all-end` ends every one, whatever else is there: so a test needs to
kill nothing that it holds no handle of.
"""

import contextlib
import json
import os
import shutil
import signal
import socket
import sys
import threading
import time

role, folder, path = sys.argv[1:]


def has(name):
    return os.path.exists(os.path.join(folder, "%s-%s" % (role, name)))


def log(text):
    with open(os.path.join(folder, "calls.log"), "a", encoding="utf-8") as file:
        file.write(text + "\n")


def end(*_):
    if not has("stays"):
        log("%s-ends" % role)
        os._exit(0)


def is_over():
    """Whether the test said so, or its folder is gone. Any other error says nothing."""
    try:
        return "all-end" in os.listdir(folder)
    except FileNotFoundError:
        return True
    except OSError:
        return False


def until_all_end():
    while not is_over():
        time.sleep(0.1)
    os._exit(0)


def until_input_ends():
    while sys.stdin.buffer.read(64):
        pass
    end()


def serve(client):
    with client:
        call = json.loads(client.makefile("r").readline())
        if call["op"] == "crash":
            os._exit(9)
        if call["op"] == "read":
            with contextlib.suppress(FileNotFoundError), open(os.path.join(folder, "page-text"), encoding="utf-8") as file:
                answer = {"view": {"text": file.read(), "title": "Combine"}, "errors": [], "console": []}
                client.sendall(json.dumps(answer).encode() + b"\n")
                return
        if call["op"] == "picture":
            with contextlib.suppress(FileNotFoundError), open(os.path.join(folder, "draws"), encoding="utf-8") as file:
                pictures = os.path.join(os.path.dirname(path), "pictures")
                os.makedirs(pictures, exist_ok=True)
                with open(os.path.join(pictures, "%d.jpg" % call["name"]), "w", encoding="utf-8") as picture:
                    picture.write("number %d" % call["name"])
                client.sendall(json.dumps({"width": 8, "height": 6, "missing": file.read().split()}).encode() + b"\n")
                return
        if call["op"] == "lists":
            with contextlib.suppress(FileNotFoundError), open(os.path.join(folder, "spaces"), encoding="utf-8") as file:
                client.sendall(json.dumps({"listed": call["space"] in file.read().splitlines()}).encode() + b"\n")
                return
        log("call-begins")
        seconds = call.get("seconds", 0)
        with contextlib.suppress(FileNotFoundError), open(os.path.join(folder, "step-takes"), encoding="utf-8") as file:
            seconds = float(file.read())
        time.sleep(seconds)
        log("call-ends")
        client.sendall(json.dumps({"echo": call}).encode() + b"\n")


if "COPY_DECOY" in os.environ:
    # It has no page that could ask for that port. The test gives the report of one.
    shutil.copyfile(os.path.join(folder, "page-tries"), os.path.join(os.environ["COPY_ROOT"], "decoy.json"))
    sys.exit()
log("%s %d" % (role, os.getpid()))
threading.Thread(target=until_all_end, daemon=True).start()
if has("dies"):
    sys.exit(3)
if role == "app":
    # As the real one does: held to its end, and passed on to nobody.
    os.set_inheritable(int(os.environ["COPY_ALIVE"]), False)
    threading.Thread(target=until_input_ends, daemon=True).start()
else:
    signal.signal(signal.SIGTERM, end)
if has("late"):
    while True:
        time.sleep(1)
listener = socket.socket(socket.AF_UNIX)
# It is there only once it listens, or the first call could come too soon.
listener.bind(path + ".new")
listener.listen()
os.rename(path + ".new", path)
print("ready", flush=True)
while True:
    threading.Thread(target=serve, args=(listener.accept()[0],), daemon=True).start()
