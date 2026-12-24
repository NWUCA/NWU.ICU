import hashlib
from concurrent.futures import ThreadPoolExecutor
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Barrier
from types import SimpleNamespace
from unittest.mock import patch
from uuid import uuid4

from django.conf import settings
from django.contrib.auth.models import Permission
from django.core.files.uploadedfile import SimpleUploadedFile
from django.core.management import call_command
from django.test import override_settings
from django.urls import reverse
from rest_framework.test import APIClient, APITestCase

from common.file import blobs, guest_uploads, storage
from common.file.models import (
    ResourceNotificationOutbox,
    ResourceUploadFile,
    ResourceUploadRequest,
)
from common.file.resource_directories import write_resource_directory_cache
from common.file.resource_tasks import process_one_publish_job
from common.file.resource_workflow import (
    approve_resource_upload,
    reject_resource_upload,
)
from common.models import ResourceAccessRule, StorageEntry, StorageState
from management_panel.models import AdminPasskeyCredential
from management_panel.security import elevate_admin_session
from test_project.common import create_user


class PrivateBuckets:
    """Use the real staging and publication paths, splitting objects by bucket."""

    def __init__(self):
        self.objects = {}

    def put_object(self, Bucket, Key, Body, ContentLength, IfNoneMatch):
        data = Body.read()
        assert len(data) == ContentLength
        assert IfNoneMatch == '*'
        assert (Bucket, Key) not in self.objects
        self.objects[Bucket, Key] = data

    def get_object(self, Bucket, Key):
        data = self.objects[Bucket, Key]
        return {'Body': BytesIO(data), 'ContentLength': len(data)}

    def generate_presigned_url(self, method, Params, ExpiresIn):
        assert Params['Bucket'] == settings.R2_BUCKET
        assert (Params['Bucket'], Params['Key']) in self.objects
        return 'https://objects.invalid/' + Params['Key']

    def delete_object(self, Bucket, Key):
        assert Bucket == settings.R2_UPLOAD_BUCKET
        self.objects.pop((Bucket, Key), None)


