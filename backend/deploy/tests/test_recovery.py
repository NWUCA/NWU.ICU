import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from deploy import recovery as r


def sample(root):
    root.mkdir()
    for path in ('media', 'resources/空目录', 'resources/.nwuicu-management', 'config'):
        (root / path).mkdir(parents=True)
    for name in (
        'roles.sql',
        'config/site.env',
        'config/docker-compose.server.yaml',
        'config/release-images.env',
        'config/site-bootstrap.env',
        'resources/课程.pdf',
        'resources/readme.md',
        'resources/.nwuicu-management/sample.data',
        'media/avatar',
        'business.dump',
        'stats.dump',
    ):
        (root / name).write_text('test ' + name)
    manifest = {
        'format': r.TAG,
        'mode': 'local',
        'files': r.inventory(root),
        'postgres': {'databases': {name: {'dump': name + '.dump'} for name in ['business', 'stats']}},
    }
    r.save(root / r.MANIFEST, manifest)
    return manifest


class RecoveryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.source = self.base / 'source'
        self.manifest = sample(self.source)

    def test_exact_tree_includes_empty_directories_and_trash(self):
        r.check_tree(self.source, self.manifest)
        (self.source / 'resources/空目录').rmdir()
        with self.assertRaisesRegex(ValueError, 'checksum'):
            r.check_tree(self.source, self.manifest)

    def test_refuses_corruption_aliases_and_existing_targets(self):
        (self.source / 'config/site.env').write_bytes(b'bad')
        with self.assertRaisesRegex(ValueError, 'checksum'):
            r.check_tree(self.source, self.manifest)
        (self.source / 'alias').symlink_to(self.source)
        with self.assertRaisesRegex(ValueError, 'Symlinks'):
            r.inventory(self.source)
        with self.assertRaisesRegex(ValueError, 'new'):
            r.unpack('abcdabcd', self.source, self.manifest)
        with self.assertRaisesRegex(ValueError, 'explicit'):
            r.read_manifest('latest')

    def test_recovery_objects_are_derived_from_dump(self):
        meta = {**self.manifest['postgres'], 'business': 'business'}
        dump = (
            'COPY public.common_storagestate (authority) FROM stdin;\nr2\n\\.\n'
            'COPY public.common_storagechange (name) FROM stdin;\n\\.\n'
            'COPY public.common_uploadedfile (file, file_size, file_hash) FROM stdin;\n\\.\n'
            'COPY public.common_resourceuploadfile (file, size, content_hash) FROM stdin;\n\\.\n'
            'COPY public.common_storageentry (name, directory, size, digest) FROM stdin;\n'
            'resources\tt\t0\t\nmedia\tt\t0\t\nresources/试卷\tf\t5\t' + 'a' * 64 + '\n\\.\n'
        )
        with (
            patch.dict(os.environ, DB_CONTAINER='db'),
            patch.object(r, 'docker', return_value=dump.encode()) as docker,
        ):
            r.dump_objects(self.source, meta)
            self.assertEqual(json.loads((self.source / 'objects.json').read_bytes()), {'a' * 64: 5})
            docker.assert_called_once()
            self.assertEqual(docker.call_args.args[0], 'db')

        broken = dump.replace('file_hash) FROM stdin;\n', 'file_hash) FROM stdin;\norphan\t3\t\\N\n')
        with (
            patch.dict(os.environ, DB_CONTAINER='db'),
            patch.object(r, 'docker', return_value=broken.encode()),
        ):
            with self.assertRaisesRegex(ValueError, 'Missing media'):
                r.snapshot_objects(self.source, meta)

    def test_r2_recovery_copies_only_live_local_images_and_checks_their_hash(self):
        root = self.base / 'media'
        root.mkdir()
        (root / 'person.jpg').write_bytes(b'photo')
        (root / 'old.zip').write_bytes(b'old')
        stage = self.base / 'stage'
        stage.mkdir()
        digest = hashlib.sha256(b'photo').hexdigest()
        rows = {
            'common_storagestate': [{'authority': 'r2'}],
            'common_storagechange': [],
            'common_uploadedfile': [{'file': 'person.jpg', 'file_size': '5', 'file_hash': digest}],
            'common_resourceuploadfile': [],
            'common_storageentry': [
                {'name': 'media', 'directory': 't'},
                {'name': 'resources', 'directory': 't'},
                dict(name='media/person.jpg', directory='f', local_only='t', size='5', digest=digest),
                dict(
                    name='resources/document', directory='f', local_only='f', size='8', digest='a' * 64
                ),
            ],
        }
        with (
            patch.dict(os.environ, MEDIA_STORAGE_HOST_PATH=str(root)),
            patch.object(r, 'dump_tables', return_value=rows),
        ):
            self.assertEqual(r.snapshot_objects(stage, {}), {'a' * 64: 8})
            self.assertEqual(r.inventory(stage / 'media'), {'person.jpg': [5, digest]})
            (root / 'person.jpg').write_bytes(b'wrong')
            with self.assertRaisesRegex(ValueError, 'checksum'):
                r.snapshot_objects(self.base / 'second', {})
            rows['common_storageentry'][2]['name'] = 'media/../escape'
            with self.assertRaisesRegex(ValueError, 'parent'):
                r.snapshot_objects(self.base / 'third', {})

    def test_actual_database_and_env_must_match(self):
        web = {
            'Config': {
                'Labels': {'com.docker.compose.project': 'test', 'com.docker.compose.service': 'web'},
                'Env': [
                    'DB_NAME=example',
                    'DB_PORT=5432',
                    'DB_HOST=db',
                    'SECRET_KEY=live',
                    'DB_PASSWORD=example',
                    'DB_USER=test',
                ],
            },
            'State': {'Running': True},
            'NetworkSettings': {'Networks': {'test-net': {}}},
        }
        expected = {
            'DB_NAME': 'example',
            'SECRET_KEY': 'stale',
            'DB_PASSWORD': 'example',
            'DB_USER': 'test',
        }
        config = {
            'name': 'test',
            'services': {'web': {'environment': expected}},
            'volumes': {'pgdata': {'name': 'valid'}},
            'networks': {'app-network': {'name': 'test-net'}},
        }
        db = {
            'Mounts': [{'Destination': r.DB_DATA, 'Name': 'other'}],
            'NetworkSettings': web['NetworkSettings'],
        }
        env = {'DB_CONTAINER': 'db'}
        with patch.object(r, 'run', return_value=json.dumps(config)) as run:
            with self.assertRaisesRegex(ValueError, 'configuration'):
                r.verify_capture_source(web, env, 'local')
            self.assertTrue((run.call_args.kwargs['cwd'] / 'deploy/release-compose.sh').is_file())
        expected['SECRET_KEY'] = 'live'
        with patch.object(r, 'run', side_effect=[json.dumps(config), json.dumps([db])]):
            with self.assertRaisesRegex(ValueError, 'configured database'):
                r.verify_capture_source(web, env, 'local')

    def test_resume_rejects_existing_projects_and_foreign_volumes(self):
        r.save(self.base / 'restored.json', {'snapshot': '1234abcd'})
        point = {'images': {'db': {'id': 'db-image'}}, 'commit': 'abc'}

        def check():
            r.prepare_guard(self.base, 'test', 'volume', point)

        with patch.object(r, 'output', return_value='some-db'):
            with self.assertRaisesRegex(ValueError, 'existing project'):
                check()
        with patch.object(r, 'output', return_value=''):
            check()
        db = {
            'Config': {'Labels': {'com.docker.compose.service': 'db'}},
            'Image': 'db-image',
            'Mounts': [{'Destination': r.DB_DATA, 'Name': 'volume'}],
        }
        with patch.object(r, 'output', return_value='some-db'), patch.object(r, 'run') as run:
            run.return_value = json.dumps([db])
            check()
            db['Mounts'][0]['Name'] = 'unrelated'
            run.return_value = json.dumps([db])
            with self.assertRaisesRegex(ValueError, 'volume'):
                check()

    def test_restic_pack_reads_are_opt_in(self):
        with patch.object(r, 'run') as run:
            r.repository_check()
            run.assert_called_with('restic', 'check')
            r.repository_check(full=True)
            run.assert_called_with('restic', 'check', '--read-data')

    def test_publication_requires_one_full_snapshot_id_with_both_tags(self):
        point = {'id': 'a' * 64, 'tags': ['batch', r.TAG]}
        self.assertEqual(r.published_id(json.dumps([point]), 'batch', r.TAG), point['id'])
        for records in ([], [point, point], [dict(point, id='latest')],
                        [dict(point, tags=[r.TAG])], [dict(point, tags=['batch'])]):
            with self.subTest(records=records), self.assertRaises(ValueError):
                r.published_id(json.dumps(records), 'batch', r.TAG)

    @unittest.skipUnless(shutil.which('restic'), 'Requires the host restic CLI')
    def test_real_encrypted_round_trip(self):
        password = self.base / 'password'
        password.write_text(os.urandom(32).hex())
        with patch.dict(
            os.environ,
            RESTIC_REPOSITORY=str(self.base / 'repository'),
            RESTIC_PASSWORD_FILE=str(password),
            RESTIC_CACHE_DIR=str(self.base / 'cache'),
        ):
            subprocess.run(['restic', 'init'], check=True, stdout=subprocess.PIPE)
            snapshot = r.archive(self.source, full=True)
            r.repository_check()
            restored = self.base / 'new'
            r.unpack(snapshot, restored, r.read_manifest(snapshot))
            self.assertEqual(r.inventory(restored), r.inventory(self.source))
            with patch.dict(os.environ, RESTIC_REPOSITORY=str(self.base / 'nas')):
                r.run('restic', 'init')
                r.run(
                    'restic',
                    'copy',
                    '--no-lock',
                    '--from-repo',
                    self.base / 'repository',
                    '--from-password-file',
                    password,
                    '--tag',
                    r.TAG,
                )
                (recovered,) = json.loads(r.run('restic', 'snapshots', '--json'))
                self.assertEqual(r.read_manifest(recovered['id']), self.manifest)
