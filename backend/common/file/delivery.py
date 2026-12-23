"""Short capabilities for public objects. Only a specific node can redeem one."""

import hashlib
import ipaddress
import logging
from functools import lru_cache
from pathlib import Path

from django.conf import settings
from django.core import signing
from django.http import HttpResponse, JsonResponse
from django.utils.crypto import constant_time_compare
from django.utils.http import content_disposition_header, http_date
from django.views.decorators.csrf import csrf_exempt
from django.views.decorators.http import require_POST

from . import blobs, storage
from .download_trace import TRACE_HEADER
from .resource_access import ResourceAccess
from .resource_limits import download_gate_enabled
from .resource_paths import normalize_visible_path
from .resource_statistics import confirm_download, pending_download

SALT = 'resources.delivery.v1'


@lru_cache(maxsize=2)
def networks(filename, modified_ns):
    masks = {}
    for raw in Path(filename).read_text(encoding='utf-8').splitlines():
        line = raw.partition('#')[0].strip()
        if line:
            network = ipaddress.ip_network(line)
            key = (network.version, int(network.netmask))
            masks.setdefault(key, set()).add(int(network.network_address))
    return masks


def mainland(request):
    if not settings.DOWNLOAD_CN_NETWORKS:
        return False
    try:
        address = ipaddress.ip_address(request.META.get('REMOTE_ADDR', ''))
        trusted = [ipaddress.ip_network(net) for net in settings.DOWNLOAD_TRUSTED_PROXIES]
        # OpenResty overwrites XFF. The gateway appends its peer, which may be the
        # Docker bridge address. Never skip an untrusted hop to reach a supplied IP.
        forwarded = request.META.get('HTTP_X_FORWARDED_FOR') or request.META.get('HTTP_X_REAL_IP', '')
        for hop in reversed(forwarded.split(',')):
            if not any(address in network for network in trusted):
                break
            address = ipaddress.ip_address(hop.strip())
        address = getattr(address, 'ipv4_mapped', None) or address
        source = Path(settings.DOWNLOAD_CN_NETWORKS)
        masks = networks(source, source.stat().st_mtime_ns)
        return any(
            version == address.version and (int(address) & mask) in prefixes
            for (version, mask), prefixes in masks.items()
        )
    except (ValueError, OSError):
        return False


def choose_node(request, size, inline):
    if not storage.primary() or not settings.DOWNLOAD_NODES or download_gate_enabled():
        return None
    if mainland(request):
        node = 'hk'
        if 'us' in settings.DOWNLOAD_NODES and not inline and size >= settings.DOWNLOAD_US_MIN_BYTES:
            node = 'us'
    else:
        node = 'origin'
    return node if node in settings.DOWNLOAD_NODES else None


def ticket_id(ticket):
    return hashlib.sha256(ticket.encode('ascii')).hexdigest()[:32]


def redirect(node, path, entry, inline, trace, request, track):
    ticket = signing.dumps(
        [path, entry.digest, entry.modified_ns, inline, trace, track],
        salt=SALT + '.' + node,
        compress=True,
    )
    identifier = ticket_id(ticket)
    if track:
        pending_download(request, path, identifier)
    logging.getLogger(__name__).info('transfer node=%s trace=%s id=%s', node, trace, identifier)
    response = HttpResponse(status=307)
    response[TRACE_HEADER] = trace
    response['Location'] = f'https://{settings.DOWNLOAD_NODES[node][0]}/fetch?t={ticket}'
    response['Referrer-Policy'] = 'no-referrer'
    response['Cache-Control'] = 'private, no-store'
    return response


@csrf_exempt
@require_POST
def redeem(request):
    from .resource_browser import INLINE_TYPES

    node = request.headers.get('X-Transfer-Node')
    if not storage.primary() or node not in settings.DOWNLOAD_NODES or download_gate_enabled():
        return HttpResponse(status=403)
    expected = settings.DOWNLOAD_NODES[node][1]
    if not constant_time_compare(request.headers.get('Authorization', ''), 'Bearer ' + expected):
        return HttpResponse(status=403)
    method = request.headers.get('X-Transfer-Method')
    if method not in {'GET', 'HEAD'}:
        return HttpResponse(status=403)
    try:
        ticket = request.body.decode('ascii')
        try:
            claims = signing.loads(ticket, salt=SALT + '.' + node, max_age=300)
        except signing.SignatureExpired:
            # Only existing previews and resume requests have a longer window.
            # Each new request still validates the live ACL and exact version.
            claims = signing.loads(ticket, salt=SALT + '.' + node, max_age=settings.DOWNLOAD_RESUME_TTL)
            if not claims[3] and method != 'HEAD' and request.headers.get('X-Transfer-Range') != '1':
                return HttpResponse(status=403)
        path, digest, version, inline, trace, track = claims
        if ResourceAccess().mode(normalize_visible_path(path)) != 'public':
            return HttpResponse(status=403)
        entry = storage.get_entry('resources' + path)
        if entry.directory or entry.digest != digest or entry.modified_ns != version:
            return HttpResponse(status=403)
    except (signing.BadSignature, ValueError, FileNotFoundError):
        return HttpResponse(status=403)

    if request.headers.get('X-Transfer-Event') == 'started':
        if not track or inline or method != 'GET':
            return HttpResponse(status=403)
        confirm_download(ticket_id(ticket))
        return HttpResponse(status=204)
    name = Path(path)
    url = blobs.client().generate_presigned_url(
        'head_object' if method == 'HEAD' else 'get_object',
        Params=blobs.coordinates(digest),
        ExpiresIn=45,
    )
    response = JsonResponse(
        {
            'url': url,
            'type': INLINE_TYPES[name.suffix.lower()] if inline else 'application/octet-stream',
            'disposition': content_disposition_header(not inline, name.name),
            'etag': f'"{digest}"',
            'size': entry.size,
            'modified': http_date(version // 1_000_000_000),
            'trace': trace,
            'track': track and not inline and method == 'GET',
        }
    )
    response['Cache-Control'] = 'no-store'
    return response
