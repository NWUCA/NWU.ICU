"""Wake the Django upload worker only when durable PostgreSQL tasks become due."""
import logging
import os
import signal
import subprocess
import sys
import threading
from pathlib import Path

import psycopg2

LOGGER = logging.getLogger('resource-worker')
ROOT = Path(__file__).resolve().parent.parent
# Keep these read-only hints aligned with resource_tasks.claim_publish_job/claim_notification.
# The ORM rechecks eligibility and owns all locks, state transitions and delivery.
DUE = """(status IN ('pending', 'retry') AND available_at <= CURRENT_TIMESTAMP)
         OR (status = 'processing' AND locked_at < CURRENT_TIMESTAMP - INTERVAL '15 minutes')"""
PROBE_SQL = f"""SELECT EXISTS (SELECT FROM common_resourcepublishjob WHERE {DUE})
                    OR EXISTS (SELECT FROM common_resourcenotificationoutbox WHERE {DUE})"""


def connect(application_name='resource-worker-probe'):
    conn = psycopg2.connect(
        dbname=os.environ['DB_NAME'],
        user=os.environ['DB_USER'],
        password=os.environ['DB_PASSWORD'],
        host=os.environ['DB_HOST'],
        port=os.environ['DB_PORT'],
        connect_timeout=5,
        options='-c statement_timeout=5000',
        application_name=application_name,
    )
    conn.autocommit = True
    return conn


def work_due(db):
    with db.cursor() as cursor:
        cursor.execute(PROBE_SQL)
        return cursor.fetchone()[0]


def watch(stop):
    delay = 1
    db = None
    try:
        while not stop.is_set():
            try:
                if db is None:
                    db = connect()
                if work_due(db):
                    db.close()
                    db = None
                    child = subprocess.Popen(
                        [
                            sys.executable,
                            str(ROOT / 'manage.py'),
                            'process_resource_upload_tasks',
                            '--exit-idle-seconds',
                            '15',
                            '--poll-seconds',
                            '1',
                        ]
                    )
                    while child.poll() is None and not stop.wait(0.5):
                        pass
                    if stop.is_set():
                        if child.poll() is None:
                            child.terminate()
                        child.wait()
                        return
                    if child.returncode:
                        LOGGER.warning('Django resource worker exited with status %s', child.returncode)
                        stop.wait(5)
                    delay = 1
                    continue
                stop.wait(delay)
                delay = min(5, 2 * delay)
            except psycopg2.Error as error:
                # Never log the DSN, credentials or the full server error.
                LOGGER.warning('Resource queue probe failed (%s), retrying', type(error).__name__)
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
    stopped = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stopped.set())
    signal.signal(signal.SIGINT, lambda *_: stopped.set())
    watch(stopped)
