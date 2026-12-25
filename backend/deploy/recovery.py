"""Create and restore encrypted recovery points. Run from a trusted backend checkout."""

import argparse
import hashlib
import json
import os
import platform
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

DEPLOY = Path(__file__).resolve().parent
RELEASE = DEPLOY.parents[1]
MANIFEST = 'recovery.json'
TAG = 'nwuicu-recovery-v1'
DB_DATA = '/var/lib/postgresql/data'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def run(*args, **kwargs):
    kwargs.setdefault('stdout', subprocess.PIPE)
    return subprocess.run(args, check=True, **kwargs).stdout


def output(*args, **kwargs):
    return run(*args, **kwargs).decode().strip()


def docker(container, *args, **kwargs):
    return run('docker', 'exec', '-i', container, *args, **kwargs)


def sql(container, user, query, db='postgres'):
    return (
        docker(container, 'psql', '-XAt', '-v', 'ON_ERROR_STOP=1', '-U', user, '-d', db, '-c', query)
        .decode()
        .strip()
    )


def identifier(value):
    require(re.fullmatch('[a-zA-Z_][a-zA-Z0-9_-]{0,62}', value), 'Unsafe database or role name')
    return value


def physical(path):
    path = Path(path)
    require(
        path.is_absolute() and path.resolve(strict=True) == path and path.parent != path,
        'Use an existing absolute physical path',
    )
    return path


def inventory(root):
    entries = {}
    for path in sorted(root.rglob('*')):
        name = path.relative_to(root).as_posix()
        require(not path.is_symlink(), 'Symlinks are not supported in recovery inputs')
        if path.is_dir():
            entries[name] = None
        else:
            require(path.is_file(), 'Special file in recovery input')
            with path.open('rb') as stream:
                entries[name] = [path.stat().st_size, hashlib.file_digest(stream, 'sha256').hexdigest()]
    return entries


def save(path, value):
    with path.open('x') as handle:
        json.dump(value, handle, sort_keys=True, ensure_ascii=False)


def database_metadata(container, user, names):
    version = int(sql(container, user, 'SHOW server_version_num')) // 10000
    dbs = {}
    for name in names:
        owner = sql(
            container,
            user,
            f"SELECT pg_get_userbyid(datdba) FROM pg_database WHERE datname='{identifier(name)}'",
        )
        dbs[name] = {
            'owner': identifier(owner),
            'extensions': sql(
                container, user, "SELECT extname||'='||extversion FROM pg_extension ORDER BY 1", name
            ),
            'tables': sql(
                container,
                user,
                "SELECT schemaname||'.'||tablename FROM pg_tables "
                "WHERE schemaname NOT IN ('pg_catalog','information_schema') ORDER BY 1",
                name,
            ),
        }
        require(dbs[name]['tables'], 'Unexpected empty database')
    return {'major': version, 'databases': dbs}


def capture_database(stage):
    env = os.environ
    db = env['DB_CONTAINER']
    user = identifier(docker(db, 'printenv', 'POSTGRES_USER').decode().strip())
    name = identifier(docker(db, 'printenv', 'POSTGRES_DB').decode().strip())
    analytics = identifier(env.get('UMAMI_DATABASE', 'umami'))
    require(
        name != analytics and not {name, analytics} & {'postgres', 'template0', 'template1'},
        'Expected two dedicated databases',
    )
    meta = database_metadata(db, user, [name, analytics])
    meta.update(user=user, business=name, analytics=analytics)
    with (stage / 'roles.sql').open('xb') as roles:
        docker(db, 'pg_dumpall', '-U', user, '--roles-only', stdout=roles)
    require((stage / 'roles.sql').stat().st_size, 'Missing roles')
    run('bash', DEPLOY / 'nwuicu-db-backup', env=dict(env, BACKUP_ROOT=str(stage / 'postgres')))
    (folder,) = (stage / 'postgres').iterdir()
    run('sha256sum', '-c', 'SHA256SUMS', cwd=folder)
    for prefix, database in [('nwuicu', name), ('umami', analytics)]:
        (dump,) = folder.glob(prefix + '_*.dump')
        meta['databases'][database]['dump'] = str(dump.relative_to(stage))
    return meta


