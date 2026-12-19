"""Listen for ZIP work without loading the Django app registry or views."""
import logging
import os
import select
import signal
import subprocess
import sys
import threading
import time
from itertools import islice

import psycopg2
from django.conf import settings

from common.file.archive_queue import (
    MAINTENANCE_BATCH,
    WAKE_CHANNEL,
    archive_files,
    retention_seconds,
    stale_seconds,
)
from scripts.run_resource_worker import ROOT, connect

LOGGER = logging.getLogger('archive-worker')
COMMAND = [sys.executable, str(ROOT / 'manage.py'), 'process_resource_archives']
POLL_SECONDS = 5


def has_orphans(cursor, directory):
    """Bound the list of file IDs in memory. Only Django can lock and delete."""
    try:
        entries = os.scandir(directory)
    except FileNotFoundError:
        return False
    with entries:
        while batch := list(islice(entries, MAINTENANCE_BATCH)):
            ids = {str(pk) for _, pk in archive_files(batch)}
            if ids:
                cursor.execute(
                    'SELECT count(*) FROM common_resourcearchive WHERE id = ANY(%s::uuid[])',
                    [list(ids)],
                )
                if cursor.fetchone()[0] < len(ids):
                    return True
    return False


def maintenance_due(cursor, cfg):
    # These are only wake-up hints. cleanup_locked rechecks every deadline
    # under the same gate as job admission, downloads and cache eviction.
    notices = bool(cfg['telegram'] and settings.TELEGRAM_BOT_API_TOKEN and settings.TELEGRAM_CHAT_ID)
    cursor.execute(
        """
        SELECT EXISTS (SELECT FROM common_resourcearchive WHERE
            (status = 'queued' AND created_at < CURRENT_TIMESTAMP - %s * INTERVAL '1 second')
            OR (status IN ('running', 'cancelling')
                AND heartbeat_at < CURRENT_TIMESTAMP - %s * INTERVAL '1 second')
            OR (status = 'ready' AND expires_at <= CURRENT_TIMESTAMP)
            OR (status IN ('expired', 'evicted', 'failed', 'cancelled')
                AND (zip_bytes > 0 OR reserved_bytes > 0
                     OR created_at < CURRENT_TIMESTAMP - %s * INTERVAL '1 second')))
        OR (%s AND EXISTS (SELECT FROM common_resourcearchivenotice
                           WHERE available_at <= CURRENT_TIMESTAMP))
    """,
        [cfg['max_wait'], stale_seconds(cfg), retention_seconds(cfg), notices],
    )
    return cursor.fetchone()[0] or has_orphans(cursor, cfg['cache_root'])


def work_due(db, check_maintenance):
    cfg = settings.RESOURCE_ARCHIVE
    with db.cursor() as cursor:
        if cfg['enabled']:
            cursor.execute(
                """
                SELECT EXISTS (SELECT FROM common_resourcearchive WHERE status = 'queued')
                AND (SELECT count(*) FROM common_resourcearchive
                     WHERE status IN ('running', 'cancelling')) < %s
            """,
                [cfg['concurrency']],
            )
            if cursor.fetchone()[0]:
                return True
        return check_maintenance and maintenance_due(cursor, cfg)


def run_child(stop):
    child = subprocess.Popen(
        [*COMMAND, '--exit-idle-seconds', str(settings.RESOURCE_ARCHIVE_EXIT_IDLE_SECONDS)]
    )
    try:
        while child.poll() is None and not stop.wait(0.5):
            pass
    finally:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
    if child.returncode and not stop.is_set():
        LOGGER.warning('Django archive worker exited with status %s', child.returncode)
        stop.wait(POLL_SECONDS)


def watch(stop):
    period = max(1, settings.RESOURCE_ARCHIVE['cleanup_interval'])
    next_check = 0
    delay = 1
    db = None
    try:
        while not stop.is_set():
            try:
                if db is None:
                    db = connect('archive-worker-probe')
                    with db.cursor() as cursor:
                        cursor.execute(f'LISTEN {WAKE_CHANNEL}')
                # Check after LISTEN, including on every reconnect and child exit.
                now = time.monotonic()
                check = now >= next_check
                if work_due(db, check):
                    db.close()
                    db = None
                    run_child(stop)
                    next_check = now + period
                    continue
                if check:
                    next_check = now + period
                delay = 1
                timeout = min(POLL_SECONDS, max(0, next_check - time.monotonic()))
                if select.select([db], [], [], timeout)[0]:
                    db.poll()
                    db.notifies.clear()
            except (psycopg2.Error, OSError) as error:
                LOGGER.warning('Archive probe failed (%s), retrying', type(error).__name__)
                if db is not None:
                    db.close()
                    db = None
                stop.wait(delay)
                delay = min(30, 2 * delay)
    finally:
        if db is not None:
            db.close()


if __name__ == '__main__':
    logging.basicConfig(level=logging.INFO)
    if settings.RESOURCE_ARCHIVE_EXIT_IDLE_SECONDS <= 0:
        os.execv(sys.executable, COMMAND)
    stopped = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stopped.set())
    signal.signal(signal.SIGINT, lambda *_: stopped.set())
    watch(stopped)
