"""Exercise the HTTP verifier against a local server, never production."""

import json
import subprocess
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote, urlencode

SCRIPT = Path(__file__).resolve().parents[1] / 'verify-release-http.py'


class ReleaseHTTPTests(unittest.TestCase):
    def setUp(self):
        html = (
            '<html><script src="/assets/app.js"></script>'
            '<link rel="stylesheet" href="/assets/app.css"></html>'
        )
        self.routes = {
            '/': (200, 'text/html', html),
            '/assets/app.js': (200, 'text/javascript', 'console.log("ok")'),
            '/assets/app.css': (200, 'text/css', 'body {color: black}'),
            '/review/timeline': (200, 'text/html', '<html>timeline</html>'),
            '/manage': (200, 'text/html', '<html>manage</html>'),
            '/disk': (200, 'text/html', '<html>resources</html>'),
            '/disk/': (301, 'text/html', 'canonical redirect'),
            '/media/release-check': (404, 'text/html', 'not found'),
            '/api/assessment/school/': (
                200,
                'application/json',
                json.dumps({'errors': [], 'contents': {'schools': [{'id': 1, 'name': 'School'}]}}),
            ),
            '/api/user/csrf/': (
                200,
                'application/json',
                json.dumps({'errors': [], 'contents': {'csrf_token': 'test-token'}}),
            ),
        }
        routes = self.routes
        self.requests = requests = []

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                host = self.headers['Host']
                requests.append((host, self.path))
                route = routes.get((host, self.path), routes.get(self.path))
                status, content_type, body = route or (404, 'text/plain', 'missing')
                self.send_response(status)
                self.send_header('Content-Type', content_type)
                if status == 301:
                    self.send_header('Location', body)
                if status == 302:
                    self.send_header('Location', '/manage')
                self.end_headers()
                self.wfile.write(body.encode())

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.close_server)

    def close_server(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def run_check(self, *options):
        base = f'http://127.0.0.1:{self.server.server_port}'
        return subprocess.run(
            [sys.executable, str(SCRIPT), '--site', base, *options],
            capture_output=True,
            text=True,
            timeout=20,
        )

    def test_real_html_assets_and_api_pass(self):
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn('test-token', result.stdout)
        self.assertEqual(sum(path == '/api/user/csrf/' for _, path in self.requests), 1)

    def test_light_probe_checks_only_homepage_and_two_apis_even_on_legacy_host_setup(self):
        result = self.run_check('--light', '--host', 'nwu.icu')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertCountEqual(
            self.requests,
            [('nwu.icu', path) for path in ('/', '/api/assessment/school/', '/api/user/csrf/')],
        )
        self.routes['/api/user/csrf/'] = (200, 'text/html', 'wrong content')
        self.assertNotEqual(self.run_check('--light').returncode, 0)

    def test_both_commits_must_be_present_in_served_javascript(self):
        frontend, backend = 'a' * 40, 'b' * 40
        self.routes['/assets/app.js'] = (
            200,
            'text/javascript',
            f'let builds=["{frontend}","{backend}"]',
        )
        result = self.run_check('--commits', frontend, backend)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.routes['/assets/app.css'] = (200, 'text/css', '/* ' + 'c' * 40 + ' */')
        self.assertNotEqual(self.run_check('--commits', frontend, 'c' * 40).returncode, 0)

    def test_monorepo_commit_can_appear_once_in_served_javascript(self):
        revision = 'a' * 40
        self.routes['/assets/app.js'] = (200, 'text/javascript', f'let revision="{revision}"')
        result = self.run_check('--commits', revision, revision)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_legacy_hosts_use_the_same_port_and_only_redirect_to_canonical_targets(self):
        old = quote('/【3】学院课程/物理学院/资料 #1%23.pdf')
        target = 'https://nwu.icu/api/resources/file/legacy/?' + urlencode(
            {'path': '/【3】学院课程/【112】物理学院/资料 #1%23.pdf'}
        )
        expected = {
            (host, path): (301, 'text/html', location)
            for host in ('resour.nwu.icu', 'resource.nwu.icu', 'r.nwu.icu')
            for path, location in (
                ('/local/', 'https://nwu.icu/disk'),
                ('/d/local' + old + '?sign=obsolete', target),
                ('/p' + old + '?access=obsolete', target + '&inline=1'),
            )
        }
        self.routes.update(expected)
        result = self.run_check('--host', 'nwu.icu')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertCountEqual([r for r in self.requests if r[0] != 'nwu.icu'], expected.keys())
        key = ('resour.nwu.icu', '/d/local' + old + '?sign=obsolete')
        for response in (
            (200, 'text/html', 'SPA'),
            (301, 'text/html', 'https://resour.nwu.icu/local/'),
            (301, 'text/html', target + '&sign=obsolete'),
        ):
            with self.subTest(response=response):
                self.routes[key] = response
                result = self.run_check('--host', 'nwu.icu')
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('resour.nwu.icu', result.stderr)
                self.assertNotIn('sign=obsolete', result.stderr)

    def test_redirect_is_not_accepted_as_success(self):
        self.routes['/'] = (302, 'text/html', 'redirect')
        self.assertNotEqual(self.run_check().returncode, 0)

    def test_missing_or_html_asset_fails(self):
        for response in (
            (404, 'text/plain', 'missing'),
            (200, 'text/html', '<html>SPA</html>'),
            (200, 'text/javascript', '<html>SPA</html>'),
        ):
            with self.subTest(response=response):
                self.routes['/assets/app.js'] = response
                self.assertNotEqual(self.run_check().returncode, 0)

    def test_api_error_or_missing_token_fails_without_leaking_body(self):
        for contents in ({}, {'csrf_token': ''}):
            self.routes['/api/user/csrf/'] = (
                200,
                'application/json',
                json.dumps({'errors': [], 'contents': contents, 'secret': 'must-not-print'}),
            )
            result = self.run_check()
            self.assertNotEqual(result.returncode, 0)
            self.assertNotIn('must-not-print', result.stdout + result.stderr)

    def test_empty_business_data_fails(self):
        self.routes['/api/assessment/school/'] = (
            200,
            'application/json',
            json.dumps({'errors': [], 'contents': {'schools': []}}),
        )
        self.assertNotEqual(self.run_check().returncode, 0)

    def test_public_media_is_rejected(self):
        self.routes['/media/release-check'] = (200, 'text/html', 'public')
        self.assertNotEqual(self.run_check().returncode, 0)
