"""Short-lived identifiers for counting transferred byte ranges, never for authorization."""

import json
import re
import time
from uuid import uuid4

from django.utils.crypto import salted_hmac

from utils.throttle import browser_identity

TRACE_HEADER = 'X-NWU-Download-Trace'
WINDOW_SECONDS = 6 * 60 * 60


def download_trace(request, *, kind, resource, version, receipt=False):
    # The nonce distinguishes clicks on the same file. It is untrusted input,
    # never forwarded verbatim and has no effect on permissions or file selection.
    nonce = request.query_params.get('dl', '') if not receipt else ''
    if not re.fullmatch('[0-9a-f]{32}', nonce):
        nonce = ''
    browser = browser_identity(request)
    if browser == 'missing-browser-id':
        # Do not group unrelated clients when the cookie middleware is absent.
        browser = uuid4().hex
    bucket = int(time.time()) // WINDOW_SECONDS
    message = json.dumps([bucket, browser, kind, resource, version, nonce], separators=(',', ':'))
    mac = salted_hmac('nwu.download-observation.v1', message, algorithm='sha256').hexdigest()
    # A bare historical URL can group distinct downloads in the same window.
    # Do not use such groups as evidence that one attempt covered every range.
    return ('1' if nonce or receipt else '0') + mac[:31]
