"""Fixed test doubles for authorization and an intentionally slow ZIP response."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Event, Thread
from urllib.parse import urlsplit

TRACE = "1" + "b" * 31
ZIP = "dddddddd-dddd-4ddd-aaaa-dddddddddddd"
gate = Event()


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        uri = urlsplit(self.path)
        if self.server.server_port == 8080:
            slow = "slow=1" in uri.query
            body = b"x" * (32768 if slow else 16)
            self.send_response(200)
            self.send_header("Content-Length", str(2 * len(body)))
            self.send_header("Content-Disposition", 'attachment; filename="private.zip"')
            self.end_headers()
            self.wfile.write(body)
            self.wfile.flush()
            if slow:
                gate.wait(15)
            self.wfile.write(body)
            return
        if uri.path == "/api/release/":
            gate.set()
        if uri.path.startswith("/api/resources/"):
            if "denied" in uri.query:
                self.send_response(403)
                self.send_header("Content-Length", "0")
            elif "quota" in uri.query:
                self.send_response(429)
                self.send_header("Retry-After", "77")
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"code":"quota"}')
                return
            elif "compat=1" in uri.query:
                self.send_response(200)
                self.send_header("Strict-Transport-Security", "max-age=60")
                self.send_header("X-NWU-Download-Trace", TRACE)
                self.send_header("Content-Disposition", 'attachment; filename="private-fixture.pdf"')
                self.send_header("Content-Length", "10")
                self.end_headers()
                self.wfile.write(b"abcdefghij")
                return
            elif "/archives/" in uri.path:
                self.send_response(200)
                slow = "&slow=1" if "slow=1" in uri.query else ""
                self.send_header("X-Accel-Redirect", f"/_protected/archives/{ZIP}.zip?nwu_trace={TRACE}{slow}")
            else:
                self.send_response(200)
                mode = "inline" if "inline=1" in uri.query else "attachment"
                self.send_header("Content-Disposition", f'{mode}; filename="private-fixture.pdf"')
                self.send_header("X-Accel-Redirect", "/_protected/resources/private-fixture.pdf?nwu_trace=" + TRACE)
        else:
            self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        pass


Thread(target=ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever, daemon=True).start()
ThreadingHTTPServer(("0.0.0.0", 8000), Handler).serve_forever()
