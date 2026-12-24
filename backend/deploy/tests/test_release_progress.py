"""Exercise real Bash/Python checkpoint and old-environment handoff with local fakes."""

import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

DEPLOY = Path(__file__).resolve().parents[1]
INIT = '''\
export RELEASE="$PWD/.." OLD="$FIXTURE/old" SNAPSHOT_ROOT="$FIXTURE" DB_CONTAINER=pg
RELEASE=$(realpath "$RELEASE")
RELEASE_ID=release_1
ENV_FILE="$RELEASE/config.env"
OLD_ENV_FILE="$OLD/config.env"
UMAMI_DATABASE=''
PROXY_CONTAINER=proxy
DOWNLOAD_ACCESS_LOG_FILE='/tmp/$(touch unexpected)'
RESOURCE_TEST_PATH='/资料/test file'
source deploy/release-compose.sh
release_init
'''
RESUME = 'source deploy/release-compose.sh --resume "$FIXTURE/release_1.state.json"\n'
RECOVER = RESUME.replace('--resume ', '--resume-rollback ')


class ReleaseProgressTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.state = self.root / 'release_1.state.json'
        self.cwd = self.root / 'new/backend'
        self.scripts = self.cwd / 'deploy'
        for name, digit in [('old', 'a'), ('new', 'b')]:
            root = self.root / name
            (root / 'backend/deploy').mkdir(parents=True)
            (root / 'frontend').mkdir()
            (root / 'backend/.env.production.example').touch()
            (root / 'backend/docker-compose.production.yaml').touch()
            (root / 'docker-compose.server.yaml').touch()
            (root / 'config.env').write_text(
                'COMPOSE_PROJECT_NAME=campus\nSECRET_KEY=private-password\n'
                f'INSTANCE={name}\nFIXTURE="{self.root}"\n'
            )
            (root / 'commit').write_text(digit * 40)
            (root / 'release-images.env').write_text(
                f'BACKEND_IMAGE={name}-app\nGATEWAY_IMAGE={name}-gateway\n'
                f'BACKEND_COMMIT={digit * 40}\nFRONTEND_COMMIT={digit * 40}\n'
            )
            shutil.copy(DEPLOY / 'load-config.sh', root / 'backend/deploy')
        digest = hashlib.sha256(b'fragment').hexdigest()
        self.fragment = self.root / '.site-bootstrap' / (digest + '.html')
        self.fragment.parent.mkdir()
        self.fragment.write_bytes(b'fragment')
        (self.root / 'old/site-bootstrap.env').write_text(f'SITE_BOOTSTRAP_SHA256={digest}\n')
        for script in (
            'release-compose.sh',
            'release-progress.sh',
            'release_state.py',
            'verify_rollback.py',
        ):
            shutil.copy(DEPLOY / script, self.scripts)
        self.fake(
            'git',
            """case "$*" in
  'rev-parse HEAD') cat ../commit ;;
  *'rev-parse --show-toplevel') realpath .. ;;
  *'status --porcelain'*) exit 0 ;;
  *) exit 1 ;;
esac""",
        )
        self.fake(
            'docker',
            """test "$INSTANCE" = old && test "$1" = compose || exit 1
shift 7
case "$*" in
  'ps -q web'|'ps -q gateway')
    if test -f "$FIXTURE/recovered"; then echo "$3"; fi ;;
  'ps --all -q gateway') ;;
  'up '*)
    echo "$* $BACKEND_IMAGE" >> "$FIXTURE/operations"
    case "$*" in *'web gateway') touch "$FIXTURE/recovered" ;; esac ;;
  *) exit 1 ;;
esac""",
        )
        (self.scripts / 'release_docker.py').write_text(
            """import hashlib, json, os
from pathlib import Path
root = Path(os.environ['FIXTURE'])
digest = hashlib.sha256(b'fragment').hexdigest()
def dc(*args):
    if args[0] == 'ps':
        assert os.environ['INSTANCE'] == 'new'
        return '\\n'.join(args[3:])
    assert os.environ['INSTANCE'] == 'old'
    assert 'OLD_GATEWAY_ID' not in os.environ
    from release_state import SERVICES
    services = {s: {'image': 'old-gateway' if s == 'gateway' else 'old-app'} for s in SERVICES}
    services['gateway']['environment'] = {'SITE_BOOTSTRAP_SHA256': digest}
    return json.dumps({'name': 'campus', 'services': services})
def inspect_containers(db, *ids):
    result = [{'Id': 'pg'}]
    for name in ids:
        result.append({
            'Id': 'original-' + name,
            'State': {'StartedAt': 'before'},
            'RestartCount': 2,
            'Image': 'old-gateway' if name == 'gateway' else 'old-app',
            'Config': {'Env': ['SECRET_KEY=not-saved', 'SITE_BOOTSTRAP_SHA256=' + digest],
                       'Cmd': ['old-service', name],
                       'Labels': {'com.docker.compose.service': name,
                                  'com.docker.compose.project': 'campus'}},
            'Mounts': [{'Destination': '/srv/old-static' if name == 'gateway' else '/app/staticfiles',
                        'Source': str(root), 'RW': name != 'gateway'}],
        })
    return result
def docker(*args):
    return 'changed' if (root / 'retagged').exists() else args[-1]
"""
        )
        (self.scripts / 'verify_resource_storage.py').write_text(
            'def verify_resource_storage(config): pass'
        )
        (self.scripts / 'verify-release-compose.py').write_text(
            """import os
def verify_services(config, local_build, previous_commands):
    assert len(previous_commands['web']) == 64
    assert os.environ['BACKEND_IMAGE'] == 'old-app'
    assert os.environ['FRONTEND_COMMIT'] == 'a' * 40
def verify_storage(config, web, previous_static):
    assert previous_static == '/srv/old-static'
    assert web['Mounts'][0]['Source'] == os.environ['FIXTURE']
def verify_live_database(config, db):
    assert db['Id'] == os.environ['DB_CONTAINER']
"""
        )
        (self.scripts / 'verify_release.py').write_text(
            """import os, sys
from pathlib import Path
assert Path.cwd().parent.name == 'old'
assert os.environ['GATEWAY_IMAGE'] == 'old-gateway'
assert os.environ['ROLLBACK_PROBE_IMAGE'] == 'new-app'
assert Path(os.environ['RELEASE_STATE_DIR']).name == 'rollback'
assert os.environ['RESOURCE_TEST_PATH'] == '/资料/test file'
with (Path(os.environ['FIXTURE']) / 'checks').open('a') as log:
    print(*sys.argv[1:], file=log)
"""
        )

    def fake(self, name, body):
        path = self.root / name
        path.write_text('#!/bin/sh\n' + body + '\n')
        path.chmod(0o755)

    def shell(self, commands, success=True):
        result = subprocess.run(
            ['bash', '-c', 'set -euo pipefail\n' + commands],
            cwd=self.cwd,
            env={'PATH': str(self.root) + ':' + os.environ['PATH'], 'FIXTURE': str(self.root)},
            text=True,
            capture_output=True,
            timeout=15,
        )
        self.assertEqual(result.returncode == 0, success, result.stderr)
        return result.stdout

    def test_resume_does_not_execute_data_or_replay_interrupted_steps(self):
        self.shell(INIT + 'release_begin backup')
        self.assertEqual(self.state.stat().st_mode & 0o777, 0o600)
        self.assertNotIn('private-password', self.state.read_text())
        self.assertNotIn('not-saved', self.state.read_text())
        self.shell(INIT, success=False)
        self.shell(RESUME + 'release_begin backup', success=False)
        self.shell(RESUME + 'release_done migrate', success=False)
        result = self.shell(
            RESUME
            + """
test "$OLD_GATEWAY_ID" = original-gateway
test "$OLD_GATEWAY_STARTED_AT" = before && test "$OLD_GATEWAY_RESTARTS" = 2
test "$PROXY_CONTAINER" = proxy && test -z "$UMAMI_DATABASE"
test "$BACKUP_DIR" = "$FIXTURE/release_1"
test "$DOWNLOAD_ACCESS_LOG_FILE" = '/tmp/$(touch unexpected)'
release_retry backup
release_begin backup
release_done backup
release_begin migrate
release_done migrate
release_begin static
release_done static
release_begin core"""
        )
        self.assertIn('phase=backup pending=1', result)
        self.assertFalse((self.cwd / 'unexpected').exists())
        saved = json.loads(self.state.read_text())
        self.assertTrue(saved['cutover'])
        self.shell(RESUME + 'release_retry core; release_begin core')
        self.assertEqual(json.loads(self.state.read_text())['cutover'], saved['cutover'])
        self.shell(RESUME + 'RELEASE_REVISION=0; release_done core', success=False)

    def test_daily_guide_commands_are_valid_bash_and_match_checkpoint_order(self):
        guide = (DEPLOY / 'quick-update.md').read_text()
        blocks = re.findall(r'^```bash\n(.*?)^```', guide, flags=re.MULTILINE | re.DOTALL)
        for block in blocks:
            subprocess.run(['bash', '-n'], input=block, text=True, check=True)
        commands = '\n'.join(blocks)
        # Execute only the allowlisted state transitions, never deploy commands from the guide.
        steps = re.findall(r'^release_(begin|done) ([a-z]+)$', commands, flags=re.MULTILINE)
        self.shell(INIT)
        for operation, step in steps:
            self.shell(RESUME + f'release_{operation} {step}')
        self.assertEqual(json.loads(self.state.read_text())['phase'], 'complete')
        for first, second in (
            ('python3 deploy/verify-release-compose.py', 'dc run --rm'),
            ('rollback_check', 'release_begin backup'),
            ('bash deploy/backup-release', 'release_begin migrate'),
            ('python3 deploy/verify_release_logs.py start', 'switch_core'),
            ('python3 deploy/verify_release.py core', 'release_begin workers'),
            ('python3 deploy/verify_release.py workers', 'release_begin cron'),
            ('python3 deploy/verify_release.py all', 'release_begin observe'),
            ('python3 deploy/verify_release.py observe', 'release_done observe'),
        ):
            self.assertLess(commands.index(first), commands.index(second))

    def test_rejects_insecure_state_and_changed_release_inputs(self):
        self.shell(INIT)
        self.state.chmod(0o644)
        self.shell(RESUME, success=False)
        self.state.chmod(0o600)
        (self.root / 'new/config.env').write_text('exit 0')
        self.shell(RESUME, success=False)
        self.shell(RECOVER + 'rollback_check')
        self.shell(RECOVER + 'release_begin backup', success=False)
        (self.root / 'old/config.env').write_text('exit 0')
        self.shell(RECOVER, success=False)

    def test_rollback_requires_original_images_fragment_and_compatibility_confirmation(self):
        self.shell(INIT)
        self.shell(RECOVER + 'rollback_begin', success=False)
        self.shell(RECOVER + 'rollback_core', success=False)
        self.shell(RECOVER + 'rollback_verify', success=False)
        retagged = self.root / 'retagged'
        retagged.touch()
        self.shell(RECOVER + 'rollback_begin --db-compatible', success=False)
        retagged.unlink()
        self.fragment.write_bytes(b'unexpected')
        self.shell(RECOVER + 'rollback_check', success=False)
        self.assertFalse((self.root / 'operations').exists())

    def test_missing_new_web_and_gateway_do_not_block_staged_rollback(self):
        self.shell(INIT + 'release_begin backup')
        (self.root / 'new/docker-compose.server.yaml').unlink()
        self.shell(RECOVER + 'rollback_begin --db-compatible; rollback_core --loopback-only')
        self.shell(RECOVER + 'rollback_workers --loopback-only; rollback_cron --loopback-only')
        self.shell(RECOVER + 'rollback_verify')
        actions = (self.root / 'operations').read_text().splitlines()
        self.assertEqual(len(actions), 3)
        for line, service in zip(
            actions, ['web gateway', 'resource-worker', 'cron']
        ):
            self.assertTrue(line.endswith(service + ' old-app'), line)
            self.assertIn('--no-deps --no-build --pull never', line)
        self.assertEqual(
            (self.root / 'checks').read_text().splitlines(),
            [
                'baseline --rollback',
                'core --loopback-only',
                'core --loopback-only',
                'queues --idle',
                'workers',
                'all --loopback-only',
                'all',
                'observe',
            ],
        )
        self.assertEqual(json.loads(self.state.read_text())['phase'], 'rolled_back')
