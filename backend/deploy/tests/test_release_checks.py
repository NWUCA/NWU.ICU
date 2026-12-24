"""Exercise persisted gates without Docker, external requests or real observation delays."""

import hashlib
import json
import os
import runpy
import sys
import tempfile
import unittest
from email.message import Message
from pathlib import Path
from unittest.mock import patch

DEPLOY = Path(__file__).resolve().parents[1]
with patch.object(sys, 'path', [str(DEPLOY), *sys.path]):
    import release_checks as checks
    import verify_release as release

HTTP = runpy.run_path(str(DEPLOY / 'verify-release-http.py'))
FRAGMENT = '<script id="site-config-bootstrap" type="application/json">{"site_name":"School"}</script>'
DIGEST = hashlib.sha256(FRAGMENT.encode()).hexdigest()


def queue_data():
    return {
        'at': '2026-01-01T00:00:00Z',
        **{
            name: {'failed': 4, 'recent_failed': 0, 'due': 0, 'future': 5, 'active': 0, 'stale': 0}
            for name in ('publish', 'notify')
        },
    }


@patch.dict(
    os.environ, COMPOSE_PROJECT_NAME='example', FRONTEND_COMMIT='a' * 40, BACKEND_COMMIT='a' * 40
)
class VerificationStateTests(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(patch.dict(os.environ, RELEASE_STATE_DIR=directory))
        self.enterContext(patch('builtins.print'))
        self.before = {name: ['old-' + name, 2, 'previous'] for name in release.ALL}
        self.current = {name: ('new-' + name, 0, 'now') for name in release.ALL}
        self.enterContext(patch.object(checks, 'previous_services', return_value=self.before))
        self.db = self.enterContext(patch.object(checks, 'database', return_value=['db', 0, 'earlier']))
        self.enterContext(patch.object(checks, 'queues', side_effect=lambda *a, **kw: queue_data()))
        self.enterContext(patch.object(checks, 'verify_fragment', return_value=DIGEST))
        self.enterContext(
            patch.object(
                release,
                'containers',
                side_effect=lambda names: {name: self.current[name] for name in names},
            )
        )
        self.http = self.enterContext(patch.object(release, 'http'))

    def test_baseline_is_exclusive_and_bound_to_project_and_database(self):
        release.baseline(False)
        with self.assertRaisesRegex(RuntimeError, 'already exists'):
            release.baseline(False)
        with patch.dict(os.environ, COMPOSE_PROJECT_NAME='other'):
            with self.assertRaisesRegex(RuntimeError, 'different release'):
                release.verify_phase('core', False)
        self.db.return_value = ['replaced', 0, 'now']
        with self.assertRaisesRegex(RuntimeError, 'Database'):
            release.verify_phase('core', False)
        self.http.assert_not_called()

    def test_new_containers_must_have_zero_restarts_but_reused_history_is_allowed(self):
        release.baseline(False)
        self.current['web'] = ('new-web', 1, 'now')
        with self.assertRaisesRegex(RuntimeError, 'already restarted'):
            release.verify_phase('core', False)
        self.current['web'] = tuple(self.before['web'])
        release.verify_phase('core', False)
        self.current['web'] = ('old-web', 2, 'restarted')
        with self.assertRaisesRegex(RuntimeError, 'restarted'):
            release.verify_phase('workers', False)

    def test_workers_gate_is_private_and_pinned_until_all_and_observe(self):
        release.baseline(False)
        release.verify_phase('core', True)
        with self.assertRaisesRegex(RuntimeError, 'the resource worker'):
            release.verify_phase('all', True)
        release.verify_phase('workers', False)
        self.http.assert_called_once_with(loopback_only=True)
        self.current['resource-worker'] = ('different', 0, 'now')
        with self.assertRaisesRegex(RuntimeError, 'replaced'):
            release.verify_phase('all', True)
        self.current['resource-worker'] = ('new-resource-worker', 0, 'now')
        release.verify_phase('all', True)
        with self.assertRaisesRegex(RuntimeError, 'public'):
            release.verify_phase('observe', False)
        release.verify_phase('all', False)
        self.current['cron'] = ('new-cron', 1, 'restarted')
        with self.assertRaisesRegex(RuntimeError, 'restarted'):
            release.verify_phase('observe', False)

    def test_rollback_can_capture_queue_baseline_after_core_recovery(self):
        self.before.clear()
        release.baseline(True)
        self.assertIsNone(checks.load()['queues'])
        release.verify_phase('core', True)
        self.assertEqual(checks.load()['queues'], queue_data())

    def test_replacement_during_http_does_not_advance_state(self):
        release.baseline(False)
        self.http.side_effect = lambda **kw: self.current.update(web=('different', 0, 'now'))
        with self.assertRaisesRegex(RuntimeError, 'during verification'):
            release.verify_phase('core', False)
        self.assertFalse(checks.load()['accepted'])


class QueueGateTests(unittest.TestCase):
    @patch('builtins.print')
    @patch.object(checks, 'dc')
    def test_idle_ignores_history_future_but_not_due_work(self, dc, output):
        data = queue_data()
        dc.return_value = json.dumps(data)
        checks.queues(data, idle=True, one_off=True)
        dc.assert_called_once_with(
            'run', '--rm', '--no-deps', '--pull', 'never', '-T', 'web', '/nwuicu',
            'queue-probe', '--since', data['at'],
        )
        self.assertNotIn('old-digest', str(output.call_args))
        for field in ('due', 'active', 'stale', 'recent_failed', 'failed'):
            with self.subTest(field=field):
                changed = queue_data()
                changed['notify'][field] += 1
                dc.return_value = json.dumps(changed)
                with self.assertRaises(RuntimeError):
                    checks.queues(data, idle=True)

    @patch('builtins.print')
    @patch.object(checks, 'dc')
    def test_worker_and_final_observation_compare_due_work(self, dc, output):
        data = queue_data()
        for name in checks.QUEUES:
            data[name]['due_since_observation'] = 0
        data['publish']['due'] = 1
        with self.assertRaisesRegex(RuntimeError, 'due queue grew'):
            checks.check_backlog(queue_data(), data)
        data['publish']['due_since_observation'] = 1
        dc.return_value = json.dumps(data)
        with self.assertRaisesRegex(RuntimeError, 'still due'):
            checks.queues(queue_data(), observation=data['at'])
        dc.assert_called_once_with(
            'exec', '-T', 'web', '/nwuicu', 'queue-probe', '--since', data['at'],
            '--observation', data['at'],
        )

    @patch.dict(os.environ, ROLLBACK_PROBE_IMAGE='new-app')
    @patch('builtins.print')
    @patch.object(checks, 'dc')
    def test_rollback_probe_does_not_run_the_previous_executable(self, dc, output):
        def run(*args):
            self.assertEqual(args[0], '-f')
            overlay = json.loads(Path(args[1]).read_text())
            self.assertEqual(overlay, {'services': {'web': {'image': 'new-app'}}})
            self.assertEqual(args[2:5], ('run', '--rm', '--no-deps'))
            self.assertIn('/nwuicu', args)
            return json.dumps(queue_data())

        dc.side_effect = run
        checks.queues(capture=True)
        self.assertFalse(Path(dc.call_args.args[1]).exists())


class BootstrapChecks(unittest.TestCase):
    @patch.dict(os.environ, SITE_BOOTSTRAP_SHA256=DIGEST)
    @patch.object(checks, 'docker')
    def test_gateway_file_must_match_loaded_digest(self, docker):
        docker.return_value = DIGEST + '  fragment.html'
        self.assertEqual(checks.verify_fragment('gateway'), DIGEST)
        docker.return_value = '0' * 64 + '  fragment.html'
        with self.assertRaisesRegex(RuntimeError, 'differs'):
            checks.verify_fragment('gateway')

    def test_require_exactly_one_json_fragment_matching_digest_and_no_store(self):
        headers = Message()
        headers['Content-Type'] = 'text/html'
        headers['Cache-Control'] = 'private, no-store'
        check = HTTP['Checks']()
        with patch.object(check, 'fetch') as fetch:
            fetch.return_value = headers, FRAGMENT.encode()
            check.html('unused', DIGEST)
            invalid = FRAGMENT.replace('{"site_name":"School"}', 'broken')
            for content, digest in (
                ('<html></html>', DIGEST),
                (FRAGMENT * 2, DIGEST),
                (FRAGMENT, '0' * 64),
                (invalid, hashlib.sha256(invalid.encode()).hexdigest()),
            ):
                fetch.return_value = headers, content.encode()
                with self.assertRaises(ValueError):
                    check.html('unused', digest)
            del headers['Cache-Control']
            fetch.return_value = headers, FRAGMENT.encode()
            with self.assertRaisesRegex(ValueError, 'no-store'):
                check.html('unused', DIGEST)

    def test_home_and_manage_require_bootstrap_and_static_fragment_must_be_private(self):
        check = HTTP['Checks']()
        page = '<script src="/app.js"></script><link rel="stylesheet" href="/app.css">' + FRAGMENT
        headers = Message()
        headers['Content-Type'] = 'text/html'
        headers['Cache-Control'] = 'no-store'
        calls = []

        def get(url, expected=200):
            calls.append((url, expected))
            if url.endswith('.js'):
                return 'text/javascript', b'script'
            if url.endswith('.css'):
                return 'text/css', b'styles'
            return 'text/html', b'route'

        with (
            patch.object(check, 'fetch', return_value=(headers, page.encode())) as fetch,
            patch.object(check, 'get', side_effect=get),
            patch.object(check, 'json', return_value={'schools': [1], 'csrf_token': 'test'}),
        ):
            check.site('https://example.org', bootstrap=DIGEST)
        self.assertEqual(
            [call.args[0] for call in fetch.call_args_list],
            ['https://example.org/', 'https://example.org/manage'],
        )
        self.assertIn(('https://example.org/static/.site-bootstrap/' + DIGEST + '.html', 404), calls)
