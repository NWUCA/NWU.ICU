import hashlib
import io
import json
import re
import time
import uuid
import zipfile
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import Mock, patch
from urllib.parse import parse_qs, urlsplit

from botocore.exceptions import ClientError
from django.conf import settings
from django.contrib.auth import get_user_model
from django.contrib.auth.models import AnonymousUser
from django.core.files.base import ContentFile
from django.core.management import call_command
from django.core.management.base import CommandError
from django.http import Http404
from django.test import TestCase, override_settings
from PIL import Image
from rest_framework.test import APIRequestFactory, force_authenticate

from common.file import blobs, delivery, resource_archives, storage
from common.file.file_dedup import delete_storage_file_if_unreferenced
from common.file.models import UploadedFile
from common.file.resource_browser import (
    ResourceFileAuthorizeView,
    ResourceFileView,
    ResourceTransferView,
    browse_resource,
)
from common.file.resource_directories import read_resource_directory_cache
from common.file.resource_publish import publish_resource_upload
from common.models import (
    R2DailyUsage,
    ResourceAccessRule,
    ResourceDownloadEvent,
    StorageChange,
    StorageEntry,
    StoragePage,
    StorageState,
)
from course_assessment.models import Teacher


class Bucket:
    def __init__(self):
        self.data = {}
        self.writes = 0

    def head_object(self, Key, **kwargs):
        if Key not in self.data:
            raise ClientError({'ResponseMetadata': {'HTTPStatusCode': 404}}, 'HeadObject')
        return {
            'ContentLength': len(self.data[Key]),
            'ETag': hashlib.sha256(self.data[Key]).hexdigest(),
        }

    def get_object(self, Key, Range=None, **kwargs):
        result = self.head_object(Key)
        body = self.data[Key]
        if Range:
            start, end = map(int, Range[6:].split('-'))
            result['ContentRange'] = f'bytes {start}-{end}/{len(body)}'
            body = body[start : end + 1]
        return dict(result, Body=io.BytesIO(body), ContentLength=len(body))

    def put_object(self, Key, Body, IfNoneMatch=None, IfMatch=None, **kwargs):
        if IfMatch and self.head_object(Key)['ETag'] != IfMatch:
            raise ClientError({'ResponseMetadata': {'HTTPStatusCode': 412}}, 'PutObject')
        if Key in self.data and IfNoneMatch == '*':
            raise ClientError({'ResponseMetadata': {'HTTPStatusCode': 412}}, 'PutObject')
        self.data[Key] = Body.read()
        self.writes += 1

    def get_paginator(self, name):
        return self

    def paginate(self, **kwargs):
        yield {'Contents': [{'Key': k, 'Size': len(v)} for k, v in self.data.items()]}

    def generate_presigned_url(self, method, Params, ExpiresIn):
        return 'https://objects.invalid/' + Params['Key']


