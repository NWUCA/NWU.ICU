"""Private, atomic, non-executable checkpoints for one immutable release."""

import fcntl
import hashlib
import json
import os
import re
import stat
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

from release_docker import dc, docker, inspect_containers

FORWARD = ('backup', 'migrate', 'static', 'core', 'workers', 'cron', 'observe', 'complete')
ROLLBACK = ('rollback_core', 'rollback_workers', 'rollback_cron', 'rollback_verify', 'rolled_back')
# Only explicit, non-secret settings may cross a login boundary. Never save an env dump.
SETTINGS = (
    'RELEASE',
    'OLD',
    'ENV_FILE',
    'OLD_ENV_FILE',
    'DB_CONTAINER',
    'SNAPSHOT_ROOT',
    'RELEASE_ID',
    'UMAMI_DATABASE',
    'PROXY_CONTAINER',
    'DOWNLOAD_EDGE_LOG_FILE',
    'DOWNLOAD_ACCESS_LOG_FILE',
    'BACKEND_IMAGE',
    'GATEWAY_IMAGE',
    'BACKEND_COMMIT',
    'FRONTEND_COMMIT',
    'RELEASE_MODE',
)
SERVICES = ('web', 'gateway', 'resource-worker', 'cron')
PATHS = (
    '/app/media', '/app/data', '/app/staticfiles', '/resource-storage',
    '/app/guest-uploads',
)


def command_digest(command):
    # Keep arguments out of the checkpoint, including any embedded credentials.
    return hashlib.sha256(json.dumps(command, separators=(',', ':')).encode()).hexdigest()


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def inputs(root, env, *, previous=False):
    # Detect replaced overrides/manifests or accidental use of the new env for rollback.
    files = (Path(env), root / 'docker-compose.server.yaml', root / 'release-images.env')
    if previous:
        files += (root / 'site-bootstrap.env',)
    return [hashlib.sha256(p.read_bytes()).hexdigest() if p.exists() else None for p in files]


def capture_baseline():
    project = os.environ['COMPOSE_PROJECT_NAME']
    ids = dc('ps', '--all', '-q', *SERVICES).splitlines()
    db, *apps = inspect_containers(os.environ['DB_CONTAINER'], *ids)
    current = {}
    for container in apps:
        labels = container['Config']['Labels']
        service = labels['com.docker.compose.service']
        require(
            labels['com.docker.compose.project'] == project
            and service in SERVICES
            and service not in current,
            'Unexpected or duplicate application container in release baseline.',
        )
        current[service] = container
    gateway = current['gateway']
    mounts = [
        {k: m[k] for k in ('Type', 'Destination', 'Name', 'Source', 'RW') if k in m}
        for m in current['web']['Mounts']
        if m['Destination'] in PATHS
    ]
    static_source = next(m['Source'] for m in mounts if m['Destination'] == '/app/staticfiles')
    static_targets = [
        m['Destination'] for m in gateway['Mounts']
        if m.get('Source') == static_source and m.get('RW') is False
    ]
    require(len(static_targets) == 1, 'Cannot identify previous gateway bootstrap mount.')
    return {
        'project': project,
        'db': db['Id'],
        'gateway': gateway['Id'],
        'gateway_started': gateway['State']['StartedAt'],
        'gateway_restarts': gateway['RestartCount'],
        'images': {key: app['Image'] for key, app in current.items()},
        'commands': {
            key: command_digest(app['Config']['Cmd'])
            for key, app in current.items() if key != 'gateway'
        },
        'gateway_static': static_targets[0],
        'probe_image_id': docker('image', 'inspect', '--format', '{{.Id}}', os.environ['BACKEND_IMAGE']),
        'mounts': mounts,
        'bootstrap': next(
            (
                item.split('=', 1)[1]
                for item in gateway['Config']['Env']
                if item.startswith('SITE_BOOTSTRAP_SHA256=')
            ),
            '',
        ),
    }


def initial_state():
    settings = {key: os.environ.get(key, '') for key in SETTINGS}
    root = Path(settings['RELEASE'])
    old = Path(settings['OLD'])
    require(old.is_absolute() and old.is_dir() and not old.samefile(root), 'Check old release path.')
    env = Path(settings['ENV_FILE'])
    previous_env = Path(settings['OLD_ENV_FILE'] or env)
    require(
        env.is_absolute() and previous_env.is_absolute() and previous_env.is_file(), 'Check env paths.'
    )
    if not re.search(r'(?m)^\s*(?:export\s+)?RESOURCE_TEST_PATH=', env.read_text()):
        settings['RESOURCE_TEST_PATH'] = os.environ.get('RESOURCE_TEST_PATH', '')
    return {
        'version': 1,
        'settings': settings,
        'inputs': inputs(root, env),
        'old_inputs': inputs(old, previous_env, previous=True),
        'backup': str(Path(settings['SNAPSHOT_ROOT']) / settings['RELEASE_ID']),
        'baseline': capture_baseline(),
        'phase': FORWARD[0],
        'pending': False,
        'revision': 0,
        'cutover': '',
    }


