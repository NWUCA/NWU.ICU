"""Check the legacy installer refuses existing state before any mutations."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / 'scripts' / 'deploy-production.sh'


class FirstInstallGuardTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.calls = self.root / 'calls'
        docker = self.root / 'docker'
        docker.write_text(
            '''#!/usr/bin/env python3
import os, sys
from pathlib import Path
args = sys.argv[1:]
with open(os.environ['CALLS'], 'a') as log:
    log.write(' '.join(args) + '\\n')
mode = os.environ.get('MODE', '')
if mode == 'unavailable':
    sys.exit(1)
if args[:2] == ['ps', '-aq']:
    custom = mode == 'custom-project' and args[-1].endswith('campus-example')
    print('stopped-container' if mode == 'project' or custom else '')
elif args[:2] == ['ps', '-a']:
    print('pgsql' if mode == 'pgsql' else '')
elif args[:2] == ['volume', 'ls']:
    print('nwuicu_archive-cache' if mode == 'volume' else '')
elif mode == 'fresh' and args[0] == 'compose':
    assert os.environ['BACKEND_COMMIT'] == os.environ['FRONTEND_COMMIT'] == 'a' * 40
    assert Path(args[args.index('--env-file') + 1]).is_file()
    if args[-1] == 'publish-site-bootstrap':
        print('a' * 64)
else:
    raise AssertionError('Unexpected mutation: ' + repr(args))
'''
        )
        docker.chmod(0o755)
        self.env = {
            **os.environ,
            'PATH': str(self.root) + ':' + os.environ['PATH'],
            'CALLS': str(self.calls),
        }

    def test_explicit_install_flag_is_required(self):
        result = subprocess.run(['bash', str(SCRIPT)], env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertFalse(self.calls.exists())

    def test_configured_project_is_checked_before_installing(self):
        env_path = self.root / 'custom.env'
        env_path.write_text('COMPOSE_PROJECT_NAME=campus-example\n')
        result = subprocess.run(
            ['bash', str(SCRIPT), '--fresh-install', str(env_path)],
            env={**self.env, 'MODE': 'custom-project'},
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Existing NWU.ICU containers or persistent volumes', result.stderr)
        self.assertIn('com.docker.compose.project=campus-example', self.calls.read_text())

    @unittest.skipUnless(os.geteuid() == 0, 'The first-install flow requires root')
    def test_custom_project_is_used_for_startup_and_all_post_install_checks(self):
        # All Docker and directory-ownership operations stay inside these stubs.
        install = self.root / 'install'
        install.write_text('#!/bin/sh\nexit 0\n')
        install.chmod(0o755)
        git = self.root / 'git'
        git.write_text(
            '#!/bin/sh\n'
            'case "$4" in\n'
            '  --show-toplevel) echo "$REPO_ROOT" ;;\n'
            '  HEAD) echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ;;\n'
            '  --porcelain) echo "${DIRTY:-}" ;;\n'
            '  *) exit 2 ;;\n'
            'esac\n'
        )
        git.chmod(0o755)
        self.env['REPO_ROOT'] = str(SCRIPT.parents[2])
        template = SCRIPT.parents[1] / '.env.production.example'
        env_path = self.root / 'fresh.env'
        env_path.write_text(
            '# Remember to replace CHANGE_ME credentials before startup.\n'
            + template.read_text().replace('CHANGE_ME', 'test-only')
            + '\nCOMPOSE_PROJECT_NAME=campus-example\n'
            + f'DEPLOY_ROOT={self.root}\n'
            + f'RESOURCE_STORAGE_HOST_PATH={self.root}\n'
            + f'MEDIA_STORAGE_HOST_PATH={self.root}/media\n'
            + f'STATIC_STORAGE_HOST_PATH={self.root}/static\n'
            + f'RESOURCE_INDEX_HOST_PATH={self.root}/index\n'
        )
        command = ['bash', str(SCRIPT), '--fresh-install', os.path.relpath(env_path)]
        dirty = subprocess.run(
            command,
            env={**self.env, 'MODE': 'fresh', 'DIRTY': 'M frontend/src/App.vue'},
            capture_output=True,
            text=True,
        )
        self.assertEqual(dirty.returncode, 2)
        self.assertIn('working tree', dirty.stderr)
        env_path.write_text(env_path.read_text() + 'SECRET_KEY=CHANGE_ME\n')
        unset = subprocess.run(
            command, env={**self.env, 'MODE': 'fresh'}, capture_output=True, text=True
        )
        self.assertEqual(unset.returncode, 2)
        self.assertIn('still contains CHANGE_ME placeholders', unset.stderr)
        env_path.write_text(env_path.read_text().replace('SECRET_KEY=CHANGE_ME\n', ''))
        result = subprocess.run(
            command,
            env={**self.env, 'MODE': 'fresh'},
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = [line.split() for line in self.calls.read_text().splitlines()]
        compose_calls = [args for args in calls if args[0] == 'compose']
        self.assertEqual(len(compose_calls), 6)
        for args in compose_calls:
            self.assertEqual(args[args.index('-p') + 1], 'campus-example')
        self.assertIn('up', compose_calls[0])
        self.assertEqual(compose_calls[0][-1], 'db')
        self.assertEqual(compose_calls[1][-3:], ['web', '/nwuicu', 'init'])
        self.assertEqual(compose_calls[2][-3:], ['web', '/nwuicu', 'publish-site-bootstrap'])
        self.assertIn('gateway', compose_calls[3])
        self.assertEqual(compose_calls[4][-3:], ['resource-worker', '/nwuicu', 'check-resource-access'])
        self.assertEqual(compose_calls[5][-1], 'ps')

    def test_existing_or_unreadable_state_cannot_create_env_or_run_compose(self):
        for mode in ('project', 'pgsql', 'volume', 'unavailable'):
            with self.subTest(mode=mode):
                env_path = self.root / f'{mode}.env'
                result = subprocess.run(
                    ['bash', str(SCRIPT), '--fresh-install', str(env_path)],
                    env={**self.env, 'MODE': mode},
                    capture_output=True,
                    text=True,
                )
                self.assertNotEqual(result.returncode, 0)
                if mode != 'unavailable':
                    self.assertIn('Existing NWU.ICU containers or persistent volumes', result.stderr)
                self.assertFalse(env_path.exists())
        calls = self.calls.read_text().replace('com.docker.compose.project', 'label')
        self.assertNotIn('compose', calls)
