import logging
import time
from datetime import timedelta

from django.conf import settings
from django.core.management.base import BaseCommand, CommandError
from django.db import transaction

from common.file.r2_usage import utc_day
from common.models import R2DailyUsage, R2DownloadWindow, R2UsageAlert

logger = logging.getLogger(__name__)


def send_alert(period, kind, count, threshold):
    message = f'R2 请求量预警（UTC {period}）\n{kind} 类估算 {count:,} 次，阈值 {threshold:,} 次。'
    with transaction.atomic():
        # The unique marker is independent of the counters. If delivery fails
        # roll back this marker so the next scheduled check can retry.
        _, created = R2UsageAlert.objects.get_or_create(key=f'{period}-{kind}')
        if not created:
            return
        logger.warning(message)
        if settings.TELEGRAM_BOT_API_TOKEN and settings.TELEGRAM_CHAT_ID:
            from settings.log import TelegramBotHandler

            try:
                handler = TelegramBotHandler(send_timeout=10)
                handler.emit(logging.LogRecord(__name__, logging.WARNING, '', 0, message, (), None))
            except Exception:
                raise CommandError('R2 usage notification failed. Will retry next check.') from None


class Command(BaseCommand):
    help = 'Report estimated UTC R2 operations. Only --notify sends alerts and expires rate limits.'

    def add_arguments(self, parser):
        parser.add_argument('--days', type=int, default=1)
        parser.add_argument('--notify', action='store_true')

    def handle(self, days, notify, **options):
        if not 1 <= days <= 366:
            raise CommandError('Choose 1 to 366 days')
        today = utc_day()
        dates = [today - timedelta(days=i) for i in range(max(2, days))]
        start = dates[-1].replace(day=1)
        rows = R2DailyUsage.objects.filter(day__range=(start, today))
        totals = {}
        for row in rows:
            for period in (row.day.isoformat(), row.day.strftime('%Y-%m')):
                counts = totals.setdefault(period, [0, 0, 0])
                counts[0] += row.writes
                counts[1] += row.reads + row.node_reads
                counts[2] += row.node_reads
        for day in dates[:days]:
            self.report(day.isoformat(), totals)
        for month in sorted({day.strftime('%Y-%m') for day in dates[:days]}):
            self.report(month, totals)
        if notify:
            R2DownloadWindow.objects.filter(minute__lt=int(time.time()) // 60 - 2).delete()
            # Include the end of yesterday and the month ending at UTC midnight.
            self.check_thresholds('day', {d.isoformat() for d in dates[:2]}, totals)
            self.check_thresholds('month', {d.strftime('%Y-%m') for d in dates[:2]}, totals)

    def report(self, period, totals):
        writes, reads, nodes = totals.get(period, (0, 0, 0))
        self.stdout.write(f'UTC {period} estimated A={writes} B={reads} node_GET={nodes}')

    def check_thresholds(self, unit, periods, totals):
        for period in sorted(periods):
            if period not in totals:
                continue
            for kind, count, limit in zip('AB', totals[period][:2], settings.R2_USAGE_THRESHOLDS[unit]):
                if count >= limit:
                    send_alert(period, kind, count, limit)