def validate(path, state, *, previous=False):
    settings = state['settings']
    root = Path(settings['RELEASE'])
    old = Path(settings['OLD'])
    identifier = settings['RELEASE_ID']
    require(
        state['version'] == 1
        and state['phase'] in FORWARD + ROLLBACK
        and isinstance(state['pending'], bool)
        and settings['RELEASE_MODE'] in ('registry', '--local-build')
        and re.fullmatch(r'[a-zA-Z0-9_-]+', identifier)
        and path == Path(settings['SNAPSHOT_ROOT']) / f'{identifier}.state.json'
        and root.is_absolute()
        and old.is_absolute()
        and not path.is_relative_to(root)
        and not path.is_relative_to(old),
        'Invalid release state or path.',
    )
    recovery = os.environ.get('RELEASE_ROLLBACK_ONLY') == '1'
    if previous:
        require(Path.cwd() == old / 'backend', 'Only six-service monorepo rollbacks are supported.')
    else:
        require(Path.cwd() == root / 'backend', 'Run in the recorded release backend directory.')
    if previous or recovery or state['phase'] in ROLLBACK:
        require(
            inputs(old, settings['OLD_ENV_FILE'] or settings['ENV_FILE'], previous=True)
            == state['old_inputs'],
            'Previous release inputs changed. Verify the original configuration before rollback.',
        )
    if not (previous or recovery):
        require(
            inputs(root, settings['ENV_FILE']) == state['inputs'],
            'Release inputs changed. Check the recorded release directory and private environment.',
        )


def exports(path, state):
    saved = state['settings']
    values = {key: saved[key] for key in SETTINGS}
    if 'RESOURCE_TEST_PATH' in saved:
        values['RESOURCE_TEST_PATH'] = saved['RESOURCE_TEST_PATH']
    values.update(
        RELEASE_STATE_FILE=str(path),
        RELEASE_STATE_DIR=str(path.with_suffix('').with_suffix('.checks')),
        RELEASE_ROOT=str(Path(saved['RELEASE']).parent),
        RELEASE_COMMIT=saved['BACKEND_COMMIT'],
        BACKUP_DIR=state['backup'],
        OLD_GATEWAY_ID=state['baseline']['gateway'],
        OLD_GATEWAY_STARTED_AT=state['baseline']['gateway_started'],
        OLD_GATEWAY_RESTARTS=str(state['baseline']['gateway_restarts']),
        CUTOVER_STARTED_AT=state['cutover'],
        RELEASE_PHASE=state['phase'],
        RELEASE_PENDING=str(int(state['pending'])),
        RELEASE_REVISION=str(state['revision']),
    )
    return assignments(values)


def assignments(values):
    # Keys are constants, values are never evaluated as shell syntax.
    for value in values.values():
        require(isinstance(value, str) and not re.search(r'[\x00-\x1f]', value), 'Invalid state field.')
    return '\n'.join(f'{key}={value}' for key, value in values.items())


def transition(state, action, step):
    phase = state['phase']
    route = ROLLBACK if phase in ROLLBACK else FORWARD
    if action == 'rollback':
        require(route is FORWARD and step == '--db-compatible', 'Confirm database compatibility first.')
        state.update(phase=ROLLBACK[0], pending=False)
    else:
        require(step == phase and phase != route[-1], 'Unexpected release step. Check release_status.')
        if action == 'begin':
            require(
                not state['pending'], 'Step interrupted. Inspect before release_done or release_retry.'
            )
            if step == 'core' and not state['cutover']:
                state['cutover'] = datetime.now(timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
            state['pending'] = True
        elif action in ('done', 'retry'):
            require(state['pending'], 'Step has not started.')
            state['pending'] = False
            if action == 'done':
                state['phase'] = route[route.index(step) + 1]
        else:
            raise RuntimeError('Unknown release action.')
    state['revision'] += 1


def read_state(path):
    info = path.lstat()
    require(
        stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid() and not info.st_mode & 0o077,
        'Expected a private state file owned by the deployment operator.',
    )
    return json.loads(path.read_text())


def store(path, state, directory):
    with tempfile.NamedTemporaryFile(mode='w', dir=path.parent, delete=False) as temp:
        temporary = Path(temp.name)
        try:
            json.dump(state, temp, indent=2)
            temp.flush()
            os.fsync(temp.fileno())
            os.replace(temporary, path)
            os.fsync(directory)
        finally:
            temporary.unlink(missing_ok=True)


def run(action, path, step=''):
    require(path.is_absolute() and path.resolve() == path, 'Use the absolute physical state path.')
    info = path.parent.stat()
    require(
        info.st_uid in (0, os.geteuid()) and not info.st_mode & 0o022,
        'Use a trusted snapshot root without group or other write access.',
    )
    directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(directory, fcntl.LOCK_EX)
        if action == 'init':
            require(not path.exists(), 'Existing release state. Use --resume.')
            state = initial_state()
        else:
            state = read_state(path)
        recovery = os.environ.get('RELEASE_ROLLBACK_ONLY') == '1'
        readonly = action in ('resume', 'status', 'previous')
        if action == 'previous':
            os.environ['RELEASE_ROLLBACK_ONLY'] = '1'
        validate(path, state)
        if recovery:
            require(
                readonly or action == 'rollback' or state['phase'] in ROLLBACK,
                'Rollback-only shell. Forward deployment is disabled.',
            )
        if action != 'init' and not readonly:
            require(
                os.environ.get('RELEASE_REVISION') == str(state['revision']),
                'State changed in another shell. Inspect release_status.',
            )
            transition(state, action, step)
        output = exports(path, state)
        if action == 'init':
            path.with_suffix('').with_suffix('.checks').mkdir(mode=0o700)
        if not readonly:
            store(path, state, directory)
        print(output)
    finally:
        os.close(directory)


if __name__ == '__main__':
    try:
        run(sys.argv[1], Path(sys.argv[2]), *sys.argv[3:])
    except RuntimeError as exc:
        sys.exit(f'Release state: {exc}')
    except (OSError, KeyError, ValueError, TypeError, IndexError, AttributeError):
        sys.exit('Release state: invalid checkpoint, inputs or permissions.')
