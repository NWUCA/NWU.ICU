from concurrent.futures import ThreadPoolExecutor
from tempfile import TemporaryDirectory
from threading import Barrier
from unittest.mock import patch
from uuid import uuid4

from django.core.files.uploadedfile import SimpleUploadedFile
from django.db import close_old_connections
from django.test import override_settings
from django.urls import reverse
from rest_framework.test import APIClient, APITestCase, APITransactionTestCase

from common.file.models import (
    ResourceNotificationOutbox,
    ResourceUploadFile,
    ResourceUploadRequest,
    ResourceUploadSubmission,
)
from common.file.quota import get_upload_usage, lock_upload_quota
from test_project.common import create_user


class UploadSubmissionMixin:
    def setUp(self):
        super().setUp()
        directory = self.enterContext(TemporaryDirectory())
        self.enterContext(override_settings(MEDIA_ROOT=directory))
        self.user = create_user(is_active=True)
        self.key = str(uuid4())
        self.url = reverse('api:resource-upload-request')
        self.client.force_authenticate(self.user)

    def post(self, key=None, *, client=None, target='/course', data=b'notes'):
        fields = {
            'target_path': target,
            'files': [SimpleUploadedFile('notes.txt', data)],
            'relative_paths': ['notes.txt'],
        }
        if key is not None:
            fields['client_request_id'] = key
        return (client or self.client).post(self.url, fields, format='multipart')

    def assert_single_submission(self, first, retry):
        self.assertEqual([first.status_code, retry.status_code], [201, 201])
        created = first.data['contents']['upload_request']
        self.assertEqual(created['client_request_id'], self.key)
        self.assertEqual(retry.data['contents']['upload_request']['id'], created['id'])
        self.assertEqual(ResourceUploadRequest.objects.count(), 1)
        self.assertEqual(ResourceUploadSubmission.objects.count(), 1)
        self.assertEqual(
            ResourceNotificationOutbox.objects.filter(upload_request_id=created['id']).count(), 1
        )
        self.assertEqual(get_upload_usage(self.user), len(b'notes'))
        with ResourceUploadFile.objects.get().file.open('rb') as source:
            self.assertEqual(source.read(), b'notes')


class ResourceUploadSubmissionTests(UploadSubmissionMixin, APITestCase):
    @override_settings(USER_UPLOAD_QUOTA_BYTES=5)
    def test_replay_after_lost_response_does_not_use_quota_twice(self):
        self.assert_single_submission(self.post(self.key), self.post(self.key))
        history = self.client.get(self.url).data['contents']['upload_requests']
        self.assertEqual([item['client_request_id'] for item in history], [self.key])

    def test_reusing_a_key_for_another_path_or_different_bytes_conflicts(self):
        self.assertEqual(self.post(self.key).status_code, 201)
        self.assertEqual(self.post(self.key, target='/other').status_code, 409)
        conflict = self.post(self.key, data=b'other')
        self.assertEqual(conflict.status_code, 409)
        self.assertEqual(conflict.data['errors'][0]['field'], 'client_request_id')
        self.assertEqual(ResourceUploadRequest.objects.count(), 1)
        self.assertEqual(self.post(str(uuid4()), data=b'other').status_code, 201)
        self.assertEqual(ResourceUploadRequest.objects.count(), 2)

    def test_keys_are_scoped_to_the_current_user(self):
        first = self.post(self.key).data['contents']['upload_request']
        other = create_user(username='other', email='other@example.com', is_active=True)
        self.client.force_authenticate(other)
        self.assertEqual(self.client.get(self.url).data['contents']['upload_requests'], [])
        second = self.post(self.key).data['contents']['upload_request']
        self.assertNotEqual(second['id'], first['id'])
        self.assertEqual(second['uploaded_by']['id'], other.pk)
        self.assertEqual(second['client_request_id'], self.key)

    def test_invalid_key_fails_and_legacy_submissions_are_independent(self):
        self.assertEqual(self.post('not-a-uuid').status_code, 400)
        self.assertEqual(self.post().status_code, 201)
        self.assertEqual(self.post().status_code, 201)
        history = self.client.get(self.url).data['contents']['upload_requests']
        self.assertEqual([item['client_request_id'] for item in history], [None, None])
        self.assertFalse(ResourceUploadSubmission.objects.exists())


class ResourceUploadSubmissionConcurrencyTests(UploadSubmissionMixin, APITransactionTestCase):
    def test_two_requests_reaching_quota_lock_together_create_a_single_upload(self):
        barrier = Barrier(2)

        def synchronized_lock(user):
            barrier.wait(timeout=10)
            return lock_upload_quota(user)

        def upload():
            close_old_connections()
            try:
                client = APIClient()
                client.force_authenticate(self.user)
                return self.post(self.key, client=client)
            finally:
                close_old_connections()

        with (
            patch('common.file.view.lock_upload_quota', side_effect=synchronized_lock),
            ThreadPoolExecutor(max_workers=2) as pool,
        ):
            requests = [pool.submit(upload) for _ in range(2)]
            responses = [request.result(timeout=20) for request in requests]
        self.assert_single_submission(*responses)
