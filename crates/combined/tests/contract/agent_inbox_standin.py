"""A stand-in for an agent, for the herdr-core lane. It runs no agent.

It writes its pid to `ctl/pid` and appends anything typed into its terminal to `ctl/typed`.
With `COMBINE_STANDIN_HOME` set it is also a session with an inbox under that folder: it
listens on `inbox.sock` there, writes the session file for its own pid under
`.claude/sessions/`, reports `app=claude-code`, and appends what a connection sends to
`ctl/received`. It exits when its terminal closes or its control directory is removed, and it
sends no signals.
"""
import errno
import json
import os
import select
import socket
import sys
import tty


def write_file(path, data):
    staged = path + ".tmp"
    with open(staged, "wb") as handle:
        handle.write(data)
    os.rename(staged, path)


def listen(home):
    path = os.path.join(home, "inbox.sock")
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(path)
    listener.listen(4)
    sessions = os.path.join(home, ".claude", "sessions")
    os.makedirs(sessions, mode=0o700, exist_ok=True)
    session = {"peerProtocol": 1, "pid": os.getpid(), "messagingSocketPath": path}
    write_file(os.path.join(sessions, "%d.json" % os.getpid()), json.dumps(session).encode())
    os.write(1, b"\x1b]7501;state=idle:app=claude-code\x07")
    return listener


def receive(listener, path):
    connection, _ = listener.accept()
    with connection:
        connection.settimeout(5)
        chunks = []
        while True:
            chunk = connection.recv(65536)
            if not chunk:
                break
            chunks.append(chunk)
    with open(path, "ab") as handle:
        handle.write(b"".join(chunks))


def main():
    ctl = os.environ["COMBINE_HC_CTL"]
    home = os.environ.get("COMBINE_STANDIN_HOME")
    tty.setraw(0)
    typed = os.open(os.path.join(ctl, "typed"), os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
    inputs = [0]
    listener = listen(home) if home else None
    if listener:
        inputs.append(listener)
    write_file(os.path.join(ctl, "pid"), str(os.getpid()).encode())
    while os.path.isdir(ctl):
        readable, _, _ = select.select(inputs, [], [], 1.0)
        if 0 in readable:
            try:
                data = os.read(0, 65536)
            except OSError as error:
                if error.errno == errno.EIO:
                    return
                raise
            if not data:
                return
            os.write(typed, data)
        if listener in readable:
            receive(listener, os.path.join(ctl, "received"))


try:
    main()
except FileNotFoundError:
    sys.exit(0)
