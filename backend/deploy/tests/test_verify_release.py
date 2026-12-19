"""Test release checks without a Docker daemon, public requests or real delays."""

import os
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

with patch.object(sys, 'path', [str(Path(__file__).resolve().parents[1]), *sys.path]):
    import verify_release as release


@patch.dict(
    os.environ,
    COMPOSE_PROJECT_NAME='example',
    BACKEND_IMAGE='app',
    GATEWAY_IMAGE='nginx',
    GATEWAY_PORT='18080',
    FRONTEND_COMMIT='a' * 40,
    BACKEND_COMMIT='a' * 40,
    FRONTEND_URL='https://example.org',
)
class ReleaseTests(unittest.TestCase):
    def container(self, name):
        ports = {'80/tcp': [{'HostIp': '127.0.0.1', 'HostPort': '18080'}]}
        status = {'Status': 'running', 'OOMKilled': False, 'StartedAt': 'earlier'}
        if name in release.CORE:
            status['Health'] = {'Status': 'healthy'}
        return {
            'Id': name,
            'Config': {
                'Labels': {'com.docker.compose.project': 'example', 'com.docker.compose.service': name},
                'Image': 'nginx' if name == 'gateway' else 'app',
            },
            'HostConfig': {'PortBindings': ports if name == 'gateway' else None},
            'State': status,
            'RestartCount': 0,
        }

    @patch.object(release, 'inspect_containers')
    @patch.object(release, 'dc')
    def test_all_services_must_be_present_and_healthy(self, dc, inspect):
        dc.return_value = ' '.join(release.ALL)
        rows = inspect.return_value = [self.container(name) for name in release.ALL]
        self.assertEqual(set(release.containers(release.ALL)), set(release.ALL))
        dc.assert_called_once_with('ps', '-q', *release.ALL)
        for section, changes in (
            ('State', {'OOMKilled': True}),
            ('State', {'Status': 'paused'}),
            ('State', {'Health': {'Status': 'unhealthy'}}),
            ('Config', {'Image': 'previous'}),
            ('HostConfig', {'PortBindings': {'8000/tcp': []}}),
        ):
            with self.subTest(changes=changes), patch.dict(rows[0][section], changes):
                with self.assertRaises(RuntimeError):
                    release.containers(release.ALL)
        rows[0] = rows[1]
        with self.assertRaises(RuntimeError):
            release.containers(release.ALL)
        dc.return_value = 'web gateway'
        with self.assertRaises(RuntimeError):
            release.containers(release.CORE)

    @patch.object(release.subprocess, 'run')
    def test_mismatched_monorepo_revisions_fail_before_http(self, run):
        with patch.dict(os.environ, BACKEND_COMMIT='b' * 40):
            with self.assertRaisesRegex(RuntimeError, 'same full monorepo commit'):
                release.http()
        run.assert_not_called()

    @patch.object(release.subprocess, 'run')
    def test_maintenance_never_probes_the_public_site(self, run):
        release.http(loopback_only=True)
        self.assertEqual(run.call_count, 1)
        args = run.call_args.args[0]
        self.assertEqual(args[-3:], ['http://127.0.0.1:18080', '--host', 'example.org'])
        self.assertIn('--commits', args)
        release.http()
        self.assertEqual(run.call_count, 3)
        self.assertEqual(run.call_args.args[0][-1], 'https://example.org')

    @patch.object(release, 'containers', return_value={})
    @patch.object(release, 'http')
    @patch.object(release, 'time')
    def test_observation_uses_monotonic_deadlines_and_a_final_full_check(self, clock, http, containers):
        times = []
        now = [0]
        clock.monotonic.side_effect = lambda: now[0]
        clock.sleep.side_effect = lambda seconds: now.__setitem__(0, now[0] + seconds)

        def probe(light):
            times.append((now[0], light))
            now[0] += 3

        http.side_effect = probe
        release.observe()
        self.assertEqual(times, [(n, n < 900) for n in range(0, 901, 30)])
        self.assertEqual(containers.call_count, 32)

    @patch.object(release, 'http')
    @patch.object(release, 'containers')
    def test_restarts_stop_observation(self, containers, http):
        containers.side_effect = [{'web': ('id', i, 'start')} for i in (0, 1)]
        with self.assertRaisesRegex(RuntimeError, 'restart'):
            release.observe()
        http.assert_called_once_with(light=True)
