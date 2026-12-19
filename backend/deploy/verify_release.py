#!/usr/bin/env python3
"""Verify the running release and persist private evidence across deployment phases."""

import argparse
import os
import re
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import urlsplit

import release_checks as checks
from release_docker import dc, inspect_containers

CORE = ('web', 'gateway', 'zip-transfer')
WORKERS = CORE + ('resource-worker', 'archive-worker')
ALL = WORKERS + ('cron',)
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
            digest = os.environ.get('SITE_BOOTSTRAP_SHA256')
            if digest and f'SITE_BOOTSTRAP_SHA256={digest}' not in config.get('Env', []):
                raise RuntimeError('Gateway was started with a different site bootstrap digest.')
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
    if os.environ.get('SITE_BOOTSTRAP_SHA256'):
        command += ['--bootstrap-sha256', os.environ['SITE_BOOTSTRAP_SHA256']]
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


def observe(state=None):
    baseline = containers(ALL)
    if state is not None:
        checks.compare(state, baseline)
        started = checks.queues(state['queues'])['at']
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
    if state is not None:
        checks.compare(state, current)
        return checks.queues(state['queues'], observation=started)


def baseline(rollback):
    if checks.state_file().exists():
        raise RuntimeError('Baseline already exists. Resume this attempt without replacing it.')
    before = checks.previous_services(ALL, rollback=rollback)
    database = checks.database(initial=True)
    report(before)
    if rollback:
        # The failing release may no longer have a usable web container.
        print('Rollback: queue baseline will start with the recovered core.')
    state = {
        'identity': checks.identity(),
        'database': database,
        'before': before,
        'accepted': {},
        'queues': None if rollback else checks.queues(capture=True),
        'phases': {},
        'public_all': False,
    }
    checks.save(state, initial=True)


def verify_phase(phase, loopback_only):
    state = checks.load()
    if phase != 'core' and 'core' not in state['phases']:
        raise RuntimeError('Verify the core services first.')
    if phase == 'all' and 'workers' not in state['phases']:
        raise RuntimeError('Verify both workers before the complete release.')
    if phase == 'observe' and not state['public_all']:
        raise RuntimeError('Pass a full public all check before observation.')
    services = {'core': CORE, 'workers': WORKERS}.get(phase, ALL)
    current = containers(services)
    checks.compare(state, current)
    digest = checks.verify_fragment(current['gateway'][0])
    if digest != state.setdefault('bootstrap', digest):
        raise RuntimeError('Site bootstrap digest changed since the first core check.')
    if phase == 'observe':
        queues = observe(state)
    else:
        report(current)
        if phase != 'workers':
            http(loopback_only=loopback_only)
        queues = checks.queues(state['queues'], capture=state['queues'] is None)
        if phase == 'workers':
            checks.check_backlog(state['phases']['core']['queues'], queues)
    # Recheck the identity on both sides of potentially long HTTP and queue probes.
    if containers(services) != current:
        raise RuntimeError('Container replacement or restart during verification.')
    checks.compare(state, current)
    if state['queues'] is None:
        state['queues'] = queues
    state['phases'][phase] = {'queues': queues, 'loopback_only': loopback_only}
    state['accepted'].update(current)
    if phase == 'all':
        state['public_all'] = not loopback_only
    checks.save(state)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('phase', choices=('baseline', 'queues', 'core', 'workers', 'all', 'observe'))
    parser.add_argument('--loopback-only', action='store_true', help='Keep public maintenance active')
    parser.add_argument(
        '--rollback', action='store_true', help='Allow missing or failed previous services'
    )
    parser.add_argument('--idle', action='store_true', help='Require no active or due queue work')
    parser.add_argument(
        '--one-off', action='store_true', help='Use a one-off container when web is stopped'
    )
    args = parser.parse_args()
    if args.loopback_only and args.phase not in ('core', 'all'):
        parser.error('--loopback-only requires core or all')
    if args.rollback and args.phase != 'baseline':
        parser.error('--rollback requires baseline')
    if (args.idle or args.one_off) and args.phase != 'queues':
        parser.error('--idle and --one-off require queues')
    try:
        if args.phase == 'baseline':
            baseline(args.rollback)
        elif args.phase == 'queues':
            checks.queues(idle=args.idle, one_off=args.one_off)
        else:
            verify_phase(args.phase, args.loopback_only)
    except (
        KeyError,
        IndexError,
        TypeError,
        ValueError,
        RuntimeError,
        OSError,
        subprocess.SubprocessError,
    ) as exc:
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
