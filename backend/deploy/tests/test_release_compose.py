"""Run the release loader and preflight against fake Git and Docker executables."""

import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

DEPLOY = Path(__file__).resolve().parents[1]
BACKEND = 'registry.example/backend@sha256:' + 'c' * 64
GATEWAY = 'registry.example/gateway@sha256:' + 'd' * 64


class ReleaseComposeTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.resources = self.root / 'private-resources'
        self.resources.mkdir()
        self.sample = self.resources / 'sample.pdf'
        self.sample.write_bytes(b'private data')
        self.uid, self.gid = os.geteuid() or 10001, os.getegid() or 10001
        if os.geteuid() == 0:
            os.chown(self.resources, self.uid, self.gid)
            os.chown(self.sample, self.uid, self.gid)
        self.current = self.release('current', 'a', BACKEND, GATEWAY)
        self.env = {
            'PATH': str(self.root) + ':' + os.environ['PATH'],
            'ENV_FILE': str(self.current.parent / 'config.env'),
            'DB_CONTAINER': 'selected',
            'SITE_BOOTSTRAP_SHA256': 'f' * 64,
            'RESOURCE_TEST_PATH': '/sample.pdf',
            'MEDIA_STORAGE_HOST_PATH': '/private/media',
            'STATIC_STORAGE_HOST_PATH': '/private/static',
        }
        git = self.root / 'git'
        git.write_text(
            """#!/bin/sh
case "$*" in
  'rev-parse --show-toplevel') realpath .. ;;
  '-C ../frontend rev-parse --show-toplevel')
    test -d ../frontend || exit 1
    if test -e ../frontend/.git; then realpath ../frontend; else realpath ..; fi ;;
  'rev-parse HEAD') cat ../commit ;;
  '-C ../new_nwu_icu_frontend rev-parse HEAD') cat ../new_nwu_icu_frontend/commit ;;
  '-C .. status --porcelain --untracked-files=normal')
    if test -f ../dirty; then echo ' M frontend/Dockerfile'; fi ;;
  *) exit 1 ;;
esac
"""
        )
        git.chmod(0o755)
        docker = self.root / 'docker'
        docker.write_text(
            '''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
if args[0] == 'compose':
    assert args[1:7] == ['--env-file', os.environ['ENV_FILE'], '-f',
        'docker-compose.production.yaml', '-f', '../docker-compose.server.yaml']
    args = args[7:]
if args == ['fixture']:
    print(*(os.environ.get(name, '-') for name in (
        'COMPOSE_PROJECT_NAME', 'BACKEND_IMAGE', 'GATEWAY_IMAGE', 'SITE_BOOTSTRAP_SHA256')))
else:
    print('private diagnostic', file=sys.stderr)
    print(json.loads(Path('../responses').read_text())[' '.join(args)])
'''
        )
        docker.chmod(0o755)
        self.services = {
            name: {'image': BACKEND, 'pull_policy': 'never'}
            for name in ('web', 'gateway', 'resource-worker', 'archive-worker', 'cron', 'zip-transfer')
        }
        self.services['gateway'].update(
            image=GATEWAY,
            ports=[dict(host_ip='127.0.0.1', published='18080', target=80, protocol='tcp')],
            networks={'app-network': {}, 'archive-transfer': {}},
        )
        self.services['web'].update(
            command=['bash', '-c', 'exec gunicorn settings.wsgi:application --workers ${WORKERS:-3}'],
            environment=dict(DB_NAME='business', DB_HOST='db', DB_PORT='5432'),
            networks={'app-network': {}},
        )
        self.services['db'] = {
            'volumes': [dict(type='volume', source='pgdata', target='/var/lib/postgresql/data')]
        }

        def bind(path, target, read_only=False):
            source = str(self.resources) if path == 'resources' else f'/private/{path}'
            return dict(type='bind', source=source, target=target, read_only=read_only)

        archive = dict(type='volume', source='archive-cache', target='/app/archive-cache')
        for service in ('web', 'cron', 'resource-worker'):
            self.services[service]['volumes'] = [
                bind('media', '/app/media'),
                bind('index', '/app/data'),
                bind('resources', '/resource-storage'),
                dict(type='volume', source='guest-uploads', target='/app/guest-uploads'),
            ]
        self.services['web']['volumes'].extend([bind('static', '/app/staticfiles'), archive])
        self.services['gateway']['volumes'] = [
            bind('static', '/srv/django-static', True),
            bind('resources', '/srv/resources', True),
        ]
        self.services['archive-worker']['volumes'] = [
            archive.copy(),
            bind('resources', '/resource-storage', True),
        ]
        self.services['zip-transfer']['volumes'] = [dict(archive, read_only=True)]
        self.config = {
            'name': 'current',
            'networks': {'app-network': {'name': 'app'}},
            'volumes': {
                'pgdata': {'external': True, 'name': 'live'},
                'archive-cache': {'name': 'current_archive-cache'},
                'guest-uploads': {'name': 'current_guest-uploads'},
            },
            'services': self.services,
        }
        self.web = {
            'State': {'Status': 'exited'},
            'Mounts': [
                dict(Type='bind', Destination='/app/media', Source='/private/media', RW=True),
                dict(Type='bind', Destination='/app/data', Source='/private/index', RW=True),
                dict(Type='bind', Destination='/app/staticfiles', Source='/private/static', RW=True),
                dict(Type='bind', Destination='/resource-storage', Source=str(self.resources), RW=True),
                dict(
                    Type='volume',
                    Destination='/app/guest-uploads',
                    Name='current_guest-uploads',
                    RW=True,
                ),
                dict(
                    Type='volume',
                    Destination='/app/archive-cache',
                    Name='current_archive-cache',
                    RW=True,
                ),
            ],
            'Config': {
                'Labels': {
                    'com.docker.compose.project': 'current',
                    'com.docker.compose.service': 'web',
                },
            },
        }
        self.db = {
            'Id': 'pg',
            'Name': '/pgsql',
            'Config': {'Env': ['POSTGRES_DB=business', 'SECRET=private value']},
            'State': {'Status': 'running', 'Health': {'Status': 'healthy'}},
            'Mounts': [{'Destination': '/var/lib/postgresql/data', 'Name': 'live'}],
            'NetworkSettings': {'Networks': {'app': {'Aliases': ['db']}}},
        }

    def release(self, name, digit, backend, gateway, *, split=False):
        directory = self.root / name
        cwd = directory / ('NWU.ICU' if split else 'backend')
        (cwd / 'deploy').mkdir(parents=True)
        frontend = directory / ('new_nwu_icu_frontend' if split else 'frontend')
        frontend.mkdir()
        for script in (*DEPLOY.glob('*.sh'), *DEPLOY.glob('*.py')):
            shutil.copy(script, cwd / 'deploy')
        (cwd / '.env.production.example').touch()
        (cwd / 'docker-compose.production.yaml').touch()
        (directory / 'docker-compose.server.yaml').touch()
        (directory / 'config.env').write_text(
            f'COMPOSE_PROJECT_NAME={name}\nGATEWAY_PORT=18080\n'
            'DB_NAME=business\nPOSTGRES_VOLUME_NAME=live\n'
            f'RESOURCE_STORAGE_HOST_PATH={self.resources}\n'
            f'UPLOAD_UID={self.uid}\nUPLOAD_GID={self.gid}\n'
        )
        commit = digit * 40
        (directory / 'commit').write_text(commit)
        frontend_commit = 'e' * 40 if split else commit
        if split:
            (frontend / 'commit').write_text(frontend_commit)
        (directory / 'release-images.env').write_text(
            f'BACKEND_COMMIT={commit}\nFRONTEND_COMMIT={frontend_commit}\n'
            f'BACKEND_IMAGE={backend}\nGATEWAY_IMAGE={gateway}\n'
        )
        return cwd

    def shell(self, command):
        result = subprocess.run(
            ['bash', '-c', 'set -euo pipefail; ' + command],
            cwd=self.current,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertNotIn('private', result.stdout + result.stderr)
        return result

    def check(self, local=False, **overrides):
        responses = {
            'config --format json': json.dumps(self.config),
            'ps --all -q web': 'web',
            'ps --all -q db': 'pg',
            'inspect --type container web selected': json.dumps([self.web, self.db]),
            'ps -q --filter network=app': 'pg',
            'inspect --type container pg': json.dumps([self.db]),
            **overrides,
        }
        (self.current.parent / 'responses').write_text(json.dumps(responses))
        mode = ' --local-build' if local else ''
        return self.shell(
            f'source deploy/release-compose.sh{mode}; '
            f'python3 -B "{DEPLOY}/verify-release-compose.py"{mode}'
        )

    def test_cutover_pauses_only_the_old_gateway_and_aborts_on_busy_or_failed_service(self):
        command = """
source deploy/release-compose.sh
export RELEASE_STATE_DIR="$PWD" RESOURCE_STORAGE_HOST_PATH=/source RESOURCE_TEST_PATH=/sample
if [[ $failure == wrong ]]; then OLD_GATEWAY_ID=other; fi
if [[ $failure == earlier ]]; then
    OLD_GATEWAY_ID=gateway OLD_GATEWAY_STARTED_AT=earlier OLD_GATEWAY_RESTARTS=0
fi
dc() {
    case "$*" in
        'ps -q gateway')
            if [[ $failure == missing && ! -f changed ]]; then return 0; fi
            if [[ $failure == replaced && -f changed || $failure == swap && -f zipped ]]; then
                echo replacement
            else echo gateway; fi ;;
        'ps -q web') if [[ -f changed ]]; then echo new; else echo old; fi ;;
        up*zip-transfer) echo zip; touch zipped; [[ $failure != zip ]] ;;
        up*'web gateway') echo web; touch changed ;;
        up*gateway) echo gateway ;;
        up*web) echo web; touch changed ;;
        'exec -T --user resource-reader gateway test -r /srv/resources/sample') echo sample ;;
        'exec -T gateway nginx -t') echo validate ;;
        'exec -T gateway nginx -s reload') echo reload ;;
        *) return 99 ;;
    esac
}
docker() {
    case "$*" in
        'inspect --type container --format '*Mounts*) echo '/source false' ;;
        'inspect --type container --format '*)
            if [[ $failure == restart && -f waited ]]; then echo 'running new 0'
            elif [[ $failure == count && -f zipped ]]; then echo 'running old 1'
            elif [[ $failure == stopped && -f zipped ]]; then echo 'exited old 0'
            else echo 'running old 0'; fi ;;
        'exec gateway grep -Fq '*) [[ $failure != legacy ]] ;;
        'exec gateway mkdir /run/nwuicu-drain-downloads') echo pause; [[ $failure != existing ]] ;;
        'exec gateway stat -c %d:%i:%Z /run/nwuicu-drain-downloads')
            if [[ $failure == cleared && -f zipped ]]; then return 1
            elif [[ $failure == another && -f zipped ]]; then echo new
            else echo ours; fi ;;
        'exec -i gateway sh -s') echo wait; touch waited; [[ $failure != busy ]] ;;
        'exec gateway rmdir /run/nwuicu-drain-downloads') echo resume ;;
        *) return 99 ;;
    esac
}
switch_core ${option:-}
"""
        for failure, option, ok, expected in (
            ('missing', '', False, ''),
            ('missing', '--allow-missing', True, 'zip web'),
            ('wrong', '', False, ''),
            ('earlier', '', False, ''),
            ('existing', '', False, 'pause'),
            ('busy', '', False, 'pause wait resume'),
            ('zip', '', False, 'pause wait zip resume'),
            ('restart', '', False, 'pause wait'),
            ('count', '', False, 'pause wait zip'),
            ('stopped', '', False, 'pause wait zip'),
            ('swap', '', False, 'pause wait zip'),
            ('cleared', '', False, 'pause wait zip'),
            ('another', '', False, 'pause wait zip'),
            ('legacy', '', True, 'wait zip wait web validate reload'),
            ('replaced', '', True, 'pause wait zip web'),
            ('none', '', True, 'pause wait zip web validate reload resume'),
            (
                'none',
                '--first-download',
                True,
                'pause wait zip gateway sample web validate reload resume',
            ),
        ):
            with self.subTest(failure=failure, option=option):
                for name in ('changed', 'zipped', 'waited', 'download-windows'):
                    (self.current / name).unlink(missing_ok=True)
                result = self.shell(f'failure={failure} option={option}\n' + command)
                self.assertEqual(result.returncode == 0, ok, result.stderr)
                self.assertEqual(result.stdout.split(), expected.split(), result.stderr)
                if 'wait' in expected:
                    window = (self.current / 'download-windows').read_text().split()
                    self.assertLessEqual(int(window[0]), int(window[1]))
                    self.assertEqual('paused' in window, 'pause' in expected)

    def test_reload_exports_manifests_and_old_release_cannot_inherit_new_values(self):
        old = self.release('old', 'b', 'old-backend', 'old-gateway', split=True).parent
        self.env.update(OLD=str(old), OLD_ENV_FILE=str(old / 'config.env'))
        (old / 'site-bootstrap.env').write_text('export SITE_BOOTSTRAP_SHA256=' + 'e' * 64)
        result = self.shell('source deploy/release-compose.sh; old_dc fixture; dc fixture')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout.splitlines(),
            ['old old-backend old-gateway ' + 'e' * 64, f'current {BACKEND} {GATEWAY} -'],
        )
        (old / 'new_nwu_icu_frontend/commit').write_text('9' * 40)
        result = self.shell('source deploy/release-compose.sh; old_dc fixture')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, '')
        for filename in ('site-bootstrap.env', 'release-images.env', 'NWU.ICU/deploy/load-config.sh'):
            (old / filename).unlink()
        result = self.shell('source deploy/release-compose.sh; old_dc fixture')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), 'old - - -')

    def test_rollback_to_monorepo_loads_its_own_manifest_or_literal_override(self):
        old = self.release('old', 'b', 'previous-app', 'previous-gateway').parent
        self.env.update(OLD=str(old), OLD_ENV_FILE=str(old / 'config.env'))
        result = self.shell('source deploy/release-compose.sh; old_dc fixture; dc fixture')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout.splitlines(),
            ['old previous-app previous-gateway -', f'current {BACKEND} {GATEWAY} -'],
        )
        (old / 'commit').write_text('9' * 40)
        result = self.shell('source deploy/release-compose.sh; old_dc fixture')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, '')
        (old / 'release-images.env').unlink()
        result = self.shell('source deploy/release-compose.sh; old_dc fixture')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), 'old - - -')

    def test_new_release_requires_a_clean_shared_checkout_and_matching_manifest(self):
        root = self.current.parent
        for path in (root / 'dirty', root / 'frontend/.git'):
            with self.subTest(path=path):
                path.touch()
                self.assertNotEqual(self.shell('source deploy/release-compose.sh').returncode, 0)
                path.unlink()
        manifest = root / 'release-images.env'
        manifest.write_text(manifest.read_text().replace('FRONTEND_COMMIT=a', 'FRONTEND_COMMIT=f'))
        self.assertNotEqual(self.shell('source deploy/release-compose.sh').returncode, 0)
        manifest.unlink()
        self.assertNotEqual(self.shell('source deploy/release-compose.sh').returncode, 0)

    def test_loader_rejects_wrong_plan_and_checkout(self):
        self.env['FRONTEND_COMMIT'] = '9' * 40
        self.assertNotEqual(self.shell('source deploy/release-compose.sh').returncode, 0)
        del self.env['FRONTEND_COMMIT']
        (self.current.parent / 'commit').write_text('9' * 40)
        self.assertNotEqual(self.shell('source deploy/release-compose.sh').returncode, 0)

    def test_pinned_images_compose_or_external_database(self):
        for db in ('pg', ''):
            result = self.check(**{'ps --all -q db': db})
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_gateway_rejects_unexpected_networks_and_network_mode(self):
        gateway = self.services['gateway']
        for key, value in (
            ('network_mode', 'host'),
            ('networks', {'app-network': {}}),
            ('networks', {**gateway['networks'], 'extra': {}}),
        ):
            with self.subTest(key=key, value=value):
                previous = gateway.copy()
                gateway[key] = value
                result = self.check()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('Gateway', result.stderr)
                gateway.clear()
                gateway.update(previous)

    def test_unreadable_sample_blocks_preflight_even_with_correct_mounts(self):
        self.sample.chmod(0)
        result = self.check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('RESOURCE_TEST_PATH', result.stderr)

    def test_backup_cannot_follow_stale_env_paths_behind_a_server_override(self):
        for key in ('MEDIA_STORAGE_HOST_PATH', 'STATIC_STORAGE_HOST_PATH'):
            previous = self.env[key]
            self.env[key] = '/wrong'
            result = self.check()
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(key, result.stderr)
            self.env[key] = previous

    def test_changed_bind_or_archive_source_rejected_even_when_all_new_services_agree(self):
        for mount in self.web['Mounts']:
            with self.subTest(target=mount['Destination']):
                key = 'Name' if mount['Type'] == 'volume' else 'Source'
                previous, mount[key] = mount[key], '/private/other'
                result = self.check()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(mount['Destination'], result.stderr)
                mount[key] = previous

    def test_missing_read_only_or_wrong_type_existing_web_mount_rejected(self):
        media = self.web['Mounts'].pop(0)
        self.assertNotEqual(self.check().returncode, 0)
        self.web['Mounts'].append(dict(media, RW=False))
        self.assertNotEqual(self.check().returncode, 0)
        self.web['Mounts'][-1] = dict(media, Type='volume')
        self.assertNotEqual(self.check().returncode, 0)

    def test_guest_storage_can_be_added_to_an_existing_release(self):
        self.web['Mounts'] = [m for m in self.web['Mounts'] if m['Destination'] != '/app/guest-uploads']
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_archive_can_be_introduced_only_when_no_old_archive_services_exist(self):
        self.web['Mounts'].pop()
        probe = 'ps --all -q archive-worker zip-transfer'
        result = self.check(**{probe: ''})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotEqual(self.check(**{probe: 'worker'}).returncode, 0)

    def test_each_target_service_must_use_the_shared_storage_and_expected_permissions(self):
        self.config['volumes']['other'] = {'name': 'unrelated-archive'}
        for service, target, change in (
            ('web', '/app/media', {'read_only': True}),
            ('cron', '/app/data', {'source': '/private/other'}),
            ('cron', '/app/guest-uploads', {'read_only': True}),
            ('resource-worker', '/app/guest-uploads', {'source': 'other'}),
            ('resource-worker', '/resource-storage', {'read_only': True}),
            ('archive-worker', '/resource-storage', {'read_only': False}),
            ('archive-worker', '/app/archive-cache', {'source': 'other'}),
            ('zip-transfer', '/app/archive-cache', {'read_only': False}),
            ('gateway', '/srv/django-static', {'read_only': False}),
            ('gateway', '/srv/resources', {'source': '/private/other'}),
            ('gateway', '/srv/resources', {'read_only': False}),
            ('gateway', '/srv/resources', {'type': 'volume'}),
        ):
            with self.subTest(service=service, target=target, change=change):
                mount = next(m for m in self.services[service]['volumes'] if m['target'] == target)
                original = mount.copy()
                mount.update(change)
                result = self.check()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(service, result.stderr)
                self.assertIn(target, result.stderr)
                mount.clear()
                mount.update(original)
        self.services['gateway']['volumes'].pop()
        self.assertNotEqual(self.check().returncode, 0)

    def test_local_build_uses_the_explicit_image_pair(self):
        self.env.update(
            BACKEND_COMMIT='a' * 40,
            FRONTEND_COMMIT='a' * 40,
            BACKEND_IMAGE='backend:v1',
            GATEWAY_IMAGE='gateway:v1',
        )
        (self.current.parent / 'release-images.env').unlink()
        for name, service in self.services.items():
            if name != 'db':
                service.update(image='gateway:v1' if name == 'gateway' else 'backend:v1', build={})
        result = self.check(local=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_wrong_digest_startup_and_database_fail_before_migration(self):
        for obj, key, invalid in (
            (self.services['cron'], 'image', GATEWAY),
            (self.services['gateway'], 'image', BACKEND),
            (self.services['web'], 'command', ['bash', '-c', 'python manage.py migrate']),
            (self.config, 'name', 'different'),
            (self.services['db']['volumes'][0], 'source', 'other'),
            (self.db['Mounts'][0], 'Name', 'other'),
            (self.db['Config'], 'Env', ['POSTGRES_DB=other']),
            (self.db['State'], 'Status', 'paused'),
            (self.db['NetworkSettings']['Networks']['app'], 'Aliases', []),
        ):
            with self.subTest(key=key):
                previous, obj[key] = obj[key], invalid
                self.assertNotEqual(self.check().returncode, 0)
                obj[key] = previous
        self.assertNotEqual(self.check(**{'ps --all -q db': 'other'}).returncode, 0)
        self.assertNotEqual(self.check(**{'ps -q --filter network=app': 'unexpected'}).returncode, 0)


if __name__ == '__main__':
    unittest.main()
