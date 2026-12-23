import io
from concurrent.futures import ThreadPoolExecutor
from datetime import date
from unittest.mock import Mock, patch

from botocore.awsrequest import AWSResponse
from django.core.management import call_command
from django.core.management.base import CommandError
from django.db import connections
from django.test import RequestFactory, TestCase, TransactionTestCase, override_settings

from common.file import blobs, r2_usage
from common.file.r2_limits import client_key, limit_download
from common.models import R2DailyUsage, R2DownloadWindow, R2UsageAlert


class R2UsageTests(TestCase):
    def test_sdk_counts_actual_attempts_and_list_pages_but_not_local_signing(self):
        client = blobs._client('b' * 32, 'example-access', 'example-secret')
        params = {'Bucket': 'example', 'Key': 'test-key'}

        def answer(code=200, data=b''):
            raw = Mock()
            raw.stream.return_value = [data]
            return AWSResponse(
                'https://objects.invalid/', code, {'content-length': str(len(data))}, raw
            )

        responses = [
            answer(503, b'<Error><Code>SlowDown</Code></Error>'),
            answer(),
            answer(),
            answer(),
            answer(
                200,
                b'<ListBucketResult><IsTruncated>true</IsTruncated>'
                b'<NextContinuationToken>next</NextContinuationToken></ListBucketResult>',
            ),
            answer(200, b'<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>'),
        ]
        with self.captureOnCommitCallbacks(execute=True), patch.object(
            client._endpoint.http_session, 'send', side_effect=responses
        ) as send, patch('botocore.endpoint.time.sleep'):
            client.generate_presigned_url('get_object', Params=params, ExpiresIn=45)
            client.head_object(**params)
            client.get_object(**params)['Body'].close()
            client.put_object(**params, Body=b'')
            pages = client.get_paginator('list_objects_v2').paginate(Bucket='example')
            self.assertEqual(len(list(pages)), 2)
            self.assertEqual(send.call_count, 6)
        usage = R2DailyUsage.objects.get()
        self.assertEqual((usage.reads, usage.writes, usage.node_reads), (3, 3, 0))

    def test_multipart_and_free_operations(self):
        with self.captureOnCommitCallbacks(execute=True):
            for operation in [
                'CreateMultipartUpload',
                'UploadPart',
                'UploadPart',
                'CompleteMultipartUpload',
                'AbortMultipartUpload',
                'DeleteObject',
            ]:
                r2_usage.before_send('before-send.s3.' + operation)
        self.assertEqual(R2DailyUsage.objects.get().writes, 4)

    @override_settings(
        R2_USAGE_THRESHOLDS={'day': (4, 5), 'month': (6, 10)},
        TELEGRAM_BOT_API_TOKEN='test',
        TELEGRAM_CHAT_ID='example',
    )
    def test_daily_monthly_alerts_cover_utc_rollover_and_deduplicate(self):
        R2DailyUsage.objects.create(day=date(2026, 12, 1), writes=2, reads=5)
        R2DailyUsage.objects.create(day=date(2026, 12, 31), writes=4, reads=3, node_reads=2)
        R2DailyUsage.objects.create(day=date(2027, 1, 1), reads=1)
        R2DownloadWindow.objects.create(minute=1, client='old', requests=1, small_ranges=0)
        limit_download('current')
        out = io.StringIO()
        with patch('common.management.commands.r2_usage.utc_day', return_value=date(2027, 1, 1)), patch(
            'settings.log.TelegramBotHandler'
        ) as handler:
            call_command('r2_usage', '--days', '2', stdout=out)
            self.assertIn('2026-12-31 estimated A=4 B=5 node_GET=2', out.getvalue())
            self.assertIn('2026-12 estimated A=6 B=10', out.getvalue())
            self.assertIn('2027-01 estimated A=0 B=1', out.getvalue())
            handler.assert_not_called()
            self.assertEqual(R2DownloadWindow.objects.count(), 2)
            for _ in range(2):
                call_command('r2_usage', '--notify', stdout=out)
            self.assertEqual(handler.return_value.emit.call_count, 4)
        self.assertEqual(R2UsageAlert.objects.count(), 4)
        self.assertEqual(R2DownloadWindow.objects.get().client, 'current')

    @override_settings(
        R2_USAGE_THRESHOLDS={'day': (1, 5), 'month': (6, 10)},
        TELEGRAM_BOT_API_TOKEN='test',
        TELEGRAM_CHAT_ID='example',
    )
    def test_failed_notification_is_retryable(self):
        R2DailyUsage.objects.create(day=r2_usage.utc_day(), writes=1)
        with patch('settings.log.TelegramBotHandler') as handler:
            handler.return_value.emit.side_effect = [OSError('failed'), None]
            with self.assertRaises(CommandError):
                call_command('r2_usage', '--notify', stdout=io.StringIO())
            self.assertFalse(R2UsageAlert.objects.exists())
            call_command('r2_usage', '--notify', stdout=io.StringIO())
            self.assertEqual(handler.return_value.emit.call_count, 2)
            self.assertEqual(R2UsageAlert.objects.count(), 1)

    @override_settings(DOWNLOAD_TRUSTED_PROXIES=['127.0.0.1/32'])
    def test_trusted_client_ip_and_ipv6_prefix(self):
        def key(peer, forwarded=''):
            return client_key(
                RequestFactory().get('/', REMOTE_ADDR=peer, HTTP_X_FORWARDED_FOR=forwarded)
            )

        self.assertEqual(key('192.0.2.1'), key('192.0.2.1', '192.0.2.2'))
        self.assertEqual(key('192.0.2.1'), key('127.0.0.1', '192.0.2.2, 192.0.2.1'))
        self.assertEqual(key('192.0.2.1'), key('::ffff:192.0.2.1'))
        self.assertEqual(key('2001:db8::1'), key('2001:db8::2'))
        self.assertNotEqual(key('2001:db8::1'), key('2001:db8:0:1::1'))
        with override_settings(DOWNLOAD_TRUSTED_PROXIES=[], REST_FRAMEWORK={'NUM_PROXIES': 2}):
            self.assertEqual(key('192.0.2.1'), key('127.0.0.1', '192.0.2.3, 192.0.2.1, 10.0.0.1'))


class SharedLimitTests(TransactionTestCase):
    @override_settings(R2_DOWNLOADS_PER_MINUTE=4, R2_SMALL_RANGES_PER_MINUTE=2)
    def test_concurrent_admission_and_usage(self):
        def download(size):
            try:
                if limit_download('same-client', size) is None:
                    r2_usage.record(reads=1)
                    return True
                return False
            finally:
                connections.close_all()

        with patch('common.file.r2_limits.time', return_value=120), ThreadPoolExecutor(6) as pool:
            self.assertEqual(sum(pool.map(download, [1] * 8)), 2)
            self.assertEqual(sum(pool.map(download, [None] * 8)), 2)
        self.assertEqual(R2DailyUsage.objects.get().reads, 4)
        self.assertEqual(R2DownloadWindow.objects.get().requests, 4)
