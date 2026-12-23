"""Reconcile versions without ever deleting a blob or updating by an old event payload."""

import hashlib
import json
import os
import shutil
import stat
import sys
import tempfile
import uuid
from collections import defaultdict
from contextlib import closing, contextmanager
from pathlib import Path

from django.conf import settings
from django.core.management.base import BaseCommand, CommandError
from django.db import connection, transaction

from common.file import blobs, storage
from common.file.models import ResourceUploadFile, UploadedFile
from common.models import StorageChange, StorageEntry, StorageState


def roots():
    paths = {'resources': settings.RESOURCE_STORAGE_ROOT, 'media': settings.MEDIA_ROOT}
    if not all(paths.values()):
        raise CommandError('Both local roots are required')
    result = {}
    for name, path in paths.items():
        path = Path(path).absolute()
        if path.resolve(strict=True) != path or not path.is_dir() or path.parent == path:
            raise CommandError('Expected physical, dedicated roots')
        for other in result.values():
            if path.is_relative_to(other) or other.is_relative_to(path):
                raise CommandError('Overlapping roots')
        result[name] = path
    return result


def walk(name, path):
    info = path.lstat()
    if not (stat.S_ISDIR(info.st_mode) or stat.S_ISREG(info.st_mode)):
        raise CommandError(f'Unsupported link or special file: {name}')
    yield storage.validate(name), path, info
    if stat.S_ISDIR(info.st_mode):
        seen = set()
        for child in sorted(path.iterdir()):
            if child.name.casefold() in seen:
                raise CommandError(f'Case conflict: {child}')
            seen.add(child.name.casefold())
            yield from walk(name + '/' + child.name, child)


def tree():
    return {
        name: (path, info)
        for root, folder in roots().items()
        for name, path, info in walk(root, folder)
    }


@contextmanager
def sync_lock():
    # Session lock, without holding a transaction open while uploading a large tree.
    with connection.cursor() as cursor:
        cursor.execute('SELECT pg_try_advisory_lock(931650015)')
        if not cursor.fetchone()[0]:
            raise CommandError('A catalog operation is already running')
        try:
            yield
        finally:
            cursor.execute('SELECT pg_advisory_unlock(931650015)')


def mounts():
    result = {}
    for key, path in roots().items():
        info = path.stat()
        result[key] = [info.st_dev, info.st_ino]
    return result


def require_local(state):
    if state.authority != 'local':
        raise CommandError('R2 is authoritative. Export and adopt-local before syncing.')
    if state.mounts != mounts():
        raise CommandError('Local storage mount changed. Verify the restored tree before rebinding.')


def confirm_difference(state, differences, confirmation):
    if not differences:
        return
    encoded = json.dumps([str(state.epoch), differences], sort_keys=True).encode()
    expected = hashlib.sha256(encoded).hexdigest()
    if confirmation != expected:
        raise CommandError(
            f'Review all {len(differences)} differences before using --confirm {expected}: '
            + json.dumps(sorted(differences), ensure_ascii=False)
        )


@contextmanager
def stable_copy(path, info):
    stamp = storage.fingerprint(info)
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), 'rb') as source:
        with tempfile.TemporaryFile() as frozen:
            if storage.fingerprint(os.fstat(source.fileno())) != stamp:
                raise CommandError(f'Changed during open: {path}')
            digest = hashlib.sha256()
            while chunk := source.read(blobs.CHUNK):
                frozen.write(chunk)
                digest.update(chunk)
            if storage.fingerprint(os.fstat(source.fileno())) != stamp or frozen.tell() != info.st_size:
                raise CommandError(f'Changed during copy: {path}')
            frozen.seek(0)
            yield frozen, digest.hexdigest(), info.st_size