class UploadStagingTests(APITestCase):
    def setUp(self):
        self.base = Path(self.enterContext(TemporaryDirectory()))
        self.enterContext(
            override_settings(
                FILE_STORAGE_MODE='r2',
                R2_BUCKET='catalog',
                R2_UPLOAD_BUCKET='review',
                GUEST_UPLOAD_ROOT=self.base / 'guests',
                GUEST_UPLOAD_MAX_BYTES=10,
                GUEST_UPLOAD_MIN_FREE_BYTES=0,
                RESOURCE_STORAGE_ROOT=self.base / 'resources',
                RESOURCE_DIRECTORY_CACHE_FILE=self.base / 'index.json',
            )
        )
        self.buckets = PrivateBuckets()
        self.enterContext(patch.object(blobs, 'client', return_value=self.buckets))
        StorageState.objects.update_or_create(pk=1, defaults={'authority': 'r2'})
        storage.insert('resources', directory=True)
        storage.insert('media', directory=True)
        self.url = reverse('api:resource-upload-request')
        self.config = reverse('api:resource-upload-config')
        self.user = create_user(is_active=True)
        self.reviewer = create_user(username='reviewer', email='review@example.com', is_staff=True)

    def proof(self, client=None):
        response = (client or self.client).post(
            reverse('api:captcha'),
            {
                'captcha_key': 'test-key',
                'captcha_value': 'PASSED',
                'scope': 'guest_upload',
            },
            format='json',
        )
        self.assertEqual(response.status_code, 200)
        return response.data['contents']['captcha_proof']

    def submit(
        self,
        data=b'notes',
        *,
        key=None,
        proof=None,
        size=None,
        guest=True,
        target='/course',
        client=None,
        **headers
    ):
        client = client or self.client
        if guest:
            headers['HTTP_X_UPLOAD_BYTES'] = str(len(data) if size is None else size)
            headers['HTTP_X_CAPTCHA_PROOF'] = self.proof(client) if proof is None else proof
        return client.post(
            self.url,
            {
                'files': [SimpleUploadedFile('notes.pdf', data)],
                'target_path': target,
                'client_request_id': key or str(uuid4()),
            },
            format='multipart',
            **headers
        )

    def publish(self, upload):
        approve_resource_upload(
            upload_request_id=upload.pk,
            reviewer=self.reviewer,
            expected_revision=upload.revision,
            target_path='/course',
        )
        self.assertTrue(process_one_publish_job())
        upload.refresh_from_db()
        self.assertEqual(upload.status, 'approved', upload.publish_jobs.get().last_error)
        self.assertIsNotNone(upload.files_deleted_at)
        self.assertFalse(upload.files.get().has_source)

    def test_guest_only_reaches_catalog_after_review(self):
        result = self.submit()
        self.assertEqual(result.status_code, 201, result.data)
        record = result.data['contents']['upload_request']
        self.assertIsNone(record['uploaded_by'])
        self.assertFalse(record['can_edit'])
        self.assertEqual(self.buckets.objects, {})
        self.assertEqual(guest_uploads.quota()['used'], 5)
        upload = ResourceUploadRequest.objects.get()
        item = upload.files.get()
        self.assertFalse(item.file)
        with item.open_source() as stream:
            self.assertEqual(stream.read(), b'notes')
        url = reverse('api:resource-upload-file-download', args=[item.pk])
        self.assertNotEqual(self.client.get(url).status_code, 200)
        self.publish(upload)
        self.assertEqual(guest_uploads.quota()['used'], 0)
        entry = StorageEntry.objects.get(name='resources/course/notes.pdf')
        self.assertEqual(self.buckets.objects, {('catalog', blobs.object_key(entry.digest)): b'notes'})
        self.assertEqual(
            list(ResourceNotificationOutbox.objects.values_list('channel', flat=True)), ['telegram']
        )

    def test_guest_submission_through_review_to_download(self):
        self.check_review_and_download(guest=True)

    def test_member_submission_through_review_to_download(self):
        self.client.force_login(self.user)
        self.check_review_and_download(guest=False)

    def check_review_and_download(self, *, guest):
        content = b'guest' if guest else b'member'
        result = self.submit(content, guest=guest)
        self.assertEqual(result.status_code, 201, result.data)
        upload = ResourceUploadRequest.objects.get()
        review_file = reverse('api:resource-upload-file-download', args=[upload.files.get().pk])
        visitor = APIClient()
        transfer = reverse('api:resource-file-transfer')
        selection = {'path': '/final/notes.pdf'}
        self.assertNotEqual(visitor.get(review_file).status_code, 200)
        self.assertEqual(visitor.post(transfer, selection, format='json').status_code, 404)

        self.reviewer.user_permissions.add(Permission.objects.get(codename='review_resource_uploads'))
        credential = AdminPasskeyCredential.objects.create(
            user=self.reviewer, credential_id=b'test', name='Test key', public_key=b'public-key'
        )
        reviewer = APIClient()
        reviewer.force_login(self.reviewer)
        session = reviewer.session
        elevate_admin_session(SimpleNamespace(user=self.reviewer, session=session), credential)
        session.save()
        reviewer.cookies[settings.SESSION_COOKIE_NAME] = session.session_key
        original = reviewer.get(review_file)
        self.assertEqual(original.status_code, 200)
        self.assertEqual(b''.join(original.streaming_content), content)
        approved = reviewer.post(
            reverse('api:management-upload-detail', args=[upload.pk]),
            {'action': 'approve', 'expected_revision': upload.revision, 'target_path': '/final'},
            format='json',
        )
        self.assertEqual(approved.status_code, 200, approved.data)
        self.assertEqual(visitor.post(transfer, selection, format='json').status_code, 404)
        self.assertTrue(process_one_publish_job())
        upload.refresh_from_db()
        self.assertEqual(upload.status, 'approved', upload.publish_jobs.get().last_error)
        self.assertFalse(upload.files.get().has_source)
        self.assertEqual(guest_uploads.quota()['used'], 0)
        digest = hashlib.sha256(content).hexdigest()
        key = blobs.object_key(digest)
        self.assertEqual(self.buckets.objects, {('catalog', key): content})
        with override_settings(R2_BROWSER_DIRECT_ENABLED=True):
            direct = visitor.post(transfer, selection, format='json').data['contents']
            self.assertEqual(direct['url'], 'https://objects.invalid/' + key)
            self.assertEqual(direct['version'], digest)
        with override_settings(R2_BROWSER_DIRECT_ENABLED=False):
            grant = visitor.post(transfer, selection, format='json').data['contents']
            self.assertEqual(grant['version'], digest)
            saved = visitor.get(grant['url'])
            self.assertEqual(saved.status_code, 200)
            self.assertEqual(b''.join(saved.streaming_content), content)

    def test_isolated_history_idempotency_no_guest_edits(self):
        key = str(uuid4())
        self.assertEqual(self.submit(key=key).status_code, 201)
        self.assertEqual(self.submit(key=key).status_code, 201)
        self.assertEqual(self.submit(b'other', key=key).status_code, 409)
        self.assertEqual(guest_uploads.quota()['used'], 5)
        self.assertEqual(ResourceUploadFile.objects.count(), 1)
        self.assertEqual(
            self.client.get(self.url).data['contents']['upload_requests'][0]['client_request_id'], key
        )
        other = APIClient()
        self.assertEqual(other.get(self.url).data['contents']['upload_requests'], [])
        self.assertEqual(self.submit(key=key, client=other).status_code, 201)
        upload = ResourceUploadRequest.objects.first()
        response = other.put(reverse('api:resource-upload-request-detail', args=[upload.pk]), {})
        self.assertIn(response.status_code, (401, 403))
        self.client.force_login(self.user)
        self.assertEqual(self.client.get(self.url).data['contents']['upload_requests'], [])

    def test_full_volume_rejects_guests_and_members_bypass_it(self):
        self.assertEqual(self.submit(b'0123456789').status_code, 201)
        self.assertEqual(self.client.get(self.config).data['contents']['quota']['remaining'], 0)
        response = self.submit(b'a')
        self.assertEqual(response.status_code, 413)
        self.assertEqual(response.data['errors'][0]['err_code'], 'guest_upload_full')
        self.assertFalse(self.buckets.objects)
        self.client.force_login(self.user)
        self.assertFalse(self.client.get(self.config).data['contents']['anonymous'])
        result = self.submit(guest=False)
        self.assertEqual(result.status_code, 201, result.data)
        upload = ResourceUploadRequest.objects.get(uploaded_by=self.user)
        item = upload.files.get()
        self.assertEqual(self.buckets.objects, {('review', item.staging_key): b'notes'})
        with item.open_source() as stream:
            self.assertEqual(stream.read(), b'notes')
        self.publish(upload)
        self.assertEqual(list(self.buckets.objects)[0][0], 'catalog')
        self.assertEqual(len(self.buckets.objects), 1)
        self.assertEqual(guest_uploads.quota()['used'], 10)

    def test_bucket_failure_never_falls_back_to_guest_or_published_storage(self):
        self.client.force_login(self.user)
        with patch.object(self.buckets, 'put_object', side_effect=OSError('unavailable')):
            response = self.submit(guest=False)
        self.assertEqual(response.status_code, 503)
        self.assertEqual(response.data['errors'][0]['err_code'], 'upload_storage_unavailable')
        self.assertFalse(ResourceUploadRequest.objects.exists())
        self.assertFalse(self.buckets.objects)
        self.assertEqual(guest_uploads.quota()['used'], 0)

    def test_replacement_and_rollback_clean_only_pending_objects(self):
        self.client.force_login(self.user)
        self.assertEqual(self.submit(guest=False).status_code, 201)
        upload = ResourceUploadRequest.objects.get()
        item = upload.files.get()
        with self.captureOnCommitCallbacks(execute=True):
            response = self.client.put(
                reverse('api:resource-upload-request-detail', args=[upload.pk]),
                {
                    'target_path': '/course',
                    'expected_revision': 1,
                    'files': [SimpleUploadedFile('more.pdf', b'more')],
                    'remove_file_ids': [str(item.pk)],
                },
                format='multipart',
            )
        self.assertEqual(response.status_code, 200, response.data)
        self.assertEqual(self.buckets.objects, {('review', upload.files.get().staging_key): b'more'})
        with patch('common.file.view.queue_resource_upload_notifications', side_effect=RuntimeError()):
            with self.assertRaises(RuntimeError):
                self.submit(guest=False)
        self.assertEqual(list(self.buckets.objects.values()), [b'more'])

    def test_reject_releases_capacity_only_after_commit(self):
        self.assertEqual(self.submit().status_code, 201)
        upload = ResourceUploadRequest.objects.get()
        with self.captureOnCommitCallbacks(execute=True):
            reject_resource_upload(
                upload_request_id=upload.pk, reviewer=self.reviewer, expected_revision=1, reason='重复'
            )
            self.assertEqual(guest_uploads.quota()['used'], 5)
        self.assertEqual(guest_uploads.quota()['used'], 0)
        self.assertFalse(self.buckets.objects)
        upload.refresh_from_db()
        self.assertIsNotNone(upload.files_deleted_at)
        call_command('clean_expired_resource_uploads')

    def test_failed_publish_preserves_guest_original(self):
        self.assertEqual(self.submit().status_code, 201)
        item = ResourceUploadFile.objects.get()
        guest_uploads.guest_path(item.staging_key).write_bytes(b'wrong')
        approve_resource_upload(
            upload_request_id=item.upload_request_id,
            reviewer=self.reviewer,
            expected_revision=1,
            target_path='/course',
        )
        self.assertTrue(process_one_publish_job())
        self.assertTrue(ResourceUploadFile.objects.get().has_source)
        self.assertFalse(self.buckets.objects)
        self.assertEqual(guest_uploads.quota()['used'], 5)

    def test_invalid_proof_size_acl_and_failed_transaction_leave_no_files(self):
        self.assertEqual(self.submit(proof='').status_code, 429)
        proof = self.proof()
        self.assertEqual(self.submit(size=2, proof=proof).status_code, 413)
        self.assertEqual(self.submit(proof=proof).status_code, 400)
        self.assertEqual(self.submit(size=8).status_code, 400)
        ResourceAccessRule.objects.create(path='/staff', mode='admin')
        self.assertEqual(self.submit(target='/staff').status_code, 404)
        with patch('common.file.view.queue_resource_upload_notifications', side_effect=RuntimeError()):
            with self.assertRaises(RuntimeError):
                self.submit()
        self.assertEqual(guest_uploads.quota()['used'], 0)
        self.assertFalse(self.buckets.objects)
        self.assertFalse(ResourceUploadRequest.objects.exists())

    def test_csrf_checks_before_acceptance(self):
        proof = self.proof()
        strict = APIClient(enforce_csrf_checks=True)
        strict.cookies.update(self.client.cookies)
        self.assertEqual(self.submit(client=strict, proof=proof).status_code, 403)
        self.assertEqual(guest_uploads.quota()['used'], 0)
        strict.get(reverse('api:csrf-token'))
        self.assertEqual(
            self.submit(
                client=strict,
                proof=self.proof(),
                HTTP_X_CSRFTOKEN=strict.cookies['csrftoken'].value,
            ).status_code,
            201,
        )

    def test_identity_change_does_not_switch_upload_destination(self):
        proof = self.proof()
        self.client.force_login(self.user)
        response = self.submit(proof=proof)
        self.assertEqual(response.status_code, 409)
        self.assertFalse(self.buckets.objects)
        self.client.logout()
        self.assertEqual(self.submit(guest=False).status_code, 409)
        self.assertFalse(ResourceUploadRequest.objects.exists())

    def test_crash_cleanup_preserves_pending_submissions(self):
        self.assertEqual(self.submit(b'five!').status_code, 201)
        pending = ResourceUploadFile.objects.get()
        abandoned = guest_uploads.reserve(5)
        (abandoned / uuid4().hex).write_bytes(b'part')
        self.assertEqual(guest_uploads.quota()['remaining'], 0)
        with patch('common.file.guest_uploads.time.time', return_value=10**10):
            guest_uploads.clean_abandoned_batches()
        self.assertFalse(abandoned.exists())
        self.assertTrue(guest_uploads.guest_path(pending.staging_key).is_file())
        self.assertEqual(guest_uploads.quota()['remaining'], 5)

    def test_simultaneous_reservations_and_disk_guard(self):
        barrier = Barrier(2)

        def try_reserve(_):
            barrier.wait()
            try:
                guest_uploads.reserve(7)
                return True
            except guest_uploads.GuestUploadError:
                return False

        with ThreadPoolExecutor(max_workers=2) as pool:
            self.assertEqual(sorted(pool.map(try_reserve, range(2))), [False, True])
        self.assertEqual(guest_uploads.quota()['remaining'], 3)
        with patch('common.file.guest_uploads.shutil.disk_usage') as disk_usage:
            disk_usage.return_value.free = 8
            self.assertEqual(guest_uploads.quota()['remaining'], 1)
        with override_settings(GUEST_UPLOAD_MIN_FREE_BYTES=2**63):
            self.assertEqual(self.submit(b'x').status_code, 413)

    @override_settings(FILE_STORAGE_MODE='local')
    def test_guest_local_development_publish(self):
        settings.RESOURCE_STORAGE_ROOT.mkdir()
        write_resource_directory_cache(['/'])
        self.assertEqual(self.submit().status_code, 201)
        self.publish(ResourceUploadRequest.objects.get())
        self.assertEqual((settings.RESOURCE_STORAGE_ROOT / 'course/notes.pdf').read_bytes(), b'notes')
        self.assertFalse(self.buckets.objects)
