from unittest.mock import patch

from django.test import TestCase

from common.file.models import ResourceNotificationOutbox, ResourceUploadRequest
from common.file.resource_notifications import queue_resource_upload_notifications
from common.file.resource_publish import ResourcePublishError
from common.file.resource_tasks import MAX_ATTEMPTS, process_one_publish_job
from common.file.resource_workflow import (
    approve_resource_upload,
    retry_resource_publish,
)
from test_project.common import create_user


class ResourceRetryAlertTests(TestCase):
    def setUp(self):
        self.user = create_user(is_active=True)
        self.upload = ResourceUploadRequest.objects.create(
            uploaded_by=self.user, target_path='/course', total_size=5
        )
        self.upload.files.create(
            file='staged.pdf', original_name='notes.pdf', relative_path='notes.pdf', size=5
        )
        self.review = {
            'upload_request_id': self.upload.pk,
            'reviewer': self.user,
            'expected_revision': self.upload.revision,
        }
        self.alerts = ResourceNotificationOutbox.objects.filter(
            upload_request=self.upload, channel=ResourceNotificationOutbox.CHANNEL_TELEGRAM
        )

    def fail_round(self, reason):
        self.upload.publish_jobs.update(attempts=MAX_ATTEMPTS - 1)
        with patch(
            'common.file.resource_tasks.publish_resource_upload',
            side_effect=ResourcePublishError(reason),
        ), patch('common.file.resource_tasks.logger.exception'):
            self.assertTrue(process_one_publish_job())
        self.upload.refresh_from_db()
        self.assertEqual(self.upload.status, ResourceUploadRequest.STATUS_PUBLISH_FAILED)
        # Replaying the same terminal event after a fresh DB read is idempotent.
        queue_resource_upload_notifications(self.upload, event='publish_failed')
        alert = self.alerts.get(status=ResourceNotificationOutbox.STATUS_PENDING)
        self.assertIn(reason, alert.body)
        return alert

    def test_manual_retry_gets_its_own_alert_even_if_the_clock_repeats(self):
        approve_resource_upload(**self.review, target_path='/course')
        first = self.fail_round('文件已存在')
        self.alerts.update(status=ResourceNotificationOutbox.STATUS_SENT)
        first_review = self.upload.reviewed_at
        with patch('common.file.resource_workflow.timezone.now', return_value=first_review):
            retry_resource_publish(**self.review, target_path='/corrected')
            second = self.fail_round('存储暂时不可用')
        self.assertNotEqual(first.event_key, second.event_key)
        self.assertEqual(self.upload.revision, self.review['expected_revision'])
        self.assertEqual(self.alerts.count(), 2)
        first.refresh_from_db()
        self.assertEqual(first.status, ResourceNotificationOutbox.STATUS_SENT)
        self.assertIn('文件已存在', first.body)

    def test_same_target_and_same_error_still_alert_once_per_manual_round(self):
        approve_resource_upload(**self.review, target_path='/course')
        self.fail_round('目录不可用')
        self.alerts.update(status=ResourceNotificationOutbox.STATUS_FAILED)
        retry_resource_publish(**self.review, target_path='/course')
        self.fail_round('目录不可用')
        self.assertEqual(self.alerts.count(), 2)
