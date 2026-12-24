"""Optional Debian Docker rehearsal with synthetic rows, two isolated projects, no host secrets."""

import hashlib
import os
import subprocess
import tempfile
import uuid
from contextlib import contextmanager
from pathlib import Path

from deploy import recovery


def development_state():
    # Match scripts/test.sh. Keep the live project name and never expose
    # private environment values to either disposable database project.
    env = dict(os.environ)
    if not Path('.env').is_file() and not (env.get('ENV_FILE') or env.get('COMPOSE_ENV_FILES')):
        env.update(ENV_FILE='.env.test', COMPOSE_ENV_FILES='.env.test')
    env.setdefault('RESOURCE_STORAGE_HOST_PATH', str(Path.cwd() / 'resource-storage'))
    state = recovery.output(
        'docker',
        'compose',
        'ps',
        '--all',
        '--format',
        '{{.Name}} {{.ID}} {{.State}} {{.Health}}',
        env=env,
    )
    return '\n'.join(sorted(state.splitlines()))


@contextmanager
def database(**overrides):
    project = 'nwuicu-test-' + str(uuid.uuid4())
    cmd = (
        'docker',
        'compose',
        '--env-file',
        '.env.test',
        '-p',
        project,
        '-f',
        'docker-compose.yaml',
        '-f',
        'docker-compose.test.yaml',
    )
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith(('DB_', 'COMPOSE_', 'POSTGRES_', 'UMAMI_'))
    }
    env.update(ENV_FILE='.env.test', **overrides)
    print(project, flush=True)
    try:
        subprocess.run([*cmd, 'up', '--wait', '-d', 'db'], check=True, env=env)
        db = recovery.output(*cmd, 'ps', '-q', 'db', env=env)
        recovery.require(
            recovery.output(
                'docker',
                'inspect',
                '--format',
                '{{index .Config.Labels "com.docker.compose.project"}}',
                db,
            )
            == project,
            'Unexpected database owner',
        )
        yield db
    finally:
        subprocess.run([*cmd, 'stop', 'db'], check=True, env=env)


def rehearse(stage):
    avatar = b'local avatar'
    digest = hashlib.sha256(avatar).hexdigest()
    with tempfile.TemporaryDirectory() as media, database() as source:
        (Path(media) / '头像.jpg').write_bytes(avatar)
        (Path(media) / 'unused.jpg').write_bytes(b'unreferenced')
        user = recovery.docker(source, 'printenv', 'POSTGRES_USER').decode().strip()
        name = recovery.docker(source, 'printenv', 'POSTGRES_DB').decode().strip()
        recovery.sql(source, user, 'CREATE ROLE stats_owner LOGIN')
        recovery.sql(source, user, 'CREATE DATABASE umami OWNER stats_owner')
        recovery.sql(source, user, 'CREATE EXTENSION IF NOT EXISTS pg_trgm', name)
        recovery.sql(
            source,
            user,
            "CREATE TABLE common_uploadedfile(file text, file_size bigint, file_hash text);"
            "CREATE TABLE common_resourceuploadfile(file text, size bigint, content_hash text);"
            "CREATE TABLE common_storagestate(authority text);"
            "CREATE TABLE common_storagechange(name text);"
            "INSERT INTO common_storagestate VALUES ('r2');"
            f"INSERT INTO common_uploadedfile VALUES ('头像.jpg',{len(avatar)},'{digest}');"
            "CREATE TABLE common_storageentry(name text, directory boolean, size bigint,"
            " digest text, local_only boolean);"
            "INSERT INTO common_storageentry VALUES ('media',true,0,'',false),"
            "('resources',true,0,'',false),"
            f"('media/头像.jpg',false,{len(avatar)},'{digest}',true),"
            "('resources/文档.pdf',false,42,repeat('a',64),false);"
            "CREATE TABLE common_storagepage(kind text, data bytea);"
            "INSERT INTO common_storagepage VALUES ('thumbnail',decode('0123ff','hex'))",
            name,
        )
        recovery.sql(
            source, user, "CREATE TABLE samples(value text); INSERT INTO samples VALUES ('资料')", name
        )
        recovery.sql(
            source, 'stats_owner', 'CREATE TABLE hits(n int); INSERT INTO hits VALUES (123)', 'umami'
        )
        os.environ.update(
            DB_CONTAINER=source,
            BACKUP_LOCK_FILE=str(stage / 'lock'),
            UMAMI_DATABASE='umami',
            MEDIA_STORAGE_HOST_PATH=media,
        )
        meta = recovery.capture_database(stage)
        recovery.sql(source, user, "UPDATE common_storageentry SET digest = repeat('b',64)", name)
        objects = recovery.snapshot_objects(stage, meta)
        recovery.require(
            objects == {'a' * 64: 42},
            'Object versions must come from the same database dump',
        )
        recovery.save(stage / 'objects.json', objects)
    recovery.require(
        recovery.inventory(stage / 'media') == {'头像.jpg': [len(avatar), digest]},
        'Expected only the referenced local image',
    )
    bootstrap = 'test_restore'
    with database(DB_NAME='postgres', DB_USER=bootstrap) as dest:
        recovery.load_databases(dest, bootstrap, stage, meta)
        recovery.require(
            recovery.sql(dest, user, "SELECT encode(data,'hex') FROM common_storagepage", name)
            == '0123ff',
            'Local thumbnail mismatch',
        )
        recovery.require(
            recovery.sql(dest, user, 'SELECT digest FROM common_storageentry WHERE local_only', name)
            == digest,
            'Restored catalog does not reference the saved local image',
        )
        recovery.require(
            recovery.sql(dest, user, 'SELECT value FROM samples', name) == '资料',
            'Business data mismatch',
        )
        recovery.require(
            recovery.sql(dest, 'stats_owner', 'SELECT n FROM hits', 'umami') == '123',
            'Analytics data mismatch',
        )


if __name__ == '__main__':
    before = development_state()
    print('开发栈（测试前）', before or '无容器')
    recovery.require(not recovery.output('ss', '-H', '-ltn', 'sport = :55432'), 'Test port busy')
    try:
        with tempfile.TemporaryDirectory() as stage:
            rehearse(Path(stage))
    finally:
        after = development_state()
        print('开发栈（测试后）', after or '无容器')
        recovery.require(before == after, 'Development stack changed')
    print('Verified roles, extensions, both databases, local avatar, thumbnail and object manifest')
