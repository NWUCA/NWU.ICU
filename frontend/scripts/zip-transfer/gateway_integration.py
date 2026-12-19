"""Test the real gateway and Go binary using Linux Docker. ZIP_TRANSFER_TEST_IMAGE can pin the backend image."""
import fcntl
import http.client
import os
import socket
import subprocess
import tempfile
import time
import unittest
import uuid
from pathlib import Path

from mock_web import ARCHIVE, DISPOSITION

TESTS = Path(__file__).resolve().parent
FRONTEND = TESTS.parents[1]
TRANSFER = FRONTEND.parent / 'backend/deploy/zip-transfer'
WAIT_IDLE = TRANSFER.parent / 'wait-gateway-idle.sh'
GATE = '/run/nwuicu-drain-downloads'
NGINX = FRONTEND / 'nginx'
RECEIPT = 'cc88f62e-7cc4-491c-980f-0fe9845d5525'
PUBLIC = f'/api/resources/file/archives/{RECEIPT}/'
ALIAS = f'/api/resources/archives/{RECEIPT}/download/'
MODIFIED = 'Tue, 14 Nov 2023 22:13:20 GMT'


def docker(*args):
    return subprocess.check_output(['docker', *args], text=True).strip()


class GatewayTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        suite = 'nwuicu-zip-test-' + uuid.uuid4().hex[:10]
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        root = Path(directory.name)
        root.chmod(0o755)
        cls.archive = root / f'{ARCHIVE}.zip'
        cls.ordinary = root / 'ordinary' / 'file.bin'
        cls.ordinary.parent.mkdir(mode=0o755)
        image = os.environ.get('ZIP_TRANSFER_TEST_IMAGE') or docker('build', '--quiet', str(TRANSFER))
        docker('network', 'create', suite)
        cls.addClassCleanup(docker, 'network', 'rm', suite)
        private = suite + '-transfer'
        docker('network', 'create', '--internal', private)
        cls.addClassCleanup(docker, 'network', 'rm', private)

        def container(name, *args, alias, network=suite):
            docker('run', '--detach', '--network', network, '--network-alias', alias, '--name', name, *args)
            cls.addClassCleanup(docker, 'rm', '-f', name)

        container(suite + '-zip', '--read-only', '--cap-drop', 'ALL', '--security-opt', 'no-new-privileges:true',
                  '--memory', '64m', '--pids-limit', '64', '-v', f'{root}:/app/archive-cache:ro',
                  '--entrypoint', '/zip-transfer', image, alias='zip-transfer', network=private)
        container(suite + '-web', '-v', f'{TESTS}/mock_web.py:/fixture.py:ro', 'python:3.11-slim',
                  'python', '/fixture.py', alias='web')
        gateway = suite + '-gateway'
        cls.gateway = gateway
        container(gateway, '-p', '127.0.0.1::80',
                  '-v', f'{cls.ordinary.parent}:/srv/resources:ro',
                  '-v', f'{NGINX}/default.conf:/etc/nginx/conf.d/default.conf:ro',
                  '-v', f'{NGINX}/zip-download-limit.conf:/etc/nginx/conf.d/00-zip-download-limit.conf:ro',
                  '-v', f'{NGINX}/snippets:/etc/nginx/snippets:ro',
                  os.getenv('GATEWAY_TEST_IMAGE', 'nginx:1.30.7-alpine'), alias='gateway')
        docker('network', 'connect', private, gateway)
        cls.port = int(docker('port', gateway, '80/tcp').rsplit(':', 1)[1])
        for _ in range(60):
            try:
                if cls.fetch('GET', '/api/user/csrf/')[0] == 200:
                    return
            except (OSError, http.client.HTTPException):
                pass
            time.sleep(.1)
        raise RuntimeError(docker('logs', gateway))

    @classmethod
    def fetch(cls, method, path, **headers):
        client = http.client.HTTPConnection('127.0.0.1', cls.port, timeout=5)
        try:
            client.request(method, path, headers=headers)
            response = client.getresponse()
            return response.status, response.headers, response.read()
        finally:
            client.close()

    def setUp(self):
        self.archive.write_bytes(b'abcdef')
        self.archive.chmod(0o644)

    def test_authorization_and_range_headers(self):
        for path, code in ((PUBLIC, 403), (f'/_protected/archives/{ARCHIVE}.zip', 404)):
            status, _, body = self.fetch('GET', path)
            self.assertEqual(status, code)
            self.assertNotIn(b'abcdef', body)
        for method, path, request, status, expected, span in (
            ('GET', PUBLIC, {}, 200, b'abcdef', None),
            ('HEAD', PUBLIC, {}, 200, b'', None),
            ('GET', ALIAS, {'Range': 'bytes=1-3', 'If-Range': f'"{ARCHIVE}"'}, 206, b'bcd', 'bytes 1-3/6'),
            ('HEAD', PUBLIC, {'Range': 'bytes=-2', 'If-Range': MODIFIED}, 206, b'', 'bytes 4-5/6'),
            ('GET', PUBLIC, {'Range': 'bytes=1-3', 'If-Range': '"stale"'}, 200, b'abcdef', None),
            ('GET', PUBLIC, {'Range': 'bytes=6-'}, 416, b'', 'bytes */6'),
            ('GET', PUBLIC, {'Range': 'bytes=0-1,3-4'}, 416, b'', 'bytes */6'),
        ):
            with self.subTest(method=method, request=request):
                actual, headers, body = self.fetch(method, path + '?access=valid', **request)
                self.assertEqual((actual, body), (status, expected))
                self.assertIsNone(headers.get('Retry-After'))
                for field, value in [('Cache-Control', 'private, no-store'), ('X-Content-Type-Options', 'nosniff'),
                                     ('Referrer-Policy', 'no-referrer'), ('Content-Range', span)]:
                    self.assertEqual(headers.get_all(field), [value] if value else None, field)
                self.assertEqual(len(headers.get_all('X-Frame-Options', [])), 1)
                if status < 400:
                    length = 6 if status == 200 else 2 if method == 'HEAD' else len(body)
                    for field, value in [('Content-Disposition', DISPOSITION), ('Content-Type', 'application/zip'),
                                         ('Content-Length', str(length)), ('ETag', f'"{ARCHIVE}"'),
                                         ('Accept-Ranges', 'bytes'), ('Last-Modified', MODIFIED)]:
                        self.assertEqual(headers.get_all(field), [value], field)

    def test_cutover_drains_existing_file_and_zip_before_allowing_replacement(self):
        def wait_idle(seconds):
            return subprocess.run(
                ['docker', 'exec', '-i', self.gateway, 'sh', '-s', '--', str(seconds)],
                input=WAIT_IDLE.read_text(), text=True, capture_output=True, timeout=seconds + 10,
            )

        for path, source in (('/api/resources/file/ordinary/', self.ordinary), (PUBLIC, self.archive)):
            with self.subTest(path=path):
                size = 24 * 1024 * 1024
                with source.open('wb') as output:
                    output.write(b'start')
                    output.seek(size - 3)
                    output.write(b'end')
                source.chmod(0o644)
                client = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
                try:
                    client.request('GET', path + '?access=valid', headers={'Connection': 'close'})
                    response = client.getresponse()
                    self.assertEqual(response.status, 200)
                    self.assertEqual(response.read(5), b'start')
                    docker('exec', self.gateway, 'mkdir', GATE)
                    try:
                        busy = wait_idle(1)
                        self.assertNotEqual(busy.returncode, 0)
                        self.assertIn('Gateway did not drain', busy.stderr)
                        for url in (path, PUBLIC, ALIAS):
                            code, headers, _ = self.fetch('GET', url + '?access=valid', Range='bytes=0-0')
                            self.assertEqual(code, 503)
                            self.assertEqual(headers.get('Retry-After'), '15')
                            self.assertIn('no-store', headers.get('Cache-Control', ''))
                        self.assertEqual(self.fetch('GET', '/api/user/csrf/')[0], 200)
                        self.assertEqual(response.read(), bytes(size - 8) + b'end')
                        idle = wait_idle(5)
                        self.assertEqual(idle.returncode, 0, idle.stderr)
                    finally:
                        docker('exec', self.gateway, 'rmdir', GATE)
                finally:
                    client.close()
                code, _, body = self.fetch('GET', path + '?access=valid', Range='bytes=-3')
                self.assertEqual((code, body), (206, b'end'))

    def test_slow_downloads_hold_lock_and_leave_api_available(self):
        # Sparse file plus small client windows keep the transfers open without filling RAM/disk.
        with self.archive.open('r+b') as f:
            f.truncate(128 * 1024 * 1024)
        clients = []
        try:
            for path in (PUBLIC, ALIAS):
                sock = socket.socket()
                clients.append(sock)
                sock.settimeout(5)
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
                sock.connect(('127.0.0.1', self.port))
                sock.sendall(f'GET {path}?access=valid HTTP/1.1\r\nHost: test\r\n\r\n'.encode())
                self.assertIn(b' 200 ', sock.recv(1024))
            with self.archive.open('rb') as source:
                with self.assertRaises(BlockingIOError):
                    fcntl.flock(source, fcntl.LOCK_EX | fcntl.LOCK_NB)
            status, headers, body = self.fetch('GET', PUBLIC + '?access=valid', Range='bytes=0-0')
            self.assertEqual(status, 429)
            self.assertEqual(headers.get_all('Retry-After'), ['15'])
            self.assertEqual(headers.get_all('Cache-Control'), ['private, no-store'])
            self.assertEqual(headers.get_content_type(), 'text/plain')
            self.assertEqual(headers.get_content_charset(), 'utf-8')
            self.assertIsNone(headers.get('Content-Disposition'))
            self.assertIsNone(headers.get('Location'))
            self.assertEqual(headers.get_all('X-Content-Type-Options'), ['nosniff'])
            self.assertEqual(headers.get_all('Referrer-Policy'), ['no-referrer'])
            self.assertIn('无需重新打包', body.decode())
            self.assertNotIn(b'access=', body)
            # HEAD does not claim/reserve a slot, even while all GET slots are occupied.
            self.assertEqual(self.fetch('HEAD', ALIAS + '?access=valid')[0], 200)
            # A business rate limit in the same regex location retains its challenge and delay.
            status, headers, body = self.fetch('GET', '/api/resources/file/legacy/?path=/fixture.pdf')
            self.assertEqual(status, 429)
            self.assertEqual(headers.get_all('Retry-After'), ['37'])
            self.assertEqual(headers.get_content_type(), 'application/json')
            self.assertEqual(body, b'{"error":"captcha_required"}')
            self.assertEqual(self.fetch('GET', '/api/user/csrf/')[::2], (200, b'ok'))
        finally:
            for sock in clients:
                sock.close()
        with self.archive.open('rb') as source:
            for _ in range(100):
                try:
                    fcntl.flock(source, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    time.sleep(.05)
            else:
                self.fail('Go retained the shared lock after client disconnect')
            status, _, body = self.fetch('GET', PUBLIC + '?access=valid', Range='bytes=0-0')
            self.assertEqual((status, body), (410, b''))
        status, headers, body = self.fetch('GET', ALIAS + '?access=valid', Range='bytes=0-0')
        self.assertEqual((status, body), (206, b'a'))
        self.assertIsNone(headers.get('Retry-After'))


if __name__ == '__main__':
    unittest.main()