def synchronize(name, path, info, *, full=False):
    stamp = storage.fingerprint(info)
    old = StorageEntry.objects.filter(pk=storage.token(name)).first()
    if old and old.source == stamp and not full:
        return
    directory = stat.S_ISDIR(info.st_mode)
    digest, size = '', 0
    if not directory:
        with stable_copy(path, info) as (stream, digest, size):
            try:
                # A same-sized object may be the residue of an interrupted old import.
                blobs.verify_blob(digest, size)
            except FileNotFoundError:
                blobs.store_blob(stream, digest, size)
    if storage.fingerprint(path.lstat()) != stamp:
        raise CommandError(f'Changed during sync: {name}')
    fields = storage.identity(name)
    StorageEntry.objects.update_or_create(
        token=fields.pop('token'),
        defaults={
            **fields,
            'directory': directory,
            'size': size,
            'digest': digest,
            'modified_ns': info.st_mtime_ns,
            'source': stamp,
        },
    )


def reconcile(*, pending, frozen, full, confirmation):
    state, _ = StorageState.objects.get_or_create(pk=1, defaults={'mounts': mounts()})
    require_local(state)
    changes = {event.name: event for event in StorageChange.objects.all()}
    if pending and not changes:
        return
    local = tree()
    prior = {r.name: r for r in StorageEntry.objects.all()}
    stale = prior.keys() - local.keys()
    if not frozen:
        stale &= changes.keys()
    if stale:
        emptied = False
        for root in ('resources/', 'media/'):
            if any(n.startswith(root) for n in stale) and not any(n.startswith(root) for n in local):
                emptied = True
        unexpected = stale - changes.keys()
        if emptied or unexpected or len(stale) > 1 or any(prior[n].directory for n in stale):
            if not frozen:
                raise CommandError('Bulk removal requires a frozen reconciliation.')
            confirm_difference(state, {n: prior[n].source for n in stale}, confirmation)
    # Coalesced events are hints. Never apply an old move/delete without re-reading disk.
    wanted = set(local)
    if pending:
        wanted = {
            name
            for name in local
            if name in changes or any(event.startswith(name + '/') for event in changes)
        }
    for name in sorted(wanted):
        path, info = local[name]
        if (
            name not in changes
            and not StorageEntry.objects.filter(
                pk=storage.token(name), source=storage.fingerprint(info)
            ).exists()
        ):
            storage.changed(name)
            changes[name] = StorageChange.objects.get(pk=storage.token(name))
        synchronize(name, path, info, full=full)
        if event := changes.get(name):
            StorageChange.objects.filter(pk=event.pk, generation=event.generation).delete()
    with transaction.atomic():
        require_local(StorageState.objects.select_for_update().get(pk=1))
        for name in sorted(stale | (changes.keys() - local.keys()), reverse=True):
            group, _, tail = name.partition('/')
            path = roots()[group] / tail
            if path.exists() or path.is_symlink():
                raise CommandError(f'Path reappeared: {name}')
            if name in stale:
                StorageEntry.objects.filter(pk=storage.token(name)).delete()
            if event := changes.get(name):
                StorageChange.objects.filter(pk=event.pk, generation=event.generation).delete()


def references():
    for model, size_field, hash_field in (
        (UploadedFile, 'file_size', 'file_hash'),
        (ResourceUploadFile, 'size', 'content_hash'),
    ):
        files = model.objects.exclude(file='').values_list('file', size_field, hash_field)
        for name, size, digest in files.iterator():
            if name:
                yield 'media/' + name, size, digest


