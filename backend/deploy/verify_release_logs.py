#!/usr/bin/env python3
"""Check edge and application access logs without printing requests or response data."""

import argparse
import json
import math
import os
import re
import sys
from collections import Counter
from datetime import datetime
from pathlib import Path

if __package__:
    from .download_report import summarize
    from .release_docker import dc, docker
else:
    from download_report import summarize
    from release_docker import dc, docker

ACCESS = re.compile(r'\[([^\]]+)\] "[^"]*" ([1-5]\d\d) (?:\d+|-)')
SOURCES = ('DOWNLOAD_EDGE_LOG_FILE', 'DOWNLOAD_ACCESS_LOG_FILE')


def timestamp(value):
    parsed = datetime.fromisoformat(value.replace('Z', '+00:00'))
    if parsed.tzinfo is None:
        raise ValueError
    return parsed.timestamp()


def positions():
    result = {}
    for key in SOURCES:
        if path := os.environ.get(key):
            file = Path(path)
            if not file.is_absolute() or not file.is_file():
                raise RuntimeError(f'Check {key}.')
            with file.open('rb') as stream:
                stat = os.fstat(stream.fileno())
                result[key] = [stat.st_dev, stat.st_ino, stat.st_size]
        elif not os.environ.get('PROXY_CONTAINER'):
            raise RuntimeError(f'Set {key} or PROXY_CONTAINER.')
    return result


def source(key, offsets, proxy_lines):
    if key not in offsets:
        yield from proxy_lines
        return
    device, inode, offset = offsets[key]
    with open(os.environ[key], 'rb') as stream:
        stat = os.fstat(stream.fileno())
        if (stat.st_dev, stat.st_ino) != (device, inode) or stat.st_size < offset:
            raise RuntimeError(f'{key} rotated or truncated. Review archived logs before continuing.')
        stream.seek(offset)
        for line in stream:
            yield line.decode('utf-8', errors='replace')


def check(downloads, access, application, since, windows, dedicated=False):
    counts = Counter()
    issues = set()

    def records():
        for line in downloads:
            if not dedicated and not line.lstrip().startswith('{"event":"resource_download"'):
                continue
            row = json.loads(line)
            if (row['event'], row['layer']) != ('resource_download', 'edge'):
                if dedicated:
                    raise ValueError
                continue
            ended = timestamp(row['time'])
            if ended < since:
                continue
            duration = float(row.get('request_time', 0))
            if duration < 0 or not math.isfinite(duration):
                raise ValueError
            overlaps = any(ended >= start and ended - duration <= stop for start, stop, _ in windows)
            counts['edge_downloads'] += 1
            if overlaps:
                counts['overlapping_switch'] += 1
            code = row['status']
            if type(code) is not int or not 100 <= code <= 599:
                raise ValueError
            if (
                code == 503
                and row.get('pause_retry') is True
                and any(paused and start <= ended <= stop for start, stop, paused in windows)
            ):
                counts['pause_503'] += 1
            elif code >= 500:
                counts['download_5xx'] += 1
                issues.add('download_5xx')
            # A cancelled viewer request outside the switch is not by itself a failed deployment.
            if row.get('method') == 'GET' and row.get('mode') == 'inline' and code in (200, 206):
                if row.get('completion') != 'OK' or str(row.get('body_bytes_sent')) != str(
                    row.get('content_length')
                ):
                    if overlaps:
                        issues.add('interrupted_preview_during_switch')
            if code == 499:
                counts['client_closed'] += 1
                if overlaps:
                    issues.add('client_closed_during_switch')
            yield line

    report = summarize(records())
    if report['malformed_download_records']:
        issues.add('invalid_download_records')
    for mode, stats in report['edge_gets'].items():
        if stats['unknown_length'] or (mode != 'inline' and stats['short_or_interrupted_response']):
            issues.add('unverified_' + mode)
    for label, lines in (('edge', access), ('application', application)):
        for line in lines:
            if match := ACCESS.search(line):
                # Buffered access records can arrive after the checkpoint for earlier requests.
                if datetime.strptime(match[1], '%d/%b/%Y:%H:%M:%S %z').timestamp() < since:
                    continue
                counts[label + '_requests'] += 1
                if int(match[2]) >= 500:
                    counts[label + '_5xx'] += 1
                    issues.add(label + '_5xx')
    if not counts['edge_requests']:
        issues.add('no_recognized_edge_access_samples')
    if not counts['application_requests']:
        issues.add('no_recognized_application_access_samples')
    return dict(counts=counts, downloads=report, issues=sorted(issues))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('phase', choices=('start', 'check'))
    args = parser.parse_args()
    try:
        root = Path(os.environ['RELEASE_STATE_DIR'])
        if not root.is_absolute() or not root.is_dir():
            raise ValueError
        checkpoint = root / 'log-offsets.json'
        if args.phase == 'start':
            offsets = positions()
            with checkpoint.open('x') as stream:
                json.dump(offsets, stream)
            print('Edge log sources selected. Keep the original offsets when resuming.')
            return 0
        offsets = json.loads(checkpoint.read_text())
        if positions().keys() != offsets.keys():
            raise RuntimeError('Log sources changed since the initial check.')
        since = os.environ['CUTOVER_STARTED_AT']
        start = timestamp(since)
        windows = []
        for line in (root / 'download-windows').read_text().splitlines():
            begin, end, *flags = line.split()
            if int(begin) < start or int(end) < int(begin) or flags not in ([], ['paused']):
                raise ValueError
            windows.append((int(begin), int(end), bool(flags)))
        if not windows:
            raise RuntimeError('No completed drain window recorded.')
        proxy = []
        if len(offsets) != len(SOURCES):
            proxy = docker('logs', '--since', since, os.environ['PROXY_CONTAINER']).splitlines()
        app = dc(
            'logs', '--no-color', '--no-log-prefix', '--since', since, 'web', 'gateway'
        ).splitlines()
        result = check(
            source(SOURCES[0], offsets, proxy),
            source(SOURCES[1], offsets, proxy),
            app,
            start,
            windows,
            SOURCES[0] in offsets,
        )
        print(json.dumps(result, sort_keys=True))
        if not result['counts']['edge_downloads']:
            print('No edge download samples. Verify the selected source and test an authorized file.')
        return int(bool(result['issues']))
    except (
        RuntimeError,
        ValueError,
        KeyError,
        OSError,
        TypeError,
        AttributeError,
        RecursionError,
    ) as exc:
        reason = str(exc) if type(exc) is RuntimeError else type(exc).__name__
        print(f'Log verification incomplete ({reason}). Check private log sources.', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
