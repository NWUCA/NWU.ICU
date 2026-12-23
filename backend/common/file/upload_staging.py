"""Private review sources, distinct from the immutable published catalog."""
import logging
import re
from contextlib import closing, contextmanager
from pathlib import Path
from tempfile import SpooledTemporaryFile
from uuid import uuid4

from django.conf import settings
from django.core.files import File
from rest_framework.exceptions import APIException

from . import blobs, guest_uploads
from .models import ResourceUploadFile

logger = logging.getLogger(__name__)
PREFIX = 'pending/v1/'


class StagingUnavailable(APIException):
    status_code = 503
    field = 'files'
    err_code = 'upload_storage_unavailable'
    default_detail = '投稿暂存服务暂时不可用，请稍后重试。'


def upload_client():
    if not settings.R2_UPLOAD_BUCKET or settings.R2_UPLOAD_BUCKET == settings.R2_BUCKET:
        raise OSError('A separate private upload bucket is required')
    if settings.R2_UPLOAD_ACCESS_KEY_ID:
        return blobs._client(
            settings.R2_ACCOUNT_ID,
            settings.R2_UPLOAD_ACCESS_KEY_ID,
            settings.R2_UPLOAD_SECRET_ACCESS_KEY,
        )
    return blobs.client()


def coordinates(key):
    if not re.fullmatch(PREFIX + '[0-9a-f]{32}', key):
        raise ValueError('Invalid pending upload key')
    return {'Bucket': settings.R2_UPLOAD_BUCKET, 'Key': key}


def open_source(item):
    key = item.staging_key
    if not key.startswith(PREFIX):
        stream = guest_uploads.guest_path(key).open('rb')
    else:
        stream = SpooledTemporaryFile(max_size=4 * blobs.CHUNK)
        try:
            with blobs.storage_errors():
                obj = upload_client().get_object(**coordinates(key))
                with closing(obj['Body']) as source:
                    if obj['ContentLength'] != item.size:
                        raise OSError('Unexpected staged file length')
                    while chunk := source.read(blobs.CHUNK):
                        stream.write(chunk)
            stream.seek(0)
        except Exception:
            stream.close()
            raise
    try:
        if blobs.checksum(stream) != (item.content_hash, item.size):
            raise OSError('Staged file checksum mismatch')
        stream.seek(0)
        return File(stream, name=item.original_name)
    except Exception:
        stream.close()
        raise


def delete_source(item):
    key = item.staging_key
    if not key:
        if item.file:
            item.file.storage.delete(item.file.name)
    elif key.startswith(PREFIX):
        with blobs.storage_errors():
            upload_client().delete_object(**coordinates(key))
    else:
        guest_uploads.remove_guest_file(key)


@contextmanager
def pending_writes():
    """Remove only newly written, random R2 keys if the database write rolls back."""
    created = []
    try:
        yield created
    except Exception:
        for item in created:
            try:
                delete_source(item)
            except Exception:
                logger.exception('Could not remove an interrupted pending upload')
        raise


def save_files(upload_request, files, paths, writes):
    items = []
    for source, path in zip(files, paths, strict=True):
        item = ResourceUploadFile(
            upload_request=upload_request,
            original_name=source.name,
            relative_path=path,
            size=source.size,
        )
        if upload_request.uploaded_by_id is None:
            item.staging_key = Path(source.file.name).relative_to(guest_uploads.root()).as_posix()
            guest_uploads.guest_path(item.staging_key)
            source.seek(0)
            item.content_hash, item.size = blobs.checksum(source)
        elif settings.FILE_STORAGE_MODE in {'mirror', 'r2'}:
            item.staging_key = PREFIX + uuid4().hex
            source.seek(0)
            item.content_hash, item.size = blobs.checksum(source)
            source.seek(0)
            try:
                with blobs.storage_errors():
                    upload_client().put_object(
                        **coordinates(item.staging_key),
                        Body=source,
                        ContentLength=item.size,
                        IfNoneMatch='*',
                    )
                writes.append(item)
            except OSError as exc:
                logger.exception('Private upload bucket write failed')
                raise StagingUnavailable() from exc
        else:
            item.file = source
        items.append(item)
    ResourceUploadFile.objects.bulk_create(items)