def dump_tables(stage, meta, tables, *, container=None):
    dump = stage / meta['databases'][meta['business']]['dump']
    filters = [arg for table in tables for arg in ('-t', table)]
    with dump.open('rb') as source:
        data = docker(
            container or os.environ['DB_CONTAINER'],
            'pg_restore',
            '-a',
            *filters,
            '-f',
            '-',
            stdin=source,
        ).decode()
    rows = {}
    active = None
    for line in data.split('\n'):
        if active is None:
            match = re.fullmatch(r'COPY public\.(\w+) \(([^)]+)\) FROM stdin;', line)
            if match:
                active, columns = match.groups()
                require(active in tables and active not in rows, 'Unexpected dump table')
                rows[active] = []
                fields = columns.split(', ')
        elif line == '\\.':
            active = None
        else:
            values = [None if value == r'\N' else value for value in line.split('\t')]
            rows[active].append(dict(zip(fields, values, strict=True)))
    require(active is None and rows.keys() == set(tables), 'Incomplete storage tables in database dump')
    return rows


MEDIA_TABLES = ('common_uploadedfile', 'common_resourceuploadfile')


def check_media(rows, files):
    for table, size_key, hash_key in (
        ('common_uploadedfile', 'file_size', 'file_hash'),
        ('common_resourceuploadfile', 'size', 'content_hash'),
    ):
        for item in rows[table]:
            name = item['file']
            if not name:
                continue
            record = files.get('media/' + name)
            require(record is not None, 'Missing media reference in database snapshot')
            size, digest = record
            require(
                (item[size_key] is None or int(item[size_key]) == size)
                and (not item[hash_key] or item[hash_key] == digest),
                'Invalid referenced media size or checksum',
            )


def snapshot_objects(stage, meta, *, container=None, media_root=None):
    # Read references, authority and namespace from the same pg_dump snapshot.
    rows = dump_tables(
        stage,
        meta,
        [
            *MEDIA_TABLES,
            'common_storageentry',
            'common_storagestate',
            'common_storagechange',
        ],
        container=container,
    )
    require(
        [item['authority'] for item in rows['common_storagestate']] == ['r2']
        and not rows['common_storagechange'],
        'Storage cutover incomplete',
    )
    files, objects, local = {}, {}, {}
    for item in rows['common_storageentry']:
        name = item['name']
        require(name not in files, 'Duplicate path in catalog')
        local_only = item.get('local_only', 'f') == 't'
        require(
            not local_only or (name.startswith('media/') and item['directory'] == 'f'),
            'Invalid local image path',
        )
        if item['directory'] == 't':
            files[name] = None
            continue
        digest, size = item['digest'], int(item['size'])
        require(
            re.fullmatch('[0-9a-f]{64}', digest)
            and size >= 0
            and (local_only or objects.setdefault(digest, size) == size),
            'Inconsistent object version in database dump',
        )
        files[name] = [size, digest]
        if local_only:
            local[name] = files[name]
    for root in ('media', 'resources'):
        require(root in files and files[root] is None, 'Missing catalog root')
    for name in files:
        parent = name.rpartition('/')[0]
        require(
            name.split('/')[0] in ('media', 'resources')
            and not set(name.split('/')) & {'', '.', '..'}
            and '\\' not in name
            and (not parent or (parent in files and files[parent] is None)),
            'Catalog entry has no valid parent',
        )
    check_media(rows, files)
    if local:
        # Only copy active local images. The original mirror may still contain
        # large files whose authoritative version is already in the object store.
        root = physical(media_root or os.environ['MEDIA_STORAGE_HOST_PATH'])
        require(not stage.is_relative_to(root), 'Invalid media backup directory')
        for name in local:
            source = physical(root / name.removeprefix('media/'))
            require(source.is_file(), 'Missing local image')
            target = stage / name
            target.parent.mkdir(parents=True, exist_ok=True)
            with source.open('rb') as stream, target.open('xb') as out:
                shutil.copyfileobj(stream, out)
        copied = {'media/' + key: item for key, item in inventory(stage / 'media').items() if item}
        require(copied == local, 'Local image size or checksum mismatch')
    return objects


