"""Fixed test doubles for authorization and an intentionally slow ZIP response."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Event, Thread
from urllib.parse import urlsplit

TRACE = "1" + "b" * 31
ETAG = '"private-validator"'
MODIFIED = "Sat, 24 Apr 2021 15:36:28 GMT"
ZIP = "dddddddd-dddd-4ddd-aaaa-dddddddddddd"
gate = Event()


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/api/resources/file/transfer/":
            return self.send_error(404)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "private, no-store")
        self.end_headers()
        self.wfile.write(b'{"url":"https://example.invalid/private-ticket"}')

    def do_GET(self):
        uri = urlsplit(self.path)
        if uri.path == "/api/resources/legacy-redirect/":
            # Only accept the exact encoded input. Django tests cover the alias mapping.
            raw = self.headers.get("X-Legacy-URI", "")
            valid = (
                self.headers.get("Host") == "nwu.icu"
                and self.headers.get("X-Forwarded-Proto") == "https"
                and not self.headers.get("Cookie") and not self.headers.get("Authorization")
                and not uri.query
                and raw in ("/d/local/a%20%2523.pdf?sign=expired", "/p/local/a%20%2523.pdf?sign=expired")
            )
            self.send_response(301 if valid else 400)
            if valid:
                preview = "&inline=1" if raw.startswith("/p/") else ""
                self.send_header("Location", "https://nwu.icu/api/resources/file/legacy/?path=%2Fa+%2523.pdf" + preview)
            self.end_headers()
            return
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
                # The application answers a hit before issuing X-Accel-Redirect.
                tag = self.headers.get("If-None-Match")
                hit = tag == ETAG if tag else self.headers.get("If-Modified-Since") == MODIFIED
                self.send_response(304 if hit else 200)
                self.send_header("ETag", ETAG)
                self.send_header("Cache-Control", "private, no-cache")
                if hit:
                    self.send_header("Last-Modified", MODIFIED)
                    self.end_headers()
                    return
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
