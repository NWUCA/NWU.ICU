"""Build browse-time representations on import or mutation. Readers never fetch a blob."""

import hashlib
import warnings
from contextlib import closing
from io import BytesIO
from pathlib import PurePosixPath
from tempfile import SpooledTemporaryFile

from django.conf import settings
from django.db import transaction
from django.db.models import Sum
from django.db.models.functions import Length
from PIL import Image, ImageOps

from common.models import StoragePage, StorageState

from . import blobs

README_LIMIT = 1024**2
IMAGE_SUFFIXES = {'.png', '.jpg', '.jpeg', '.gif', '.webp', '.avif'}
MAX_INPUT_PIXELS = 16_000_000
MAX_THUMBNAIL = 256 * 1024


def kind(name, size):
    if not name.startswith('resources/'):
        return ''
    path = PurePosixPath(name)
    if path.name.casefold() == 'readme.md' and size <= README_LIMIT:
        return 'readme'
    if path.parent.as_posix() == 'resources/.nwuicu-management' and path.suffix == '.json':
        return 'trash' if size <= README_LIMIT else ''
    if path.suffix.lower() in IMAGE_SUFFIXES and size <= 32 * 1024**2:
        return 'thumbnail'
    return ''


def thumbnail(stream):
    try:
        with warnings.catch_warnings():
            warnings.simplefilter('error', Image.DecompressionBombWarning)
            with Image.open(stream, formats=('JPEG', 'PNG', 'GIF', 'WEBP', 'AVIF')) as image:
                if image.width * image.height > MAX_INPUT_PIXELS:
                    return None
                image.thumbnail((1280, 1280))
                preview = ImageOps.exif_transpose(image)
                for width in (1280, 800):
                    preview.thumbnail((width, width))
                    output = BytesIO()
                    preview.save(output, 'WEBP', quality=78)
                    if output.tell() <= MAX_THUMBNAIL:
                        return output.getvalue()
    except (
        Image.DecompressionBombError,
        Image.DecompressionBombWarning,
        OSError,
        ValueError,
        SyntaxError,
        KeyError,
        OverflowError,
    ):
        # A missing decoder or bad image must not block access to the original.
        pass
    return None


def prepare(name, size, stream):
    role = kind(name, size)
    if not role:
        return None
    stream.seek(0)
    data = thumbnail(stream) if role == 'thumbnail' else stream.read(size + 1)
    return (role, data) if data is not None else None


@transaction.atomic
def replace(entry, prepared):
    StoragePage.objects.filter(entry=entry).delete()
    if prepared is None:
        return
    role, data = prepared
    if role == 'thumbnail':
        # Serialize admissions across the mirror, web and publishing workers.
        StorageState.objects.select_for_update().get(pk=1)
        used = StoragePage.objects.filter(kind=role).aggregate(total=Sum(Length('data')))['total']
        if (used or 0) + len(data) > settings.RESOURCE_THUMBNAIL_MAX_BYTES:
            return
    elif len(data) != entry.size or hashlib.sha256(data).hexdigest() != entry.digest:
        raise OSError('Page asset checksum mismatch')
    StoragePage.objects.create(entry=entry, digest=entry.digest, kind=role, data=data)


def read(entry, role):
    try:
        data = bytes(
            StoragePage.objects.values_list('data', flat=True).get(
                entry=entry, digest=entry.digest, kind=role
            )
        )
    except StoragePage.DoesNotExist as error:
        raise FileNotFoundError(entry.name) from error
    if role != 'thumbnail' and (
        len(data) != entry.size or hashlib.sha256(data).hexdigest() != entry.digest
    ):
        raise OSError('Page asset checksum mismatch')
    return data


def from_blob(name, digest, size):
    """Only for explicit imports, publication of legacy uploads and file management."""
    if not kind(name, size):
        return None
    with closing(blobs.read_blob(digest, size)) as source, SpooledTemporaryFile(
        max_size=blobs.CHUNK
    ) as stream:
        while chunk := source.read(blobs.CHUNK):
            stream.write(chunk)
        stream.seek(0)
        if blobs.checksum(stream) != (digest, size):
            raise OSError('Invalid source for page asset')
        return prepare(name, size, stream)


def move(entry, target):
    existing = StoragePage.objects.filter(entry=entry)
    role = kind(target.name, target.size)
    if target.name.startswith('resources/.nwuicu-management/') and target.name.endswith('.data'):
        existing.update(entry=target)
    elif role and not existing.filter(kind=role, digest=target.digest).update(entry=target):
        replace(target, from_blob(target.name, target.digest, target.size))
