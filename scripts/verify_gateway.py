"""Check the exact gateway image a server will pull, without starting Nginx."""

import json
import os
import re
import subprocess
from html.parser import HTMLParser


class EntryScripts(HTMLParser):
    def __init__(self):
        super().__init__()
        self.paths = []

    def handle_starttag(self, tag, attrs):
        src = dict(attrs).get('src')
        if tag == 'script' and src:
            if not re.fullmatch(r'/assets/[\w.-]+\.js', src):
                raise ValueError('Unexpected frontend entry script path')
            self.paths.append(src)


def docker(*args):
    return subprocess.check_output(['docker', *args], text=True)


def verify(env):
    revision = env['GITHUB_SHA']
    backend = env['BACKEND_IMAGE']
    gateway = env['GATEWAY_IMAGE']
    repository = 'ghcr.io/' + env['GITHUB_REPOSITORY'].lower()
    if not re.fullmatch('[0-9a-f]{40}', revision):
        raise ValueError('Expected a full release commit')
    for image, name in ((backend, repository), (gateway, repository + '-gateway')):
        if not re.fullmatch(re.escape(name) + '@sha256:[0-9a-f]{64}', image):
            raise ValueError(f'Expected a pinned digest for {name}')

    docker('pull', '--platform', 'linux/amd64', gateway)
    labels = json.loads(docker('image', 'inspect', gateway, '--format', '{{json .Config.Labels}}'))
    expected = {
        'org.opencontainers.image.source': env['GITHUB_SERVER_URL'] + '/' + env['GITHUB_REPOSITORY'],
        'org.opencontainers.image.revision': revision,
        'io.nwuicu.backend-commit': revision,
        'io.nwuicu.backend-image': backend,
    }
    for key, value in expected.items():
        if not labels or labels.get(key) != value:
            raise ValueError(f'Gateway label mismatch: {key}')

    def read(command, *args):
        return docker(
            'run',
            '--rm',
            '--read-only',
            '--network=none',
            '--user=resource-reader:resource-files',
            '--entrypoint',
            command,
            gateway,
            *args,
        )

    nginx = read('cat', '/etc/nginx/nginx.conf')
    if not re.search(r'(?m)^\s*user\s+resource-reader\s+resource-files\s*;', nginx):
        raise ValueError('Unexpected Nginx worker identity')
    if (read('id', '-u').strip(), read('id', '-g').strip()) != (env['UPLOAD_UID'], env['UPLOAD_GID']):
        raise ValueError('Gateway reader UID/GID differ from the backend')

    root = '/usr/share/nginx/html'
    scripts = EntryScripts()
    scripts.feed(read('cat', root + '/index.html'))
    scripts.close()
    # Ignore stale bundles left elsewhere in assets/. Every referenced script must exist.
    found = False
    for path in scripts.paths:
        if revision in read('cat', root + path):
            found = True
    if not found:
        raise ValueError('Homepage JavaScript is missing the release commit')


if __name__ == '__main__':
    verify(os.environ)
