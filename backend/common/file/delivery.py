"""Issue short-lived object URLs and node-specific transfer capabilities."""

import hashlib
import ipaddress
import logging
import re
from functools import lru_cache
from pathlib import Path
from uuid import uuid4

from django.conf import settings
from django.contrib.auth import get_user_model
from django.core import signing
from django.core.cache import cache
from django.core.exceptions import PermissionDenied
from django.http import HttpResponse, JsonResponse
from django.utils.crypto import constant_time_compare
from django.utils.http import content_disposition_header, http_date
from django.views.decorators.csrf import csrf_exempt
from django.views.decorators.http import require_POST

from utils.throttle import actor_identity
from utils.throttle import digest as actor_digest

from . import blobs, r2_usage, storage
from .download_trace import TRACE_HEADER, download_trace
from .r2_limits import client_address, client_key, limit_download, range_bounds
from .resource_access import ResourceAccess
from .resource_limits import download_gate_enabled
from .resource_paths import normalize_visible_path
from .resource_statistics import confirm_download, pending_download

SALT = 'resources.delivery.v2'
RESUME_SALT = 'resources.browser-transfer.v1'
DIRECT_TTL = 300
NODE_TTL = 90


def browser_transfer(request, path, entry, resume):
    """The browser chooses when to switch. It cannot choose the object or the node."""
    node = settings.DOWNLOAD_ACCELERATOR or next(iter(settings.DOWNLOAD_NODES), None)
    gate = download_gate_enabled()
    binding = [actor_digest(actor_identity(request)), path, entry.digest, entry.modified_ns, gate]
    if not resume:
        url = blobs.client().generate_presigned_url(
            'get_object', Params=blobs.coordinates(entry.digest), ExpiresIn=DIRECT_TTL
        )
        return {
            'url': url,
            'expires_in': DIRECT_TTL,
            'resume': signing.dumps(binding, salt=RESUME_SALT, compress=True) if node else None,
        }

    try:
        original = signing.loads(resume, salt=RESUME_SALT, max_age=settings.DOWNLOAD_RESUME_TTL)
    except signing.BadSignature as exc:
        raise PermissionDenied from exc
    if not node or original != binding:
        raise PermissionDenied
    # Keep the user ID at the origin. The node receives an opaque, short-lived ticket.
    ticket = 'stream.' + uuid4().hex
    trace = download_trace(request, kind='attachment', resource=path, version=entry.digest)
    cache.set(
        f'transfer:{node}:{ticket}',
        (
            path,
            entry.digest,
            entry.modified_ns,
            trace,
            client_key(request),
            request.user.pk,
            gate,
        ),
        timeout=NODE_TTL,
    )
    return {
        'url': f'https://{settings.DOWNLOAD_NODES[node][0]}/fetch?t={ticket}',
        'expires_in': NODE_TTL,
        'resume': None,
    }


def node_claims(ticket, node, method, ranged):
    if re.fullmatch(r'stream\.[a-f0-9]{32}', ticket):
        item = cache.get(f'transfer:{node}:{ticket}')
        if not item:
            raise PermissionDenied
        path, digest, version, trace, client, user_id, gate = item
        user = get_user_model().objects.filter(pk=user_id, is_active=True).first() if user_id else None
        if (
            gate != download_gate_enabled()
            or (user_id and not user)
            or not ResourceAccess(user).allowed(path)
        ):
            raise PermissionDenied
        return (path, digest, version, False, trace, False, client), False

    # Legacy preview and native download tickets are only valid for public files.
    if download_gate_enabled():
        raise PermissionDenied
    resumed = False
    try:
        claims = signing.loads(ticket, salt=SALT + '.' + node, max_age=300)
    except signing.SignatureExpired:
        claims = signing.loads(ticket, salt=SALT + '.' + node, max_age=settings.DOWNLOAD_RESUME_TTL)
        resumed = not claims[3] and method == 'GET'
        if resumed and not ranged:
            raise PermissionDenied
    if ResourceAccess().mode(normalize_visible_path(claims[0])) != 'public':
        raise PermissionDenied
    return claims, resumed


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
        address = client_address(request)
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
        [path, entry.digest, entry.modified_ns, inline, trace, track, client_key(request)],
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


def _storage_request(headers, size, etag, modified):
    """Match the node's validators. Only sign requests that need the object."""
    tag = headers.get('X-Transfer-If-None-Match')
    if tag == etag or (not tag and headers.get('X-Transfer-If-Modified-Since') == modified):
        return False, None
    if headers.get('X-Transfer-If-Range', '') not in ('', etag, modified):
        return True, None
    part = headers.get('X-Transfer-Bytes')
    if not part:
        # Older nodes only supplied the boolean range flag.
        return True, 0 if headers.get('X-Transfer-Range') == '1' else None
    try:
        start, end = range_bounds(part, size)
    except ValueError:
        return False, None
    return True, end - start + 1


@csrf_exempt
@require_POST
def redeem(request):
    from .resource_browser import INLINE_TYPES

    node = request.headers.get('X-Transfer-Node')
    if not storage.primary() or node not in settings.DOWNLOAD_NODES:
        return HttpResponse(status=403)
    expected = settings.DOWNLOAD_NODES[node][1]
    if not constant_time_compare(request.headers.get('Authorization', ''), 'Bearer ' + expected):
        return HttpResponse(status=403)
    method = request.headers.get('X-Transfer-Method')
    if method not in {'GET', 'HEAD'}:
        return HttpResponse(status=403)
    try:
        ticket = request.body.decode('ascii')
        claims, resumed = node_claims(
            ticket, node, method, request.headers.get('X-Transfer-Range') == '1'
        )
        path, digest, version, inline, trace, track, client = claims
        entry = storage.get_entry('resources' + path)
        if entry.directory or entry.digest != digest or entry.modified_ns != version:
            return HttpResponse(status=403)
    except (signing.BadSignature, ValueError, FileNotFoundError, PermissionDenied):
        return HttpResponse(status=403)

    if request.headers.get('X-Transfer-Event') == 'started':
        if not track or inline or method != 'GET':
            return HttpResponse(status=403)
        confirm_download(ticket_id(ticket))
        return HttpResponse(status=204)
    name = Path(path)
    etag = f'"{digest}"'
    modified = http_date(version // 1_000_000_000)
    url = ''
    fetch, length = _storage_request(request.headers, entry.size, etag, modified)
    if method == 'GET' and fetch:
        if resumed and length is None:
            return HttpResponse(status=403)
        limited = limit_download(client, length)
        if limited is not None:
            return limited
        url = blobs.client().generate_presigned_url(
            'get_object', Params=blobs.coordinates(digest), ExpiresIn=45
        )
        r2_usage.record(node_reads=1)
    response = JsonResponse(
        {
            'url': url,
            'type': INLINE_TYPES[name.suffix.lower()] if inline else 'application/octet-stream',
            'disposition': content_disposition_header(not inline, name.name),
            'etag': etag,
            'size': entry.size,
            'modified': modified,
            'trace': trace,
            'track': track and not inline and method == 'GET',
        }
    )
    response['Cache-Control'] = 'no-store'
    return response
