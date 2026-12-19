"""Test fixture for Django's authorization and X-Accel-Redirect response."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlencode, urlsplit

ARCHIVE = 'b94028f0-6df1-4605-b757-3a7452958db1'
DISPOSITION = "attachment; filename*=utf-8''%E8%B5%84%E6%96%99.zip"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        url = urlsplit(self.path)
        if url.path == '/api/user/csrf/':
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'ok')
            return
        if url.path == '/api/resources/file/legacy/':
            self.send_response(429)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Retry-After', '37')
            self.end_headers()
            self.wfile.write(b'{"error":"captcha_required"}')
            return
        if url.query != 'access=valid' or self.headers.get('X-NWU-Archive-Transfer') != '1':
            self.send_response(403)
        elif url.path == '/api/resources/file/ordinary/':
            self.send_response(200)
            self.send_header('X-Accel-Redirect', '/_protected/resources/file.bin')
        else:
            self.send_response(200)
            args = urlencode({'mtime': 1700000000, 'disposition': DISPOSITION})
            self.send_header('X-Accel-Redirect', f'/_protected/archives/{ARCHIVE}.zip?{args}')
        self.send_header('Cache-Control', 'private, no-store')
        self.send_header('X-Content-Type-Options', 'nosniff')
        self.send_header('X-Frame-Options', 'DENY')
        self.send_header('Referrer-Policy', 'no-referrer')
        self.end_headers()

    do_HEAD = do_GET


if __name__ == '__main__':
    ThreadingHTTPServer(('0.0.0.0', 8000), Handler).serve_forever()
