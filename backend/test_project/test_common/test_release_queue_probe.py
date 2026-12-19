import json
from datetime import timedelta

from django.test import TestCase
from django.utils import timezone

from common.archive_models import ResourceArchive, ResourceArchiveNotice
from common.file.models import ResourceNotificationOutbox
from deploy.release_queue_probe import queue_snapshot


class ReleaseQueueProbeTests(TestCase):
    def test_due_future_stale_and_historical_failures_are_separate_and_redacted(self):
        now = timezone.now()
        early = now - timedelta(hours=1)
        future = now + timedelta(hours=1)
        for key, status, available in (
            ('old', 'failed', early),
            ('new', 'failed', now),
            ('due', 'retry', early),
            ('later', 'pending', future),
            ('claimed', 'processing', early),
        ):
            ResourceNotificationOutbox.objects.create(
                event_key=key,
                channel='telegram',
                body='private-message',
                status=status,
                available_at=available,
                locked_at=early,
            )
        ResourceNotificationOutbox.objects.filter(event_key='old').update(updated_at=early)
        with self.assertNumQueries(4):
            raw = queue_snapshot(since=now.isoformat(), observation=now.isoformat())
        self.assertNotIn('private-message', raw)
        result = json.loads(raw)['notify']
        self.assertEqual(result['failed'], 2)
        self.assertEqual(result['recent_failed'], 1)
        self.assertEqual(result['retry'], 1)
        self.assertEqual(result['active'], 1)
        self.assertEqual(result['stale'], 1)
        self.assertEqual(result['due'], 1)
        self.assertEqual(result['due_since_observation'], 1)
        self.assertEqual(result['future'], 1)
        self.assertEqual(result['oldest_due'], early.isoformat())
        self.assertEqual(result['next_scheduled'], future.isoformat())

    def test_zip_activity_and_notices_do_not_expose_paths_or_reasons(self):
        now = timezone.now()
        for status in ('running', 'cancelling', 'queued', 'failed'):
            ResourceArchive.objects.create(
                cache_key=status,
                creator='private-user',
                ip_digest='private-hash',
                status=status,
                source_bytes=10,
                heartbeat_at=now,
                manifest=[{'path': '/private-file'}],
            )
        ResourceArchiveNotice.objects.create(available_at=now, reason='private-reason')
        raw = queue_snapshot()
        self.assertNotIn('private-', raw)
        data = json.loads(raw)
        self.assertEqual(data['archive']['active'], 2)
        self.assertEqual(data['archive']['due'], 1)
        self.assertEqual(data['archive']['stale'], 0)
        self.assertEqual(data['archive_notice']['due'], 1)
        self.assertFalse(data['archive_notice']['enabled'])
        self.assertNotIn('_failed', data['archive'])
        tracked = json.loads(queue_snapshot(track_archives=True))['archive']['_failed']
        self.assertEqual(len(tracked), 1)
        self.assertRegex(tracked[0], r'^[a-f0-9]{64}$')
        self.assertNotIn(str(ResourceArchive.objects.get(status='failed').pk), tracked[0])
