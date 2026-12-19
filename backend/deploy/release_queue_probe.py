"""Read by the verifier and passed to manage.py shell, including on the previous web image."""

import hashlib
import json
from datetime import datetime, timedelta

from django.conf import settings
from django.db.models import Count, Min, Q
from django.utils import timezone

from common.archive_models import ResourceArchive, ResourceArchiveNotice
from common.file.models import ResourceNotificationOutbox, ResourcePublishJob


def queue_snapshot(since=None, observation=None, track_archives=False):
    now = timezone.now()
    since = datetime.fromisoformat(since) if since else now
    observation = datetime.fromisoformat(observation) if observation else None

    def scheduled(pending, field='available_at'):
        due = pending & Q(**{field + '__lte': now})
        future = pending & Q(**{field + '__gt': now})
        metrics = {
            'due': Count('pk', filter=due),
            'future': Count('pk', filter=future),
            'oldest_due': Min(field, filter=due),
            'next_scheduled': Min(field, filter=future),
        }
        if observation:
            metrics['due_since_observation'] = Count(
                'pk', filter=due & Q(**{field + '__lte': observation})
            )
        return metrics

    result = {'at': now.isoformat()}
    for name, model in (('publish', ResourcePublishJob), ('notify', ResourceNotificationOutbox)):
        pending = Q(status__in=['pending', 'retry'])
        processing = Q(status='processing')
        failed = Q(status='failed')
        rows = model.objects.filter(status__in=['pending', 'retry', 'processing', 'failed'])
        result[name] = rows.aggregate(
            **scheduled(pending),
            retry=Count('pk', filter=Q(status='retry')),
            active=Count('pk', filter=processing),
            stale=Count(
                'pk',
                filter=processing
                & (Q(locked_at__isnull=True) | Q(locked_at__lt=now - timedelta(minutes=15))),
            ),
            failed=Count('pk', filter=failed),
            recent_failed=Count('pk', filter=failed & Q(updated_at__gte=since)),
        )

    archive = settings.RESOURCE_ARCHIVE
    running = Q(status__in=['running', 'cancelling'])
    queued = Q(status='queued')
    failed = Q(status='failed')
    rows = ResourceArchive.objects.filter(status__in=['queued', 'running', 'cancelling', 'failed'])
    result['archive'] = rows.aggregate(
        **scheduled(queued, 'created_at'),
        active=Count('pk', filter=running),
        stale=Count(
            'pk',
            filter=(
                (
                    running
                    & (
                        Q(heartbeat_at__isnull=True)
                        | Q(heartbeat_at__lt=now - timedelta(seconds=archive['timeout'] + 30))
                    )
                )
                | (queued & Q(created_at__lt=now - timedelta(seconds=archive['max_wait'])))
            ),
        ),
        failed=Count('pk', filter=failed),
    )
    if track_archives:
        # ZIPs lack a failure timestamp. Expiring old rows may mask new failures
        # in a total count. Keep only digests of retained failed archive UUIDs.
        result['archive']['_failed'] = [
            hashlib.sha256(pk.bytes).hexdigest()
            for pk in rows.filter(failed).values_list('pk', flat=True).iterator()
        ]
    enabled = bool(
        archive['telegram'] and settings.TELEGRAM_BOT_API_TOKEN and settings.TELEGRAM_CHAT_ID
    )
    notices = ResourceArchiveNotice.objects.all()
    result['archive_notice'] = notices.aggregate(**scheduled(Q()))
    result['archive_notice']['enabled'] = enabled
    return json.dumps(result, default=lambda value: value.isoformat())
