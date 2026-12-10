import threading
from datetime import timedelta
from unittest.mock import Mock, patch

import psycopg2
from django.db import connection
from django.test import SimpleTestCase, TestCase
from django.utils import timezone

from common.file.models import ResourceNotificationOutbox as Outbox
from common.file.models import ResourcePublishJob as Job
from common.file.models import ResourceUploadRequest
from common.file.resource_tasks import claim_notification
from common.management.commands import process_resource_upload_tasks as worker
from scripts import run_resource_worker as probe
from test_project.common import create_user


class QueueEligibilityTests(TestCase):
    def test_future_retry_and_delayed_aggregation_are_left_in_postgres(self):
        user = create_user(is_active=True)
        post = ResourceUploadRequest.objects.create(uploaded_by=user, target_path='/test')
        now = timezone.now()
        job = Job.objects.create(
            upload_request=post,
            target_path='/test',
            revision=0,
            status='retry',
            available_at=now + timedelta(hours=1),
        )
        notices = [
            Outbox.objects.create(
                event_key=str(i),
                recipient=user,
                channel='email',
                aggregation_key='same-recipient',
                available_at=now + timedelta(minutes=10),
            )
            for i in range(3)
        ]
        self.assertFalse(probe.work_due(connection))
        Job.objects.filter(pk=job.pk).update(available_at=now - timedelta(hours=1))
        self.assertTrue(probe.work_due(connection))
        Job.objects.update(status='succeeded')
        self.assertFalse(probe.work_due(connection))
        Outbox.objects.update(available_at=now - timedelta(hours=1))
        self.assertTrue(probe.work_due(connection))
        with patch('common.file.resource_tasks.NOTIFICATION_BATCH_SIZE', 2):
            self.assertEqual(claim_notification(), tuple(item.pk for item in notices[:2]))
            self.assertEqual(claim_notification(), (notices[2].pk,))
        self.assertFalse(probe.work_due(connection))

    def test_stale_claim_in_either_queue_wakes_worker(self):
        now = timezone.now()
        user = create_user(is_active=True)
        post = ResourceUploadRequest.objects.create(uploaded_by=user, target_path='/test')
        job = Job.objects.create(
            upload_request=post,
            target_path='/test',
            revision=0,
            status='processing',
            available_at=now,
            locked_at=now,
        )
        Outbox.objects.create(
            event_key='stale-notice',
            channel='telegram',
            status='processing',
            available_at=now,
            locked_at=now,
        )
        self.assertFalse(probe.work_due(connection))
        Job.objects.filter(pk=job.pk).update(locked_at=now - timedelta(minutes=16))
        self.assertTrue(probe.work_due(connection))
        Job.objects.update(status='failed')
        self.assertFalse(probe.work_due(connection))
        Outbox.objects.update(locked_at=now - timedelta(minutes=16))
        self.assertTrue(probe.work_due(connection))


class QueueLoopTests(SimpleTestCase):
    def test_rounds_are_bounded_and_notifications_get_a_turn(self):
        order = []

        def record(kind):
            order.append(kind)
            return True

        with patch.object(
            worker, 'process_one_publish_job', side_effect=lambda: record('publish')
        ), patch.object(worker, 'process_one_notification', side_effect=lambda: record('notify')):
            self.assertEqual(worker.process_batch(rounds=3), 6)
        self.assertEqual(order, ['publish', 'notify'] * 3)

    def test_transient_database_failure_reconnects_and_recovers(self):
        stop = threading.Event()
        first, second = Mock(), Mock()

        def check(db):
            if db is first:
                raise psycopg2.OperationalError('offline')
            self.assertIs(db, second)
            stop.set()
            return False

        with patch.object(probe, 'connect', side_effect=[first, second]), patch.object(
            probe, 'work_due', side_effect=check
        ), patch.object(stop, 'wait'):
            probe.watch(stop)
        first.close.assert_called_once()
        second.close.assert_called_once()

    def test_busy_child_stays_warm_then_exits_after_idle_grace(self):
        clock = [0]

        def sleep(seconds):
            clock[0] += seconds

        work = [2, 0, 2, 0, 0, 0]
        with patch.object(worker, 'process_batch', side_effect=work) as batch, patch.object(
            worker, 'close_old_connections'
        ), patch.object(worker.time, 'monotonic', side_effect=lambda: clock[0]), patch.object(
            worker.time, 'sleep', side_effect=sleep
        ):
            worker.Command().handle(once=False, exit_idle_seconds=2, poll_seconds=1)
        self.assertEqual(batch.call_count, len(work))
