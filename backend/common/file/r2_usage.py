"""Application estimates only. No bucket polling, filenames or object keys."""

import logging
from datetime import datetime, timezone

from django.db import DatabaseError, connection, transaction

logger = logging.getLogger(__name__)


def utc_day():
    return datetime.now(timezone.utc).date()


def record(*, writes=0, reads=0, node_reads=0):
    day = utc_day()

    def increment():
        try:
            with connection.cursor() as cursor:
                cursor.execute(
                    """
                    INSERT INTO common_r2dailyusage AS usage (day, writes, reads, node_reads)
                    VALUES (%s, %s, %s, %s)
                    ON CONFLICT (day) DO UPDATE SET
                        writes = usage.writes + EXCLUDED.writes,
                        reads = usage.reads + EXCLUDED.reads,
                        node_reads = usage.node_reads + EXCLUDED.node_reads
                    """,
                    [day, writes, reads, node_reads],
                )
        except DatabaseError:
            logger.warning('Could not record R2 usage')

    # Do not hold a shared daily row lock throughout a file upload or a catalog
    # transaction. Work rolled back by the application may be undercounted.
    transaction.on_commit(increment)


def before_send(event_name, **kwargs):
    # Botocore emits this once per HTTP attempt, including retries and pages.
    # Local URL signing does not send a request.
    operation = event_name.rsplit('.', 1)[-1]
    if operation in {'GetObject', 'HeadObject'}:
        record(reads=1)
    elif operation in {
        'PutObject',
        'CreateMultipartUpload',
        'UploadPart',
        'CompleteMultipartUpload',
        'ListObjectsV2',
    }:
        record(writes=1)
