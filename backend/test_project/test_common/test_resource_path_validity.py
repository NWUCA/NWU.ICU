from pathlib import Path
from tempfile import TemporaryDirectory

from django.core.files.uploadedfile import SimpleUploadedFile
from django.test import override_settings
from rest_framework.test import APITestCase

from common.file.models import ResourceNotificationOutbox, ResourceUploadRequest
from common.file.resource_browser import read_directory_readme, resolve_resource
from common.file.resource_directories import write_resource_directory_cache
from common.file.resource_publish import ResourcePublishError, publish_resource_upload
from common.file.resource_tasks import process_one_publish_job
from common.file.resource_workflow import (
    ResourceReviewError,
    approve_resource_upload,
    retry_resource_publish,
)
from test_project.common import create_user


class ResourcePathValidityTests(APITestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.storage = root / 'storage'
        self.storage.mkdir()
        settings = override_settings(
            MEDIA_ROOT=root / 'media',
            RESOURCE_STORAGE_ROOT=self.storage,
            RESOURCE_DIRECTORY_CACHE_FILE=root / 'tree.json',
        )
        settings.enable()
        self.addCleanup(settings.disable)
        write_resource_directory_cache(['/'])
        self.user = create_user(is_active=True)
        self.client.force_login(self.user)

    def post_upload(self, **values):
        return self.client.post(
            '/api/upload/request/',
            {
                'target_path': '/course',
                'files': [SimpleUploadedFile('notes.pdf', b'notes')],
                **values,
            },
            format='multipart',
        )

    def test_create_rejects_paths_the_browser_cannot_resolve(self):
        for values in (
            {'target_path': '/course/.draft'},
            {'target_path': '/course '},
            {'new_folder_name': 'notes.'},
            {'new_folder_name': 'ReAdMe.md'},
            {'files': [SimpleUploadedFile('14:30.pdf', b'notes')]},
            {'relative_paths': ['course/14:30.pdf']},
            {'relative_paths': ['course/.draft.pdf']},
            {'relative_paths': ['course./notes.pdf']},
            {'relative_paths': ['course /notes.pdf']},
            {'relative_paths': ['README.md/notes.pdf']},
            {'relative_paths': ['/notes.pdf']},
            {'relative_paths': ['course/../notes.pdf']},
        ):
            with self.subTest(values=values):
                self.assertEqual(self.post_upload(**values).status_code, 400)
        self.assertFalse(ResourceUploadRequest.objects.exists())
        self.assertFalse(ResourceNotificationOutbox.objects.exists())

    def test_edit_validates_added_and_kept_files_but_allows_replacing_an_invalid_one(self):
        self.assertEqual(self.post_upload().status_code, 201)
        upload = ResourceUploadRequest.objects.get()
        url = f'/api/upload/request/{upload.pk}/'
        data = {'target_path': '/new', 'expected_revision': upload.revision}
        response = self.client.put(
            url,
            {
                **data,
                'files': [SimpleUploadedFile('extra.pdf', b'extra')],
                'relative_paths': ['.hidden/extra.pdf'],
            },
            format='multipart',
        )
        self.assertEqual(response.status_code, 400)
        old = upload.files.get()
        upload.files.update(relative_path='old:notes.pdf')
        self.assertEqual(self.client.put(url, data, format='multipart').status_code, 400)
        upload.refresh_from_db()
        self.assertEqual(upload.target_path, '/course')
        self.assertEqual(upload.revision, data['expected_revision'])
        response = self.client.put(
            url,
            {
                **data,
                'remove_file_ids': [old.pk],
                'files': [SimpleUploadedFile('fixed.pdf', b'fixed')],
            },
            format='multipart',
        )
        self.assertEqual(response.status_code, 200)
        self.assertEqual(upload.files.get().relative_path, 'fixed.pdf')

    def test_approval_and_retry_recheck_final_directory_and_legacy_files(self):
        self.assertEqual(self.post_upload().status_code, 201)
        upload = ResourceUploadRequest.objects.get()
        for action, status in (
            (approve_resource_upload, ResourceUploadRequest.STATUS_PENDING),
            (retry_resource_publish, ResourceUploadRequest.STATUS_PUBLISH_FAILED),
        ):
            upload.status = status
            upload.save(update_fields=['status'])
            for target, relative in (('/bad.', 'notes.pdf'), ('/ok', 'draft/.notes.pdf')):
                upload.files.update(relative_path=relative)
                with self.subTest(action=action.__name__, target=target):
                    with self.assertRaises(ResourceReviewError):
                        action(
                            upload_request_id=upload.pk,
                            reviewer=self.user,
                            expected_revision=upload.revision,
                            target_path=target,
                        )
                    upload.refresh_from_db()
                    self.assertEqual(upload.status, status)
                    self.assertEqual(upload.target_path, '/course')
                    self.assertFalse(upload.publish_jobs.exists())

    def test_worker_rejects_invalid_queued_paths_before_any_copy(self):
        self.assertEqual(self.post_upload().status_code, 201)
        upload = ResourceUploadRequest.objects.get()
        upload.files.create(
            original_name='extra.pdf',
            relative_path='14:30.pdf',
            file=SimpleUploadedFile('extra.pdf', b'extra'),
            size=5,
        )
        with self.assertRaisesRegex(ResourcePublishError, '投稿文件路径不合法'):
            publish_resource_upload(upload)
        upload.target_path = '/.hidden'
        with self.assertRaisesRegex(ResourcePublishError, '投稿目标目录不合法'):
            publish_resource_upload(upload)
        self.assertFalse(list(self.storage.iterdir()))
        self.assertFalse(upload.files.exclude(published_path='').exists())
        self.assertTrue(all(Path(item.file.path).exists() for item in upload.files.all()))

    def test_worker_rejects_directory_aliases_even_inside_storage(self):
        real = self.storage / 'real'
        real.mkdir()
        try:
            (self.storage / 'course').symlink_to(real, target_is_directory=True)
        except OSError:
            self.skipTest('Host does not permit creating symbolic links')
        self.assertEqual(self.post_upload().status_code, 201)
        upload = ResourceUploadRequest.objects.get()
        with self.assertRaisesRegex(ResourcePublishError, '投稿文件路径不合法'):
            publish_resource_upload(upload)
        self.assertFalse(list(real.iterdir()))
        self.assertTrue(Path(upload.files.get().file.path).exists())

    def test_valid_nested_upload_and_directory_readme_remain_browsable(self):
        response = self.post_upload(
            target_path='/',
            new_folder_name='课程.2026',
            files=[
                SimpleUploadedFile('notes.pdf', b'notes'),
                SimpleUploadedFile('README.md', b'intro'),
            ],
            relative_paths=['第一讲/课堂 笔记.pdf', '第一讲/README.md'],
        )
        self.assertEqual(response.status_code, 201)
        upload = ResourceUploadRequest.objects.get()
        approve_resource_upload(
            upload_request_id=upload.pk,
            reviewer=self.user,
            expected_revision=upload.revision,
            target_path=upload.target_path,
        )
        self.assertTrue(process_one_publish_job())
        upload.refresh_from_db()
        self.assertEqual(upload.status, ResourceUploadRequest.STATUS_APPROVED)
        target, _ = resolve_resource('/课程.2026/第一讲/课堂 笔记.pdf')
        self.assertEqual(target.read_bytes(), b'notes')
        self.assertEqual(read_directory_readme(target.parent)[0], 'intro')
