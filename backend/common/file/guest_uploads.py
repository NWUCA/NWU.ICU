"""Reserve a private batch directory before Django parses multipart file bytes."""
import errno
import logging
import re
import shutil
import time
from pathlib import Path
from uuid import uuid4

from django.conf import settings
from django.core.files.uploadedfile import UploadedFile
from django.core.files.uploadhandler import FileUploadHandler
from django.db import connection
from django.utils.crypto import salted_hmac
from rest_framework.exceptions import APIException

from utils.authentication import CSRFSafeSessionAuthentication
from utils.throttle import CaptchaRequired, browser_identity, consume_captcha_proof

from .models import ResourceUploadFile

logger = logging.getLogger(__name__)
MAX_BATCH = 100 * 1024**2
BATCH_NAME = re.compile(r'[a-f0-9]{32}-([0-9]{1,10})')
FILE_NAME = re.compile(r'[a-f0-9]{32}')
FULL = '匿名投稿空间不足，请注册或登录后使用个人额度。'


class GuestUploadError(APIException):
    field = 'quota'

    def __init__(self, message=FULL, code='guest_upload_full', status=413):
        self.status_code = status
        self.err_code = code
        super().__init__(message)


def owner_key(request):
    identity = browser_identity(request)
    if identity == 'missing-browser-id':
        raise GuestUploadError('请启用 Cookie 后重试。', 'guest_cookie_required', 400)
    return salted_hmac('resource-guest-upload', identity, algorithm='sha256').hexdigest()


def lock_owner(key):
    # Serialize retries, including a first submission which has no row to lock yet.
    with connection.cursor() as cursor:
        cursor.execute('SELECT pg_advisory_xact_lock(%s)', [int(key[:15], 16)])


def root():
    path = Path(settings.GUEST_UPLOAD_ROOT)
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    return path


def quota():
    limit = settings.GUEST_UPLOAD_MAX_BYTES
    try:
        base = root()
        # Directory names reserve the entire declared payload, including active
        # transfers and files whose deletion failed. No separate temp copy.
        used = in_flight = 0
        for path in base.iterdir():
            match = BATCH_NAME.fullmatch(path.name)
            if match:
                size = int(match[1])
                used += size
                # The free-space reading does not include bytes still in transit.
                if (path / '.receiving').is_file():
                    in_flight += size
        available = shutil.disk_usage(base).free - settings.GUEST_UPLOAD_MIN_FREE_BYTES - in_flight
    except OSError:
        logger.exception('Guest upload volume unavailable')
        used, available = 0, 0
    return {'limit': limit, 'used': used, 'remaining': max(0, min(limit - used, available))}


def reserve(size):
    import fcntl

    base = root()
    with (base / '.admission').open('a') as gate:
        fcntl.flock(gate, fcntl.LOCK_EX)
        if size > quota()['remaining']:
            raise GuestUploadError()
        path = base / f'{uuid4().hex}-{size}'
        path.mkdir(mode=0o700)
        try:
            (path / '.receiving').touch(exist_ok=False)
        except OSError:
            path.rmdir()
            raise
        return path


def guest_path(key):
    batch, _, name = key.partition('/')
    if not BATCH_NAME.fullmatch(batch) or not FILE_NAME.fullmatch(name):
        raise ValueError('Invalid guest file path')
    return root() / batch / name


def remove_guest_file(key):
    path = guest_path(key)
    path.unlink(missing_ok=True)
    try:
        path.parent.rmdir()
    except OSError as exc:
        if exc.errno not in (errno.ENOTEMPTY, errno.ENOENT):
            raise


def clean_abandoned_batches():
    # A killed web worker cannot run its finally block. Only collect our own
    # old, unreferenced batches, well beyond the upload timeout.
    for path in root().iterdir():
        if not BATCH_NAME.fullmatch(path.name) or path.is_symlink() or not path.is_dir():
            continue
        if time.time() - path.stat().st_mtime < 86400:
            continue
        if ResourceUploadFile.objects.filter(staging_key__startswith=path.name + '/').exists():
            continue
        for child in path.iterdir():
            if child.name == '.receiving' or FILE_NAME.fullmatch(child.name):
                child.unlink(missing_ok=True)
        path.rmdir()


class GuestBatch(FileUploadHandler):
    """Write directly to the reserved volume. Never use Django's default /tmp handler."""

    def __init__(self, request, size):
        super().__init__(request)
        self.size = size
        self.received = 0
        self.streams = []
        self.keep = False
        self.path = reserve(size)

    def new_file(self, *args, **kwargs):
        super().new_file(*args, **kwargs)
        if self.field_name != 'files' or len(self.streams) >= 20:
            raise GuestUploadError('每次最多上传 20 个文件。', 'guest_invalid_files', 400)
        self.file = (self.path / uuid4().hex).open('xb+')
        self.streams.append(self.file)

    def receive_data_chunk(self, raw_data, start):
        self.received += len(raw_data)
        if self.received > self.size:
            raise GuestUploadError('文件大小超出预留空间。', 'guest_size_mismatch')
        self.file.write(raw_data)

    def file_complete(self, file_size):
        self.file.seek(0)
        return UploadedFile(self.file, self.file_name, self.content_type, file_size)

    def close(self):
        for stream in self.streams:
            stream.close()
        (self.path / '.receiving').unlink(missing_ok=True)
        if not self.keep:
            for stream in self.streams:
                Path(stream.name).unlink(missing_ok=True)
            self.path.rmdir()


class UploadAuthentication(CSRFSafeSessionAuthentication):
    def authenticate(self, request):
        # SessionAuthentication's CSRF check can read request.POST. Install the
        # bounded upload handler before that happens, even on an invalid CSRF.
        raw = request._request
        if raw.method == 'POST' and raw.user.is_authenticated and 'X-Upload-Bytes' in raw.headers:
            raise GuestUploadError('登录状态已变化，请确认身份后重新提交。', 'upload_session_changed', 409)
        if raw.method == 'POST' and not raw.user.is_authenticated:
            if 'X-Upload-Bytes' not in raw.headers:
                raise GuestUploadError('请刷新上传额度后重新提交。', 'upload_session_changed', 409)
            try:
                size = int(raw.headers.get('X-Upload-Bytes', ''))
                length = int(raw.META.get('CONTENT_LENGTH') or 0)
            except ValueError:
                size = length = 0
            if not 0 < size <= MAX_BATCH or not size <= length <= size + 1024**2:
                raise GuestUploadError('匿名投稿每次最多 100 MiB，请注册或登录后继续。', 'guest_batch_limit')
            if raw.content_type != 'multipart/form-data':
                raise GuestUploadError('请选择要上传的文件。', 'guest_invalid_files', 400)
            if not consume_captcha_proof(raw, 'guest_upload'):
                raise CaptchaRequired('guest_upload')
            try:
                raw.guest_batch = GuestBatch(raw, size)
            except OSError as exc:
                logger.exception('Could not reserve guest upload space')
                raise GuestUploadError() from exc
            raw.upload_handlers = [raw.guest_batch]
        return super().authenticate(request)
