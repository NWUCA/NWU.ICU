"""Validate the real Compose merge without starting any containers."""
import json
import os
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
BACKEND_IMAGE = 'ghcr.io/nwuca/nwu.icu@sha256:' + 'a' * 64
GATEWAY_IMAGE = 'ghcr.io/nwuca/nwu.icu-gateway@sha256:' + 'b' * 64


@unittest.skipUnless(shutil.which('docker'), 'Docker Compose CLI is required for config validation')
class RegistryComposeTests(unittest.TestCase):
    def assert_single_gateway(self, config, port):
        self.assertNotIn('proxy-network', config['networks'])
        for name, service in config['services'].items():
            with self.subTest(service=name):
                if name != 'gateway':
                    self.assertFalse(service.get('ports'))
                    continue
                (binding,) = service['ports']
                self.assertEqual(binding['host_ip'], '127.0.0.1')
                self.assertEqual(binding['published'], port)
                self.assertEqual(binding['target'], 80)
                self.assertEqual(set(service['networks']), {'app-network', 'archive-transfer'})
        self.assertIn('app-network', config['services']['web']['networks'])

    def test_database_requires_a_nonempty_password_and_preserves_its_value(self):
        with tempfile.TemporaryDirectory() as directory:
            env_file = Path(directory) / 'compose.env'
            env = {**os.environ, 'ENV_FILE': str(env_file)}
            env.pop('DB_PASSWORD', None)
            settings = (ROOT / '.env.production.example').read_text().splitlines()
            defaults = ''.join(line + '\n' for line in settings if not line.startswith('DB_PASSWORD='))
            command = [
                'docker',
                'compose',
                '--env-file',
                str(env_file),
                '-f',
                str(ROOT / 'docker-compose.production.yaml'),
            ]
            for assignment in ('', 'DB_PASSWORD=\n'):
                with self.subTest(assignment=assignment):
                    env_file.write_text(defaults + assignment)
                    result = subprocess.run(
                        command + ['config', '--quiet'], env=env, capture_output=True, text=True
                    )
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('DB_PASSWORD', result.stderr)
            env_file.write_text(defaults + 'DB_PASSWORD=test=value==\n')
            db = self.config(command, env)['services']['db']['environment']
            self.assertEqual(db['POSTGRES_PASSWORD'], 'test=value==')

    def test_registry_override_removes_build_and_preserves_persistent_services(self):
        with tempfile.TemporaryDirectory() as directory:
            env_file = Path(directory) / 'compose.env'
            env_file.write_text(
                'DB_NAME=test\nDB_USER=test\nDB_PASSWORD=not-a-production-secret\n'
                'MEDIA_STORAGE_HOST_PATH=/tmp/nwuicu-config/media\n'
                'STATIC_STORAGE_HOST_PATH=/tmp/nwuicu-config/static\n'
                'RESOURCE_INDEX_HOST_PATH=/tmp/nwuicu-config/index\n'
                'RESOURCE_STORAGE_HOST_PATH=/tmp/nwuicu-config/resources\n'
            )
            env = {
                **os.environ,
                'ENV_FILE': str(env_file),
                'BACKEND_IMAGE': BACKEND_IMAGE,
                'GATEWAY_IMAGE': GATEWAY_IMAGE,
            }
            # Test container variables take precedence over Compose's --env-file.
            for line in env_file.read_text().splitlines():
                env.pop(line.split('=', 1)[0], None)
            command = [
                'docker',
                'compose',
                '--env-file',
                str(env_file),
                '-f',
                str(ROOT / 'docker-compose.production.yaml'),
            ]
            base = self.config(command, env)
            merged = self.config(
                command + ['-f', str(ROOT / 'deploy/docker-compose.server.registry.example.yaml')],
                env,
            )
        self.assertEqual(merged['name'], 'nwuicu')
        # Exercise the preflight against Compose's real command expansion and volume names.
        with patch.object(sys, 'path', [str(ROOT / 'deploy'), *sys.path]):
            preflight = runpy.run_path(str(ROOT / 'deploy/verify-release-compose.py'))
        with patch.dict(
            os.environ,
            BACKEND_IMAGE=BACKEND_IMAGE,
            GATEWAY_IMAGE=GATEWAY_IMAGE,
            GATEWAY_PORT='18080',
            COMPOSE_PROJECT_NAME='nwuicu',
            POSTGRES_VOLUME_NAME='nwuicu_pgdata',
        ):
            preflight['verify_services'](merged, local_build=False)
        binds = {
            '/app/media': 'media',
            '/app/data': 'index',
            '/app/staticfiles': 'static',
            '/resource-storage': 'resources',
        }
        mounts = [
            dict(Type='bind', Destination=target, Source=f'/tmp/nwuicu-config/{folder}', RW=True)
            for target, folder in binds.items()
        ]
        mounts.append(
            dict(Type='volume', Destination='/app/archive-cache', Name='nwuicu_archive-cache', RW=True)
        )
        preflight['verify_storage'](merged, {'Mounts': mounts})
        services = merged['services']
        for name in ['web', 'cron', 'resource-worker', 'archive-worker', 'zip-transfer', 'gateway']:
            with self.subTest(service=name):
                self.assertNotIn('build', services[name])
                self.assertEqual(services[name]['pull_policy'], 'never')
                self.assertEqual(
                    services[name]['image'],
                    GATEWAY_IMAGE if name == 'gateway' else BACKEND_IMAGE,
                )
                self.assertEqual(services[name]['volumes'], base['services'][name]['volumes'])
                self.assertEqual(services[name]['networks'], base['services'][name]['networks'])
        self.assertEqual(services['db'], base['services']['db'])
        transfer = services['zip-transfer']
        self.assertEqual(services['gateway']['stop_signal'], 'SIGQUIT')
        for name in ('gateway', 'zip-transfer'):
            self.assertIn(services[name]['stop_grace_period'], ('330s', '5m30s'))
        self.assertNotIn('archive-cleaner', services)
        self.assertEqual(transfer['command'], ['/zip-transfer'])
        self.assertFalse(transfer.get('ports'))
        self.assertFalse(transfer.get('environment'))
        self.assertEqual(set(transfer['networks']), {'archive-transfer'})
        self.assertTrue(merged['networks']['archive-transfer']['internal'])
        self.assertTrue(transfer['read_only'])
        self.assertEqual(len(transfer['volumes']), 1)
        self.assertTrue(transfer['volumes'][0]['read_only'])
        self.assertEqual(merged['volumes']['pgdata'], {'name': 'nwuicu_pgdata', 'external': True})
        self.assertEqual(merged['volumes']['archive-cache'], base['volumes']['archive-cache'])
        self.assert_single_gateway(base, '18080')
        self.assert_single_gateway(merged, '18080')
        self.assertIn('exec gunicorn', services['web']['command'][2])
        self.assertNotIn('migrate', services['web']['command'][2])
        self.assertEqual(
            services['archive-worker']['command'], ['python', '-m', 'scripts.run_archive_worker']
        )
        self.assertEqual(services['web']['environment']['RESOURCE_DOWNLOAD_X_ACCEL'], 'true')
        resources = next(m for m in services['gateway']['volumes'] if m['target'] == '/srv/resources')
        self.assertTrue(resources['read_only'])
        self.assertEqual(
            resources['source'],
            next(m['source'] for m in services['web']['volumes'] if m['target'] == '/resource-storage'),
        )

    def test_custom_project_network_uid_and_volume_are_read_from_configuration(self):
        env_file = ROOT / '.env.production.example'
        env = {
            **os.environ,
            'ENV_FILE': str(env_file),
            'COMPOSE_PROJECT_NAME': 'campus-example',
            'PROXY_NETWORK_NAME': 'campus-proxy',
            'GATEWAY_NETWORK_ALIAS': 'campus-gateway',
            'UPLOAD_UID': '12001',
            'UPLOAD_GID': '12002',
            'POSTGRES_VOLUME_NAME': 'campus-existing-db',
            'BACKEND_PORT': '19000',
            'GATEWAY_PORT': '19080',
            'BACKEND_COMMIT': 'a' * 40,
            'FRONTEND_COMMIT': 'a' * 40,
            'BACKEND_IMAGE': BACKEND_IMAGE,
            'GATEWAY_IMAGE': GATEWAY_IMAGE,
        }
        command = [
            'docker',
            'compose',
            '--env-file',
            str(env_file),
            '-f',
            str(ROOT / 'docker-compose.production.yaml'),
        ]
        base = self.config(command, env)
        self.assertEqual(base['name'], 'campus-example')
        self.assert_single_gateway(base, '19080')
        bridge = self.config(
            command + ['-f', str(ROOT / 'deploy/docker-compose.proxy-network.yaml')], env
        )
        self.assertEqual(bridge['networks']['proxy-network']['name'], 'campus-proxy')
        self.assertFalse(any(service.get('ports') for service in bridge['services'].values()))
        self.assertEqual(
            set(bridge['services']['gateway']['networks']),
            {'app-network', 'archive-transfer', 'proxy-network'},
        )
        self.assertIn(
            'campus-gateway', bridge['services']['gateway']['networks']['proxy-network']['aliases']
        )
        self.assertEqual(base['services']['web']['build']['args']['UPLOAD_UID'], '12001')
        self.assertEqual(base['services']['web']['build']['args']['UPLOAD_GID'], '12002')
        for name in ('web', 'zip-transfer', 'gateway'):
            with self.subTest(name=name):
                build = base['services'][name]['build']
                context = ROOT.parent / 'frontend' if name == 'gateway' else ROOT
                self.assertEqual(Path(build['context']), context)
                self.assertEqual(build['args']['BACKEND_COMMIT'], 'a' * 40)
                self.assertEqual(
                    build['args']['BACKEND_GITHUB_URL'], 'https://github.com/NWUCA/NWU.ICU'
                )
        gateway_args = base['services']['gateway']['build']['args']
        self.assertEqual(gateway_args['FRONTEND_COMMIT'], 'a' * 40)
        self.assertEqual(gateway_args['FRONTEND_GITHUB_URL'], gateway_args['BACKEND_GITHUB_URL'])
        self.assertEqual(
            base['services']['web']['healthcheck']['test'], ['CMD', 'python', 'scripts/healthcheck.py']
        )
        merged = self.config(
            command + ['-f', str(ROOT / 'deploy/docker-compose.server.registry.example.yaml')], env
        )
        self.assertEqual(merged['volumes']['pgdata']['name'], 'campus-existing-db')
        # A stale BACKEND_PORT in the server environment cannot publish Gunicorn.
        self.assert_single_gateway(merged, '19080')

    def config(self, command, env):
        result = subprocess.run(
            command + ['config', '--format', 'json'], env=env, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)


if __name__ == '__main__':
    unittest.main()
