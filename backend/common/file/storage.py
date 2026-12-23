"""The database owns the namespace. A catalog path is never a local filesystem path."""

import hashlib
import posixpath
import shutil
import time
import uuid
from contextlib import closing
from pathlib import PurePosixPath
from tempfile import SpooledTemporaryFile
from types import SimpleNamespace

from django.conf import settings
from django.core.files import File
from django.core.files.storage import FileSystemStorage
from django.db import IntegrityError, transaction
from rest_framework.exceptions import APIException

from common.models import StorageChange, StorageEntry, StorageState

from . import blobs, page_assets
from .models import image_path


def primary():
    return settings.FILE_STORAGE_MODE == 'r2'


def require_primary():
    if not primary() or not StorageState.objects.filter(pk=1, authority='r2').exists():
        raise OSError('R2 catalog is not active. Check the storage cutover.')


def changing(name):
    if name.startswith('resources/'):
        # The revision and mutation commit together. A rolled-back revision is never reused.
        if not StorageState.objects.filter(pk=1, authority='r2').update(revision=uuid.uuid4()):
            raise OSError('Inactive R2 catalog')
    else:
        require_primary()


def token(name):
    return hashlib.sha256(name.encode()).hexdigest()


def validate(name):
    parts = name.split('/')
    if parts[0] not in {'resources', 'media'} or any(
        p in ('', '.', '..') or '\\' in p or '\x00' in p for p in parts
    ):
        raise ValueError('Invalid catalog path')
    return name


def identity(name):
    return dict(name=validate(name), token=token(name), parent=token(posixpath.dirname(name)))


def fingerprint(stat):
    return ':'.join(
        str(n) for n in (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns)
    )


def changed(name):
    if settings.FILE_STORAGE_MODE == 'mirror':
        StorageChange.objects.update_or_create(
            token=token(name), defaults={'name': validate(name), 'generation': uuid.uuid4()}
        )


def trial_entry(path, stat):
    prefix = settings.R2_TRIAL_PATH.rstrip('/') or '/'
    if settings.FILE_STORAGE_MODE != 'mirror' or not settings.R2_TRIAL_PATH:
        return None
    if prefix != '/' and path != prefix and not path.startswith(prefix + '/'):
        return None
    return StorageEntry.objects.filter(
        token=token('resources' + path), source=fingerprint(stat), directory=False
    ).first()


def insert(name, *, digest='', size=0, directory=False, exist_ok=False, local_only=False, page=None):
    parent = posixpath.dirname(name)
    if parent and not StorageEntry.objects.filter(token=token(parent), directory=True).exists():
        raise FileNotFoundError(parent)
    try:
        with transaction.atomic():
            changing(name)
            if directory and exist_ok:
                item, _ = StorageEntry.objects.get_or_create(
                    **identity(name),
                    defaults=dict(directory=True, size=0, digest='', modified_ns=time.time_ns()),
                )
                if not item.directory:
                    raise FileExistsError(name)
                return item
            entry = StorageEntry.objects.create(
                **identity(name),
                directory=directory,
                size=size,
                digest=digest,
                modified_ns=time.time_ns(),
                local_only=local_only,
            )
            if page is not None:
                page_assets.replace(entry, page)
            return entry
    except IntegrityError as error:
        raise FileExistsError(name) from error


def get_entry(name):
    if primary():
        require_primary()
    try:
        return StorageEntry.objects.get(pk=token(validate(name)), name=name)
    except StorageEntry.DoesNotExist as error:
        raise FileNotFoundError(name) from error


class CatalogPath:
    """Subset of the resource path API shared by listings, publishing, trash and ZIP."""

    def __init__(self, key='resources', entry=None):
        self.key = validate(key)
        self._entry = entry
        self.path = PurePosixPath(key)
        self.name = self.path.name
        self.stem = self.path.stem
        self.suffix = self.path.suffix

    def __str__(self):
        return 'catalog://' + self.key

    def __truediv__(self, part):
        if '/' in part:
            raise ValueError('Expected one component')
        return CatalogPath(self.key + '/' + part)

    @property
    def parent(self):
        return CatalogPath(str(self.path.parent))

    def relative_to(self, root):
        return self.path.relative_to(root.path)

    @property
    def entry(self):
        if self._entry is None:
            self._entry = get_entry(self.key)
        return self._entry

    def resolve(self, strict=False):
        if strict and not self.exists():
            raise FileNotFoundError(self.key)
        return self

    def exists(self):
        try:
            return bool(self.entry)
        except FileNotFoundError:
            return False

    def is_symlink(self):
        return False

    def is_dir(self):
        return self.exists() and self.entry.directory

    def is_file(self):
        return self.exists() and not self.entry.directory

    def iterdir(self):
        for item in StorageEntry.objects.filter(parent=token(self.key)):
            yield CatalogPath(item.name, item)

    def glob(self, pattern):
        return (p for p in self.iterdir() if p.path.match(pattern))

    def stat(self):
        item = self.entry
        # A version must survive a restore and distinguish a same-size replacement.
        return SimpleNamespace(
            st_size=item.size,
            st_mtime_ns=item.modified_ns,
            st_mtime=item.modified_ns / 1e9,
            st_dev=-1,
            st_ino=int(item.digest or item.token, 16),
        )

    def open(self, mode):
        if mode != 'rb' or not self.is_file():
            raise FileNotFoundError(self.key)
        if self.entry.local_only:
            return open_local_image(self.entry)
        return closing(blobs.read_blob(self.entry.digest, self.entry.size))

    def read_text(self, encoding):
        with self.open('rb') as stream:
            return stream.read().decode(encoding)

    def mkdir(self, exist_ok=False):
        if self.exists():
            if exist_ok and self.is_dir():
                return
            raise FileExistsError(self.key)
        self._entry = insert(self.key, directory=True, exist_ok=exist_ok)

    def write_new(self, stream):
        digest, size = blobs.checksum(stream)
        blobs.store_blob(stream, digest, size)
        page = page_assets.prepare(self.key, size, stream)
        self._entry = insert(self.key, digest=digest, size=size, page=page)

    def publish(self, source):
        page = page_assets.from_blob(self.key, source.digest, source.size)
        self._entry = insert(self.key, digest=source.digest, size=source.size, page=page)

    def move(self, target):
        current = self.entry
        try:
            with transaction.atomic():
                changing(self.key)
                original = (
                    StorageEntry.objects.select_for_update()
                    .filter(
                        pk=current.pk,
                        directory=False,
                        digest=current.digest,
                        modified_ns=current.modified_ns,
                    )
                    .first()
                )
                if original is None:
                    raise FileNotFoundError(self.key)
                moved = StorageEntry.objects.create(
                    **identity(target.key),
                    directory=False,
                    digest=current.digest,
                    size=current.size,
                    modified_ns=current.modified_ns,
                )
                page_assets.move(original, moved)
                original.delete()
        except IntegrityError as error:
            raise FileExistsError(target.key) from error
        self._entry = target._entry = None

    @transaction.atomic
    def unlink(self, missing_ok=False):
        if missing_ok and not self.exists():
            return
        current = self.entry
        changing(self.key)
        count, _ = StorageEntry.objects.filter(
            pk=current.pk, directory=False, digest=current.digest, modified_ns=current.modified_ns
        ).delete()
        self._entry = None
        if not count and not missing_ok:
            raise FileNotFoundError(self.key)

    @transaction.atomic
    def rmdir(self):
        changing(self.key)
        if any(self.iterdir()):
            raise OSError('Not empty')
        StorageEntry.objects.filter(pk=token(self.key), directory=True).delete()
        self._entry = None