def dump_objects(stage, meta):
    # Derive the object list from the same committed snapshot. Inventory
    # checks against the live bucket belong to restore, not daily backup.
    objects = snapshot_objects(stage, meta)
    save(stage / 'objects.json', objects)


def image(name):
    image_id = output('docker', 'inspect', '--type', 'container', '-f', '{{.Image}}', name)
    data = json.loads(run('docker', 'image', 'inspect', image_id))[0]
    references = data.get('RepoDigests') or []
    return {'id': image_id, 'ref': references[0] if references else None}


def verify_capture_source(web, env, mode):
    # Resolve the same operator-owned release as deployment and reuse its volume,
    # live DB alias, container identity, project and bind-mount checks.
    command = (
        'set -o pipefail; source deploy/release-compose.sh registry; '
        'python3 -B deploy/verify-release-compose.py >&2; dc config --format json'
    )
    config = json.loads(run('bash', '-euc', command, cwd=DEPLOY.parent, env=env))
    service = config['services']['web']
    labels = web['Config']['Labels']
    require(
        labels.get('com.docker.compose.project') == config['name']
        and labels.get('com.docker.compose.service') == 'web'
        and web['State']['Running'],
        'Unexpected live web container',
    )
    active = dict(value.split('=', 1) for value in web['Config']['Env'] if '=' in value)
    expected = service['environment']
    required = {'SECRET_KEY', 'DB_NAME', 'DB_PASSWORD', 'DB_USER'}
    if mode != 'local':
        required.update(('R2_BUCKET', 'R2_ACCOUNT_ID', 'R2_ACCESS_KEY_ID', 'R2_SECRET_ACCESS_KEY'))
    require(
        all(expected.get(key) for key in required)
        and expected.get('FILE_STORAGE_MODE', 'local') == mode
        and all(active.get(key) == str(value) for key, value in expected.items() if value is not None)
        and active.get('DB_HOST') == 'db'
        and active.get('DB_PORT') == '5432',
        'Saved configuration differs from live web environment',
    )
    live_db = json.loads(run('docker', 'inspect', env['DB_CONTAINER']))[0]
    network = config['networks']['app-network']['name']
    require(
        network in web['NetworkSettings']['Networks']
        and network in live_db['NetworkSettings']['Networks']
        and [m.get('Name') for m in live_db['Mounts'] if m['Destination'] == DB_DATA]
        == [config['volumes']['pgdata']['name']],
        'Backup source is not the configured database',
    )


