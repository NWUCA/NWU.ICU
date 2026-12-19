#!/usr/bin/env python3
"""Read-only checks for a core cutover, a complete release or a 15-minute observation."""

import argparse
import os
import re
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import urlsplit

from release_docker import dc, inspect_containers

CORE = ('web', 'gateway', 'zip-transfer')
ALL = CORE + ('resource-worker', 'archive-worker', 'cron')
HTTP_CHECK = Path(__file__).with_name('verify-release-http.py')


def containers(services):
    ids = dc('ps', '-q', *services).split()
    if len(ids) != len(services):
        raise RuntimeError('Unexpected running container count. Check dc ps -a.')

    state = {}
    for container in inspect_containers(*ids):
        config = container['Config']
        labels = config['Labels']
        name = labels['com.docker.compose.service']
        if labels['com.docker.compose.project'] != os.environ['COMPOSE_PROJECT_NAME']:
            raise RuntimeError('Unexpected Compose project')
        if name not in services or name in state:
            raise RuntimeError('Unexpected or duplicate Compose service')
        expected = os.environ['GATEWAY_IMAGE' if name == 'gateway' else 'BACKEND_IMAGE']
        if config['Image'] != expected:
            raise RuntimeError(f'{name} is running the wrong image')
        ports = {}
        if name == 'gateway':
            ports = {'80/tcp': [{'HostIp': '127.0.0.1', 'HostPort': os.environ['GATEWAY_PORT']}]}
        if (container['HostConfig']['PortBindings'] or {}) != ports:
            raise RuntimeError(f'{name} has unexpected port bindings')
        status = container['State']
        if status['Status'] != 'running' or status['OOMKilled']:
            raise RuntimeError(f'{name} is not running normally or was OOM killed')
        if name in CORE or 'Health' in status:
            if status.get('Health', {}).get('Status') != 'healthy':
                raise RuntimeError(f'{name} is not healthy')
        state[name] = (container['Id'], container['RestartCount'], status['StartedAt'])
    if set(state) != set(services):
        raise RuntimeError('Missing service in Docker inspection')
    return state


def http(light=False, loopback_only=False):
    site = os.environ['FRONTEND_URL']
    host = urlsplit(site).hostname
    if not host:
        raise RuntimeError('Invalid FRONTEND_URL')
    command = [sys.executable, str(HTTP_CHECK)]
    if light:
        subprocess.run([*command, '--light', '--site', site], check=True)
        return
    commits = [os.environ['FRONTEND_COMMIT'], os.environ['BACKEND_COMMIT']]
    if commits[0] != commits[1] or not re.fullmatch('[0-9a-f]{40}', commits[0]):
        raise RuntimeError('Both images must use the same full monorepo commit')
    command += ['--commits', *commits, '--site']
    loopback = 'http://127.0.0.1:' + os.environ['GATEWAY_PORT']
    subprocess.run([*command, loopback, '--host', host], check=True)
    if not loopback_only:
        subprocess.run([*command, site], check=True)


def report(state):
    for name, (identifier, restarts, started) in sorted(state.items()):
        print(f'{name} {identifier} restarts={restarts} started={started}', flush=True)


def observe():
    baseline = containers(ALL)
    report(baseline)
    start = time.monotonic()
    for elapsed in range(0, 901, 30):
        # Keep the cadence independent of probe duration. Never replay missed probes in a burst.
        delay = start + elapsed - time.monotonic()
        if delay <= -30 and elapsed < 900:
            continue
        time.sleep(max(0, delay))
        print(time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), flush=True)
        http(light=elapsed < 900)
        current = containers(ALL)
        if current != baseline:
            report(current)
            raise RuntimeError('Container replacement or restart during observation')
    report(current)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('phase', choices=('core', 'all', 'observe'))
    parser.add_argument('--loopback-only', action='store_true', help='Keep public maintenance active')
    args = parser.parse_args()
    if args.phase == 'observe' and args.loopback_only:
        parser.error('Observation requires the public site to be open')
    try:
        if args.phase == 'observe':
            observe()
        else:
            report(containers(CORE if args.phase == 'core' else ALL))
            http(loopback_only=args.loopback_only)
    except (KeyError, ValueError, RuntimeError, OSError, subprocess.SubprocessError) as exc:
        # Raw Docker output, including container configuration, must stay private.
        message = str(exc) if isinstance(exc, RuntimeError) else type(exc).__name__
        print(
            f'Release verification failed ({message}). Inspect service logs and queues.',
            file=sys.stderr,
        )
        return 1
    print(f'Release checks passed ({args.phase}).')
    return 0


if __name__ == '__main__':
    sys.exit(main())
