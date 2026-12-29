"""A running app for the checklist, http://127.0.0.1:5173, with hot reload: change index.html and the page follows."""
import http.server
import os
import socket
import time

PAGE = "index.html"


class App(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        if self.path != "/changes":
            body = open(PAGE).read().replace("{host}", socket.gethostname()).encode()
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        seen = os.stat(PAGE).st_mtime_ns
        try:
            while True:
                time.sleep(0.3)
                now = os.stat(PAGE).st_mtime_ns
                self.wfile.write(b": still here\n\n" if now == seen else b"data: changed\n\n")
                self.wfile.flush()
                seen = now
        except OSError:
            pass  # the page is gone


http.server.ThreadingHTTPServer(("127.0.0.1", 5173), App).serve_forever()
