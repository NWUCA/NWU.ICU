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
    keys = ('COMPOSE_PROJECT_NAME', 'DB_USER', 'NWU_TEST_IMAGE')
    print(json.dumps([args, *(os.getenv(key) for key in keys)]), file=log)
if args[0] == 'info':
    print(Path('docker').resolve())
elif args[:2] == ['compose', 'ps']:
    if os.getenv('OFFLINE'):
        sys.exit(1)
    print('web', 'changed' if Path('changed').exists() else 'original', 'running')
elif args[0]=='build' or args[-2:]==['config','--quiet']:
    pass
elif args[:2] == ['image', 'inspect']:
    sys.exit(int(os.getenv('INSPECT_STATUS', 0)))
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
                ['bash', 'scripts/test.sh', *options],
                cwd=root,
                env={
                    'PATH': f"{root}:{os.environ['PATH']}",
                    'COMPOSE_PROJECT_NAME': 'custom-dev',
                    'DB_USER': 'dev-user',
                    'NWU_TEST_IMAGE': 'unrelated:latest',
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
            result, calls = self.run_checks('community::', RUN_STATUS=str(status))
            self.assertEqual(result.returncode, status, result.stderr)
            before, run, stop, after = calls
            self.assertEqual(before, after)
            self.assertEqual(before[0][:2], ['compose', 'ps'])
            self.assertEqual(before[1:], ['custom-dev', 'dev-user', 'unrelated:latest'])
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
            run_command = base + ['run', '--build', '--rm', '-T', 'test']
            self.assertEqual(run[0][: len(run_command)], run_command)
            self.assertEqual(run[0][-2:], ['test', 'community::'])
            self.assertEqual(run[1:], [None, None, ''])
            self.assertEqual(stop, [base + ['stop', 'db'], None, None, ''])
        self.assertEqual(len(projects), 2)

    def test_deploy_checks_build_runtime_without_docker_socket(self):
        result, calls = self.run_checks('--deploy-checks')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls[1][0][-2:], ['config', '--quiet'])
        self.assertEqual(calls[2][0], ['build', '--target', 'runtime', '.'])
        self.assertEqual(calls[1][0][:9], calls[3][0][:9])
        self.assertNotIn('docker.sock', str(calls))

    def test_prebuilt_image_runs_in_the_isolated_project_without_rebuilding(self):
        image = 'nwuicu-ci-test:' + 'a' * 40
        result, calls = self.run_checks('--test-image', image)
        self.assertEqual(result.returncode, 0, result.stderr)
        before, config, inspect, run, stop, after = calls
        self.assertEqual(before, after)
        self.assertEqual(inspect[0], ['image', 'inspect', '--', image])
        base = config[0][:-2]
        self.assertEqual(config[0][-2:], ['config', '--quiet'])
        self.assertRegex(base[4], r'^nwuicu-test-[a-f0-9-]+$')
        self.assertEqual(run[0][: len(base) + 4], base + ['run', '--rm', '-T', 'test'])
        self.assertEqual(run[0][-1], 'test')
        self.assertEqual(stop[0], base + ['stop', 'db'])
        for call in (config, run, stop):
            self.assertEqual(call[1:], [None, None, image])

    def test_missing_prebuilt_image_does_not_start_the_database_or_rebuild(self):
        result, calls = self.run_checks('--test-image', 'missing:local', INSPECT_STATUS='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any('run' in args or 'build' in args for args, *_ in calls))
        self.assertEqual(calls[-2][0][-2:], ['stop', 'db'])
        self.assertEqual(calls[0], calls[-1])

    def test_container_rejects_silently_skipped_database_tests(self):
        _, calls = self.run_checks('--test-image', 'nwuicu-ci-test:local')
        run = next(args for args, *_ in calls if 'run' in args)
        command = run[run.index('sh'):]
        self.assertIn('"$binary" --include-ignored --test-threads=1 "$@"', command[2])
        for env in ({}, {'NWU_INTEGRATION': '0'}):
            result = subprocess.run(command, env=env, text=True, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('NWU_INTEGRATION=1', result.stderr)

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