def capture(stage):
    env = os.environ
    commit = output('git', '-C', RELEASE, 'rev-parse', 'HEAD')
    require(not output('git', '-C', RELEASE, 'status', '--porcelain'), 'Dirty release checkout')
    images = {
        role: image(env[role.upper() + '_CONTAINER'])
        for role in ('db', 'web', 'gateway', 'umami', 'proxy')
    }
    require(images['db']['ref'], 'Database image requires a registry digest')
    web = json.loads(run('docker', 'inspect', env['WEB_CONTAINER']))[0]
    active = dict(value.split('=', 1) for value in web['Config']['Env'] if '=' in value)
    mode = active.get('FILE_STORAGE_MODE', 'local')
    require(mode in ('local', 'mirror', 'r2'), 'Unrecognized live storage mode')
    config = stage / 'config'
    config.mkdir()
    for filename in ('docker-compose.server.yaml', 'release-images.env', 'site-bootstrap.env'):
        shutil.copy2(physical(RELEASE / filename), config / filename)
    shutil.copy2(physical(env['ENV_FILE']), config / 'site.env')
    release = dict(
        line.split('=', 1) for line in (config / 'release-images.env').read_text().splitlines()
    )
    require(commit == release['BACKEND_COMMIT'] == release['FRONTEND_COMMIT'], 'Release mismatch')
    verify_capture_source(web, env, mode)
    mounts = {mount['Destination']: mount['Source'] for mount in web['Mounts']}
    for target, variable in (
        ('/resource-storage', 'RESOURCE_STORAGE_HOST_PATH'),
        ('/app/media', 'MEDIA_STORAGE_HOST_PATH'),
    ):
        require(mounts[target] == env[variable], 'Backup paths differ from live application')
    require(
        active['DB_NAME'] == docker(env['DB_CONTAINER'], 'printenv', 'POSTGRES_DB').decode().strip(),
        'Backup database differs from live application',
    )
    for role, key in [('web', 'BACKEND_IMAGE'), ('gateway', 'GATEWAY_IMAGE')]:
        ref = release[key]
        require(
            output('docker', 'image', 'inspect', '-f', '{{.Id}}', ref) == images[role]['id'],
            'Running image differs from release',
        )
        images[role]['ref'] = ref
    sources = {'config/private': physical(env['RECOVERY_CONFIG_DIR'])}
    if mode != 'r2':
        # Capture both physical roots for a locally authoritative recovery point.
        sources.update(
            resources=physical(env['RESOURCE_STORAGE_HOST_PATH']),
            media=physical(env['MEDIA_STORAGE_HOST_PATH']),
        )
    for key, path in sources.items():
        require(path.is_dir() and not stage.is_relative_to(path), 'Invalid backup input directory')
        for other in sources.values():
            if other is not path:
                require(not path.is_relative_to(other), 'Overlapping input directories')
        # Copy symlinks as links so inventory rejects them without dereferencing.
        shutil.copytree(path, stage / key, symlinks=True)
    require(
        any(item and item[0] for item in inventory(config / 'private').values()),
        'Private recovery configuration is empty',
    )
    database = capture_database(stage)
    if mode == 'r2':
        dump_objects(stage, database)
    else:
        check_media(
            dump_tables(stage, database, MEDIA_TABLES),
            {'media/' + key: item for key, item in inventory(stage / 'media').items()},
        )
    for key, path in sources.items():
        require(inventory(stage / key) == inventory(path), 'Source changed, retry with writes paused')
    require((config / 'site.env').read_bytes() == Path(env['ENV_FILE']).read_bytes(), 'Config changed')
    save(
        stage / MANIFEST,
        {
            'format': TAG,
            'created': datetime.now(timezone.utc).isoformat(),
            'commit': commit,
            'images': images,
            'mode': mode,
            'postgres': database,
            'files': inventory(stage),
        },
    )


def check_tree(stage, manifest):
    require(manifest['format'] == TAG, 'Unsupported recovery point')
    require(json.loads((stage / MANIFEST).read_text()) == manifest, 'Manifest mismatch')
    actual = inventory(stage)
    actual.pop(MANIFEST)
    require(actual == manifest['files'], 'File list or checksum mismatch')
    for name in (
        'roles.sql',
        'config/site.env',
        'config/docker-compose.server.yaml',
        'config/release-images.env',
        'config/site-bootstrap.env',
    ):
        require(actual[name][0], 'Empty private configuration')
    for db in manifest['postgres']['databases'].values():
        require(actual[db['dump']][0], 'Missing archive')
    if manifest['mode'] == 'r2':
        require('objects.json' in actual, 'Missing object inventory')
    else:
        require('media' in actual and 'resources' in actual, 'Missing local data')


