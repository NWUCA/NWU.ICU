from urllib.parse import urlencode
from uuid import uuid4

from django.conf import settings
from django.core import signing
from rest_framework.exceptions import APIException

from utils.throttle import (
    CaptchaRequired,
    _inspect_window,
    _parse_rate,
    _record_window,
    actor_identity,
    consume_captcha_proof,
    digest,
    throttle_cache,
)

TICKET_SALT = 'nwuicu.resource-ticket.v1'


class ResourceTicketExpired(APIException):
    status_code = 403
    field = 'download'
    err_code = 'download_ticket_expired'
    default_detail = '下载链接已过期。请回到资料页，再次点击下载或预览。'


def download_gate_enabled():
    return bool(settings.API_RATE_LIMITS['resource_download']['enabled'])


def _ticket(request, path, inline):
    config = settings.API_RATE_LIMITS['resource_download']
    return (
        signing.dumps(
            {
                'actor': actor_identity(request),
                'path': path,
                'inline': bool(inline),
            },
            salt=TICKET_SALT,
            compress=True,
        ),
        config['ticket_ttl'],
    )


def check_download_gate(request, path):
    config = settings.API_RATE_LIMITS['resource_download']
    if not config['enabled']:
        return

    actor = actor_identity(request)
    # Opening a preview and then downloading the same path is one authorization
    # event for quota purposes, although each signed ticket remains mode-bound.
    dedupe_key = f"resource-download:dedupe:{digest(f'{actor}:{path}')}"
    if not throttle_cache().get(dedupe_key):
        rate = config['user'] if request.user.is_authenticated else config['anonymous']
        window = _inspect_window('resource_download', 'actor', actor, rate)
        if not window[0]:
            if not consume_captcha_proof(request, 'resource_download'):
                raise CaptchaRequired('resource_download', window[1])
            # A solved challenge grants one fresh allowance of the configured size.
            throttle_cache().delete(window[2])
            window = _inspect_window('resource_download', 'actor', actor, rate)
        parsed = _parse_rate(rate)
        if parsed:
            _record_window(window[2], window[3], parsed[1])
        throttle_cache().set(dedupe_key, True, config['dedupe_ttl'])


def authorize_resource(request, path, inline=False):
    query = {'path': path, 'dl': uuid4().hex}
    if inline:
        query['inline'] = '1'
    ttl = None
    if download_gate_enabled():
        check_download_gate(request, path)
        query['access'], ttl = _ticket(request, path, inline)
    return f"/api/resources/file/?{urlencode(query)}", ttl


def require_resource_ticket(request, path, inline=False):
    config = settings.API_RATE_LIMITS['resource_download']
    if not config['enabled']:
        return
    token = request.query_params.get('access', '')
    expected = {'actor': actor_identity(request), 'path': path, 'inline': bool(inline)}
    try:
        payload = signing.loads(
            token,
            salt=TICKET_SALT,
            max_age=config['ticket_ttl'],
        )
    except signing.SignatureExpired as error:
        # Only distinguish expiry for the owner and original file/mode.
        # Both branches reject the request; an expired claim can never authorize a Range.
        if signing.loads(token, salt=TICKET_SALT) == expected:
            raise ResourceTicketExpired() from error
        raise CaptchaRequired('resource_download') from error
    except signing.BadSignature as error:
        raise CaptchaRequired('resource_download') from error
    if payload != expected:
        raise CaptchaRequired('resource_download')