def local_image(name):
    return (
        name.startswith('media/')
        and not name.startswith('media/resource_uploads/')
        and image_path(name[6:])
    )


def open_local_image(entry):
    if not entry.local_only or not entry.name.startswith('media/'):
        raise FileNotFoundError(entry.name)
    return FileSystemStorage().open(entry.name.removeprefix('media/'), 'rb')


class MediaFull(APIException):
    status_code = 507
    default_detail = '图片存储空间不足，请稍后重试。'
    field = 'file'
    err_code = 'image_storage_full'


class MediaStorage(FileSystemStorage):
    """Preserve FileField names and access-controlled Django download endpoints."""

    def path(self, name):
        if primary():
            if get_entry('media/' + name).local_only:
                return FileSystemStorage().path(name)
            raise NotImplementedError('Object storage has no local path')
        return super().path(name)

    def get_available_name(self, name, max_length=None):
        if primary():
            # The original name is stored on the upload record. Concurrent submissions
            # need independent keys even when their filenames and dates coincide.
            path = PurePosixPath(name)
            name = str(path.with_name(uuid.uuid4().hex + path.suffix))
        return super().get_available_name(name, max_length=max_length)

    def _save(self, name, content):
        key = validate('media/' + name)
        local = local_image(key)
        if (
            local
            and shutil.disk_usage(settings.MEDIA_ROOT).free
            < content.size + settings.MEDIA_MIN_FREE_BYTES
        ):
            raise MediaFull()
        if not primary():
            saved = super()._save(name, content)
            changed('media/' + saved)
            return saved
        require_primary()
        content.seek(0)
        digest, size = blobs.checksum(content)
        if local:
            content.seek(0)
            name = FileSystemStorage().save(name, content)
            key = validate('media/' + name)
        else:
            blobs.store_blob(content, digest, size)
        try:
            with transaction.atomic():
                for parent in reversed(PurePosixPath(key).parents):
                    if parent.parts:
                        CatalogPath(str(parent)).mkdir(exist_ok=True)
                insert(key, digest=digest, size=size, local_only=local)
        except Exception:
            if local:
                FileSystemStorage().delete(name)
            raise
        return name

    def _open(self, name, mode='rb'):
        if not primary():
            return super()._open(name, mode)
        if mode != 'rb':
            raise ValueError('Read-only file handle')
        entry = get_entry('media/' + name)
        if entry.local_only:
            return open_local_image(entry)
        # FileField consumers (images, hashing and deduplication) require seek().
        result = SpooledTemporaryFile(max_size=4 * blobs.CHUNK)
        try:
            with closing(blobs.read_blob(entry.digest, entry.size)) as stream:
                while chunk := stream.read(blobs.CHUNK):
                    result.write(chunk)
            result.seek(0)
            if blobs.checksum(result) != (entry.digest, entry.size):
                raise OSError('Media checksum mismatch')
            result.seek(0)
            return File(result, name=name)
        except Exception:
            result.close()
            raise

    def exists(self, name):
        if not primary():
            return super().exists(name)
        return StorageEntry.objects.filter(pk=token(validate('media/' + name))).exists()

    def size(self, name):
        return get_entry('media/' + name).size if primary() else super().size(name)

    def delete(self, name):
        if primary():
            with transaction.atomic():
                path = CatalogPath('media/' + name)
                if path.exists() and path.entry.local_only:
                    transaction.on_commit(lambda: FileSystemStorage().delete(name))
                path.unlink(missing_ok=True)
        else:
            super().delete(name)
            changed('media/' + name)
