"""Exercise the host probe with temporary Linux binds and no running containers."""

import io
import os
import runpy
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / 'verify_resource_storage.py'
verify_resource_storage = runpy.run_path(str(SCRIPT))['verify_resource_storage']


class ResourceStorageTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name) / 'private'
        self.root.mkdir()
        self.uid = os.geteuid() or 10001
        self.gid = os.getegid() or 10001
        if os.geteuid() == 0:
            os.chown(self.root, self.uid, self.gid)
        self.mount = {'target': '/resource-storage', 'source': str(self.root)}
        self.config = {'services': {'web': {'volumes': [self.mount]}}}
        self.env = {
            'UPLOAD_UID': str(self.uid),
            'UPLOAD_GID': str(self.gid),
            'RESOURCE_STORAGE_HOST_PATH': str(self.root),
            'RESOURCE_TEST_PATH': '',
        }

    def check(self, path='', **overrides):
        env = {**self.env, 'RESOURCE_TEST_PATH': path, **overrides}
        with patch.dict(os.environ, env), redirect_stderr(io.StringIO()) as message:
            verify_resource_storage(self.config)
        return message.getvalue()

    def rejected(self, *args, **kwargs):
        with self.assertRaises(RuntimeError) as error:
            self.check(*args, **kwargs)
        self.assertNotIn('private', str(error.exception))

    def test_published_file_is_read_as_application_without_mutating_storage(self):
        folder = self.root / '公开'
        folder.mkdir()
        folder.chmod(0o755)
        sample = folder / 'private sample.pdf'
        sample.write_bytes(b'private content')
        sample.chmod(0o644)
        path = '/公开/private sample.pdf'
        before = [p.stat().st_ctime_ns for p in (self.root, folder, sample)]
        self.assertEqual(self.check(path), '')
        self.assertEqual(before, [p.stat().st_ctime_ns for p in (self.root, folder, sample)])
        self.rejected()
        self.rejected(path, UPLOAD_UID='0')
        self.rejected(path, UPLOAD_GID='0')
        sample.chmod(0)
        self.rejected(path)
        sample.chmod(0o644)
        folder.chmod(0o644)
        try:
            self.rejected(path)
        finally:
            folder.chmod(0o755)

    def test_empty_site_only_allows_the_real_management_directory(self):
        self.assertIn('Empty resource directory', self.check())
        self.rejected('/private.pdf')
        management = self.root / '.nwuicu-management'
        management.symlink_to(self.root, target_is_directory=True)
        self.rejected()
        management.unlink()
        management.mkdir()
        (management / 'private').write_bytes(b'private')
        self.assertIn('Empty resource directory', self.check())
        self.rejected('/.nwuicu-management/private')
        (self.root / '.private').mkdir()
        self.rejected()

    def test_missing_replaced_or_unwritable_root_fails_closed(self):
        self.rejected(RESOURCE_STORAGE_HOST_PATH='/private/other')
        self.root.chmod(0o555)
        self.rejected()
        self.root.rmdir()
        self.rejected()
        self.assertFalse(self.root.exists())
        self.root.symlink_to(self.root.parent, target_is_directory=True)
        self.rejected()

    def test_sample_must_be_a_nonempty_regular_visible_file_without_aliases(self):
        (self.root / 'private').write_bytes(b'private')
        (self.root / 'private').chmod(0o644)
        (self.root / 'private-link').symlink_to('private')
        (self.root / 'alias').symlink_to('.', target_is_directory=True)
        (self.root / 'empty').touch()
        (self.root / 'empty').chmod(0o644)
        (self.root / 'directory').mkdir()
        (self.root / 'README.md').write_bytes(b'private')
        os.mkfifo(self.root / 'pipe')
        for path in (
            'private',
            '/',
            '//private',
            '/./private',
            '/../private/private',
            '/README.md',
            '/private-link',
            '/alias/private',
            '/empty',
            '/directory',
            '/pipe',
        ):
            with self.subTest(path=path):
                self.rejected(path)


if __name__ == '__main__':
    unittest.main()
