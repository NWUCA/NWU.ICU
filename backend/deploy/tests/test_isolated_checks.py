"""Exercise scripts/test.sh with fake Docker and socket listings."""

import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


class IsolatedChecksTests(unittest.TestCase):
    def run_checks(self, *options, **overrides):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'scripts').mkdir()
            script = Path(__file__).resolve().parents[2] / 'scripts' / 'test.sh'
            shutil.copy(script, root / 'scripts')
            docker = root / 'docker'
            docker.write_text(
                """#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
with open('calls', 'a') as log:
    print(json.dumps([args, os.getenv('COMPOSE_PROJECT_NAME'), os.getenv('DB_USER')]), file=log)
if args[0] == 'info':
    print(Path('docker').resolve())
elif args[:2] == ['compose', 'ps']:
    if os.getenv('OFFLINE'):
        sys.exit(1)
    print('web', 'changed' if Path('changed').exists() else 'original', 'running')
elif 'run' in args:
    if os.getenv('CHANGE_DEV'):
        Path('changed').touch()
    sys.exit(int(os.getenv('RUN_STATUS', 0)))
elif args[-2:] == ['stop', 'db']:
    sys.exit(int(os.getenv('STOP_STATUS', 0)))
else:
    raise AssertionError(args)
"""
            )
            ss = root / 'ss'
            ss.write_text('#!/bin/sh\nprintf "%s" "$BUSY"\n')
            docker.chmod(0o755)
            ss.chmod(0o755)
            result = subprocess.run(
                ['bash', 'scripts/test.sh', *options, '-k', 'one or two'],
                cwd=root,
                env={
                    'PATH': f"{root}:{os.environ['PATH']}",
                    'COMPOSE_PROJECT_NAME': 'custom-dev',
                    'DB_USER': 'dev-user',
                    **overrides,
                },
                text=True,
                capture_output=True,
            )
            calls = [json.loads(line) for line in (root / 'calls').read_text().splitlines()]
            return result, calls

    def test_success_and_failure_only_stop_the_unique_test_db(self):
        projects = set()
        for status in (0, 42):
            result, calls = self.run_checks(RUN_STATUS=str(status))
            self.assertEqual(result.returncode, status, result.stderr)
            before, run, stop, after = calls
            self.assertEqual(before, after)
            self.assertEqual(before[0][:2], ['compose', 'ps'])
            self.assertEqual(before[1:], ['custom-dev', 'dev-user'])
            project = run[0][4]
            self.assertRegex(project, r'^nwuicu-test-[a-f0-9-]+$')
            projects.add(project)
            base = [
                'compose',
                '--env-file',
                '.env.test',
                '-p',
                project,
                '-f',
                'docker-compose.yaml',
                '-f',
                'docker-compose.test.yaml',
            ]
            run_command = base + ['run', '--rm', '-T', 'test']
            self.assertEqual(run[0][: len(run_command)], run_command)
            self.assertEqual(run[0][-2:], ['-k', 'one or two'])
            self.assertEqual(run[1:], [None, None])
            self.assertEqual(stop, [base + ['stop', 'db'], None, None])
        self.assertEqual(len(projects), 2)

    def test_deploy_checks_limit_root_and_cli_to_separate_read_only_runs(self):
        result, calls = self.run_checks('--deploy-checks')
        self.assertEqual(result.returncode, 0, result.stderr)
        runs = [args for args, *_ in calls if 'run' in args]
        self.assertEqual(len(runs), 3)
        standard, guard, config = runs
        self.assertNotIn('--deploy-checks', standard)
        self.assertNotIn('--user', standard)
        self.assertEqual(guard[guard.index('--user') + 1], '0')
        self.assertNotIn('--user', config)
        self.assertIn('docker-compose:ro', ' '.join(config))
        for args in (guard, config):
            self.assertEqual(args[:9], standard[:9])
            self.assertIn(':/app:ro', ' '.join(args))
            self.assertNotIn('docker.sock', ' '.join(args))

    def test_unavailable_engine_or_busy_port_never_starts_or_stops_containers(self):
        for case in ({'OFFLINE': '1'}, {'BUSY': 'LISTEN'}):
            result, calls = self.run_checks(**case)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual([args[:2] for args, *_ in calls], [['compose', 'ps']])

    def test_failed_cleanup_or_changed_development_stack_fails_the_run(self):
        for case in ({'STOP_STATUS': '1'}, {'CHANGE_DEV': '1'}):
            result, calls = self.run_checks(**case)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(calls[-1][0][:2], ['compose', 'ps'])


if __name__ == '__main__':
    unittest.main()