def report(*, full, local):
    rows = {r.name: r for r in StorageEntry.objects.all()}
    errors = defaultdict(list)
    remote = dict(blobs.list_blobs())
    checked = set()
    for name, size, digest in references():
        row = rows.get(name)
        if not row or row.directory:
            errors['missing_reference'].append(name)
        elif (size is not None and size != row.size) or (digest and digest != row.digest):
            errors['invalid_reference'].append(name)
    for root in ('media', 'resources'):
        if root not in rows or not rows[root].directory:
            errors['missing_directory'].append(root)
    for name, item in rows.items():
        parent, _, _ = name.rpartition('/')
        if (
            item.token != storage.token(storage.validate(name))
            or item.parent != storage.token(parent)
            or (parent and (parent not in rows or not rows[parent].directory))
        ):
            errors['invalid_path'].append(name)
        if item.directory:
            continue
        if item.digest in checked:
            if remote.get(item.digest) != item.size:
                errors['size'].append(name)
            continue
        checked.add(item.digest)
        if item.digest not in remote:
            errors['missing'].append(name)
        elif remote[item.digest] != item.size:
            errors['size'].append(name)
        elif full:
            try:
                blobs.verify_blob(item.digest, item.size)
            except OSError:
                errors['checksum'].append(name)
    if local:
        state = StorageState.objects.filter(pk=1).first()
        if not state:
            raise CommandError('Missing mirror state')
        require_local(state)
        files = tree()
        for name, (path, info) in files.items():
            row = rows.get(name)
            if not row or row.source != storage.fingerprint(info):
                errors['unsynchronized'].append(name)
            elif full and not row.directory:
                with path.open('rb') as source:
                    if blobs.checksum(source) != (row.digest, row.size):
                        errors['local_checksum'].append(name)
        if extra := sorted(rows.keys() - files.keys()):
            errors['stale'].extend(extra)
    if StorageChange.objects.exists():
        errors['pending'] = list(StorageChange.objects.values_list('name', flat=True))
    return {
        'entries': len(rows),
        'objects': len(checked),
        'errors': dict(errors),
        'unreferenced_retained': sorted(remote.keys() - checked),
    }


def compare_baseline(state, baseline, confirmation):
    if not baseline:
        raise CommandError('Supply the independent scan using --baseline -')
    stream = sys.stdin if baseline == '-' else Path(baseline).open(encoding='utf-8')
    original = {}
    try:
        for line in stream:
            item = json.loads(line)
            key = storage.validate(item['name'])
            if key in original:
                raise CommandError('Duplicate baseline path')
            original[key] = item['sha256']
            if key in state.mounts:
                if item['version'].split(':')[:2] != list(map(str, state.mounts[key])):
                    raise CommandError('Scan belongs to another mount')
    finally:
        if stream is not sys.stdin:
            stream.close()
    if not {'media', 'resources'} <= original.keys():
        raise CommandError('Incomplete baseline scan')
    current = dict(StorageEntry.objects.values_list('name', 'digest'))
    differences = {
        key: [original.get(key), current.get(key)]
        for key in original.keys() | current.keys()
        if original.get(key) != current.get(key)
    }
    if not any(name.startswith('resources/') and digest for name, digest in current.items()):
        differences['resources'] = 'no files'
    confirm_difference(state, differences, confirmation)


@transaction.atomic
def adopt_local():
    state = StorageState.objects.select_for_update().get(pk=1)
    if state.authority != 'r2' or StorageChange.objects.exists():
        raise CommandError('Expected an active R2 catalog without pending changes')
    files = tree()
    rows = {r.name: r for r in StorageEntry.objects.all()}
    if files.keys() != rows.keys():
        raise CommandError('Exported paths differ from catalog')
    for name, (path, info) in files.items():
        row = rows[name]
        if stat.S_ISDIR(info.st_mode) != row.directory:
            raise CommandError(f'Exported type mismatch: {name}')
        if not row.directory:
            with path.open('rb') as stream:
                if blobs.checksum(stream) != (row.digest, row.size):
                    raise CommandError(f'Exported checksum mismatch: {name}')
        row.source = storage.fingerprint(info)
        if row.source != storage.fingerprint(path.lstat()):
            raise CommandError('Export changed during verification')
    StorageEntry.objects.bulk_update(list(rows.values()), ['source'], batch_size=500)
    state.authority, state.mounts, state.epoch = 'local', mounts(), uuid.uuid4()
    state.save()


def export(target):
    if not target or not Path(target).is_absolute():
        raise CommandError('An absolute, new --target is required')
    root = Path(target)
    root.mkdir(mode=0o700)
    for row in StorageEntry.objects.order_by('name'):
        path = root / storage.validate(row.name)
        if row.directory:
            path.mkdir(mode=0o700)
        else:
            with closing(blobs.read_blob(row.digest, row.size)) as source, path.open('xb') as output:
                shutil.copyfileobj(source, output, blobs.CHUNK)
            with path.open('rb') as source:
                if blobs.checksum(source) != (row.digest, row.size):
                    raise CommandError(f'Failed to verify {row.name}')
            os.utime(path, ns=(row.modified_ns, row.modified_ns))


