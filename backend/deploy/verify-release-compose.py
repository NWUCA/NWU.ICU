#!/usr/bin/env python3
"""Read-only checks before the first one-off web command in an existing release."""

import argparse
import json
import os
import re
import sys
from pathlib import Path

from release_docker import dc, docker, inspect_containers
from release_state import command_digest
from verify_resource_storage import verify_resource_storage

SERVICES = ('web', 'gateway', 'cron', 'resource-worker')
DATA_DIR = '/var/lib/postgresql/data'
GUEST_DIR = '/app/guest-uploads'
VOLUME_DIRS = {GUEST_DIR}

# Required container target -> (corresponding path on the existing web, read-only).
# Older gateways did not mount resources.
SHARED_BINDS = {path: (path, False) for path in ('/app/media', '/app/data', '/resource-storage')}
UPLOAD_STORAGE = {**SHARED_BINDS, GUEST_DIR: (GUEST_DIR, False)}
STORAGE = {
    'web': {
        **UPLOAD_STORAGE,
        '/app/staticfiles': ('/app/staticfiles', False),
    },
    'cron': UPLOAD_STORAGE,
    'resource-worker': UPLOAD_STORAGE,
    'gateway': {
        '/srv/site-static': ('/app/staticfiles', True),
        '/srv/resources': ('/resource-storage', True),
    },
}


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def verify_manifest():
    manifest = dict(
        line.split('=', 1) for line in Path('../release-images.env').read_text().splitlines()
    )
    for key in ('BACKEND_IMAGE', 'GATEWAY_IMAGE', 'BACKEND_COMMIT', 'FRONTEND_COMMIT'):
        require(os.environ[key] == manifest[key], 'Shell and release manifest disagree.')


def verify_services(config, local_build, previous_commands=None):
    env = os.environ
    services = config['services']
    require(config['name'] == env['COMPOSE_PROJECT_NAME'], 'Unexpected Compose project.')
    volume = config['volumes']['pgdata']
    data = [m for m in services['db']['volumes'] if m['target'] == DATA_DIR]
    require(
        volume.get('external')
        and volume['name'] == env['POSTGRES_VOLUME_NAME']
        and len(data) == 1
        and data[0]['type'] == 'volume'
        and data[0]['source'] == 'pgdata',
        'Expected the existing external database volume.',
    )
    bindings = [
        (name, port['host_ip'], str(port['published']), port['target'], port['protocol'])
        for name, service in services.items()
        for port in service.get('ports', [])
    ]
    require(
        bindings == [('gateway', '127.0.0.1', env['GATEWAY_PORT'], 80, 'tcp')],
        'Unexpected published ports.',
    )
    gateway = services['gateway']
    require(
        'network_mode' not in gateway
        and set(gateway.get('networks', {})) == {'app-network'},
        'Gateway must join only the application network.',
    )
    for name in SERVICES:
        service = services[name]
        expected = env['GATEWAY_IMAGE' if name == 'gateway' else 'BACKEND_IMAGE']
        require(service['image'] == expected, f'{name}: unexpected image.')
        if not local_build:
            require(
                'build' not in service
                and service.get('pull_policy') == 'never'
                and re.fullmatch(r'[^@\s]+@sha256:[0-9a-f]{64}', expected),
                f'{name}: expected a pinned local digest without build.',
            )
        if name == 'gateway':
            continue
        command = service['command']
        expected_command = ['/nwuicu', name]
        if previous_commands is None:
            approved = command == expected_command
        else:
            # Older installations can have different binaries. Require the exact
            # command and image recorded before any containers were switched.
            approved = command_digest(command) == previous_commands[name]
        require(not service.get('entrypoint') and approved, f'{name}: unexpected startup command.')


def verify_storage(config, web, previous_static=None):
    sources = {}
    for path in STORAGE['web']:
        mounts = [m for m in web['Mounts'] if m['Destination'] == path]
        if path == GUEST_DIR and not mounts:
            if previous_static:
                continue
            # First release with anonymous submissions. Subsequent releases must
            # preserve the volume already attached to the running web service.
            sources[path] = config['volumes']['guest-uploads']['name']
        else:
            require(
                len(mounts) == 1
                and mounts[0]['Type'] == ('volume' if path in VOLUME_DIRS else 'bind')
                and mounts[0]['RW'] is True,
                f'Existing web: expected one writable persistent mount at {path}.',
            )
            sources[path] = mounts[0]['Name' if path in VOLUME_DIRS else 'Source']
        require(sources[path], f'No persistent storage source for {path}.')

    for service, rules in STORAGE.items():
        if service == 'gateway' and previous_static is not None:
            require(
                previous_static.startswith('/srv/') and previous_static != '/srv/resources',
                'Invalid previous gateway static directory.',
            )
            rules = {previous_static: ('/app/staticfiles', True), '/srv/resources': ('/resource-storage', True)}
        if previous_static and not any(m['Destination'] == GUEST_DIR for m in web['Mounts']):
            rules = {key: value for key, value in rules.items() if key != GUEST_DIR}
        volumes = config['services'][service].get('volumes', [])
        for target, (path, read_only) in rules.items():
            mounts = [m for m in volumes if m['target'] == target]
            require(
                len(mounts) == 1
                and mounts[0]['type'] == ('volume' if path in VOLUME_DIRS else 'bind')
                and mounts[0].get('read_only', False) is read_only,
                f'{service}: check mount type and access mode at {target}.',
            )
            source = mounts[0]['source']
            if path in VOLUME_DIRS:
                # Docker inspect reports the physical name, not the Compose key.
                source = config['volumes'][source]['name']
            require(source == sources[path], f'{service}: persistent storage differs at {target}.')


