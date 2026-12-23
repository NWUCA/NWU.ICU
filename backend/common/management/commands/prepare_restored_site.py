"""Run on an isolated restored database before any workers are started."""

import json
import stat
import sys
import uuid

from django.core.management import call_command
from django.core.management.base import BaseCommand, CommandError
from django.db import transaction

from common.archive_models import ResourceArchive
from common.file import blobs, storage
from common.file.models import ResourceNotificationOutbox, ResourcePublishJob
from common.management.commands.storage_catalog import mounts, references, sync_lock, tree
from common.models import StorageState


def verify_mounted_files(manifest):
    expected = {
        path: value for path, value in manifest.items() if path.split('/')[0] in ('media', 'resources')
    }
    actual = {}
    for name, (path, info) in tree().items():
        if stat.S_ISDIR(info.st_mode):
            actual[name] = None
        else:
            with path.open('rb') as stream:
                digest, size = blobs.checksum(stream)
            actual[name] = [size, digest]
        if storage.fingerprint(info) != storage.fingerprint(path.lstat()):
            raise CommandError('Files changed while verifying the restore')
    if actual != expected:
        raise CommandError('Mounted directories differ from verified snapshot')
    for name, size, digest in references():
        item = actual.get(name)
        if not item or (size is not None and item[0] != size) or (digest and item[1] != digest):
            raise CommandError('Missing or invalid media reference')
    if StorageState.objects.filter(pk=1, authority='r2').exists():
        raise CommandError('Cannot restore R2 authority over local files')
    # A new host has new device/inode numbers. Only rebind after a byte-for-byte comparison.
    StorageState.objects.filter(pk=1, authority='local').update(mounts=mounts(), epoch=uuid.uuid4())


class Command(BaseCommand):
    help = 'Check stored files and invalidate non-portable ZIP tasks on a restored database'

    def add_arguments(self, parser):
        parser.add_argument('--invalidate-archives', action='store_true')
        parser.add_argument('--manifest-stdin', action='store_true')

    def handle(self, *args, **options):
        manifest = json.load(sys.stdin) if options['manifest_stdin'] else None
        if storage.primary():
            call_command('storage_catalog', 'verify', '--full')
        else:
            if not options['manifest_stdin']:
                raise CommandError('Supply the verified file manifest on stdin')
            with sync_lock():
                verify_mounted_files(manifest)
        call_command('reindex_resources')
        archives = ResourceArchive.objects.filter(
            status__in=('ready', 'running', 'queued', 'cancelling')
        )
        self.stdout.write(f'Non-portable ZIP tasks: {archives.count()}')
        for model in (ResourcePublishJob, ResourceNotificationOutbox):
            waiting = model.objects.filter(status__in=('pending', 'retry', 'processing')).count()
            self.stdout.write(f'{model.__name__} awaiting review: {waiting}')
        if options['invalidate_archives']:
            with transaction.atomic():
                archives.update(
                    status='expired', reserved_bytes=0, zip_bytes=0, message='主机已恢复，请重新打包。'
                )
