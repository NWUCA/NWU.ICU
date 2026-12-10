import logging
import threading
import time

from django.conf import settings
from django.core.management.base import BaseCommand
from django.db import close_old_connections, connections
from django.utils import timezone

from common.file import resource_archives as archives

logger = logging.getLogger(__name__)
MAX_IDLE_SLEEP = 5


class NoticeSender:
    """At most one outbound batch per process, no queued futures."""

    def __init__(self):
        self.thread = None

    def start_if_due(self):
        if self.thread is not None and self.thread.is_alive():
            return
        if (
            not archives.config()['telegram']
            or not settings.TELEGRAM_BOT_API_TOKEN
            or not settings.TELEGRAM_CHAT_ID
            or not archives.Notice.objects.filter(available_at__lte=timezone.now()).exists()
        ):
            return
        self.thread = threading.Thread(target=self.run, name='archive-notices', daemon=True)
        self.thread.start()

    @staticmethod
    def run():
        try:
            archives.deliver_notices()
        except Exception:
            logger.exception('Archive notice delivery interrupted')
        finally:
            connections.close_all()


class Command(BaseCommand):
    help = 'Process shared resource ZIP jobs and maintain the disk cache'

    def add_arguments(self, parser):
        parser.add_argument('--once', action='store_true')

    def handle(self, *args, **options):
        if options['once']:
            # Recover abandoned slots before attempting the single requested ZIP.
            archives.maintenance(send_notices=False)
            archives.process_one()
            return
        cursor = archives.MaintenanceCursor()
        sender = NoticeSender()
        next_maintenance = 0
        idle = 1
        try:
            while True:
                close_old_connections()
                if time.monotonic() >= next_maintenance:
                    interval = max(1, archives.config()['cleanup_interval'])
                    try:
                        if archives.maintenance(cursor, send_notices=False):
                            # Drain a backlog in small steps, admitting a ZIP between batches.
                            interval = 1
                        sender.start_if_due()
                    except Exception:
                        logger.exception('Archive cache maintenance interrupted')
                        cursor.close()
                        cursor = archives.MaintenanceCursor()
                    next_maintenance = time.monotonic() + interval
                if archives.process_one():
                    idle = 1
                else:
                    time.sleep(min(idle, max(0, next_maintenance - time.monotonic())))
                    idle = min(MAX_IDLE_SLEEP, idle * 2)
        finally:
            cursor.close()
