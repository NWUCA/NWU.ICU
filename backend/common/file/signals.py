import hashlib

from django.conf import settings
from django.db import connection
from django.db.models.signals import pre_save
from django.dispatch import receiver

from common.file import storage
from common.file.file_dedup import lock_file_hash
from common.file.images import compress_image_with_resize
from common.file.models import UploadedFile, image_path


def get_max_file_size(file_type):
    return settings.FILE_UPLOAD_SIZE_LIMIT.get(file_type, 25 * 1024 * 1024)


def calculate_file_hash(file, chunk_size=8192):
    hasher = hashlib.new('sha256')
    while chunk := file.read(chunk_size):
        hasher.update(chunk)
    return hasher.hexdigest()


def compare_file_hash(file_hash, local_image):
    uploaded_files = UploadedFile.objects.filter(file_hash=file_hash).order_by('uploaded_at')
    if connection.in_atomic_block:
        uploaded_files = uploaded_files.select_for_update()
    if settings.FILE_STORAGE_MODE == 'local':
        return uploaded_files.first()
    for existing in uploaded_files:
        if storage.primary():
            try:
                existing_local = storage.get_entry('media/' + existing.file.name).local_only
            except FileNotFoundError:
                continue
        else:
            existing_local = existing.file_type in {'avatar', 'img'} or image_path(existing.file.name)
        if existing_local == local_image:
            return existing
    return None


@receiver(pre_save, sender=UploadedFile)
def file_handler(sender, instance: UploadedFile, **kwargs):
    if hasattr(instance, '_processed'):
        return
    file_type = instance.file_type
    if file_type in {'avatar', 'img'} and instance.file_size > get_max_file_size(file_type):
        instance.file = compress_image_with_resize(
            instance.file,
            get_max_file_size(file_type),
            max_side=settings.AVATAR_MAX_SIDE if file_type == 'avatar' else None,
        )
        instance.file_name = instance.file.name
        instance.file_size = instance.file.size
    file_hash = calculate_file_hash(instance.file)
    instance.file.seek(0)
    instance.file_hash = file_hash
    lock_file_hash(file_hash)
    exist_file = compare_file_hash(
        file_hash, file_type in {'avatar', 'img'} or image_path(instance.file.name)
    )
    if exist_file is not None:
        instance.file = exist_file.file
        instance.file_size = exist_file.file_size
    instance._processed = True
