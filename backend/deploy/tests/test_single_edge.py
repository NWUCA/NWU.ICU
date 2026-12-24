"""Offline frontend artifact tests and opt-in real Caddy HTTPS contract tests."""

import http.client
import http.server
import importlib.util
import json
import os
from pathlib import Path
import shutil
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import unittest
from unittest import mock

EDGE = Path(__file__).resolve().parents[1] / 'single'
spec = importlib.util.spec_from_file_location('pack_frontend', EDGE / 'pack-frontend.py')
pack = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pack)
REV = 'ab' * 20
HOST = 'site.example.test'


class Fixture(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.dist = self.root / 'published'
        self.src = self.root / 'build'
        (self.src / 'assets').mkdir(parents=True)
        for name in pack.ROOT_FILES:
            (self.src / name).write_text(name)
        (self.src / 'index.html').write_text(
            '<meta content="script-src \'self\';"><script src="/assets/current.js"></script>'
            '<link rel="stylesheet" href="/assets/current.css">'
        )
        (self.src / 'resource-entry.js').write_text('import "/assets/current.js";\n')
        (self.src / 'resource-entry.css').write_text('@import url("/assets/current.css");\n')
        (self.src / 'assets/current.js').write_text(f'const a="{REV}",b="{REV}"')
        (self.src / 'assets/current.css').write_text('body{}')


class PackTests(Fixture):
    def test_release_digest_and_byte_identity(self):
        digest = pack.pack(self.src, self.dist, REV)
        self.assertEqual(pack.verify(self.dist, REV, digest), digest)
        self.assertIn(pack.ADMIN_POLICY, (self.dist / 'manage.html').read_text())
        self.assertNotIn(pack.ADMIN_POLICY, (self.dist / 'index.html').read_text())
        with self.assertRaises(ValueError):
            pack.pack(self.src, self.dist, REV)
        with self.assertRaises(ValueError):
            pack.verify(self.dist, REV, '0' * 64)
        (self.dist / 'assets/current.css').write_text('obsolete')
        with self.assertRaises(ValueError):
            pack.verify(self.dist, REV)

    def test_wrong_pair_and_stale_unreachable_js(self):
        (self.src / 'assets/stale.js').write_text(REV * 2)
        (self.src / 'assets/current.js').write_text(f'const a="{REV}",b="unknown"')
        with self.assertRaises(ValueError):
            pack.pack(self.src, self.dist, REV)
        self.assertFalse(self.dist.exists())
        with mock.patch.object(pack, 'docker', return_value='{}') as docker:
            with self.assertRaises(ValueError):
                pack.from_gateway('gateway@sha256:' + 'a' * 64, 'backend@sha256:' + 'a' * 64, self.dist, REV)
            docker.assert_called_once()

    def test_unsafe_files(self):
        (self.src / '.env').write_text('refuse')
        with self.assertRaises(ValueError):
            pack.pack(self.src, self.dist, REV)
        self.assertFalse(self.dist.exists())

    @unittest.skipUnless(os.name == 'posix', 'requires symlinks')
    def test_symlink_in_assets(self):
        (self.src / 'assets/link.js').symlink_to(self.src / 'index.html')
        with self.assertRaises(ValueError):
            pack.pack(self.src, self.dist, REV)


class Echo(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        body = json.dumps({'uri': self.path, **{k.lower(): v for k, v in self.headers.items()}}).encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Set-Cookie', 'test=x')
        self.send_header('X-NWU-Download-Trace', 'private')
        self.end_headers()
        if self.command != 'HEAD':
            self.wfile.write(body)

    do_HEAD = do_GET

    def do_POST(self):
        declared = int(self.headers['Content-Length'])
        received = len(self.rfile.read(declared))
        self.headers['X-Bytes-Read'] = str(received)
        self.do_GET()


def free_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


@unittest.skipUnless(os.getenv('SINGLE_CADDY') and shutil.which('openssl'), 'set SINGLE_CADDY to the Caddy executable')
class CaddyTests(Fixture):
    def test_host_import_with_optional_node(self):
        env = dict(os.environ, HOME=str(self.root), XDG_DATA_HOME=str(self.root), XDG_CONFIG_HOME=str(self.root),
                   SITE_HOST=HOST, LEGACY_HOST='legacy.example.test', WEB_UPSTREAM='127.0.0.1:16000',
                   NODE_UPSTREAM='127.0.0.1:16081', ADMIN_PORT='18443')
        env.pop('NODE_HOST', None)
        config = self.root / 'Caddyfile'
        imports = f'import "{EDGE / "Caddyfile"}"\n'

        def adapt():
            config.write_text(imports)
            data = subprocess.run([env['SINGLE_CADDY'], 'adapt', '--config', config], cwd=self.root, env=env,
                                  check=True, capture_output=True, text=True)
            servers = json.loads(data.stdout)['apps']['http']['servers'].values()
            self.assertIn(['127.0.0.1:18443'], [s['listen'] for s in servers])
            self.assertIn('127.0.0.1:16000', data.stdout)
            return data.stdout

        self.assertNotIn('127.0.0.1:16081', adapt())
        env['NODE_HOST'] = 'node.example.test'
        imports += f'import "{EDGE / "node.caddy"}"\n'
        both = adapt()
        self.assertIn('127.0.0.1:16081', both)
        self.assertIn('node.example.test', both)

    def test_tls_routes(self):
        pack.pack(self.src, self.dist, REV)
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Echo)
        self.addCleanup(server.server_close)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        web = f'127.0.0.1:{server.server_port}'
        tls, plain, admin = free_port(), free_port(), free_port()
        old, alias, node = 'legacy.example.test', 'old.example.test', 'node.example.test'
        cert, key = self.root / 'cert.pem', self.root / 'key.pem'
        san = ','.join(f'DNS:{host}' for host in (HOST, old, alias, node))
        subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
                        '-keyout', key, '-out', cert, '-subj', f'/CN={HOST}', '-addext', 'subjectAltName=' + san],
                       check=True, stderr=subprocess.DEVNULL)
        cfg = '{\n admin off\n auto_https off\n}\n' + (EDGE / 'Caddyfile').read_text() + (EDGE / 'node.caddy').read_text()
        cfg = cfg.replace('# SINGLE_TLS', f'tls "{cert}" "{key}"')
        # Bind even the public sites to loopback, on free high ports. Keep the production handlers intact.
        for address, port in [('https://{$SITE_HOST}', tls), ('http://{$SITE_HOST}', plain),
                              ('https://{$NODE_HOST}', tls), ('{$LEGACY_HOST}', None)]:
            cfg = cfg.replace('\n' + address + ' {', '\n' + address + (f':{port}' if port else '') + ' {\n bind 127.0.0.1')
        config = self.root / 'Caddyfile'
        config.write_text(cfg)
        env = dict(os.environ, HOME=str(self.root), XDG_DATA_HOME=str(self.root), XDG_CONFIG_HOME=str(self.root),
                   SITE_HOST=HOST, NODE_HOST=node, LEGACY_HOST=f'https://{old}:{tls}, https://{alias}:{tls}, http://{old}:{plain}',
                   SITE_ROOT=str(self.dist), WEB_UPSTREAM=web, NODE_UPSTREAM=web,
                   ADMIN_PORT=str(admin), MAINTENANCE_ROOT=str(self.root))
        log = self.root / 'caddy.log'
        with log.open('w') as handle:
            process = subprocess.Popen([env['SINGLE_CADDY'], 'run', '--config', config], cwd=self.root,
                                       env=env, stdout=handle, stderr=subprocess.STDOUT)
        self.addCleanup(process.wait, timeout=5)
        self.addCleanup(process.terminate)
        ctx = ssl.create_default_context(cafile=str(cert))

        def visit(path, expected=200, host=HOST, port=tls, method='GET', headers=None, payload=None):
            if port == plain:
                con = http.client.HTTPConnection(host, port, timeout=3)
            else:
                con = http.client.HTTPSConnection(host, port, timeout=3, context=ctx)
            con._create_connection = lambda *args: socket.create_connection(('127.0.0.1', port), timeout=3)
            try:
                con.request(method, path, body=payload, headers=headers or {})
                try:
                    res = con.getresponse()
                except http.client.RemoteDisconnected:
                    self.fail(f'{host} {port} {path}\n{log.read_text()[-2800:]}')
                body = res.read().decode()
                self.assertEqual(res.status, expected, f'{host} {path} {body[:180]}\n{log.read_text()[-900:]}')
                return body, res.headers
            finally:
                con.close()

        for _ in range(100):
            if process.poll() is not None:
                self.fail(log.read_text())
            try:
                with socket.create_connection(('127.0.0.1', tls), timeout=.2):
                    break
            except OSError:
                time.sleep(.05)
        for url in ('/', '/upload', '/courses/1/'):
            content, headers = visit(url)
            self.assertIn(pack.PUBLIC_POLICY, content)
            self.assertEqual(headers['Cache-Control'], 'no-store')
        for url in ('/manage', '/manage/'):
            content, headers = visit(url)
            self.assertIn(pack.ADMIN_POLICY, content)
            self.assertEqual(headers['X-Frame-Options'], 'DENY')
            self.assertIn('publickey-credentials-get', headers['Permissions-Policy'])
        for url in ('/admin', '/admin/', '/admin/upload/'):
            visit(url, 404)
            visit(url, 404, port=plain)
            self.assertEqual(json.loads(visit(url, port=admin)[0])['uri'], url)
        for url in ('/manage.html', '/.env', '/static/.site-bootstrap/x', '/_protected/x', '/media/x',
                    '/_site/bootstrap', '/api/resources/legacy-redirect/', '/assets/missing.js'):
            visit(url, 404)
        self.assertEqual(visit('/resource-entry.js')[1]['Cache-Control'], 'no-cache')
        self.assertIn('immutable', visit('/assets/current.js')[1]['Cache-Control'])
        self.assertEqual(visit('/assets/current.js', method='HEAD')[0], '')
        self.assertEqual(visit('/api/user/csrf/', port=admin)[1]['Set-Cookie'], 'test=x')
        payload = bytes(2 * 1024**2 + 1)
        for path in ('/api/upload/', '/api/upload/request/2/', '/api/management/resources/upload/'):
            data, _ = visit(path, method='POST', payload=payload)
            self.assertEqual(int(json.loads(data)['x-bytes-read']), len(payload))
        self.assertEqual(json.loads(visit('/release.json')[0])['commit'], REV)
        self.assertEqual(visit('/upload', 308, port=plain)[1]['Location'], f'https://{HOST}/upload')
        bad = {'X-Legacy-URI': 'client', 'X-NWU-Download-Trace': 'client', 'X-Forwarded-For': '203.0.113.1',
               'Authorization': 'private', 'Cookie': 'sid=private'}
        for url in ('/api/user/csrf/', '/api/upload/', '/api/upload/request/2/', '/api/management/resources/upload/',
                    '/disk', '/disk/%E4%B8%AD', '/robots.txt', '/sitemap.xml'):
            content, headers = visit(url, headers=bad)
            data = json.loads(content)
            self.assertEqual(data['uri'], url)
            self.assertEqual(data['x-forwarded-for'], '127.0.0.1')
            self.assertNotIn('x-legacy-uri', data)
            self.assertNotIn('x-nwu-download-trace', data)
            self.assertNotIn('X-NWU-Download-Trace', headers)
        for host, port in ((old, tls), (alias, tls), (old, plain)):
            url = '/d/%E4%B8%AD%23.pdf?sign=expired'
            content, headers = visit(url, host=host, port=port, headers=bad)
            data = json.loads(content)
            self.assertEqual(data['uri'], '/api/resources/legacy-redirect/')
            self.assertEqual(data['host'], HOST)
            self.assertEqual(data['x-forwarded-proto'], 'https')
            self.assertEqual(data['x-legacy-uri'], url)
            self.assertNotIn('cookie', data)
            self.assertNotIn('authorization', data)
            self.assertNotIn('Set-Cookie', headers)
        self.assertIn(f'\nSitemap: https://{HOST}/sitemap.xml\n', visit('/robots.txt', host=old)[0])
        visit('/sitemap.xml', 301, old)
        visit('/disk', 405, old, method='POST')
        self.assertEqual(visit('/disk', host=old, method='HEAD')[0], '')
        visit('/fetch', 204, node, method='OPTIONS')
        self.assertEqual(visit('/fetch', host=node, method='HEAD')[0], '')
        visit('/', 404, node)
        visit('/fetch', 404, node, method='POST')
        content, headers = visit('/fetch?ticket=synthetic', host=node, headers={**bad, 'Range': 'bytes=2-'})
        self.assertEqual(headers['Access-Control-Allow-Origin'], f'https://{HOST}')
        self.assertEqual(json.loads(content)['range'], 'bytes=2-')
        self.assertNotIn('cookie', json.loads(content))
        self.assertNotIn('authorization', json.loads(content))
        (self.root / 'maintenance').touch()
        for host, path in ((HOST, '/'), (HOST, '/api/user/csrf/'), (old, '/'), (node, '/fetch')):
            _, headers = visit(path, 503, host)
            self.assertEqual(headers['Retry-After'], '60')
            self.assertIn('no-store', headers['Cache-Control'])
        visit('/api/user/csrf/', 503, port=plain)
        visit('/fetch', 503, node, method='OPTIONS')
        visit('/api/user/csrf/', port=admin)
        (self.root / 'maintenance').unlink()
        visit('/api/user/csrf/')


if __name__ == '__main__':
    unittest.main()