class CatalogTests(TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.resources = self.root / 'source'
        self.media = self.root / 'media'
        self.media.mkdir()
        self.resources.mkdir()
        (self.resources / '空目录').mkdir()
        (self.resources / '试题.pdf').write_bytes(b'original')
        (self.resources / 'readme.md').write_bytes(b'# Readme')
        (self.resources / '.hidden').write_bytes(b'original')
        self.bucket = Bucket()
        self.enterContext(patch.object(blobs, 'client', return_value=self.bucket))
        self.enterContext(
            override_settings(
                FILE_STORAGE_MODE='mirror',
                RESOURCE_STORAGE_ROOT=self.resources,
                MEDIA_ROOT=self.media,
                RESOURCE_DIRECTORY_CACHE_FILE=self.root / 'index.json',
                RESOURCE_ARCHIVE={
                    **settings.RESOURCE_ARCHIVE,
                    'cache_root': str(self.root / 'zip'),
                    'min_free': 0,
                    'ip_captcha': 1000,
                },
                RESOURCE_DOWNLOAD_X_ACCEL=True,
                R2_BUCKET='example',
            )
        )
        self.baseline = self.command('scan')
        self.command('sync')

    def promote(self, baseline=None, *args):
        with override_settings(FILE_STORAGE_MODE='mirror'):
            with patch('sys.stdin', io.StringIO(baseline or self.baseline)):
                self.command('promote', '--frozen', '--baseline', '-', *args)

    def command(self, *args):
        result = io.StringIO()
        call_command('storage_catalog', *args, stdout=result)
        return result.getvalue()

    def get(self, **headers):
        req = APIRequestFactory().get('/', {'path': '/试题.pdf', 'line': 'us'}, **headers)
        return ResourceFileView.as_view()(req)

    def transfer(self, path='/试题.pdf', actor='browser-one', user=None, **kwargs):
        req = APIRequestFactory().post('/', {'path': path, **kwargs}, format='json')
        req.nwu_browser_id = actor
        if user:
            force_authenticate(req, user=user)
        return ResourceTransferView.as_view()(req)

    def test_local_transfer_requires_the_authorized_version(self):
        grant = self.transfer().data['contents']
        self.assertIsNone(grant['resume'])
        self.assertEqual(grant['size'], 8)
        self.assertTrue(grant['url'].startswith('/api/resources/file/?'))
        view = ResourceFileView.as_view()
        self.assertEqual(view(APIRequestFactory().get(grant['url'])).status_code, 200)
        (self.resources / '试题.pdf').write_bytes(b'changed')
        self.assertEqual(view(APIRequestFactory().get(grant['url'])).status_code, 412)

    @override_settings(
        FILE_STORAGE_MODE='r2',
        DOWNLOAD_NODES={'origin': ('origin.example.com', 'x' * 32)},
        R2_BROWSER_DIRECT_ENABLED=False,
    )
    def test_disabled_direct_transfer_pins_same_origin_even_with_nodes(self):
        self.promote()
        view = ResourceFileView.as_view()
        with patch.object(self.bucket, 'generate_presigned_url', side_effect=AssertionError):
            self.assertEqual(self.transfer(resume='old-proof').status_code, 404)
            grant = self.transfer().data['contents']
            self.assertIsNone(grant['resume'])
            self.assertEqual(grant['version'], hashlib.sha256(b'original').hexdigest())
            self.assertTrue(grant['url'].startswith('/api/resources/file/?'))
            self.assertEqual(ResourceDownloadEvent.objects.count(), 0)
            with patch.object(delivery, 'choose_node', side_effect=AssertionError):
                response = view(APIRequestFactory().get(grant['url']))
                self.assertEqual(response.status_code, 200)
                self.assertEqual(b''.join(response.streaming_content), b'original')
                with override_settings(R2_BROWSER_DIRECT_ENABLED=True):
                    partial = view(APIRequestFactory().get(grant['url'], HTTP_RANGE='bytes=2-5'))
                self.assertEqual(partial.status_code, 206)
                self.assertEqual(partial['Content-Range'], 'bytes 2-5/8')
                self.assertEqual(b''.join(partial.streaming_content), b'igin')
            self.assertEqual(ResourceDownloadEvent.objects.count(), 1)
            rule = ResourceAccessRule.objects.create(path='/试题.pdf', mode='admin')
            self.assertEqual(view(APIRequestFactory().get(grant['url'])).status_code, 404)
            rule.delete()
            StorageEntry.objects.filter(name='resources/试题.pdf').update(digest='a' * 64)
            self.assertEqual(view(APIRequestFactory().get(grant['url'])).status_code, 412)

    @override_settings(FILE_STORAGE_MODE='r2', R2_BROWSER_DIRECT_ENABLED=False)
    def test_same_origin_transfer_still_requires_the_download_ticket(self):
        self.promote()
        config = deepcopy(settings.API_RATE_LIMITS)
        config['resource_download'].update(enabled=True, anonymous='1/hour')
        with override_settings(API_RATE_LIMITS=config):
            url = self.transfer().data['contents']['url']
            self.assertIn('access=', url)
            request = APIRequestFactory().get(url)
            request.nwu_browser_id = 'another-browser'
            self.assertEqual(ResourceFileView.as_view()(request).status_code, 429)
            request = APIRequestFactory().get(url)
            request.nwu_browser_id = 'browser-one'
            response = ResourceFileView.as_view()(request)
            self.assertEqual(response.status_code, 200)
            self.assertEqual(b''.join(response.streaming_content), b'original')

    @override_settings(FILE_STORAGE_MODE='r2', DOWNLOAD_NODES={})
    def test_browser_gets_only_its_selected_object_without_origin_reads(self):
        self.promote()
        with patch.object(self.bucket, 'get_object', side_effect=AssertionError), patch.object(
            self.bucket, 'head_object', side_effect=AssertionError
        ):
            for path in ('/readme.md', '/.hidden', '/空目录', '/missing', '/'):
                self.assertEqual(self.transfer(path).status_code, 404)
            self.assertEqual(self.transfer(resume='fake').status_code, 403)
            response = self.transfer()
            self.assertIn('no-store', response['Cache-Control'])
            grant = response.data['contents']
            self.assertEqual(grant['version'], hashlib.sha256(b'original').hexdigest())
            self.assertEqual(grant['url'], 'https://objects.invalid/blobs/v1/' + grant['version'])
            self.assertIsNone(grant['resume'])
            self.assertEqual(ResourceDownloadEvent.objects.count(), 1)
            ResourceAccessRule.objects.create(path='/试题.pdf', mode='admin')
            self.assertEqual(self.transfer().status_code, 404)

    @override_settings(FILE_STORAGE_MODE='r2', DOWNLOAD_NODES={'hk': ('hk.example.com', 'x' * 32)})
    def test_browser_private_transfer_rechecks_active_user_on_redeem(self):
        self.promote()
        ResourceAccessRule.objects.create(path='/试题.pdf', mode='login')
        self.assertIn(self.transfer().status_code, (401, 403))
        user = get_user_model().objects.create_user(username='transfer-reader', is_active=True)
        proof = self.transfer(user=user).data['contents']['resume']
        grant = self.transfer(user=user, resume=proof).data['contents']
        ticket = parse_qs(urlsplit(grant['url']).query)['t'][0]

        def redeem():
            return delivery.redeem(
                APIRequestFactory().post(
                    '/',
                    ticket,
                    content_type='text/plain',
                    HTTP_X_TRANSFER_NODE='hk',
                    HTTP_X_TRANSFER_METHOD='GET',
                    HTTP_AUTHORIZATION='Bearer ' + 'x' * 32,
                )
            )

        self.assertEqual(redeem().status_code, 200)
        user.is_active = False
        user.save(update_fields=['is_active'])
        self.assertEqual(redeem().status_code, 403)

    @override_settings(
        FILE_STORAGE_MODE='r2',
        DOWNLOAD_ACCELERATOR='us',
        DOWNLOAD_NODES={key: (key + '.example.com', key * 32) for key in ['hk', 'us']},
    )
    def test_browser_switch_binds_actor_gate_version_and_node(self):
        self.promote()
        config = deepcopy(settings.API_RATE_LIMITS)
        config['resource_download'].update(enabled=True, anonymous='1/hour')
        with override_settings(API_RATE_LIMITS=config):
            direct = self.transfer().data['contents']
            proof = direct['resume']
            self.assertIn('objects.invalid', direct['url'])
            self.assertEqual(self.transfer(resume=proof, actor='other').status_code, 403)
            self.assertEqual(self.transfer(resume=proof + 'bad').status_code, 403)
            with patch(
                'django.core.signing.time.time',
                return_value=time.time() + settings.DOWNLOAD_RESUME_TTL + 5,
            ):
                self.assertEqual(self.transfer(resume=proof).status_code, 403)
            with patch('common.file.resource_browser.check_download_gate', side_effect=AssertionError):
                fallback = self.transfer(resume=proof).data['contents']
            self.assertEqual(fallback['version'], direct['version'])
            self.assertIsNone(fallback['resume'])
            uri = urlsplit(fallback['url'])
            self.assertEqual(uri.hostname, 'us.example.com')
            ticket = parse_qs(uri.query)['t'][0]

            def redeem(node='us'):
                return delivery.redeem(
                    APIRequestFactory().post(
                        '/',
                        ticket,
                        content_type='text/plain',
                        HTTP_X_TRANSFER_NODE=node,
                        HTTP_X_TRANSFER_METHOD='GET',
                        HTTP_X_TRANSFER_RANGE='1',
                        HTTP_X_TRANSFER_BYTES='bytes=2-',
                        HTTP_AUTHORIZATION='Bearer ' + node * 32,
                    )
                )

            self.assertEqual(redeem('hk').status_code, 403)
            with patch.object(delivery, 'limit_download', return_value=None) as limit:
                grant = json.loads(redeem().content)
                self.assertEqual(limit.call_args.args[1], 6)
            self.assertEqual(grant['etag'], f'"{direct["version"]}"')
            self.assertFalse(grant['track'])
            self.assertEqual(ResourceDownloadEvent.objects.count(), 1)
            rule = ResourceAccessRule.objects.create(path='/试题.pdf', mode='admin')
            self.assertEqual(redeem().status_code, 403)
            self.assertEqual(self.transfer(resume=proof).status_code, 404)
            rule.delete()
            StorageEntry.objects.filter(name='resources/试题.pdf').update(modified_ns=1)
            self.assertEqual(redeem().status_code, 403)
            self.assertEqual(self.transfer(resume=proof).status_code, 403)

    @override_settings(FILE_STORAGE_MODE='r2')
    def test_readme_and_trash_are_local_on_cold_browse_and_recheck_access(self):
        self.promote()
        row = StorageEntry.objects.get(name='resources/readme.md')
        with patch.object(blobs, 'client', side_effect=AssertionError):
            self.assertEqual(browse_resource('/')['readme'], '# Readme')
            self.assertEqual(browse_resource('/试题.pdf')['readme'], '# Readme')
            StoragePage.objects.filter(entry=row).update(data=b'corrupt!')
            self.assertTrue(browse_resource('/')['readme_warning'])
        target = storage.CatalogPath(row.name)
        target.unlink()
        target.write_new(io.BytesIO(b'# Update'))
        hidden = storage.CatalogPath('resources/.nwuicu-management')
        hidden.mkdir()
        name = str(uuid.uuid4())
        (hidden / (name + '.json')).write_new(io.BytesIO(b'{"path":"/old.jpg"}'))
        (hidden / (name + '.data')).write_new(io.BytesIO(b'content'))
        from management_panel.resource_files import trash_record

        with patch.object(blobs, 'client', side_effect=AssertionError):
            self.assertEqual(trash_record(hidden, name)[0]['path'], '/old.jpg')
            self.assertEqual(browse_resource('/')['readme'], '# Update')
            StorageEntry.objects.filter(pk=row.pk).update(size=1024**2 + 1)
            self.assertIn('1 MB', browse_resource('/')['readme_warning'])
            ResourceAccessRule.objects.create(path='/', mode='admin')
            with self.assertRaises(Http404):
                browse_resource('/')

    @override_settings(
        FILE_STORAGE_MODE='r2',
        R2_DOWNLOADS_PER_MINUTE=3,
        R2_SMALL_RANGES_PER_MINUTE=1,
        R2_SMALL_RANGE_BYTES=4,
        DOWNLOAD_TRUSTED_PROXIES=['127.0.0.1/32'],
    )
    def test_small_ranges_and_full_downloads_have_atomic_shared_limits(self):
        self.promote()
        now = self.enterContext(patch('common.file.r2_limits.time', return_value=120))
        with patch.object(self.bucket, 'get_object', wraps=self.bucket.get_object) as read:
            head = APIRequestFactory().head('/', {'path': '/试题.pdf'})
            etag = ResourceFileView.as_view()(head)['ETag']
            self.assertEqual(self.get(HTTP_IF_NONE_MATCH=etag).status_code, 304)
            self.assertEqual(self.get(HTTP_RANGE='bytes=8-').status_code, 416)
            self.assertEqual(self.get(HTTP_RANGE='bytes=-2').status_code, 206)
            limited = self.get(HTTP_RANGE='bytes=7-200')
            self.assertEqual(limited.status_code, 429)
            self.assertIn(int(limited['Retry-After']), range(1, 61))
            self.assertIn('no-store', limited['Cache-Control'])
            self.assertEqual(self.get(HTTP_RANGE='bytes=0-3').status_code, 206)
            self.assertEqual(self.get(HTTP_RANGE='bytes=2-2', HTTP_IF_RANGE='old').status_code, 200)
            self.assertEqual(self.get().status_code, 429)
            self.assertEqual(read.call_count, 3)
            self.assertEqual(self.get(HTTP_X_REAL_IP='192.0.2.2').status_code, 200)
            now.return_value += 60
            self.assertEqual(self.get().status_code, 200)

    @override_settings(
        FILE_STORAGE_MODE='r2',
        DOWNLOAD_NODES={'origin': ('example.com', 'x' * 32)},
        R2_DOWNLOADS_PER_MINUTE=2,
        R2_SMALL_RANGES_PER_MINUTE=1,
    )
    def test_replay_and_new_tickets_share_budget_but_metadata_does_not(self):
        self.promote()
        self.enterContext(patch('common.file.r2_limits.time', return_value=120))
        first, second = [parse_qs(urlsplit(self.get()['Location']).query)['t'][0] for _ in range(2)]

        def redeem(ticket, method='GET', **headers):
            req = APIRequestFactory().post(
                '/',
                ticket,
                content_type='text/plain',
                HTTP_X_TRANSFER_NODE='origin',
                HTTP_X_TRANSFER_METHOD=method,
                HTTP_AUTHORIZATION='Bearer ' + 'x' * 32,
                **headers,
            )
            return delivery.redeem(req)

        with self.captureOnCommitCallbacks(execute=True), patch.object(
            self.bucket, 'generate_presigned_url', wraps=self.bucket.generate_presigned_url
        ) as sign:
            head = json.loads(redeem(first, 'HEAD').content)
            self.assertEqual((head['url'], head['size']), ('', 8))
            for headers in (
                {'HTTP_X_TRANSFER_IF_NONE_MATCH': head['etag']},
                {'HTTP_X_TRANSFER_IF_MODIFIED_SINCE': head['modified']},
                {'HTTP_X_TRANSFER_BYTES': 'bytes=8-'},
            ):
                self.assertFalse(json.loads(redeem(first, **headers).content)['url'])
            sign.assert_not_called()
            part = {'HTTP_X_TRANSFER_RANGE': '1', 'HTTP_X_TRANSFER_BYTES': 'bytes=2-2'}
            self.assertEqual(redeem(first, **part).status_code, 200)
            self.assertEqual(redeem(first, **part).status_code, 429)
            self.assertEqual(redeem(second, HTTP_X_REAL_IP='192.0.2.15', **part).status_code, 429)
            self.assertEqual(redeem(second).status_code, 200)
            self.assertEqual(redeem(second, HTTP_X_TRANSFER_EVENT='started').status_code, 204)
            self.assertIn('Retry-After', redeem(first))
            with override_settings(DOWNLOAD_NODES={}):
                self.assertEqual(self.get().status_code, 429)
            self.assertEqual(sign.call_count, 2)
        usage = R2DailyUsage.objects.get()
        self.assertEqual((usage.node_reads, usage.reads, usage.writes), (2, 0, 0))

    def test_incremental_sync_and_trial_never_serve_an_old_local_version(self):
        self.command('sync')
        self.assertEqual(self.bucket.writes, 2)
        self.assertFalse(StorageChange.objects.exists())
        with override_settings(R2_TRIAL_PATH='/试题.pdf'):
            self.assertEqual(b''.join(self.get().streaming_content), b'original')
            (self.resources / '试题.pdf').write_bytes(b'new')
            self.assertIn('X-Accel-Redirect', self.get())
        storage.changed('resources/试题.pdf')
        self.command('drain')
        self.assertEqual(storage.get_entry('resources/试题.pdf').size, 3)
        self.command('verify', '--full')
        (self.resources / '试题.pdf').unlink()
        with self.assertRaisesRegex(CommandError, '--confirm') as error:
            self.command('sync', '--frozen')
        self.assertTrue(storage.get_entry('resources/试题.pdf'))
        token = re.search(r'--confirm ([0-9a-f]{64})', str(error.exception))[1]
        self.command('sync', '--frozen', '--confirm', token)
        with self.assertRaises(FileNotFoundError):
            storage.get_entry('resources/试题.pdf')
        self.assertEqual(self.bucket.writes, 3)

    @override_settings(
        FILE_STORAGE_MODE='r2',
        STORAGES={
            'default': {'BACKEND': 'common.file.storage.MediaStorage'},
            'staticfiles': {'BACKEND': 'django.contrib.staticfiles.storage.StaticFilesStorage'},
        },
    )
    def test_file_field_round_trip_and_reference_check(self):
        self.promote()
        from common.file.view import FileDownloadView

        with patch.object(blobs, 'client', side_effect=AssertionError):
            item = UploadedFile.objects.create(
                file=ContentFile(b'avatar', name='test.jpg'), file_size=6, file_type='avatar'
            )
            image = UploadedFile.objects.create(
                file=ContentFile(b'photo', name='无后缀'), file_size=5, file_type='img'
            )
            self.assertEqual(Path(image.file.path).read_bytes(), b'photo')
            self.assertEqual(Path(item.file.path).read_bytes(), b'avatar')
            self.assertTrue(storage.get_entry('media/' + image.file.name).local_only)
        attachment = UploadedFile.objects.create(
            file=ContentFile(b'avatar', name='test.pdf'), file_size=6, file_type='file'
        )
        self.assertNotEqual(attachment.file.name, item.file.name)
        with patch.object(blobs, 'client', side_effect=AssertionError):
            duplicate = UploadedFile.objects.create(
                file=ContentFile(b'avatar', name='copy.png'), file_size=6, file_type='img'
            )
            self.assertEqual(duplicate.file.name, item.file.name)
            duplicate.delete()
            delete_storage_file_if_unreferenced(item.file_hash, item.file.name, item.file.storage)
            self.assertTrue(Path(item.file.path).is_file())
        item.refresh_from_db()
        view = FileDownloadView.as_view()
        with patch.object(self.bucket, 'get_object', wraps=self.bucket.get_object) as read:
            head = view(APIRequestFactory().head('/'), file_uuid=item.pk)
            self.assertEqual(head.status_code, 200)
            self.assertEqual(head['Content-Length'], '6')
            self.assertEqual(b''.join(head.streaming_content), b'')
            read.assert_not_called()
            with override_settings(R2_DOWNLOADS_PER_MINUTE=1), patch(
                'common.file.r2_limits.time', return_value=120
            ):
                get = view(APIRequestFactory().get('/'), file_uuid=item.pk)
                self.assertEqual(b''.join(get.streaming_content), b'avatar')
                for header in ('Content-Type', 'Content-Disposition', 'Cache-Control'):
                    self.assertEqual(head[header], get[header])
                self.assertEqual(view(APIRequestFactory().get('/'), file_uuid=item.pk).status_code, 200)
                auto = APIRequestFactory().get('/', HTTP_SEC_FETCH_DEST='image')
                self.assertEqual(view(auto, file_uuid=attachment.pk).status_code, 404)
                read.assert_not_called()
                self.assertEqual(
                    view(APIRequestFactory().get('/'), file_uuid=attachment.pk).status_code, 200
                )
                self.assertEqual(
                    view(APIRequestFactory().get('/'), file_uuid=attachment.pk).status_code, 429
                )
                self.assertEqual(
                    view(APIRequestFactory().get('/'), file_uuid=image.pk).status_code, 200
                )
                self.assertEqual(read.call_count, 1)
        with item.file.open('rb') as handle:
            self.assertEqual(handle.read(), b'avatar')
        self.command('verify', '--full')
        attachment.delete()
        delete_storage_file_if_unreferenced(
            attachment.file_hash, attachment.file.name, attachment.file.storage
        )
        self.assertFalse(attachment.file.storage.exists(attachment.file.name))
        Path(item.file.path).unlink()
        with patch.object(blobs, 'client', side_effect=AssertionError):
            self.assertEqual(view(APIRequestFactory().get('/'), file_uuid=item.pk).status_code, 404)
        with self.assertRaises(CommandError):
            self.command('verify')

    def test_mirror_keeps_user_images_out_of_r2_including_legacy_names_and_export(self):
        (self.media / 'uploads').mkdir()
        path = self.media / 'uploads' / 'photo.PNG'
        path.write_bytes(b'image')
        (self.media / 'legacy').write_bytes(b'avatar')
        UploadedFile.objects.bulk_create([UploadedFile(file='legacy', file_type='avatar', file_size=6)])
        (self.media / 'teacher').write_bytes(b'portrait')
        teacher_file = UploadedFile(file='teacher', file_type='file', file_size=8)
        UploadedFile.objects.bulk_create([teacher_file])
        Teacher.objects.create(name='教师', avatar_uuid=teacher_file.pk)
        with patch.object(blobs, 'client', side_effect=AssertionError):
            self.command('sync')
            with self.assertRaisesRegex(CommandError, 'Local images'):
                self.command('repair', '--frozen', '--target', 'media/uploads/photo.PNG')
        self.promote(self.command('scan'))
        with override_settings(FILE_STORAGE_MODE='r2'):
            self.command('verify', '--full')
            self.command('export', '--frozen', '--target', str(self.root / 'out'))
            self.assertEqual((self.root / 'out/media/legacy').read_bytes(), b'avatar')
            self.assertEqual((self.root / 'out/media/teacher').read_bytes(), b'portrait')
            with self.captureOnCommitCallbacks(execute=True):
                storage.MediaStorage().delete('uploads/photo.PNG')
            self.assertFalse(path.exists())
            with override_settings(MEDIA_MIN_FREE_BYTES=2**60), self.assertRaises(storage.MediaFull):
                storage.MediaStorage().save('full.png', ContentFile(b'image'))
        self.assertNotIn(b'image', self.bucket.data.values())
        self.assertNotIn(b'avatar', self.bucket.data.values())
        self.assertNotIn(b'portrait', self.bucket.data.values())

    @override_settings(FILE_STORAGE_MODE='r2')
    def test_published_image_requires_a_valid_inline_ticket_even_when_served_locally(self):
        self.promote()
        image = io.BytesIO()
        Image.new('RGB', (48, 64), 'red').save(image, format='JPEG')
        image.seek(0)
        storage.CatalogPath('resources/card.jpg').write_new(image)
        config = deepcopy(settings.API_RATE_LIMITS)
        config['resource_download'].update(enabled=True, anonymous='10/hour', ticket_ttl=600)
        factory = APIRequestFactory()
        view = ResourceFileView.as_view()
        query = {'path': '/card.jpg', 'inline': '1', 'thumbnail': '1'}
        with override_settings(API_RATE_LIMITS=config), patch.object(
            blobs, 'client', side_effect=AssertionError
        ):
            self.assertEqual(view(factory.get('/', query)).status_code, 429)
            grant = ResourceFileAuthorizeView.as_view()(factory.post('/', query, format='json'))
            url = grant.data['contents']['url'] + '&thumbnail=1'
            response = view(factory.get(url))
            self.assertEqual(response.status_code, 200)
            self.assertEqual(response['Content-Type'], 'image/webp')
            self.assertIn('no-store', response['Cache-Control'])
            self.assertEqual(view(factory.get(url.replace('inline=1', 'inline=0'))).status_code, 429)

    def test_automatic_images_use_local_preview_with_acl_and_never_fall_back_to_original(self):
        data = io.BytesIO()
        Image.new('RGB', (1500, 32), 'green').save(data, format='PNG')
        (self.resources / '图.png').write_bytes(data.getvalue())
        self.command('sync')
        view = ResourceFileView.as_view()

        def preview(path='/图.png', method='get', **headers):
            return view(
                getattr(APIRequestFactory(), method)(
                    '/', {'path': path, 'inline': '1', 'thumbnail': '1'}, **headers
                )
            )

        with override_settings(R2_TRIAL_PATH='/'), patch.object(
            blobs, 'client', side_effect=AssertionError
        ):
            self.assertIn('X-Accel-Redirect', preview())
        self.promote(self.command('scan'))
        with override_settings(FILE_STORAGE_MODE='r2'):
            with override_settings(RESOURCE_THUMBNAIL_MAX_BYTES=1):
                storage.CatalogPath('resources/over.png').write_new(io.BytesIO(data.getvalue()))
            storage.CatalogPath('resources/invalid.png').write_new(io.BytesIO(b'not an image'))
            original = view(APIRequestFactory().get('/', {'path': '/图.png', 'inline': '1'}))
            self.assertEqual(b''.join(original.streaming_content), data.getvalue())
            with patch.object(blobs, 'client', side_effect=AssertionError), patch.object(
                delivery, 'choose_node', side_effect=AssertionError
            ):
                response = preview()
                self.assertEqual(response['Content-Type'], 'image/webp')
                self.assertNotEqual(response['ETag'], original['ETag'])
                with Image.open(io.BytesIO(response.content)) as image:
                    self.assertEqual(image.width, 1280)
                self.assertEqual(preview(method='head')['Content-Length'], str(len(response.content)))
                self.assertEqual(preview(HTTP_IF_NONE_MATCH=response['ETag']).status_code, 304)
                self.assertEqual(preview(HTTP_RANGE='bytes=1-3').content, response.content[1:4])
                self.assertEqual(preview('/试题.pdf').status_code, 404)
                self.assertEqual(preview('/over.png').status_code, 404)
                self.assertEqual(preview('/invalid.png').status_code, 404)
                moved = storage.CatalogPath('resources/new.jpg')
                storage.CatalogPath('resources/图.png').move(moved)
                self.assertEqual(preview('/new.jpg').content, response.content)
                ResourceAccessRule.objects.create(path='/new.jpg', mode='admin')
                self.assertEqual(preview('/new.jpg').status_code, 404)
                moved.unlink()
                self.assertFalse(StoragePage.objects.filter(kind='thumbnail').exists())

    def test_cache_lock_cannot_be_stolen_by_age(self):
        from common.file.resource_directories import (
            ResourceDirectoryCacheError,
            resource_directory_cache_lock,
        )

        with resource_directory_cache_lock():
            with patch('time.time', return_value=time.time() + 600):
                with self.assertRaises(ResourceDirectoryCacheError):
                    with resource_directory_cache_lock(timeout=0):
                        self.fail('second writer stole a live lock')
        with resource_directory_cache_lock(timeout=0):
            pass

    def test_wrong_mount_and_removed_subtree_never_prune_previous_catalog(self):
        self.resources.rename(self.root / 'old')
        self.resources.mkdir()
        with self.assertRaisesRegex(CommandError, 'mount changed'):
            self.command('sync', '--frozen')
        with self.assertRaises(CommandError):
            self.command('verify', '--full')
        self.assertEqual(storage.get_entry('resources/试题.pdf').size, 8)

    def test_cutover_needs_independent_baseline_and_explicit_diff_confirmation(self):
        (self.resources / '试题.pdf').write_bytes(b'changed')
        self.command('sync')
        with self.assertRaisesRegex(CommandError, '--confirm') as error:
            self.promote()
        self.assertEqual(StorageState.objects.get().authority, 'local')
        token = re.search(r'--confirm ([0-9a-f]{64})', str(error.exception))[1]
        self.promote(self.baseline, '--confirm', token)
        self.assertEqual(StorageState.objects.get().authority, 'r2')

    def test_sync_uploads_the_exact_hashed_snapshot_and_repairs_corrupt_blob(self):
        path = self.resources / 'new.pdf'
        path.write_bytes(b'content1')
        key = blobs.object_key(hashlib.sha256(b'content1').hexdigest())

        def mutate(**kwargs):
            path.write_bytes(b'content2')
            return Bucket.put_object(self.bucket, **kwargs)

        with patch.object(self.bucket, 'put_object', side_effect=mutate):
            with self.assertRaisesRegex(CommandError, 'Changed during sync'):
                self.command('sync')
        self.assertEqual(self.bucket.data[key], b'content1')
        path.write_bytes(b'content1')
        self.bucket.data[key] = b'content2'
        with self.assertRaisesRegex(CommandError, 'checksum'):
            self.command('sync')
        self.command('repair', '--frozen', '--target', 'resources/new.pdf')
        self.command('sync')
        self.assertEqual(self.bucket.data[key], b'content1')
        self.command('verify', '--full')

    def test_delete_only_blocks_old_mirror_and_export_can_be_adopted(self):
        (self.media / 'page.jpg').write_bytes(b'old')
        self.command('sync')
        self.promote(self.command('scan'))
        out = self.root / 'fresh'
        with override_settings(FILE_STORAGE_MODE='r2'):
            storage.MediaStorage().delete('page.jpg')
        with self.assertRaisesRegex(CommandError, 'authoritative'):
            self.command('sync', '--frozen')
        self.assertFalse(StorageEntry.objects.filter(name='media/page.jpg').exists())
        with override_settings(FILE_STORAGE_MODE='r2'):
            storage.MediaStorage().save('new.pdf', ContentFile(b'new'))
            self.command('export', '--frozen', '--target', str(out))
            with self.assertRaises(CommandError):
                self.command('adopt-local', '--frozen')
        with override_settings(MEDIA_ROOT=out / 'media', RESOURCE_STORAGE_ROOT=out / 'resources'):
            with override_settings(FILE_STORAGE_MODE='r2'):
                self.command('adopt-local', '--frozen')
            self.command('sync', '--full', '--frozen')
            self.command('verify', '--full')
            self.promote(self.command('scan'))

    @override_settings(FILE_STORAGE_MODE='r2')
    def test_unique_upload_paths_and_catalog_cache_invalidation(self):
        self.promote()
        backend = storage.MediaStorage()
        names = [backend.save('date/test.pdf', ContentFile(content)) for content in (b'a', b'b')]
        self.assertNotEqual(*names)
        for name, expected in zip(names, (b'a', b'b')):
            with backend.open(name) as source:
                self.assertEqual(source.read(), expected)
        first = read_resource_directory_cache()
        self.assertTrue(first['updated_at'])
        self.assertEqual(first['summary']['total_file_size'], 8)
        with patch('common.file.resource_directories.catalog_index', side_effect=AssertionError):
            self.assertEqual(read_resource_directory_cache(), first)
        storage.CatalogPath('resources/second.pdf').write_new(io.BytesIO(b'new'))
        self.assertEqual(read_resource_directory_cache()['summary']['total_file_size'], 11)

    def test_restored_mounts_verified_before_reindex(self):
        from common.file.models import UploadedFile
        from deploy.recovery import inventory

        digest = hashlib.sha256(b'right').hexdigest()
        UploadedFile.objects.bulk_create([UploadedFile(file='a.pdf', file_hash=digest, file_size=5)])
        path = self.media / 'a.pdf'
        path.write_bytes(b'right')
        files = {'media': None, 'resources': None}
        for key, root in [('media', self.media), ('resources', self.resources)]:
            files.update({key + '/' + name: record for name, record in inventory(root).items()})

        def prepare():
            with (
                override_settings(FILE_STORAGE_MODE='local'),
                patch('sys.stdin', io.StringIO(json.dumps(files))),
            ):
                call_command('prepare_restored_site', '--manifest-stdin', '--invalidate-archives')

        prepare()
        path.write_bytes(b'wrong')
        with self.assertRaisesRegex(CommandError, 'Mounted directories'):
            prepare()
        path.write_bytes(b'right')
        self.resources.rename(self.root / 'wrong')
        self.resources.mkdir()
        with self.assertRaisesRegex(CommandError, 'Mounted directories'):
            prepare()

    @override_settings(FILE_STORAGE_MODE='r2')
    def test_failed_staging_cleanup_does_not_break_the_reference(self):
        from common.file.resource_publish import delete_staging_file

        self.promote()
        backend = storage.MediaStorage()
        name = backend.save('stage.pdf', ContentFile(b'abc'))
        item = SimpleNamespace(
            file=Mock(delete=lambda save: backend.delete(name)),
            save=Mock(side_effect=ValueError('interrupted')),
        )
        with self.assertRaises(ValueError):
            delete_staging_file(item)
        self.assertTrue(backend.exists(name))

    @override_settings(
        FILE_STORAGE_MODE='r2',
        DOWNLOAD_NODES={'origin': ('example.com', 'x' * 32)},
        DOWNLOAD_RESUME_TTL=86400,
    )
    def test_resume_and_preview_renewal_never_bypass_permissions_or_count_redirects(self):
        from common.models import ResourceDownloadEvent

        self.promote()
        now = time.time()
        response = self.get()
        self.assertIn('X-NWU-Download-Trace', response)
        ticket = parse_qs(urlsplit(response['Location']).query)['t'][0]
        preview = APIRequestFactory().get('/', {'path': '/试题.pdf', 'inline': '1'})
        inline = parse_qs(urlsplit(ResourceFileView.as_view()(preview)['Location']).query)['t'][0]

        def grant(value, **headers):
            req = APIRequestFactory().post(
                '/',
                value,
                content_type='text/plain',
                HTTP_X_TRANSFER_NODE='origin',
                HTTP_X_TRANSFER_METHOD='GET',
                HTTP_AUTHORIZATION='Bearer ' + 'x' * 32,
                **headers,
            )
            return delivery.redeem(req)

        self.assertEqual(grant(ticket).status_code, 200)
        self.assertFalse(ResourceDownloadEvent.objects.exists())
        for _ in range(2):
            self.assertEqual(grant(ticket, HTTP_X_TRANSFER_EVENT='started').status_code, 204)
        self.assertEqual(ResourceDownloadEvent.objects.count(), 1)
        self.assertEqual(grant(inline, HTTP_X_TRANSFER_EVENT='started').status_code, 403)
        with patch('django.core.signing.time.time', return_value=now + 601):
            self.assertEqual(grant(ticket).status_code, 403)
            self.assertEqual(grant(ticket, HTTP_X_TRANSFER_RANGE='1').status_code, 200)
            self.assertEqual(grant(inline).status_code, 200)
            rule = ResourceAccessRule.objects.create(path='/试题.pdf', mode='admin')
            self.assertEqual(grant(ticket, HTTP_X_TRANSFER_RANGE='1').status_code, 403)
            self.assertEqual(grant(inline).status_code, 403)
            rule.delete()
        with patch('django.core.signing.time.time', return_value=now + 86500):
            self.assertEqual(grant(ticket, HTTP_X_TRANSFER_RANGE='1').status_code, 403)
            self.assertEqual(grant(inline).status_code, 403)

    def test_signature_version_and_bucket_path_for_download_node(self):
        s3 = blobs._client('a' * 32, 'example-client', 'test-only')
        signed = s3.generate_presigned_url(
            'get_object', Params=blobs.coordinates('f' * 64), ExpiresIn=45
        )
        url = urlsplit(signed)
        self.assertEqual(url.hostname, 'a' * 32 + '.r2.cloudflarestorage.com')
        self.assertEqual(url.path, '/example/blobs/v1/' + 'f' * 64)
        self.assertIn('X-Amz-Signature', parse_qs(url.query))

    def test_corrupt_object_blocks_cutover_and_export(self):
        self.promote()
        key = blobs.object_key(storage.get_entry('resources/试题.pdf').digest)
        self.bucket.data[key] = b'corrupt!'
        with override_settings(FILE_STORAGE_MODE='r2'):
            with self.assertRaises(CommandError):
                self.command('verify', '--full')
            with self.assertRaises(CommandError):
                self.command('export', '--frozen', '--target', str(self.root / 'export'))
        self.assertFalse((self.root / 'export').exists())

    def test_scan_rejects_aliases_and_case_collisions(self):
        (self.resources / 'README.md').touch()
        with self.assertRaises(CommandError):
            self.command('scan')
        (self.resources / 'README.md').unlink()
        (self.resources / 'link').symlink_to(self.media)
        with self.assertRaises(CommandError):
            self.command('sync')

    @override_settings(FILE_STORAGE_MODE='r2')
    def test_permissions_ranges_cache_index_and_restore_without_disk(self):
        self.promote()
        self.resources.rename(self.root / 'unused')
        self.assertEqual(browse_resource('/')['readme'], '# Readme')
        entries = read_resource_directory_cache()['entries']
        self.assertEqual({row['path'] for row in entries}, {'/', '/空目录', '/试题.pdf'})
        response = self.get(HTTP_RANGE='bytes=2-4')
        self.assertEqual(response.status_code, 206)
        self.assertEqual(b''.join(response.streaming_content), b'igi')
        self.assertEqual(response['Content-Range'], 'bytes 2-4/8')
        self.assertNotIn('X-Accel-Redirect', response)
        self.assertEqual(self.get(HTTP_IF_NONE_MATCH=response['ETag']).status_code, 304)
        self.assertEqual(self.get(HTTP_RANGE='bytes=8-').status_code, 416)
        ResourceAccessRule.objects.create(path='/试题.pdf', mode='admin')
        self.assertEqual(self.get().status_code, 404)
        output = self.root / 'reverse'
        self.command('export', '--frozen', '--target', str(output))
        self.assertEqual((output / 'resources/.hidden').read_bytes(), b'original')
        self.assertTrue((output / 'resources/空目录').is_dir())
        with self.assertRaises(CommandError):
            self.command('export', '--frozen', '--target', str(output))

    @override_settings(FILE_STORAGE_MODE='r2')
    def test_media_publish_retry_and_move_reuse_blob(self):
        self.promote()
        backend = storage.MediaStorage()
        name = backend.save('resource_uploads/new.pdf', ContentFile(b'body'))
        with backend.open(name) as handle:
            self.assertEqual(handle.read(), b'body')
        file = SimpleNamespace(
            file=SimpleNamespace(name=name),
            relative_path='new.pdf',
            published_path='',
            size=4,
            content_hash='',
            save=Mock(),
        )
        upload = SimpleNamespace(target_path='/新目录', files=Mock())
        upload.files.all.return_value = [file]
        publish_resource_upload(upload)
        publish_resource_upload(upload)
        backend.delete(name)
        src = storage.CatalogPath('resources/新目录/new.pdf')
        src.move(storage.CatalogPath('resources/moved.pdf'))
        with storage.CatalogPath('resources/moved.pdf').open('rb') as stream:
            self.assertEqual(stream.read(), b'body')
        self.assertFalse(src.exists())
        self.assertEqual(self.bucket.writes, 3)
        self.assertEqual(file.content_hash, hashlib.sha256(b'body').hexdigest())

    @override_settings(FILE_STORAGE_MODE='r2')
    def test_archive_reads_the_exact_version(self):
        self.promote()
        req = SimpleNamespace(
            user=AnonymousUser(),
            nwu_browser_id='browser-test',
            headers={},
            META={'REMOTE_ADDR': '192.0.2.2'},
        )
        receipt = resource_archives.submit(req, ['/试题.pdf'], uuid.uuid4())[0]
        self.assertTrue(resource_archives.process_one())
        receipt.refresh_from_db()
        self.assertEqual(receipt.archive.status, 'ready', receipt.archive.message)
        with zipfile.ZipFile(resource_archives.archive_path(receipt.archive)) as archive:
            self.assertEqual(archive.read('试题.pdf'), b'original')

    @override_settings(
        FILE_STORAGE_MODE='r2',
        DOWNLOAD_NODES={key: (key + '.example.com', key * 32) for key in ['hk', 'us', 'origin']},
        DOWNLOAD_TRUSTED_PROXIES=['127.0.0.1/32'],
    )
    def test_automatic_route_binds_version_and_node_and_rechecks_access(self):
        self.promote()
        networks = self.root / 'cidr'
        networks.write_text('192.0.2.0/24\n2001:db8::/32')
        with override_settings(DOWNLOAD_CN_NETWORKS=str(networks), DOWNLOAD_US_MIN_BYTES=9):
            response = self.get(HTTP_X_REAL_IP='192.0.2.1')
            location = urlsplit(response['Location'])
            self.assertEqual(location.hostname, 'hk.example.com')
            self.assertEqual(response.status_code, 307)
            self.assertNotIn('X-Amz', response['Location'])
            self.assertIn(
                'origin.example.com',
                self.get(REMOTE_ADDR='198.51.100.2', HTTP_X_REAL_IP='192.0.2.1')['Location'],
            )
            chain = {'HTTP_X_REAL_IP': '10.0.0.1', 'HTTP_X_FORWARDED_FOR': '192.0.2.1, 10.0.0.1'}
            self.assertIn('origin.example.com', self.get(**chain)['Location'])
            with override_settings(DOWNLOAD_TRUSTED_PROXIES=['127.0.0.1/32', '10.0.0.1/32']):
                self.assertIn('hk.example.com', self.get(**chain)['Location'])
            with override_settings(DOWNLOAD_US_MIN_BYTES=8):
                self.assertIn('us.example.com', self.get(HTTP_X_REAL_IP='2001:db8::1')['Location'])
                req = APIRequestFactory().get('/', HTTP_X_REAL_IP='192.0.2.1')
                self.assertEqual(delivery.choose_node(req, 8, True), 'hk')
            ticket = parse_qs(location.query)['t'][0]

            def redeem(node):
                req = APIRequestFactory().post(
                    '/',
                    ticket,
                    content_type='text/plain',
                    HTTP_X_TRANSFER_NODE=node,
                    HTTP_X_TRANSFER_METHOD='GET',
                    HTTP_AUTHORIZATION='Bearer ' + node * 32,
                )
                return delivery.redeem(req)

            self.assertEqual(redeem('us').status_code, 403)
            grant = json.loads(redeem('hk').content)
            self.assertIn('url', grant)
            self.assertEqual(grant['size'], len(b'original'))
            rule = ResourceAccessRule.objects.create(path='/试题.pdf', mode='admin')
            self.assertEqual(redeem('hk').status_code, 403)
            rule.delete()
            StorageEntry.objects.filter(name='resources/试题.pdf').update(modified_ns=1)
            self.assertEqual(redeem('hk').status_code, 403)
