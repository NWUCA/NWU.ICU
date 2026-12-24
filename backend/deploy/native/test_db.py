"""Isolated provisioning tests. No root, PostgreSQL or systemd required."""

from pathlib import Path
import os
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import db


class ProvisioningTests(unittest.TestCase):
    def setUp(self):
        self.password = "b7" * 32
        self.text = ("DB_NAME=sample\nDB_USER=reader\nDB_HOST=127.0.0.1\nDB_PORT=25432\n"
                     f"DB_PASSWORD={self.password}\n")
        self.settings = db.parse_env(self.text)

    def test_rejects_missing_duplicate_and_unsafe_values(self):
        for text in [
            self.text + "DB_NAME=duplicate",
            self.text.replace("DB_USER", "OTHER"),
            self.text.replace("reader", "pg_write_server_files"),
            self.text.replace("sample", "template1"),
            self.text.replace("reader", 'a";--'),
            self.text.replace("reader", "postgres"),
            self.text.replace("127.0.0.1", "0.0.0.0"),
            self.text.replace("25432", "5432"),
            self.text.replace("25432", "65536"),
            self.text.replace(self.password, "not-hex"),
        ]:
            with self.assertRaises(ValueError) as caught:
                db.parse_env(text)
            self.assertNotIn(self.password, str(caught.exception))

    def test_existing_port_or_name_blocks_even_stopped_clusters(self):
        for listing in ("17 nwuabc 15432 down", "16 main 25432 down", "bad line"):
            with self.assertRaises(ValueError):
                db.require_unused("nwuabc", "25432", listing)

    def test_password_never_in_error_or_argv(self):
        with patch.object(db.subprocess, "run") as proc, patch.object(db.sys, "stderr") as stderr:
            proc.return_value.returncode = 1
            proc.return_value.stderr = self.password
            with self.assertRaises(RuntimeError) as caught:
                db.run("psql", "-W", secret=self.password)
            self.assertNotIn(self.password, str(caught.exception))
            self.assertNotIn(self.password, str(proc.call_args.args))
            self.assertNotIn(self.password, str(proc.call_args.kwargs["env"]))
            stderr.write.assert_not_called()

    def simulate(self, valid):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = root / "etc/postgresql/17/nwuabc"
            data = root / "var/lib/postgresql/17/nwuabc"
            (root / "postgres").touch()
            (root / "etc/systemd/system").mkdir(parents=True)
            calls = []

            def run(*args, secret=None):
                calls.append(args)
                if args[0] == "locale":
                    return "en_US.utf8"
                if args[0] == "pg_createcluster":
                    config.mkdir(parents=True)
                    for filename in ("start.conf", "postgresql.conf", "pg_hba.conf"):
                        (config / filename).write_text("manual\n")
                if args[:2] == ("systemctl", "show"):
                    return str(210 << 20) if "MemoryMax" in args else "0"
                if args[0] == "runuser" and "data_directory" in args[-1]:
                    prefix = str(data) if valid else "/another/cluster"
                    return f"{prefix}|{config}/postgresql.conf|127.0.0.1|25432|17"
                if args[0] == "runuser" and "-XqAtW" in args:
                    self.assertEqual(secret, self.password + "\n")
                    return "sample|reader|en_US.utf8|en_US.utf8|UTF8|1"
                return ""

            with patch.object(db, "Path", lambda x: root / x.lstrip("/")), \
                    patch.object(db, "PG", root), patch.object(db, "run", side_effect=run), \
                    patch.object(os, "O_NOFOLLOW", getattr(os, "O_NOFOLLOW", 0), create=True), \
                    patch.object(db, "require_unused"):
                if valid:
                    db.provision("nwuabc", self.settings)
                    self.assertEqual((config / "start.conf").read_text(), "auto\n")
                    self.assertEqual((config / "pg_hba.conf").read_text(),
                                     'local all postgres peer\nhost "sample" "reader" 127.0.0.1/32 scram-sha-256\n')
                    self.assertNotIn(self.password, str(calls))
                    with self.assertRaisesRegex(ValueError, "already exists"):
                        db.provision("nwuabc", self.settings)
                else:
                    with self.assertRaisesRegex(ValueError, "wrong cluster"):
                        db.provision("nwuabc", self.settings)
                    self.assertNotIn("CREATE ROLE", str(calls))
                    self.assertEqual((config / "start.conf").read_text(), "manual\n")

    def test_wrong_cluster_never_provisions(self):
        self.simulate(False)

    def test_hba_and_no_overwrite(self):
        self.simulate(True)


if __name__ == "__main__":
    unittest.main()
