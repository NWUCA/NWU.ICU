"""Exercise snapshot session lifetime with real pipes and a stand-in psql."""

import os
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import online_pg


ID = "0000000A-00BCDF10-1"


class SnapshotSQL(unittest.TestCase):
    def test_snapshot_is_the_first_transaction_setting(self):
        query = "SELECT 'x' -- keep the terminator outside the comment"
        self.assertEqual(online_pg.sql_at(ID, query),
                         "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;\n"
                         f"SET TRANSACTION SNAPSHOT '{ID}';\n{query}\n; COMMIT;")

    def test_refuse_malformed_or_injected_snapshot(self):
        for value in (None, ID.encode(), "", ID + "\n", ID + "'; COMMIT; --",
                      ID.lower(), ID[:-1] + "0", "1-2-3", ID + "０", ID + "1" * 10):
            with self.subTest(value=value), self.assertRaises(ValueError):
                online_pg.sql_at(value, "SELECT 1")


@unittest.skipUnless(os.name == "posix", "PostgreSQL backup service runs on Linux")
class SnapshotSession(unittest.TestCase):
    def setUp(self):
        self.env = {"PGPASSFILE": "/run/private-marker", "PGCONNECT_TIMEOUT": "5"}

    def session(self, body):
        popen = subprocess.Popen

        def launch(args, **kwargs):
            self.assertEqual(args, ["/usr/lib/postgresql/17/bin/psql", "-XqAtw",
                                    "-v", "ON_ERROR_STOP=1"])
            self.assertEqual(kwargs["env"], self.env)
            self.assertEqual(kwargs["stderr"], subprocess.DEVNULL)
            code = (
                "import sys, time\n"
                "line = sys.stdin.readline()\n"
                "assert line.startswith('BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;')\n"
                "assert line.endswith('SELECT pg_export_snapshot();\\n')\n"
                "assert 'idle_in_transaction_session_timeout' in line\n"
            )
            self.child = popen([sys.executable, "-IBu", "-c", code + body], **kwargs)
            return self.child

        self.enterContext(patch.object(online_pg.subprocess, "Popen", side_effect=launch))
        return online_pg.exported(self.env)

    def assert_reaped(self):
        self.assertIsNotNone(self.child.returncode)
        self.assertTrue(self.child.stdin.closed)
        self.assertTrue(self.child.stdout.closed)

    def test_hold_transaction_until_caller_finishes(self):
        script = (
            f"sys.stdout.write('{ID[:5]}')\n"
            "time.sleep(0.02)\n"
            f"print('{ID[5:]}')\n"
            "assert sys.stdin.readline() == 'COMMIT;\\n'\n"
            "assert sys.stdin.read() == ''\n"
        )
        with self.session(script) as snapshot:
            self.assertEqual(snapshot, ID)
            self.assertIsNone(self.child.poll())
        self.assert_reaped()
        self.assertEqual(self.child.returncode, 0)

    def test_reject_unexpected_output_without_disclosing_it(self):
        with self.assertRaisesRegex(RuntimeError, "acquire") as caught:
            with self.session("print('private-marker')\nprint('secret', file=sys.stderr)"):
                self.fail("invalid snapshot yielded")
        self.assertNotIn("private-marker", str(caught.exception))
        self.assertNotIn("secret", str(caught.exception))
        self.assert_reaped()

    def test_exporter_dies_before_response(self):
        with self.assertRaises(RuntimeError):
            with self.session("sys.exit(3)"):
                self.fail("missing snapshot yielded")
        self.assert_reaped()

    def test_timeout_on_partial_response(self):
        with patch.object(online_pg, "READY_TIMEOUT", 0.25), \
                self.assertRaisesRegex(RuntimeError, "Timeout"):
            with self.session("sys.stdout.write('0000')\ntime.sleep(60)"):
                self.fail("partial snapshot yielded")
        self.assert_reaped()

    def test_interrupt_reaps_exporter_and_preserves_original_exception(self):
        with self.assertRaises(KeyboardInterrupt):
            with self.session(f"print('{ID}')\ntime.sleep(60)"):
                raise KeyboardInterrupt
        self.assert_reaped()

    def test_disconnect_at_commit_fails_snapshot(self):
        with self.assertRaisesRegex(RuntimeError, "exporter failed"):
            with self.session(f"print('{ID}')\nsys.stdin.readline()\nsys.exit(2)"):
                pass
        self.assert_reaped()

    def test_timeout_on_commit(self):
        with patch.object(online_pg, "EXIT_TIMEOUT", 0.5), \
                self.assertRaisesRegex(RuntimeError, "Timeout"):
            with self.session(f"print('{ID}')\nsys.stdin.readline()\ntime.sleep(60)"):
                pass
        self.assert_reaped()


if __name__ == "__main__":
    unittest.main()
