import io
import json
import unittest

from deploy.download_report import summarize


def row(code=206, span='bytes 0-3/10', size=4, **extra):
    return (
        dict(
            event='resource_download',
            layer='edge',
            route='file',
            method='GET',
            mode='attachment',
            status=code,
            response_range=span,
            content_length=str(size),
            body_bytes_sent=size,
            trace='1' * 32,
            completion='OK',
        )
        | extra
    )


def report(*rows, limit=8192):
    lines = io.StringIO('\n'.join(json.dumps(r) for r in rows))
    return summarize(lines, limit)


class DownloadReportTests(unittest.TestCase):
    def test_ranges_are_unioned_once_only_after_full_coverage(self):
        a = row()
        r = report(a, a, row(span='bytes 6-9/10'))
        self.assertEqual(r['range_groups'], {'partial_byte_coverage': 1})
        r = report(a, row(span='bytes 6-9/10'), row(span='bytes 2-7/10', size=6))
        self.assertEqual(r['range_groups'], {'full_byte_coverage_attachment': 1})

    def test_ignore_head_other_hop_and_coarse_group_for_reassembly(self):
        a = row(trace='0' * 32)
        r = report(
            a,
            row(span='bytes 4-9/10', size=6, trace='0' * 32),
            row(method='HEAD'),
            row(layer='gateway'),
            row(route='authorize'),
            row(code=429, mode='zip'),
        )
        self.assertFalse(r['range_groups'])
        self.assertEqual(r['edge_gets']['attachment']['requests'], 2)
        self.assertEqual(r['edge_gets']['zip']['http_429'], 1)

    def test_chrome_resume_covers_the_prefix_actually_sent_before_disconnect(self):
        first = row(code=200, size=10, body_bytes_sent=4, completion='')
        tail = row(span='bytes 4-9/10', size=6)
        r = report(first, tail)
        self.assertEqual(r['range_groups'], {'full_byte_coverage_attachment': 1})
        self.assertEqual(r['edge_gets']['attachment']['short_or_interrupted_response'], 1)
        self.assertEqual(r['edge_gets']['attachment']['whole_response'], 0)
        gap = report(row(span='bytes 2-5/10', size=4, body_bytes_sent=2, completion=''), tail)
        self.assertEqual(gap['range_groups'], {'partial_byte_coverage': 1})

    def test_interrupted_unknown_and_inconsistent_lengths_do_not_count_as_whole(self):
        r = report(
            row(code=200, content_length='-'),
            row(body_bytes_sent=2),
            row(code=200, completion=''),
            row(span='bytes 0-2/10'),
        )
        self.assertEqual(r['malformed_download_records'], 1)
        self.assertEqual(r['edge_gets']['attachment']['short_or_interrupted_response'], 2)
        self.assertEqual(r['edge_gets']['attachment']['unknown_length'], 1)
        # The 200 sent its declared length while Nginx marked it incomplete.
        # Bytes observed by the edge and a completed HTTP response are distinct.
        self.assertEqual(r['edge_gets']['attachment']['whole_response'], 0)

    def test_memory_limit_preserves_individual_response_totals(self):
        r = report(row(code=200, size=10), row(code=200, size=10, trace='1' + 'a' * 31), limit=1)
        self.assertEqual(r['untracked_responses_at_group_limit'], 1)
        self.assertEqual(r['range_groups']['full_byte_coverage_attachment'], 1)
        self.assertEqual(r['edge_gets']['attachment']['whole_response'], 2)