def read_manifest(snapshot, *, candidate=False):
    require(re.fullmatch('[0-9a-f]{8,64}', snapshot), 'Specify an explicit restic snapshot ID')
    if not candidate:
        (point,) = json.loads(run('restic', 'snapshots', '--json', snapshot))
        require(TAG in point.get('tags', []), 'Unverified snapshot')
    manifest = json.loads(run('restic', 'dump', snapshot, '/' + MANIFEST))
    require(manifest['format'] == TAG, 'Unrecognized snapshot')
    return manifest


def repository_check(*, full=False):
    run('restic', 'check', *(['--read-data'] if full else []))


def published_id(records, batch, tag):
    # Tagging changes the snapshot ID. The batch query already returns the
    # new complete ID and tags, so a second remote lookup is redundant.
    (point,) = json.loads(records)
    require(
        re.fullmatch('[0-9a-f]{64}', point['id']) and {batch, tag} <= set(point['tags']),
        'Recovery point publication failed',
    )
    return point['id']


def restored_storage_reports(output, mode, restored_sql, *, rehearsal=False):
    """Called only after successful preparation of an isolated, restored database."""
    reports = []
    for line in output.splitlines():
        try:
            report = json.loads(line)
        except ValueError:
            continue
        if isinstance(report, dict):
            reports.append(report)
    # Older pinned binaries do not cancel the pre-commit deletion journal.
    # A later successful upload may now own a key marked orphaned in this dump.
    if mode in ('r2', 'mirror') and not rehearsal and not any(
        type(row.get('pending_cleanup_cancelled')) is int for row in reports
    ):
        restored_sql("""
            DO $$ BEGIN
                IF to_regclass('public.pending_cleanup') IS NOT NULL THEN
                    DELETE FROM public.pending_cleanup WHERE key LIKE 'pending/v1/%';
                END IF;
            END $$;
        """)
        print('Applied legacy recovery protection for historical staging cleanups', flush=True)
    return reports


def archive(stage, *, full=False):
    # Back up relative paths. No old-host paths are needed at restore time.
    batch = 'batch-' + secrets.token_hex(12)
    summary = output('restic', 'backup', '--json', '--tag', batch, '.', cwd=stage)
    snapshot = json.loads(summary.splitlines()[-1])['snapshot_id']
    manifest = read_manifest(snapshot, candidate=True)
    check_tree(stage, manifest)
    repository_check(full=full)
    run('restic', 'tag', '--add', TAG, snapshot)
    return published_id(run('restic', 'snapshots', '--json', '--tag', batch), batch, TAG)


def restore_database(stage, manifest):
    meta = manifest['postgres']
    db_image = manifest['images']['db']
    bootstrap = 'recovery_' + secrets.token_hex(10)
    volume = bootstrap + '_pgdata'
    require(
        not output('docker', 'volume', 'ls', '-q', '--filter', 'name=^' + volume + '$'),
        'Volume already exists',
    )
    run('docker', 'volume', 'create', volume)
    instance = output(
        'docker',
        'run',
        '-d',
        '--network',
        'none',
        '--name',
        bootstrap,
        '--mount',
        f'type=volume,source={volume},target={DB_DATA}',
        '-e',
        'POSTGRES_USER=' + bootstrap,
        '-e',
        'POSTGRES_DB=postgres',
        '-e',
        'POSTGRES_PASSWORD',
        db_image['id'],
        env=dict(os.environ, POSTGRES_PASSWORD=secrets.token_urlsafe(36)),
    )
    try:
        for _ in range(90):
            # The temporary initdb server listens on a Unix socket only.
            if (
                subprocess.run(
                    [
                        'docker',
                        'exec',
                        instance,
                        'pg_isready',
                        '-h',
                        '127.0.0.1',
                        '-U',
                        bootstrap,
                        '-d',
                        'postgres',
                    ],
                    stdout=subprocess.DEVNULL,
                ).returncode
                == 0
            ):
                break
            time.sleep(1)
        else:
            raise ValueError('New disposable database failed to start')
        load_databases(instance, bootstrap, stage, meta)
    finally:
        # Only ever stop the newly generated isolated container. Retain all volumes.
        run('docker', 'stop', instance)
    return volume


