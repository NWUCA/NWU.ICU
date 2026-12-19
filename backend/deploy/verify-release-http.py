#!/usr/bin/env python3
"""Check main-site responses and the exact first hop of historical resource links."""

import argparse
import json
import sys
from html.parser import HTMLParser
from urllib.error import HTTPError
from urllib.parse import quote, urlencode, urljoin, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

MAIN_SITE = 'https://nwu.icu'
LEGACY_HOSTS = ('resour.nwu.icu', 'resource.nwu.icu', 'r.nwu.icu')


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


class Assets(HTMLParser):
    def __init__(self):
        super().__init__()
        self.assets = set()

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == 'script' and attrs.get('src'):
            self.assets.add((attrs['src'], 'js'))
        if tag == 'link' and 'stylesheet' in attrs.get('rel', '').split() and attrs.get('href'):
            self.assets.add((attrs['href'], 'css'))


def require(condition, message):
    if not condition:
        raise ValueError(message)


class Checks:
    def __init__(self, host=None):
        self.opener = build_opener(NoRedirect())
        self.headers = {'User-Agent': 'nwuicu-release-check', 'Cache-Control': 'no-cache'}
        if host:
            self.headers.update({'Host': host, 'X-Forwarded-Proto': 'https'})

    def fetch(self, url, expected):
        request = Request(url, headers=self.headers)
        try:
            response = self.opener.open(request, timeout=15)
        except HTTPError as error:
            response = error
        with response:
            require(response.code == expected, f'Expected HTTP {expected}, got {response.code}')
            body = response.read(16 * 1024 * 1024 + 1)
            require(len(body) <= 16 * 1024 * 1024, 'Unexpectedly large smoke response')
            return response.headers, body

    def get(self, url, expected=200):
        headers, body = self.fetch(url, expected)
        return headers.get_content_type(), body

    def legacy(self, base):
        # Synthetic path: exercise alias mapping without spending download quota.
        old = quote('/【3】学院课程/物理学院/资料 #1%23.pdf')
        current = '/【3】学院课程/【112】物理学院/资料 #1%23.pdf'
        target = MAIN_SITE + '/api/resources/file/legacy/?' + urlencode({'path': current})
        for path, expected in (
            ('/local/', MAIN_SITE + '/disk'),
            ('/d/local' + old + '?sign=obsolete', target),
            ('/p' + old + '?access=obsolete', target + '&inline=1'),
        ):
            headers, _ = self.fetch(base + path, 301)
            require(headers.get_all('Location') == [expected], 'Unexpected legacy redirect')

    def json(self, url):
        content_type, body = self.get(url)
        require(content_type == 'application/json', 'Expected JSON content type')
        payload = json.loads(body)
        require(isinstance(payload, dict) and payload.get('errors') == [], 'Invalid API envelope')
        require('contents' in payload, 'Missing API contents')
        return payload['contents']

    def site(self, base, light=False, commits=()):
        content_type, body = self.get(base + '/')
        require(content_type == 'text/html', 'Expected homepage HTML')
        parser = Assets()
        parser.feed(body.decode('utf-8'))
        require({'js', 'css'} <= {kind for _, kind in parser.assets}, 'Missing homepage JS/CSS')
        schools = self.json(base + '/api/assessment/school/')
        require(
            isinstance(schools, dict) and isinstance(schools.get('schools'), list),
            'Invalid schools response',
        )
        require(bool(schools['schools']), 'Production schools list is empty')
        self.csrf(base)
        if light:
            return

        missing = set(commits)
        for path, kind in sorted(parser.assets):
            url = urljoin(base + '/', path)
            require(urlsplit(url)[:2] == urlsplit(base)[:2], 'Unexpected external asset')
            asset_type, asset_body = self.get(url)
            allowed = {'text/css'} if kind == 'css' else {'text/javascript', 'application/javascript'}
            require(asset_type in allowed and asset_body.strip(), f'Invalid {kind} asset')
            require(
                not asset_body.lstrip().lower().startswith((b'<!doctype html', b'<html')),
                'HTML asset fallback',
            )
            if kind == 'js':
                missing = {commit for commit in missing if commit.encode() not in asset_body}
        require(not missing, 'Homepage JavaScript does not match expected release commits')
        for path in ('/review/timeline', '/manage', '/disk'):
            content_type, body = self.get(base + path)
            require(content_type == 'text/html' and body.strip(), f'Invalid HTML route: {path}')
        self.get(base + '/media/release-check', expected=404)

    def csrf(self, base):
        contents = self.json(base + '/api/user/csrf/')
        require(
            isinstance(contents, dict)
            and isinstance(contents.get('csrf_token'), str)
            and bool(contents['csrf_token']),
            'Missing CSRF token',
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--site', default=MAIN_SITE)
    parser.add_argument('--host', help='Host header for loopback checks during maintenance')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--light', action='store_true', help='Only check homepage, schools and CSRF')
    mode.add_argument('--commits', nargs=2, metavar=('FRONTEND', 'BACKEND'), default=())
    args = parser.parse_args()
    target = 'main site'
    try:
        check = Checks(args.host)
        site = args.site.rstrip('/')
        check.site(site, args.light, args.commits)
        if args.light:
            print('Homepage, schools and CSRF passed.')
            return 0
        if args.host == 'nwu.icu':
            # Maintenance checks stay on the specified loopback port, including aliases.
            for target in LEGACY_HOSTS:
                Checks(target).legacy(site)
        elif not args.host and site == MAIN_SITE:
            for host in LEGACY_HOSTS:
                for scheme in ('https', 'http'):
                    target = f'{scheme}://{host}'
                    check.legacy(target)
    except ValueError as error:
        print(f'HTTP release checks failed ({target}): {error}', file=sys.stderr)
        return 1
    except Exception as error:
        # Do not print response bodies, cookies, tokens or query strings.
        print(f'HTTP release checks failed ({target}, {type(error).__name__}).', file=sys.stderr)
        return 1
    print('HTTP status, JSON, homepage JS/CSS and read-only routes passed.')
    return 0


if __name__ == '__main__':
    sys.exit(main())
