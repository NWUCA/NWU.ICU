import time

from django.core.management.base import BaseCommand
from django.db import close_old_connections

from common.file.resource_archives import (
    MaintenanceCursor,
    config,
    deliver_notices,
    maintenance,
)


class Command(BaseCommand):
    help = 'Clean idle/LRU ZIP artifacts and deliver aggregated Telegram notices'

    def add_arguments(self, parser):
        parser.add_argument('--watch', action='store_true')

    def handle(self, *args, **options):
        cursor = MaintenanceCursor()
        try:
            while True:
                close_old_connections()
                more = maintenance(cursor, send_notices=False)
                if not more:
                    deliver_notices()
                    if not options['watch']:
                        return
                if options['watch']:
                    time.sleep(1 if more else max(1, config()['cleanup_interval']))
        finally:
            cursor.close()