def load_databases(instance, bootstrap, stage, meta):
    require(
        int(sql(instance, bootstrap, 'SHOW server_version_num')) // 10000 == meta['major'],
        'Unexpected PostgreSQL major',
    )
    require(
        sql(
            instance,
            bootstrap,
            "SELECT count(*) FROM pg_database WHERE NOT datistemplate AND datname <> 'postgres'",
        )
        == '0',
        'Nonempty database',
    )
    with (stage / 'roles.sql').open('rb') as roles:
        docker(
            instance,
            'psql',
            '-X',
            '-v',
            'ON_ERROR_STOP=1',
            '-U',
            bootstrap,
            '-d',
            'postgres',
            stdin=roles,
        )
    for name, details in meta['databases'].items():
        owner = identifier(details['owner'])
        sql(
            instance,
            bootstrap,
            f'CREATE DATABASE "{identifier(name)}" OWNER "{owner}" TEMPLATE template0',
        )
        with (stage / details['dump']).open('rb') as source:
            docker(
                instance,
                'pg_restore',
                '--exit-on-error',
                '--single-transaction',
                '--no-owner',
                '--no-privileges',
                '-U',
                bootstrap,
                '--role',
                owner,
                '-d',
                name,
                stdin=source,
            )
    verify_database(instance, meta)
    sql(instance, bootstrap, f'ALTER ROLE "{bootstrap}" NOLOGIN PASSWORD NULL')


def verify_database(instance, meta):
    live = database_metadata(instance, meta['user'], meta['databases'])
    require(live['major'] == meta['major'], 'Server version changed')
    for name, db in live['databases'].items():
        require(
            all(meta['databases'][name][key] == value for key, value in db.items()),
            'Restored roles, tables or extensions differ',
        )


def prepare_guard(target, project, volume, point):
    """Only resume work on this snapshot's isolated project and restored volume."""
    marker = target / 'preparing.json'
    identity = {
        'project': project,
        'volume': volume,
        'commit': point['commit'],
        'snapshot': json.loads((target / 'restored.json').read_text())['snapshot'],
    }
    ids = output(
        'docker',
        'ps',
        '-aq',
        '--filter',
        'label=com.docker.compose.project=' + project,
    ).splitlines()
    if not marker.exists():
        require(not ids, 'Refusing existing project without a recovery marker')
        save(marker, identity)
        return
    require(
        not marker.is_symlink() and json.loads(marker.read_text()) == identity,
        'Different recovery already in progress',
    )
    seen = set()
    for container in ids:
        info = json.loads(run('docker', 'inspect', '--type', 'container', container))[0]
        role = info['Config']['Labels']['com.docker.compose.service']
        require(role in ('db', 'web') and role not in seen, 'Unexpected service during recovery')
        require(info['Image'] == point['images'][role]['id'], 'Unexpected recovery image')
        if role == 'db':
            require(
                [m.get('Name') for m in info['Mounts'] if m['Destination'] == DB_DATA] == [volume],
                'Wrong recovery database volume',
            )
        else:
            require(info['State']['Status'] == 'created', 'Web has already started')
        seen.add(role)
    require(not seen or 'db' in seen, 'Missing recovery database')


