"""Uses a terminal of a new Mac through its combined socket: terminal.py <socket> <terminal>.

The terminal runs a shell (`hc run --bg`). This does what the app does with it: it waits until the
daemon lists it, starts a second shell in its space, attaches to that, types, and reads what the
shell printed.
The wire's encoding and its protocol number are tools/latency/echo_latency.py's.
"""

from pathlib import Path
import socket
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "latency"))
import echo_latency as wire

LIMIT_S = 30


class Daemon:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(LIMIT_S)
        self.socket.connect(path)
        self.frames = wire.FrameDecoder()

    def send(self, **message):
        self.socket.sendall(wire.encode_control(message))

    def read(self, wanted):
        """The next message of the type `wanted`. An error, or none in time, ends the program."""
        end = time.monotonic() + LIMIT_S
        while time.monotonic() < end:
            frame = self.frames.next_frame()
            if frame is None:
                data = self.socket.recv(65536)
                if not data:
                    sys.exit("terminal: the daemon closed the connection")
                self.frames.feed(data)
                continue
            message = wire.parse_daemon_frame(*frame)
            if message["type"] == wanted:
                return message
            if message["type"] in ("error", "gap", "lost", "closed"):
                sys.exit(f"terminal: waiting for {wanted}: {message}")
        sys.exit(f"terminal: no {wanted} within {LIMIT_S} s")


def main(path, first):
    daemon = Daemon(path)
    daemon.send(type="hello", protocol_version=wire.PROTOCOL_VERSION)
    daemon.read("welcome")
    daemon.send(type="watch_terminals", request=1)
    spaces = []
    while not spaces:
        listed = daemon.read("terminals")["spaces"]
        spaces = [space["id"] for space in listed if f"hc:{first}" in space["terminals"]]
    daemon.send(type="spawn_terminal", request=2, space=spaces[0], source={"type": "shell"})
    terminal = daemon.read("spawned")["terminal"]
    options = {"cols": 80, "rows": 24, "display": wire.DISPLAY, "observe": False, "history": 0}
    daemon.send(type="attach", request=3, terminal=terminal, options=options)
    attachment = daemon.read("attached")["attachment"]
    daemon.read("started")
    daemon.send(type="request_ownership", attachment=attachment)
    # Not what was typed, which a terminal shows too, but what the shell made of it.
    daemon.socket.sendall(wire.encode_input(attachment, b"echo combine-$((6*7))-works\r"))
    seen = b""
    while b"combine-42-works" not in seen:
        message = daemon.read("data")
        seen += message["bytes"]
        daemon.send(type="ack", cursor=message["cursor"])
    print(f"{terminal}: the shell answered")


if __name__ == "__main__":
    main(*sys.argv[1:])
