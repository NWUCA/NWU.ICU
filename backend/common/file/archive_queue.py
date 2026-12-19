"""Lightweight archive rules shared with the probe before Django app startup."""
import uuid
from pathlib import Path

WAKE_CHANNEL = 'nwu_resource_archive'
MAINTENANCE_BATCH = 32


def stale_seconds(config):
    return config['timeout'] + 30


def retention_seconds(config):
    return max(config['history_ttl'], config['window'])


def archive_files(entries):
    for entry in entries:
        path = Path(entry.path)
        if path.suffix not in ('.part', '.zip') or not entry.is_file(follow_symlinks=False):
            continue
        try:
            archive_id = uuid.UUID(path.stem)
        except ValueError:
            continue
        yield path, archive_id
