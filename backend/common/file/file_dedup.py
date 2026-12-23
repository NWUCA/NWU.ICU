from django.db import connection

from .models import UploadedFile
from .references import file_lifecycle


def lock_file_hash(file_hash):
    """Serialize deduplication and last-reference cleanup for one content hash."""
    if not file_hash or connection.vendor != 'postgresql' or not connection.in_atomic_block:
        return
    lock_key = int(file_hash[:16], 16)
    if lock_key >= 2**63:
        lock_key -= 2**64
    with connection.cursor() as cursor:
        cursor.execute('SELECT pg_advisory_xact_lock(%s)', [lock_key])


def delete_storage_file_if_unreferenced(file_hash, file_name, storage):
    if not file_name:
        return
    with file_lifecycle():
        lock_file_hash(file_hash)
        # Identical bytes can have independent local image and remote attachment names.
        references = UploadedFile.objects.select_for_update().filter(file=file_name)
        if references.exists():
            return
        storage.delete(file_name)
