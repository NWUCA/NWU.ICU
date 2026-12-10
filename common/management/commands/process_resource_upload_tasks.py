import time

from django.core.management.base import BaseCommand, CommandError
from django.db import close_old_connections

from common.file.resource_tasks import process_one_notification, process_one_publish_job


def process_batch(rounds=8):
    """One publish job and one notification batch per round, even with a busy queue."""
    count = 0
    for _ in range(rounds):
        published = process_one_publish_job()
        notified = process_one_notification()
        if not (published or notified):
            break
        count += int(published) + int(notified)
    return count


class Command(BaseCommand):
    help = 'Process database-backed resource publishing and notification tasks'

    def add_arguments(self, parser):
        parser.add_argument('--once', action='store_true', help='Process available tasks once and exit')
        parser.add_argument('--poll-seconds', type=float, default=5)
        parser.add_argument(
            '--exit-idle-seconds',
            type=int,
            default=0,
            help='Exit after this many idle seconds (0 keeps the worker resident)',
        )

    def handle(self, *args, **options):
        idle_limit = options['exit_idle_seconds']
        if idle_limit < 0:
            raise CommandError('--exit-idle-seconds must be nonnegative')
        idle_since = None
        while True:
            close_old_connections()
            if process_batch():
                idle_since = None
                continue
            if options['once']:
                return
            now = time.monotonic()
            if idle_since is None:
                idle_since = now
            if idle_limit and now - idle_since >= idle_limit:
                return
            time.sleep(max(options['poll_seconds'], 1))