def preflight(target, manifest):
    require(platform.machine() == 'x86_64' and sys.platform == 'linux', 'Expected Linux amd64')
    require(
        target.is_absolute() and not target.exists() and not target.is_symlink(),
        'Use a new absolute target outside the checkout',
    )
    parent = physical(target.parent)
    require(not target.is_relative_to(RELEASE), 'Keep recovery data outside Git')
    require(
        manifest['commit'] == output('git', '-C', RELEASE, 'rev-parse', 'HEAD'),
        'Use the commit recorded in the recovery point',
    )
    require(not output('git', '-C', RELEASE, 'status', '--porcelain'), 'Dirty release checkout')
    run('docker', 'compose', 'version')
    run('docker', 'version')
    project = os.environ.get('COMPOSE_PROJECT_NAME', 'nwuicu')
    require(
        not output('docker', 'ps', '-aq', '--filter', 'label=com.docker.compose.project=' + project),
        'Existing Compose project on this host',
    )
    for info in manifest['images'].values():
        require(
            output('docker', 'image', 'inspect', '-f', '{{.Id}}', info['ref'] or info['id'])
            == info['id'],
            'Load the matching images first',
        )
    total = sum(item[0] for item in manifest['files'].values() if item)
    require(shutil.disk_usage(parent).free >= total, 'Insufficient disk space')
    port = int(os.environ.get('GATEWAY_PORT', 18080))
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', port))
    print(
        'Snapshot bytes',
        total,
        'available',
        shutil.disk_usage(parent).free,
        'RAM bytes',
        os.sysconf('SC_PAGE_SIZE') * os.sysconf('SC_PHYS_PAGES'),
    )
    print('Allow additional space for uncompressed PostgreSQL data, images and local staging.')


def unpack(snapshot, stage, manifest):
    require(not stage.exists() and not stage.is_symlink(), 'Restore destination must be new')
    stage.mkdir(mode=0o700)
    run('restic', 'restore', snapshot, '--target', stage, '--verify')
    check_tree(stage, manifest)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=['snapshot', 'inspect', 'preflight', 'restore', 'verify'])
    parser.add_argument('--snapshot')
    parser.add_argument('--target', type=Path)
    parser.add_argument('--db-container')
    parser.add_argument('--full', action='store_true', help='Read all restic packs')
    args = parser.parse_args()
    require(
        os.environ.get('RESTIC_REPOSITORY') and os.environ.get('RESTIC_PASSWORD_FILE'),
        'Set RESTIC_REPOSITORY and RESTIC_PASSWORD_FILE',
    )
    if args.action == 'snapshot':
        scratch = physical(os.environ['BACKUP_WORK_DIR'])
        require(not scratch.is_relative_to(RELEASE), 'Keep staging outside the checkout')
        with tempfile.TemporaryDirectory(dir=scratch) as work:
            stage = Path(work)
            capture(stage)
            print('Verified snapshot', archive(stage, full=args.full))
        return
    require(args.snapshot, 'Missing --snapshot')
    manifest = read_manifest(args.snapshot)
    if args.action == 'inspect':
        print(
            json.dumps(
                {key: manifest[key] for key in ('created', 'commit', 'images', 'mode')}, indent=2
            )
        )
        return
    target = args.target
    require(target, 'Missing --target')
    if args.action == 'verify':
        check_tree(physical(target) / 'snapshot', manifest)
        state = json.loads((target / 'restored.json').read_text())
        require(state['snapshot'] == args.snapshot, 'Wrong snapshot')
        if args.db_container:
            mount = output(
                'docker',
                'inspect',
                '-f',
                '{{range .Mounts}}{{if eq .Destination "/var/lib/postgresql/data"}}'
                '{{.Name}}{{end}}{{end}}',
                args.db_container,
            )
            require(state['volume'] == mount, 'Unexpected target volume')
            verify_database(args.db_container, manifest['postgres'])
        print('Verified recovery tree' + (' and database' if args.db_container else ''))
        return
    preflight(target, manifest)
    if args.action == 'restore':
        target.mkdir(mode=0o700)
        stage = target / 'snapshot'
        unpack(args.snapshot, stage, manifest)
        volume = restore_database(stage, manifest)
        save(target / 'restored.json', {'snapshot': args.snapshot, 'volume': volume})
        print('Restored isolated POSTGRES_VOLUME_NAME=' + volume)


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as error:
        sys.exit(f'Recovery failed: {error}')
