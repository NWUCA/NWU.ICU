"""Check the previous release against the recorded pre-cutover installation."""

import hashlib
import json
import os
import runpy
import subprocess
import sys
from pathlib import Path

from release_docker import dc, docker, inspect_containers
from release_state import SERVICES, assignments, read_state, require, validate
from verify_resource_storage import verify_resource_storage


def previous_environment(path):
    state = read_state(path)
    validate(path, state, previous=True)
    baseline = state['baseline']
    settings = state['settings']
    require(
        set(baseline['images']) == set(SERVICES),
        'Previous release requires its own service-specific rollback procedure.',
    )
    config = json.loads(dc('config', '--format', 'json'))
    require(config['name'] == baseline['project'], 'Wrong rollback project.')
    values = {
        'DB_CONTAINER': settings['DB_CONTAINER'],
        'RELEASE_STATE_DIR': str(path.parent / (settings['RELEASE_ID'] + '.checks') / 'rollback'),
    }
    local = not Path('../release-images.env').is_file()
    if local:
        commit = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
        values.update(
            BACKEND_IMAGE=config['services']['web']['image'],
            GATEWAY_IMAGE=config['services']['gateway']['image'],
            BACKEND_COMMIT=commit,
            FRONTEND_COMMIT=commit,
        )
    if 'RESOURCE_TEST_PATH' in settings:
        values['RESOURCE_TEST_PATH'] = settings['RESOURCE_TEST_PATH']
    os.environ.update(values)
    preflight = runpy.run_path(str(Path(__file__).with_name('verify-release-compose.py')))
    preflight['verify_services'](config, local_build=local, previous_commands=baseline['commands'])
    # A failed replacement may have left no web, or one with incorrect mounts.
    # Anchor the check to the known-good web, never to the failed release.
    preflight['verify_storage'](
        config, {'Mounts': baseline['mounts']}, previous_static=baseline['gateway_static']
    )
    (db,) = inspect_containers(values['DB_CONTAINER'])
    require(db['Id'] == baseline['db'], 'Live database container changed.')
    preflight['verify_live_database'](config, db)
    verify_resource_storage(config)
    images = {}
    for service in SERVICES:
        image = config['services'][service]['image']
        if image not in images:
            images[image] = docker('image', 'inspect', '--format', '{{.Id}}', image)
        require(images[image] == baseline['images'][service], f'{service}: original image unavailable.')

    # The restored application may predate the queue-probe command. Use only the
    # same local probe image pinned during preflight and the old DB configuration.
    probe = settings['BACKEND_IMAGE']
    require(
        docker('image', 'inspect', '--format', '{{.Id}}', probe) == baseline['probe_image_id'],
        'Queue verifier image changed since the release baseline.',
    )
    values['ROLLBACK_PROBE_IMAGE'] = probe

    digest = os.environ.get('SITE_BOOTSTRAP_SHA256')
    require(
        digest
        and digest == baseline['bootstrap']
        and digest == config['services']['gateway']['environment']['SITE_BOOTSTRAP_SHA256'],
        'Previous gateway site configuration changed or missing.',
    )
    static = next(m['Source'] for m in baseline['mounts'] if m['Destination'] == '/app/staticfiles')
    fragment = Path(static, '.site-bootstrap', digest + '.html')
    require(
        not fragment.is_symlink() and hashlib.sha256(fragment.read_bytes()).hexdigest() == digest,
        'Previous gateway fragment missing or corrupt.',
    )
    return assignments(values)


if __name__ == '__main__':
    try:
        print(previous_environment(Path(sys.argv[1])))
    except RuntimeError as exc:
        sys.exit(f'Rollback check: {exc}')
    except (
        OSError,
        KeyError,
        ValueError,
        IndexError,
        TypeError,
        AttributeError,
        subprocess.SubprocessError,
    ):
        sys.exit('Rollback check: inspect the original files, manifest, database and service layout.')
