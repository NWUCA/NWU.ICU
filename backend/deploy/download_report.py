"""Summarize the outer gateway's redacted JSON download records from stdin."""

import argparse
import json
import re
import sys
from collections import Counter

RANGE = re.compile(r'bytes (\d{1,19})-(\d{1,19})/(\d{1,19})')
TRACE = re.compile(r'1[0-9a-f]{31}')
LENGTH = re.compile(r'\d{1,19}')
MAX_SPANS = 256


def add_span(spans, start, stop):
    """Insert a half-open byte interval. Repeated or overlapping ranges count once."""
    result = []
    for a, b in spans:
        if b < start:
            result.append((a, b))
        elif stop < a:
            result.append((start, stop))
            start, stop = a, b
        else:
            start, stop = min(a, start), max(b, stop)
    result.append((start, stop))
    return result


def summarize(lines, max_groups=8192):
    stats = {m: Counter() for m in ('attachment', 'inline', 'zip', 'unknown')}
    groups = {}
    malformed = untracked = 0
    for line in lines:
        try:
            row = json.loads(line)
        except (ValueError, RecursionError):
            continue  # Docker output may also contain non-download lines.
        if not isinstance(row, dict) or (row.get('event'), row.get('layer')) != (
            'resource_download',
            'edge',
        ):
            continue
        if row.get('method') != 'GET' or row.get('route') not in (
            'file',
            'file_legacy',
            'zip',
            'zip_legacy',
        ):
            continue
        mode = row.get('mode')
        if not isinstance(mode, str) or mode not in stats:
            mode = 'unknown'
        counter = stats[mode]
        counter['requests'] += 1
        code, sent = row.get('status'), row.get('body_bytes_sent')
        if type(code) is not int or not 100 <= code <= 599 or type(sent) is not int or sent < 0:
            malformed += 1
            continue
        if code not in (200, 206):
            counter['http_' + str(code)] += 1
            continue
        length = str(row.get('content_length', ''))
        if not LENGTH.fullmatch(length):
            counter['unknown_length'] += 1
            continue
        length = int(length)
        complete = row.get('completion') == 'OK' and sent == length
        if not complete:
            counter['short_or_interrupted_response'] += 1
            if sent <= 0 or sent > length:
                continue
        if code == 206:
            m = RANGE.fullmatch(str(row.get('response_range', '')))
            if not m:
                malformed += 1
                continue
            start, last, total = map(int, m.groups())
            stop = last + 1
            if not (0 <= start < stop <= total and stop - start == length):
                malformed += 1
                continue
        else:
            start, stop, total = 0, length, length
        if complete:
            counter['whole_response' if (start, stop) == (0, total) else 'complete_segment'] += 1
        trace = row.get('trace')
        if not isinstance(trace, str) or not TRACE.fullmatch(trace):
            continue  # Historical links only identify a coarse group. Never merge these ranges.
        key = (trace, mode, total)
        if key not in groups:
            if len(groups) >= max_groups:
                untracked += 1
                continue
            groups[key] = []
        if groups[key] is None:
            continue
        # With identity encoding and a single byte range, bytes actually sent
        # are a prefix of this response, including when the TCP stream breaks.
        spans = add_span(groups[key], start, start + sent)
        groups[key] = spans if len(spans) <= MAX_SPANS else None
    ranges = Counter()
    for (_, mode, total), spans in groups.items():
        if spans is None:
            ranges['too_fragmented_to_assess'] += 1
        elif spans == [(0, total)]:
            ranges['full_byte_coverage_' + str(mode)] += 1
        else:
            ranges['partial_byte_coverage'] += 1
    return {
        'edge_gets': stats,
        'range_groups': ranges,
        'untracked_responses_at_group_limit': untracked,
        'malformed_download_records': malformed,
    }


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--max-groups', type=int, default=8192)
    args = parser.parse_args()
    if args.max_groups < 1:
        parser.error('--max-groups must be positive')
    print(json.dumps(summarize(sys.stdin, args.max_groups), indent=2))
