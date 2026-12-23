"""Count actual download attempts, independently of the optional CAPTCHA gate."""

import ipaddress
import re
from time import time

from django.conf import settings
from django.db import connection
from django.http import HttpResponse
from django.utils.crypto import salted_hmac


def client_address(request, *, for_limits=False):
    peer = ipaddress.ip_address(request.META.get('REMOTE_ADDR', ''))
    forwarded = request.META.get('HTTP_X_FORWARDED_FOR', '') or request.META.get('HTTP_X_REAL_IP', '')
    hops = forwarded.split(',') if forwarded else []
    trusted = [ipaddress.ip_network(net) for net in settings.DOWNLOAD_TRUSTED_PROXIES]
    if trusted:
        # The outer proxy overwrites XFF. Walk only explicitly trusted hops.
        for hop in reversed(hops):
            if not any(peer in network for network in trusted):
                break
            peer = ipaddress.ip_address(hop.strip())
    elif for_limits:
        # Sites without download nodes already configure a fixed gateway depth.
        depth = settings.REST_FRAMEWORK.get('NUM_PROXIES') or 0
        if 0 < depth <= len(hops):
            peer = ipaddress.ip_address(hops[-depth].strip())
    return getattr(peer, 'ipv4_mapped', None) or peer


def client_key(request):
    try:
        address = client_address(request, for_limits=True)
        if address.version == 6:
            address = ipaddress.ip_network((address, 64), strict=False)
    except ValueError:
        address = 'unknown'
    return salted_hmac('r2-download', str(address), algorithm='sha256').hexdigest()


def range_bounds(header, size):
    match = re.fullmatch(r'bytes=([0-9]*)-([0-9]*)', header)
    if not match or not any(match.groups()):
        raise ValueError
    first, last = match.groups()
    start = int(first) if first else max(0, size - int(last))
    end = min(int(last), size - 1) if first and last else size - 1
    if start > end:
        raise ValueError
    return start, end


def limit_download(client, range_length=None):
    now = int(time())
    small = range_length is not None and range_length < settings.R2_SMALL_RANGE_BYTES
    # One atomic admission decision across all web workers and transfer nodes.
    # Rejected requests consume neither counter, including the normal allowance
    # when only the small-range limit has been exhausted.
    with connection.cursor() as cursor:
        cursor.execute(
            """
            INSERT INTO common_r2downloadwindow AS w (minute, client, requests, small_ranges)
            VALUES (%s, %s, 1, %s)
            ON CONFLICT (minute, client) DO UPDATE SET
                requests = w.requests + 1,
                small_ranges = w.small_ranges + EXCLUDED.small_ranges
            WHERE w.requests < %s AND w.small_ranges + EXCLUDED.small_ranges <= %s
            RETURNING requests
            """,
            [
                now // 60,
                client,
                int(small),
                settings.R2_DOWNLOADS_PER_MINUTE,
                settings.R2_SMALL_RANGES_PER_MINUTE,
            ],
        )
        if cursor.fetchone():
            return None
    response = HttpResponse(status=429)
    response['Retry-After'] = str(60 - now % 60)
    response['Cache-Control'] = 'private, no-store'
    return response