def verify_database(config):
    # The old web may be stopped during maintenance. Its labels still identify the project.
    web_ids = dc('ps', '--all', '-q', 'web').splitlines()
    require(len(web_ids) == 1, 'Expected one existing web container in this project.')
    web, db = inspect_containers(web_ids[0], os.environ['DB_CONTAINER'])
    labels = web['Config']['Labels']
    require(
        labels['com.docker.compose.project'] == config['name']
        and labels['com.docker.compose.service'] == 'web',
        'Existing web does not belong to the target project.',
    )
    verify_storage(config, web)
    # The release backup reads these two binds from the host. An override must
    # never make us archive a different directory from the live application.
    for target, setting in (
        ('/app/media', 'MEDIA_STORAGE_HOST_PATH'),
        ('/app/staticfiles', 'STATIC_STORAGE_HOST_PATH'),
    ):
        mount = next(m for m in web['Mounts'] if m['Destination'] == target)
        require(
            Path(os.environ[setting]) == Path(mount['Source']),
            f'{setting} differs from the live backup source.',
        )
    verify_live_database(config, db)


def verify_live_database(config, db):
    require(
        config['services']['db']['image'] == db['Config']['Image'],
        'POSTGRES_IMAGE differs from the live database image. Keep the existing image and volume.',
    )
    state = db['State']
    require(
        state['Status'] == 'running' and state.get('Health', {}).get('Status', 'healthy') == 'healthy',
        'Database is stopped or unhealthy.',
    )
    db_ids = dc('ps', '--all', '-q', 'db').splitlines()
    require(not db_ids or db_ids == [db['Id']], 'DB_CONTAINER differs from the Compose database.')
    mounts = [m for m in db['Mounts'] if m['Destination'] == DATA_DIR]
    require(
        len(mounts) == 1 and mounts[0].get('Name') == config['volumes']['pgdata']['name'],
        'Running PostgreSQL volume differs from the release volume.',
    )
    web_config = config['services']['web']
    environment = web_config['environment']
    db_env = dict(value.split('=', 1) for value in db['Config']['Env'] if '=' in value)
    require(
        environment['DB_NAME'] == db_env['POSTGRES_DB'] == os.environ['DB_NAME']
        and environment['DB_HOST'] == 'db'
        and str(environment['DB_PORT']) == '5432',
        'Migration target and backup database disagree.',
    )
    # External PostgreSQL may have no Compose labels. Check the actual DNS target
    # on the network the one-off web container will join, including alias conflicts.
    network = config['networks']['app-network']['name']
    require('app-network' in web_config['networks'], 'Web is missing its application network.')
    ids = docker('ps', '-q', '--filter', f'network={network}').splitlines()
    targets = []
    for container in inspect_containers(*ids):
        endpoint = container['NetworkSettings']['Networks'].get(network, {})
        names = (endpoint.get('Aliases') or []) + (endpoint.get('DNSNames') or [])
        if endpoint and ('db' in names or container['Name'] == '/db'):
            targets.append(container['Id'])
    require(targets == [db['Id']], 'Network alias db is missing, ambiguous or points elsewhere.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--local-build', action='store_true')
    args = parser.parse_args()
    try:
        require(
            os.environ['BACKEND_COMMIT'] == os.environ['FRONTEND_COMMIT']
            and re.fullmatch(r'[0-9a-f]{40}', os.environ['BACKEND_COMMIT']),
            'Both images must use the same full monorepo commit.',
        )
        if not args.local_build:
            verify_manifest()
        config = json.loads(dc('config', '--format', 'json'))
        verify_services(config, args.local_build)
        verify_database(config)
        verify_resource_storage(config)
    except RuntimeError as error:
        print(f'Release preflight failed: {error}', file=sys.stderr)
        return 1
    except (OSError, KeyError, ValueError, TypeError, AttributeError):
        print('Release preflight failed: missing or malformed inputs.', file=sys.stderr)
        return 1
    print('Release images, startup commands, ports, project, storage and live database verified.')
    return 0


if __name__ == '__main__':
    sys.exit(main())
