"""The made-up sites, https://api.allowed.example and https://api.other.example (both lead here)."""
import http.server
import ssl


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = f"hello from {self.headers.get('Host')}".encode()
        self.send_response(200)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


server = http.server.ThreadingHTTPServer(("", 443), Site)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("/site/site.crt", "/site/site.key")
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
