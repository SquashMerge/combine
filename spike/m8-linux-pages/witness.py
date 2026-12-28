"""Stands for every place a page could reach. Notes each connection, name look-up and packet, and
hands the notes to the trial at /take on port 9999. It answers like a willing site: any path, any
origin, WebSockets, redirects at /redir?to=, downloads at /file. Every name leads here."""
import base64, hashlib, json, os, select, socket, ssl, struct, subprocess, sys, threading, time
from urllib.parse import parse_qs, urlsplit

ME = sys.argv[1]            # the address every name leads to
DNS = len(sys.argv) > 2     # only the outside one answers look-ups
CERT = "/spike/work/site.pem"
notes, lock = [], threading.Lock()


def note(**k):
    with lock:
        notes.append(k)


def first_line(data):
    return data.split(b"\r\n", 1)[0].decode("latin1")[:300]


def serve(c, port, outside):
    c.settimeout(10)
    k = {"port": port, "sni": None}
    try:
        try:
            peek = c.recv(3, socket.MSG_PEEK)
        except OSError:
            peek = b""
        if not peek:
            return note(kind="connect", **k)      # a bare connection, as preconnect makes
        if peek[:1] == b"\x16":
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain(CERT)
            ctx.set_alpn_protocols(["http/1.1"])
            ctx.sni_callback = lambda s, name, _: k.update(sni=name)
            try:
                c = ctx.wrap_socket(c, server_side=True)
            except (ssl.SSLError, OSError) as e:
                return note(kind="tls", error=str(e)[:80], **k)
            note(kind="tls", **k)
        while True:
            data = b""
            while b"\r\n\r\n" not in data:
                more = c.recv(65536)
                if not more:
                    if data:
                        note(kind="bytes", head=data[:60].decode("latin1"), **k)
                    return
                data += more
            head, rest = data.split(b"\r\n\r\n", 1)
            line = first_line(head)
            h = {a.lower(): b.strip() for a, _, b in (l.partition(":") for l in head.decode("latin1").split("\r\n")[1:])}
            n = int(h.get("content-length", 0))
            while len(rest) < n:
                rest += c.recv(65536)
            method, target = (line.split(" ") + ["", ""])[:2]
            if port == 9999:
                with lock:
                    out = json.dumps(notes).encode()
                    if target == "/take":
                        notes.clear()
                c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n" % len(out) + out)
                return
            note(kind="request", line=line, host=h.get("host"), ws="websocket" in h.get("upgrade", "").lower(),
                 body=len(rest), cookie=h.get("cookie"), **k)
            if "websocket" in h.get("upgrade", "").lower():
                acc = base64.b64encode(hashlib.sha1((h["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
                c.sendall(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {acc}\r\n\r\n".encode())
                c.sendall(b"\x81\x02hi")
                c.recv(1000)
                return
            u = urlsplit(target)
            q = parse_qs(u.query)
            cors = f"Access-Control-Allow-Origin: {h.get('origin', '*')}\r\nAccess-Control-Allow-Headers: *\r\nAccess-Control-Allow-Credentials: true\r\n"
            status, kind, body, extra = "200 OK", "text/plain", b"ok", ""
            if "to" in q:
                status, extra = f"{q.get('code', ['302'])[0]} Moved", f"Location: {q['to'][0]}\r\n"
            elif u.path.endswith(".png") or "img" in u.path:
                kind, body = "image/png", base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
            elif u.path.endswith(".js"):
                kind, body = "text/javascript", b"globalThis.siteScript=1;export default 1"if "module" in u.path else b"globalThis.siteScript=1"
            elif u.path.endswith(".css"):
                kind, body = "text/css", b"body{--site:1}"
            elif u.path.endswith(".html") or u.path == "/page":
                kind, body = "text/html", b"<!doctype html><title>outside</title><body>outside" + q.get("body", [""])[0].encode()
            elif u.path == "/file":
                kind, extra = "application/octet-stream", 'Content-Disposition: attachment; filename="x.bin"\r\n'
            elif u.path.endswith(".m3u8"):
                kind, body = "application/vnd.apple.mpegurl", ("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\n" + q["seg"][0] + "\n#EXT-X-ENDLIST\n").encode()
            elif u.path == "/setcookie":
                extra = "Set-Cookie: k=v; Max-Age=999999; Secure; SameSite=None\r\n"
            c.sendall(f"HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {len(body)}\r\n{cors}{extra}\r\n".encode() + (b"" if method == "HEAD" else body))
    except TimeoutError:
        pass                                      # an idle connection, noted when it came
    except (OSError, ssl.SSLError, ValueError, KeyError) as e:
        note(kind="broken", error=repr(e)[:100], **k)
    finally:
        c.close()


def dns(s):
    while True:
        q, who = s.recvfrom(1500)
        i, name = 12, []
        while q[i]:
            name.append(q[i + 1:i + 1 + q[i]].decode("latin1"))
            i += 1 + q[i]
        end = i + 5
        kind = struct.unpack(">H", q[i + 1:i + 3])[0]
        note(kind="lookup", name=".".join(name).lower(), type=kind)
        a = b"\xc0\x0c" + struct.pack(">HHIH", 1, 1, 1, 4) + socket.inet_aton(ME) if kind == 1 else b""
        s.sendto(q[:2] + b"\x81\x80\0\1" + struct.pack(">H", 1 if a else 0) + b"\0\0\0\0" + q[12:end] + a, who)


def main():
    tcp = [80, 443, 3478, 8443, 9999] + list(range(20000, 20150))
    socks = {}
    for family, at in ((socket.AF_INET, "0.0.0.0"), (socket.AF_INET6, "::")):
        for p in tcp:
            try:
                s = socket.socket(family)
                s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                if family == socket.AF_INET6:
                    s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
                s.bind((at, p))
                s.listen(50)
                socks[s] = ("tcp", p)
            except OSError as e:
                print("no", family, p, e, flush=True)
                break
    for p in [443, 3478] + list(range(20000, 20150)):
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.bind(("0.0.0.0", p))
        socks[s] = ("udp", p)
    if DNS:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.bind(("0.0.0.0", 53))
        threading.Thread(target=dns, args=(s,), daemon=True).start()
    print("ready", flush=True)
    while True:
        for s in select.select(list(socks), [], [])[0]:
            kind, p = socks[s]
            if kind == "udp":
                data, _ = s.recvfrom(2000)
                note(kind="packet", port=p, sni=None, size=len(data))
            else:
                c, _ = s.accept()
                threading.Thread(target=serve, args=(c, p, DNS), daemon=True).start()


main()
