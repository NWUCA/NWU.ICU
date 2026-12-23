import hashlib
import logging
import os
import posixpath
import shutil
from datetime import datetime, timezone
from pathlib import Path

from django.conf import settings
from django.db import transaction

from common.file import storage, upload_staging
from common.file.resource_directories import add_resource_file_entries
from common.file.resource_paths import (
    normalize_visible_path,
    resource_storage_path,
    upload_file_path,
)
from utils.utils import format_file_size

logger = logging.getLogger(__name__)


class ResourcePublishError(Exception):
    pass


def _sha256_file(file_path):
    if isinstance(file_path, storage.CatalogPath):
        return file_path.entry.digest
    digest = hashlib.sha256()
    with file_path.open('rb') as source:
        while chunk := source.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def _get_storage_root():
    if storage.primary():
        return storage.CatalogPath().resolve(strict=True)
    configured_root = getattr(settings, 'RESOURCE_STORAGE_ROOT', None)
    if not configured_root:
        raise ResourcePublishError('尚未配置 RESOURCE_STORAGE_ROOT')
    try:
        storage_root = Path(configured_root).resolve(strict=True)
    except OSError as error:
        raise ResourcePublishError('资料存储根目录不存在或无法访问') from error
    if not storage_root.is_dir():
        raise ResourcePublishError('资料存储根路径不是目录')
    return storage_root


def _ensure_directory(storage_root, directory, created_directories):
    try:
        relative_directory = directory.relative_to(storage_root)
    except ValueError as error:
        raise ResourcePublishError('目标目录超出资料存储根目录') from error

    current_directory = storage_root
    for part in relative_directory.parts:
        current_directory = current_directory / part
        try:
            current_directory.mkdir()
            created_directories.append(current_directory)
        except FileExistsError:
            if not current_directory.is_dir():
                raise ResourcePublishError(f'目标路径不是目录：{current_directory}')

    try:
        resolved_directory = directory.resolve(strict=True)
        resolved_directory.relative_to(storage_root)
    except (OSError, ValueError) as error:
        raise ResourcePublishError('目标目录通过符号链接超出资料存储根目录') from error
    return resolved_directory


def _rollback(created_files, created_directories):
    for file_path in reversed(created_files):
        try:
            file_path.unlink(missing_ok=True)
        except OSError:
            pass
    for directory in reversed(created_directories):
        try:
            directory.rmdir()
        except OSError:
            pass


def publish_resource_upload(upload_request):
    """Publish a batch idempotently. Object references and task state commit together."""
    if storage.primary():
        with transaction.atomic():
            return _publish(upload_request)
    return _publish(upload_request)


