"""Uses a terminal through a combined socket: terminal.py <socket> <folder or terminal> [protocol] [command].

It does what the app does: New space in the folder, which starts a shell, or the terminal that is
there, as hc:t1; then attach, type, and read what the shell printed. The command is typed first.
The wire's encoding is tools/latency/echo_latency.py's, and so is the protocol number, unless an
older daemon needs another.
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


def main(path, place, protocol=wire.PROTOCOL_VERSION, command="true"):
    daemon = Daemon(path)
    daemon.send(type="hello", protocol_version=int(protocol))
    host = daemon.read("welcome")["host_id"]
    daemon.send(type="watch_terminals", request=1)
    instance = daemon.read("terminals")["backend"]["instance"]
    terminal = place
    if not place.startswith("hc:"):
        create = {"type": "create", "folder": place, "name": "First"}
        daemon.send(type="space_management", request=2, host_id=host, instance=instance, op=create)
        result = daemon.read("space_management_result")["result"]
        if result["type"] != "created":
            sys.exit(f"terminal: no space: {result}")
        terminal = result["terminal"]
    options = {"cols": 80, "rows": 24, "display": wire.DISPLAY, "observe": False, "history": 0}
    daemon.send(type="attach", request=3, terminal=terminal, options=options)
    attachment = daemon.read("attached")["attachment"]
    daemon.read("started")
    daemon.send(type="request_ownership", attachment=attachment)
    # Not what was typed, which a terminal shows too, but what the shell made of it.
    # A number of this run's own, since an old terminal still shows what was printed before.
    number = time.time_ns() // 1000 % 1000000
    answer = f"combine-{number * 7}-works".encode()
    typed = f"{command}; echo combine-$(({number}*7))-works\r"
    daemon.socket.sendall(wire.encode_input(attachment, typed.encode()))
    seen = b""
    while answer not in seen:
        message = daemon.read("data")
        seen += message["bytes"]
        daemon.send(type="ack", cursor=message["cursor"])
    print(f"{terminal}: the shell answered")


if __name__ == "__main__":
    main(*sys.argv[1:])
