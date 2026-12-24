"""Private, per-attempt state and read-only checks shared by release verification phases."""

import json
import os
import re
import tempfile
from pathlib import Path

from release_docker import dc, docker, inspect_containers


def state_file():
    directory = Path(os.environ.get('RELEASE_STATE_DIR', ''))
    if not directory.is_absolute():
        raise RuntimeError('Export an absolute RELEASE_STATE_DIR for this release attempt.')
    return directory / 'verification.json'


def identity():
    return {
        'project': os.environ['COMPOSE_PROJECT_NAME'],
        'backend': os.environ['BACKEND_COMMIT'],
        'frontend': os.environ['FRONTEND_COMMIT'],
        'directory': str(Path.cwd().resolve()),
    }


def save(state, *, initial=False):
    path = state_file()
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    tmp = tempfile.NamedTemporaryFile(dir=path.parent, mode='w', delete=False)
    try:
        with tmp:
            json.dump(state, tmp)
            tmp.flush()
            os.fsync(tmp.fileno())
        if initial:
            # Reserve the filename exclusively, including on filesystems without hardlinks.
            os.close(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600))
        os.replace(tmp.name, path)
    finally:
        Path(tmp.name).unlink(missing_ok=True)


def load():
    path = state_file()
    if not path.is_file():
        raise RuntimeError(
            'Missing baseline. Restore the original verification state before continuing.'
        )
    state = json.loads(path.read_text(encoding='utf-8'))
    if state['identity'] != identity():
        raise RuntimeError('Verification state belongs to a different release or project.')
    return state


def snapshot(container):
    return [container['Id'], container['RestartCount'], container['State']['StartedAt']]


def database(*, initial=False):
    (db,) = inspect_containers(os.environ['DB_CONTAINER'])
    status = db['State']
    if (
        status['Status'] != 'running'
        or status['OOMKilled']
        or status.get('Health', {}).get('Status', 'healthy') != 'healthy'
    ):
        raise RuntimeError('Database is not healthy or was OOM killed.')
    if initial:
        # An external DB need not have Compose labels. Pin the volume as well as its ID.
        config = json.loads(dc('config', '--format', 'json'))
        ids = dc('ps', '--all', '-q', 'db').split()
        mounts = [m for m in db['Mounts'] if m['Destination'] == '/var/lib/postgresql/data']
        if (
            config['name'] != os.environ['COMPOSE_PROJECT_NAME']
            or (ids and ids != [db['Id']])
            or len(mounts) != 1
            or mounts[0].get('Name') != config['volumes']['pgdata']['name']
        ):
            raise RuntimeError('Database identity or volume differs from the release project.')
    return snapshot(db)


def previous_services(services, *, rollback):
    ids = dc('ps', '--all', '-q', *services).split()
    result = {}
    for container in inspect_containers(*ids) if ids else ():
        labels = container['Config']['Labels']
        if labels.get('com.docker.compose.oneoff', '').lower() == 'true':
            continue
        name = labels['com.docker.compose.service']
        if (
            labels['com.docker.compose.project'] != os.environ['COMPOSE_PROJECT_NAME']
            or name not in services
            or name in result
        ):
            raise RuntimeError('Unexpected previous container identity.')
        status = container['State']
        if not rollback and (status['Status'] != 'running' or status['OOMKilled']):
            raise RuntimeError(f'Previous {name} stopped or was OOM killed.')
        result[name] = snapshot(container)
    if not rollback and 'web' not in result:
        raise RuntimeError('Expected an existing web service for the release baseline.')
    return result


def compare(state, current):
    if database() != state['database']:
        raise RuntimeError('Database replaced or restarted after the release baseline.')
    for name, sample in current.items():
        status = list(sample)
        accepted = state['accepted'].get(name)
        previous = state['before'].get(name)
        if accepted is not None:
            if status != accepted:
                raise RuntimeError(f'{name} replaced or restarted after verification.')
        elif previous and status[0] == previous[0]:
            if status != previous:
                raise RuntimeError(f'Reused {name} restarted after the release baseline.')
        elif status[1] != 0:
            raise RuntimeError(f'New {name} already restarted before verification.')


def verify_fragment(gateway_id):
    expected = os.environ.get('SITE_BOOTSTRAP_SHA256', '')
    if not re.fullmatch('[0-9a-f]{64}', expected):
        raise RuntimeError('Load the expected site bootstrap digest before verification.')
    actual = docker('exec', gateway_id, 'sha256sum', '/run/nwuicu-site-bootstrap/fragment.html')
    if actual.split()[:1] != [expected]:
        raise RuntimeError('Gateway bootstrap file differs from the expected digest.')
    return expected


QUEUES = ('publish', 'notify')


def check_backlog(before, after):
    for name in QUEUES:
        if after[name].get('enabled', True) and after[name]['due'] > before[name]['due']:
            raise RuntimeError(f'{name} due queue grew since core. Check worker progress and retry.')


def queues(baseline=None, *, one_off=False, observation=None, idle=False, capture=False):
    """Use a read-only, repeatable snapshot before and after cutover."""
    args = ['web', '/nwuicu', 'queue-probe']
    if baseline:
        args += ['--since', baseline['at']]
    if observation:
        args += ['--observation', observation]
    run = ['run', '--rm', '--no-deps', '--pull', 'never', '-T']
    probe = os.environ.get('ROLLBACK_PROBE_IMAGE')
    if probe:
        # Only the one-off probe uses the newer binary. Production services,
        # network, volumes and DB settings are still from the rollback release.
        with tempfile.NamedTemporaryFile(mode='w', suffix='.json') as overlay:
            json.dump({'services': {'web': {'image': probe}}}, overlay)
            overlay.flush()
            output = dc('-f', overlay.name, *run, *args)
    elif one_off or capture or idle:
        # The currently running service can predate this verifier.
        output = dc(*run, *args)
    else:
        output = dc('exec', '-T', *args)
    data = json.loads(output)
    if set(data) != {'at', *QUEUES}:
        raise RuntimeError('Invalid queue snapshot.')
    problems = []
    for name in QUEUES:
        row = data[name]
        previous = baseline[name]['failed'] if baseline else row['failed']
        row['new_failures'] = max(row.pop('recent_failed'), row['failed'] - previous)
        if baseline and row['new_failures']:
            problems.append(name + ' new failures')
        if row['stale']:
            problems.append(name + ' stale jobs')
        if idle and (row['due'] or row.get('active')):
            problems.append(name + ' not idle')
        if observation and row['due_since_observation']:
            problems.append(name + ' still due since observation started')
    print('Queues', json.dumps(data, sort_keys=True), flush=True)
    if problems:
        raise RuntimeError(', '.join(problems))
    return data