class Command(BaseCommand):
    help = 'Inventory, mirror, verify, or export permanent files without deleting remote objects'

    def add_arguments(self, parser):
        parser.add_argument(
            'action',
            choices=(
                'scan',
                'sync',
                'drain',
                'verify',
                'export',
                'check-objects',
                'promote',
                'adopt-local',
                'repair',
            ),
        )
        parser.add_argument('--full', action='store_true', help='Rehash local and remote bodies')
        parser.add_argument(
            '--frozen', action='store_true', help='Writes paused, reconcile absent paths'
        )
        parser.add_argument('--target')
        parser.add_argument('--baseline')
        parser.add_argument('--confirm')

    def handle(self, *args, **options):
        with sync_lock():
            try:
                self.execute_action(**options)
            except (OSError, ValueError, KeyError, StorageState.DoesNotExist) as error:
                raise CommandError(str(error)) from error

    def execute_action(self, action, full, frozen, target, baseline, confirm, **kwargs):
        if action == 'check-objects':
            if not storage.primary():
                raise CommandError('Requires r2')
            storage.require_primary()
            remote = dict(blobs.list_blobs())
            for digest, size in json.load(sys.stdin).items():
                if remote.get(digest) != size:
                    raise CommandError('Missing object or invalid snapshot size')
                if full:
                    blobs.verify_blob(digest, size)
            return
        if action == 'scan':
            for name, (path, info) in tree().items():
                digest = ''
                if stat.S_ISREG(info.st_mode):
                    with path.open('rb') as source:
                        digest = blobs.checksum(source)[0]
                self.stdout.write(
                    json.dumps(
                        {
                            'name': name,
                            'size': info.st_size,
                            'mode': stat.S_IMODE(info.st_mode),
                            'uid': info.st_uid,
                            'gid': info.st_gid,
                            'version': storage.fingerprint(info),
                            'sha256': digest,
                        },
                        ensure_ascii=False,
                    )
                )
            return
        if action in ('promote', 'adopt-local', 'repair') and not frozen:
            raise CommandError('Pause all writers and specify --frozen')
        if action in ('sync', 'drain', 'repair', 'promote'):
            if settings.FILE_STORAGE_MODE != 'mirror':
                raise CommandError('Only mirror mode can import local paths')
            if action in ('sync', 'drain'):
                reconcile(pending=action == 'drain', frozen=frozen, full=full, confirmation=confirm)
                return
            if action == 'repair':
                state = StorageState.objects.get(pk=1)
                require_local(state)
                files = tree()
                if target not in files or not stat.S_ISREG(files[target][1].st_mode):
                    raise CommandError('Specify an exact file in the local inventory')
                with stable_copy(*files[target]) as (stream, digest, size):
                    blobs.repair_blob(stream, digest, size)
                return
        if settings.FILE_STORAGE_MODE == 'local':
            raise CommandError('R2 not configured')
        if storage.primary():
            storage.require_primary()
        result = report(full=full or action in ('export', 'promote'), local=not storage.primary())
        self.stdout.write(json.dumps(result, ensure_ascii=False))
        if result['errors']:
            raise CommandError('Catalog verification failed')
        if action == 'promote':
            with transaction.atomic():
                state = StorageState.objects.select_for_update().get(pk=1)
                require_local(state)
                compare_baseline(state, baseline, confirm)
                if StorageChange.objects.exists():
                    raise CommandError('Pending changes during cutover')
                state.authority, state.epoch, state.revision = 'r2', uuid.uuid4(), uuid.uuid4()
                state.save()
        if action == 'adopt-local':
            if not storage.primary():
                raise CommandError('Adoption requires R2 mode with the new mounts')
            adopt_local()
        if action == 'export':
            if not frozen or not storage.primary():
                raise CommandError('Export requires r2 and --frozen')
            export(target)
