from types import SimpleNamespace
from unittest.mock import patch

from django.test import SimpleTestCase

from common.file.download_trace import WINDOW_SECONDS, download_trace


class DownloadTraceTests(SimpleTestCase):
    def trace(self, nonce='a' * 32, browser='example-browser', **changes):
        request = SimpleNamespace(query_params={'dl': nonce}, nwu_browser_id=browser)
        options = dict(kind='attachment', resource='/example.pdf', version='"a-b"')
        return download_trace(request, **{**options, **changes})

    def test_native_ranges_share_a_private_version_scoped_identifier(self):
        with patch('common.file.download_trace.time.time', return_value=100):
            first = self.trace()
            self.assertRegex(first, r'^1[0-9a-f]{31}$')
            self.assertEqual(first, self.trace())
            self.assertEqual(
                len(
                    {
                        first,
                        self.trace(nonce='b' * 32),
                        self.trace(browser='another-browser'),
                        self.trace(kind='preview'),
                        self.trace(version='"a-c"'),
                        self.trace(resource='/another.pdf'),
                    }
                ),
                6,
            )
            self.assertNotEqual(first, 'a' * 32)
        with patch('common.file.download_trace.time.time', return_value=100 + WINDOW_SECONDS):
            self.assertNotEqual(first, self.trace())

    def test_missing_click_nonce_marks_heuristic_group_and_never_echoes_input(self):
        with patch('common.file.download_trace.time.time', return_value=100):
            bare = self.trace(nonce='')
            self.assertRegex(bare, r'^0[0-9a-f]{31}$')
            self.assertEqual(bare, self.trace(nonce='a-file-name-or-ticket'))
            self.assertNotEqual(self.trace(browser=''), self.trace(browser=''))

    def test_archive_group_is_receipt_scoped_and_ignores_client_nonce(self):
        with patch('common.file.download_trace.time.time', return_value=100):
            options = dict(kind='zip', resource='example-receipt', receipt=True)
            trace = self.trace(nonce='', **options)
            self.assertRegex(trace, r'^1[0-9a-f]{31}$')
            self.assertEqual(trace, self.trace(nonce='1' * 32, **options))
            self.assertNotEqual(trace, self.trace(**{**options, 'resource': 'other-receipt'}))
