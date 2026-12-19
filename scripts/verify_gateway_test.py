"""Exercise the release checks with a fake Docker CLI."""

import json
import unittest
from unittest.mock import patch

from verify_gateway import verify


class VerifyGatewayTests(unittest.TestCase):
    def setUp(self):
        self.env = {
            'GITHUB_REPOSITORY': 'Campus/Monorepo',
            'GITHUB_SERVER_URL': 'https://github.com',
            'GITHUB_SHA': 'a' * 40,
            'BACKEND_IMAGE': 'ghcr.io/campus/monorepo@sha256:' + 'b' * 64,
            'GATEWAY_IMAGE': 'ghcr.io/campus/monorepo-gateway@sha256:' + 'c' * 64,
            'UPLOAD_UID': '12001',
            'UPLOAD_GID': '12002',
        }
        self.labels = {
            'org.opencontainers.image.source': 'https://github.com/Campus/Monorepo',
            'org.opencontainers.image.revision': self.env['GITHUB_SHA'],
            'io.nwuicu.backend-commit': self.env['GITHUB_SHA'],
            'io.nwuicu.backend-image': self.env['BACKEND_IMAGE'],
        }
        self.files = {
            '/etc/nginx/nginx.conf': 'user resource-reader resource-files;\n',
            '/usr/share/nginx/html/index.html': '<script src="/assets/index-a.js"></script>',
            '/usr/share/nginx/html/assets/index-a.js': self.env['GITHUB_SHA'],
        }
        cli = patch('verify_gateway.docker', side_effect=self.docker)
        self.cli = cli.start()
        self.addCleanup(cli.stop)

    def docker(self, *args):
        image = self.env['GATEWAY_IMAGE']
        self.assertIn(image, args)
        if args[0] == 'pull':
            self.assertEqual(args, ('pull', '--platform', 'linux/amd64', image))
            return ''
        if args[:2] == ('image', 'inspect'):
            return json.dumps(self.labels)
        self.assertEqual(args[0], 'run')
        self.assertIn('--user=resource-reader:resource-files', args)
        if args[-3] == 'id':
            return {'-u': '12001\n', '-g': '12002\n'}[args[-1]]
        self.assertEqual(args[-3], 'cat')
        return self.files[args[-1]]

    def test_pinned_release(self):
        verify(self.env)
        self.assertEqual(self.cli.call_args_list[0].args[0], 'pull')

    def test_rejects_tags_and_wrong_packages_before_pull(self):
        for key in ('BACKEND_IMAGE', 'GATEWAY_IMAGE'):
            for bad in ('ghcr.io/campus/monorepo:latest', 'other/image@sha256:' + 'e' * 64):
                with self.subTest(key=key, image=bad), self.assertRaisesRegex(ValueError, 'pinned'):
                    verify({**self.env, key: bad})
        self.cli.assert_not_called()

    def test_all_gateway_labels_must_match(self):
        for key in self.labels:
            with self.subTest(label=key), patch.dict(self.labels, {key: 'old'}):
                with self.assertRaisesRegex(ValueError, 'label mismatch'):
                    verify(self.env)

    def test_worker_must_match_backend_file_owner(self):
        for key in ('UPLOAD_UID', 'UPLOAD_GID'):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'UID/GID'):
                verify({**self.env, key: '99'})
        self.files['/etc/nginx/nginx.conf'] = 'user nginx;'
        with self.assertRaisesRegex(ValueError, 'worker identity'):
            verify(self.env)

    def test_commit_must_be_in_the_actual_entry_bundle(self):
        self.files['/usr/share/nginx/html/assets/old.js'] = 'd' * 40
        self.files['/usr/share/nginx/html/index.html'] = '<script src="/assets/old.js"></script>'
        with self.assertRaisesRegex(ValueError, 'Homepage JavaScript'):
            verify(self.env)
        self.files['/usr/share/nginx/html/index.html'] = '<script src="/other.js"></script>'
        with self.assertRaisesRegex(ValueError, 'script path'):
            verify(self.env)


if __name__ == '__main__':
    unittest.main()
