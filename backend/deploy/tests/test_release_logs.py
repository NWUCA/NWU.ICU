"""Only synthetic log lines and isolated local files are used here."""

import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

from deploy import verify_release_logs as logs

SINCE = '2026-01-01T00:00:00Z'
START = logs.timestamp(SINCE)
WINDOW = [(START, START + 5, True)]
ACCESS = '[01/Jan/2026:00:00:06 +0000] "GET /private-token HTTP/1.1" 200 22 "-" "-"'


def event(**kwargs):
    row = dict(
        event='resource_download',
        layer='edge',
        method='GET',
        status=206,
        time='2026-01-01T08:00:01+08:00',
        route='file',
        mode='attachment',
        completion='OK',
        body_bytes_sent=22,
        content_length='22',
        response_range='bytes 0-21/100',
    )
    return json.dumps(row | kwargs, separators=(',', ':'))


def check(*lines):
    return logs.check(lines, [ACCESS], [ACCESS], START, WINDOW)


class LogChecks(unittest.TestCase):
    def test_pause_requires_both_logged_retry_header_and_recorded_gate(self):
        paused = event(status=503, pause_retry=True)
        result = check(
            paused,
            event(status=503),
            event(status=502),
            event(status=503, pause_retry=True, time='2026-01-01T00:00:06Z'),
            event(status=503, time='2025-12-31T23:59:59Z'),
        )
        self.assertEqual(result['counts']['pause_503'], 1)
        self.assertEqual(result['counts']['download_5xx'], 3)
        self.assertEqual(result['issues'], ['download_5xx'])
        self.assertFalse(check(paused)['issues'])
        self.assertTrue(logs.check([paused], [ACCESS], [ACCESS], START, [])['issues'])

    def test_short_ranges_cancelled_previews_and_invalid_bytes(self):
        self.assertFalse(check(event())['issues'])
        for item in (
            event(completion=''),
            event(body_bytes_sent=13, mode='zip', route='zip'),
            event(mode='inline', body_bytes_sent=0),
            event(mode='inline', body_bytes_sent=0, time='2026-01-01T00:00:08Z', request_time=4),
            event(status=499),
            event(response_range='bytes 0-22/100'),
            event(content_length='-'),
        ):
            self.assertTrue(check(item)['issues'])
        result = check(event(time='2026-01-01T00:02:00Z', mode='inline', body_bytes_sent=9))
        self.assertFalse(result['issues'])
        self.assertEqual(result['downloads']['edge_gets']['inline']['short_or_interrupted_response'], 1)

    def test_access_sources_checked_independently_without_printing_paths(self):
        failure = ACCESS.replace('200 22', '502 22')
        result = logs.check([], [ACCESS, failure], [failure], START, WINDOW)
        self.assertEqual(result['issues'], ['application_5xx', 'edge_5xx'])
        self.assertNotIn('private-token', json.dumps(result))
        buffered = failure.replace('01/Jan/2026', '31/Dec/2025')
        self.assertFalse(logs.check([], [buffered, ACCESS], [ACCESS], START, WINDOW)['issues'])
        self.assertEqual(len(logs.check([], [], [], START, WINDOW)['issues']), 2)

    def run_command(self, phase, expected):
        captured = io.StringIO()
        with patch.object(sys, 'argv', ['verify_release_logs.py', phase]):
            with redirect_stdout(captured), redirect_stderr(captured):
                self.assertEqual(logs.main(), expected, captured.getvalue())
        self.assertNotIn('private-token', captured.getvalue())
        return captured.getvalue()

    @patch.object(logs, 'dc', return_value=ACCESS)
    @patch.object(logs, 'docker')
    def test_file_offset_no_overwrite_and_incomplete_rotation(self, docker, dc):
        with tempfile.TemporaryDirectory() as directory:
            edge = Path(directory) / 'edge'
            access = Path(directory) / 'access'
            access.write_text(ACCESS.replace('200 22', '500 22') + '\n')
            edge.write_text('private-token\n')
            (edge.parent / 'download-windows').write_text(f'{int(START)} {int(START)+5} paused\n')
            with patch.dict(
                os.environ,
                RELEASE_STATE_DIR=directory,
                DOWNLOAD_EDGE_LOG_FILE=str(edge),
                DOWNLOAD_ACCESS_LOG_FILE=str(access),
                CUTOVER_STARTED_AT=SINCE,
            ):
                self.run_command('start', 0)
                self.run_command('start', 1)
                with access.open('a') as f:
                    f.write(ACCESS + '\n')
                self.assertIn('No edge download samples', self.run_command('check', 0))
                with edge.open('a') as f:
                    f.write(event() + '\n')
                self.assertIn('complete_segment', self.run_command('check', 0))
                with edge.open('a') as f:
                    f.write('invalid-private-token\n')
                self.run_command('check', 1)
                edge.rename(edge.with_suffix('.old'))
                edge.touch()
                self.assertIn('rotated', self.run_command('check', 1))
                edge.unlink()
                self.run_command('check', 1)
        docker.assert_not_called()

    @patch.object(logs, 'dc', return_value=ACCESS)
    @patch.object(logs, 'docker')
    def test_container_read_failure_is_not_an_empty_window(self, docker, dc):
        with tempfile.TemporaryDirectory() as directory, patch.dict(
            os.environ,
            RELEASE_STATE_DIR=directory,
            PROXY_CONTAINER='proxy',
            CUTOVER_STARTED_AT=SINCE,
            DOWNLOAD_ACCESS_LOG_FILE='',
            DOWNLOAD_EDGE_LOG_FILE='',
        ):
            (Path(directory) / 'download-windows').write_text(f'{int(START)} {int(START)+5}\n')
            self.run_command('start', 0)
            docker.return_value = '\n'.join((ACCESS, event()))
            self.run_command('check', 0)
            docker.assert_called_once_with('logs', '--since', SINCE, 'proxy')
            docker.side_effect = RuntimeError('Docker command failed.')
            self.run_command('check', 1)