def _publish(upload_request):
    storage_root = _get_storage_root()
    try:
        target_path = normalize_visible_path(upload_request.target_path)
    except ValueError as error:
        raise ResourcePublishError('投稿目标目录不合法') from error
    if target_path == '/':
        raise ResourcePublishError('禁止发布到资料根目录')

    upload_files = list(upload_request.files.all())
    if not upload_files:
        raise ResourcePublishError('投稿中没有可发布的文件')

    created_files = []
    created_directories = []
    published_entries = []
    published_directories = {target_path}
    try:
        # Check every requested destination before creating any visible file.
        destinations = []
        for upload_file in upload_files:
            try:
                virtual_path = upload_file_path(target_path, upload_file.relative_path)
                destination = resource_storage_path(storage_root, virtual_path)
            except ValueError as error:
                raise ResourcePublishError(f'投稿文件路径不合法：{upload_file.relative_path}') from error
            destinations.append((upload_file, virtual_path, destination))
            if destination.exists() or destination.is_symlink():
                if not (
                    getattr(upload_file, 'published_path', '') == virtual_path
                    and getattr(upload_file, 'content_hash', '')
                    and destination.is_file()
                    and _sha256_file(destination) == upload_file.content_hash
                ):
                    raise ResourcePublishError(f'目标文件已存在，未覆盖：{virtual_path}')
        for upload_file, virtual_path, destination in destinations:
            relative_path = upload_file.relative_path
            virtual_parent = posixpath.dirname(virtual_path) or '/'
            published_directories.add(virtual_parent)
            resolved_parent = _ensure_directory(
                storage_root,
                destination.parent,
                created_directories,
            )
            destination = resolved_parent / destination.name
            if destination.exists() or destination.is_symlink():
                if (
                    getattr(upload_file, 'published_path', '') == virtual_path
                    and getattr(upload_file, 'content_hash', '')
                    and destination.is_file()
                    and _sha256_file(destination) == upload_file.content_hash
                ):
                    stat_result = destination.stat()
                    if not getattr(upload_file, 'published_at', None):
                        upload_file.published_at = datetime.now(timezone.utc)
                        if hasattr(upload_file, 'save'):
                            upload_file.save(update_fields=('published_at',))
                else:
                    raise ResourcePublishError(f'目标文件已存在，未覆盖：{virtual_path}')
            elif storage.primary():
                if getattr(upload_file, 'staging_key', None):
                    with upload_file.open_source() as stream:
                        destination.write_new(stream)
                else:
                    # Pre-migration submissions already reference a permanent blob.
                    source = storage.get_entry('media/' + upload_file.file.name)
                    if (
                        source.directory
                        or source.size != upload_file.size
                        or (upload_file.content_hash and source.digest != upload_file.content_hash)
                    ):
                        raise ResourcePublishError(f'投稿文件校验失败：{relative_path}')
                    storage.blobs.verify_blob(source.digest, source.size, full=False)
                    destination.publish(source)
                created_files.append(destination)
                upload_file.content_hash = destination.entry.digest
                upload_file.published_path = virtual_path
                upload_file.published_at = datetime.now(timezone.utc)
                upload_file.save(update_fields=('content_hash', 'published_path', 'published_at'))
                stat_result = destination.stat()
            else:
                source_path = None
                if not getattr(upload_file, 'staging_key', None):
                    try:
                        source_path = Path(upload_file.file.path).resolve(strict=True)
                    except (OSError, ValueError) as error:
                        raise ResourcePublishError(f'投稿原文件不存在：{relative_path}') from error
                    if not source_path.is_file():
                        raise ResourcePublishError(f'投稿原路径不是文件：{relative_path}')
                temporary_destination = destination.with_name(
                    f'.{destination.name}.nwuicu-{getattr(upload_request, "pk", "upload")}.part'
                )
                if temporary_destination.exists() or temporary_destination.is_symlink():
                    temporary_destination.unlink()
                digest = hashlib.sha256()
                try:
                    stream = source_path.open('rb') if source_path else upload_file.open_source()
                    with stream as source, temporary_destination.open('xb') as output:
                        while chunk := source.read(1024 * 1024):
                            digest.update(chunk)
                            output.write(chunk)
                        output.flush()
                        os.fsync(output.fileno())
                    expected = (
                        upload_file.size if hasattr(upload_file, 'size') else source_path.stat().st_size
                    )
                    if temporary_destination.stat().st_size != expected:
                        raise ResourcePublishError(f'发布后的文件大小不匹配：{relative_path}')
                    if source_path:
                        shutil.copystat(source_path, temporary_destination, follow_symlinks=False)
                    # Persist the recovery marker before the visible rename.  A worker
                    # restarted after os.replace can then verify and reuse this file.
                    upload_file.content_hash = digest.hexdigest()
                    upload_file.published_path = virtual_path
                    if hasattr(upload_file, 'save'):
                        upload_file.save(update_fields=('content_hash', 'published_path'))
                    # A hard link publishes the completed file atomically and, unlike
                    # os.replace(), fails if another writer created the final path.
                    os.link(temporary_destination, destination)
                    temporary_destination.unlink()
                    created_files.append(destination)
                except FileExistsError as error:
                    raise ResourcePublishError(f'目标文件已存在，未覆盖：{virtual_path}') from error
                finally:
                    if temporary_destination.exists():
                        temporary_destination.unlink()
                upload_file.published_at = datetime.now(timezone.utc)
                if hasattr(upload_file, 'save'):
                    upload_file.save(update_fields=('content_hash', 'published_path', 'published_at'))
                stat_result = destination.stat()
            storage.changed('resources' + virtual_path)
            published_entries.append(
                {
                    'path': virtual_path,
                    'name': posixpath.basename(virtual_path),
                    'type': 'file',
                    'size': stat_result.st_size,
                    'size_display': format_file_size(stat_result.st_size),
                    'modified_at': datetime.fromtimestamp(
                        stat_result.st_mtime,
                        tz=timezone.utc,
                    ).isoformat(),
                }
            )

        add_resource_file_entries(
            published_entries,
            directory_paths=published_directories,
            storage_root=storage_root,
        )
    except Exception as error:
        _rollback(created_files, created_directories)
        if isinstance(error, ResourcePublishError):
            raise
        raise ResourcePublishError(f'发布失败：{error}') from error

    return published_entries


def delete_staging_file(upload_file):
    # The savepoint protects the cleanup loop from a failed save. Deleting a
    # private source is idempotent. A legacy deletion only unlinks the catalog.
    with transaction.atomic():
        if getattr(upload_file, 'staging_key', None):
            upload_staging.delete_source(upload_file)
            upload_file.staging_key = None
            upload_file.save(update_fields=('staging_key',))
            return
        upload_file.file.delete(save=False)
        upload_file.file = None
        if hasattr(upload_file, 'save'):
            upload_file.save(update_fields=('file',))


def delete_resource_upload_staging_files(upload_request):
    """Best-effort cleanup after publishing; never rolls back published files."""
    all_deleted = True
    for upload_file in upload_request.files.all():
        if not getattr(upload_file, 'staging_key', None) and not upload_file.file:
            continue
        try:
            delete_staging_file(upload_file)
        except Exception:
            all_deleted = False
            logger.exception(
                'Failed to delete staging file for resource upload file %s', upload_file.pk
            )
    return all_deleted
