"""noVNC and the way to the desktop's VNC server: python3 door.py PORT TARGET:PORT

On the usual network Docker's host and neighbours may reach a container at its own address too. What came
through the published port comes from the network's gateway; anything else is closed unanswered. OrbStack also
gives each container a name, whose visitors come from the gateway as well. They get a 403 unless they send
another host name, so for programs on this machine the password is what holds.
"""
import socket
import struct
import sys

from websockify.websocketproxy import ProxyRequestHandler, WebSocketProxy


def gateway():
    for line in open("/proc/net/route").readlines()[1:]:
        field = line.split()
        if field[1] == "00000000":
            return socket.inet_ntoa(struct.pack("<L", int(field[2], 16)))
    sys.exit("door: no gateway")


class Visitor(ProxyRequestHandler):
    def parse_request(self):
        if not super().parse_request():
            return False
        if self.headers.get("Host") not in (f"127.0.0.1:{port}", f"localhost:{port}"):
            self.send_error(403)
            return False
        return True


class Door(WebSocketProxy):
    def do_handshake(self, sock, address):
        if address[0] != ALLOWED:
            raise self.EClose(f"door: closed to {address[0]}")
        return super().do_handshake(sock, address)


ALLOWED = gateway()
port, target = sys.argv[1:]
host, target_port = target.split(":")
# Its own address on the usual network, so the desktop's network finds no listener.
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
    probe.connect((ALLOWED, 9))
    own = probe.getsockname()[0]
Door(Visitor, listen_host=own, listen_port=int(port), target_host=host, target_port=int(target_port), web="/usr/share/novnc", verbose=True).start_server()
