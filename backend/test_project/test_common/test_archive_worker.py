import threading
import uuid
from datetime import timedelta
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import MagicMock, patch

import psycopg2
from django.conf import settings
from django.db import connection
from django.test import SimpleTestCase, TestCase, override_settings
from django.utils import timezone

from common.archive_models import ResourceArchive as Archive
from common.archive_models import ResourceArchiveNotice as Notice
from scripts import run_archive_worker as probe


class ArchiveProbeTests(TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.config = dict(
            settings.RESOURCE_ARCHIVE,
            cache_root=directory.name,
            timeout=20,
            history_ttl=120,
            window=180,
            max_wait=50,
            concurrency=1,
        )
        override = override_settings(RESOURCE_ARCHIVE=self.config)
        override.enable()
        self.addCleanup(override.disable)

    def test_probe_only_wakes_for_actionable_work(self):
        self.assertFalse(probe.work_due(connection, True))
        job = Archive.objects.create(cache_key='pending')
        self.assertTrue(probe.work_due(connection, False))
        running = Archive.objects.create(
            cache_key='active', status='running', heartbeat_at=timezone.now()
        )
        self.assertFalse(probe.work_due(connection, True))
        running.heartbeat_at -= timedelta(seconds=55)
        running.save()
        self.assertTrue(probe.work_due(connection, True))
        self.assertFalse(probe.work_due(connection, False))
        running.delete()
        self.config['enabled'] = False
        self.assertFalse(probe.work_due(connection, True))
        Archive.objects.filter(pk=job.pk).update(created_at=timezone.now() - timedelta(seconds=55))
        self.assertTrue(probe.work_due(connection, True))

    def test_cleanup_uses_configured_deadlines_and_checks_orphans(self):
        now = timezone.now()
        job = Archive.objects.create(
            cache_key='ready', status='ready', expires_at=now + timedelta(hours=1)
        )
        for suffix in ('.part', '.zip'):
            (self.root / f'{job.pk}{suffix}').touch()
        (self.root / 'not-an-archive.zip').touch()
        self.assertFalse(probe.work_due(connection, True))
        Archive.objects.update(expires_at=now - timedelta(seconds=10))
        self.assertTrue(probe.work_due(connection, True))
        Archive.objects.update(status='failed', reserved_bytes=5)
        self.assertTrue(probe.work_due(connection, True))
        Archive.objects.update(reserved_bytes=0, created_at=now - timedelta(seconds=135))
        self.assertFalse(probe.work_due(connection, True))
        Archive.objects.update(created_at=now - timedelta(seconds=190))
        self.assertTrue(probe.work_due(connection, True))
        Archive.objects.update(created_at=now)
        orphan = self.root / f'{uuid.uuid4()}.part'
        orphan.touch()
        self.assertTrue(probe.work_due(connection, True))
        self.assertTrue(orphan.exists())

    def test_notices_need_credentials_and_a_due_deadline(self):
        Notice.objects.create(reason='test', available_at=timezone.now() - timedelta(seconds=10))
        self.assertFalse(probe.work_due(connection, True))
        with override_settings(TELEGRAM_BOT_API_TOKEN='test', TELEGRAM_CHAT_ID='test'):
            self.assertTrue(probe.work_due(connection, True))
            Notice.objects.update(available_at=timezone.now() + timedelta(hours=1))
            self.assertFalse(probe.work_due(connection, True))


class ArchiveSupervisorTests(SimpleTestCase):
    def test_disconnect_then_missed_notification_still_runs_child(self):
        stop = threading.Event()
        first, second = MagicMock(), MagicMock()

        with patch.object(probe, 'connect', side_effect=[first, second]), patch.object(
            probe, 'work_due', side_effect=[psycopg2.OperationalError(), False, True]
        ), patch.object(probe.select, 'select', return_value=([], [], [])) as wait, patch.object(
            probe, 'run_child', side_effect=lambda event: event.set()
        ) as launch, patch.object(
            stop, 'wait'
        ):
            probe.watch(stop)
        self.assertEqual(wait.call_count, 1)
        launch.assert_called_once_with(stop)
        for db in (first, second):
            db.close.assert_called_once()
            db.cursor.return_value.__enter__.return_value.execute.assert_called_once_with(
                f'LISTEN {probe.WAKE_CHANNEL}'
            )

    def test_shutdown_terminates_and_reaps_child(self):
        stop = threading.Event()
        stop.set()
        with patch.object(probe.subprocess, 'Popen') as launch:
            child = launch.return_value
            child.poll.return_value = None
            probe.run_child(stop)
            child.terminate.assert_called_once()
            child.wait.assert_called_once_with(timeout=5)
