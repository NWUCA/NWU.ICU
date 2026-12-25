import hashlib
import io
import json
import os
import secrets
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from deploy.single import backup as b


def sample(point, frontend="a" * 40):
    point.mkdir(mode=0o700)
    for name in (*b.LOCAL, "config", "pending", "resources/目录"):
        (point / name).mkdir()
    for name in ("site.dump", "site.list", "resources/目录/.hidden", "config/site.env",
                 "config/Caddyfile", "config/node.caddy", "config/compose.yaml"):
        (point / name).write_text(name)
    b.pg.save(point / "config/frontend.json", {"commit": frontend})
    files = b.pg.inventory(point)
    b.pg.save(point / "config/release.json", {
        "commit": "a" * 40,
        "config": files["config/site.env"][1],
        "frontend": files["config/frontend.json"][1],
        "compose": files["config/compose.yaml"][1],
    })
    manifest = {
        "format": b.TAG, "commit": "a" * 40, "mode": "local", "files": b.pg.inventory(point),
        "postgres": {"user": "test", "business": "site", "major": 17},
    }
    b.pg.save(point / b.MANIFEST, manifest)
    expected = hashlib.sha256((point / b.MANIFEST).read_bytes()).hexdigest()
    (point / "SHA256SUMS").write_text(f"{expected}  {b.MANIFEST}\n")
    return manifest


class StagingTests(unittest.TestCase):
    def test_r2_backup_never_requests_an_inventory_or_sample(self):
        for mode in ("r2", "mirror", "local"):
            run = Mock()
            b.verify_snapshot_source(mode, run)
            options = ["--catalog-only"] if mode == "r2" else []
            run.assert_called_once_with(["storage", "verify", *options], None)

    def test_recovery_reports_only_aggregate_r2_checks(self):
        run = Mock(return_value=(
            b'{"staged":0}\n'
            b'{"objects":51,"unreferenced_retained":["sensitive-key"],"verification":"sample",'
            b'"verified_objects":3,"verified_bytes":127}\n'
            b'{"pending_cleanup_cancelled":2}\n'
        ))
        sql = Mock()
        with patch("sys.stdout", new_callable=io.StringIO) as report:
            b.prepare_storage("r2", run, {}, restored_sql=sql)
        sql.assert_not_called()
        run.assert_called_once_with(["storage", "prepare", "--manifest-stdin", "--verify-staging"], b"{}")
        self.assertIn("R2 sample objects 51 verified 3 bytes 127 unreferenced retained 1", report.getvalue())
        self.assertIn("Cancelled historical staging cleanups 2", report.getvalue())
        self.assertNotIn("sensitive-key", report.getvalue())

    def test_legacy_rehearsal_without_sampling_receipt_warns_without_retry(self):
        run = Mock(return_value=b'{"objects":4,"unreferenced_retained":[]}\n')
        sql = Mock()
        with patch("sys.stderr", new_callable=io.StringIO) as report:
            b.prepare_storage("r2", run, {}, restored_sql=sql, rehearsal=True)
        sql.assert_not_called()
        run.assert_called_once_with(["storage", "verify", "--sample", "--verify-staging"], None)
        self.assertIn("Legacy rehearsals check inventory only", report.getvalue())

    def test_legacy_restore_protects_remote_staging_and_stops_on_sql_error(self):
        for mode in ("mirror", "r2"):
            sql = Mock(side_effect=RuntimeError("database error"))
            with self.subTest(mode=mode), self.assertRaisesRegex(RuntimeError, "database error"):
                b.prepare_storage(mode, Mock(return_value=b'{"objects":4}\n'), {}, restored_sql=sql)
            sql.assert_called_once()
            self.assertIn("to_regclass('public.pending_cleanup')", sql.call_args.args[0])
            self.assertIn("DELETE FROM public.pending_cleanup WHERE key LIKE 'pending/v1/%'",
                          sql.call_args.args[0])

    def test_local_and_modern_mirror_recovery_do_not_run_legacy_sql(self):
        sql = Mock()
        b.prepare_storage("local", Mock(return_value=b""), {}, restored_sql=sql)
        b.prepare_storage("mirror", Mock(return_value=b'{"pending_cleanup_cancelled":0}'), {}, restored_sql=sql)
        sql.assert_not_called()

    def test_checks_pending_bytes_and_all_guest_references(self):
        private, guest = "b" * 32, "c" * 32 + "-1/" + "d" * 32
        rows = {
            "common_resourceuploadrequest": [{"id": "42", "status": "publish_failed"}],
            "common_resourceuploadfile": [
                {"file": "", "upload_request_id": "42", "content_hash": "a" * 64,
                 "size": "1", "staging_key": key}
                for key in ["pending/v1/" + private, guest]
            ],
        }
        files = {"pending/" + private: [1, "a" * 64], "guest-uploads/" + guest: [1, "a" * 64]}
        b._staging(rows, files)
        for invalid in [
            {**files, "pending/" + private: [1, "c" * 64]},
            {**files, "guest-uploads/" + guest: [0, "a" * 64]},
            {**files, "pending/extra": [0, "a" * 64]},
            {},
        ]:
            with self.assertRaises(ValueError):
                b._staging(rows, invalid)
        for key in ("", "../" + guest, "pending/v1/../" + private):
            rows["common_resourceuploadfile"][0]["staging_key"] = key
            with self.assertRaises(ValueError):
                b._staging(rows, files)


@unittest.skipUnless(os.name == "posix", "Linux host permissions and bind mounts")
class RecoveryPointTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.point = self.root / "source"
        self.meta = sample(self.point)

    def test_verify_checks_hidden_files_and_added_paths(self):
        self.assertEqual(b.verify(self.point), self.meta)
        extra = self.point / "extra"
        extra.mkdir()
        with self.assertRaises(ValueError):
            b.verify(self.point)
        extra.rmdir()
        (self.point / "resources/目录/.hidden").write_text("changed")
        with self.assertRaises(ValueError):
            b.verify(self.point)

    def test_corrupt_manifest_and_symlinks(self):
        target = self.point / "guest-uploads/linked"
        target.symlink_to(self.point / "site.dump")
        with self.assertRaises(ValueError):
            b.verify(self.point)
        target.unlink()
        (self.point / "SHA256SUMS").write_text("changed")
        with self.assertRaises(ValueError):
            b.verify(self.point)

    def test_mixed_revisions_rejected_even_with_matching_checksums(self):
        sample(self.root / "other", frontend="b" * 40)
        with self.assertRaisesRegex(ValueError, "Release mismatch"):
            b.verify(self.root / "other")

    def test_nonempty_target_stops_before_restore(self):
        with patch.object(b, "_connection", return_value=("test", "site")), \
             patch.object(b.pg, "sql", side_effect=["170001", "f"]), \
             patch.object(b.pg, "docker") as docker:
            with self.assertRaisesRegex(ValueError, "fresh empty"):
                b.restore("a" * 64, self.root, self.point)
            docker.assert_not_called()
        self.assertEqual(b.verify(self.point), self.meta)

    def test_space_checks_guest_and_private_data(self):
        for name in ("tmp", "guest-uploads"):
            (self.root / name).mkdir()
        (self.root / "guest-uploads/file").write_bytes(b"12345")
        with patch.object(b, "_connection", return_value=("test", "site")), \
             patch.object(b.pg, "sql", side_effect=["12", "3", "4"]), \
             patch.object(b, "_space") as space:
            b._preflight("db", self.root, self.root, "r2")
            self.assertEqual([c.args[1] for c in space.call_args_list], [4, 24])

    def test_private_scratch_is_isolated_and_removed(self):
        scratch = self.root / "tmp"
        scratch.mkdir()
        stage = self.root / "stage"
        stage.mkdir()
        def run_app(args, stdin):
            self.assertIsNone(stdin)
            self.assertEqual(args[2:4], ["--frozen", "--target"])
            local = scratch / Path(args[4]).name
            self.assertTrue(args[4].startswith("/app/tmp/staging-"))
            if args[1] == "save-staging":
                (local / "source").write_bytes(b"pending")
            else:
                self.assertEqual((local / "source").read_bytes(), b"pending")
        for restore in (False, True):
            b._private(self.root, stage, os.getuid(), os.getgid(), run_app, restore=restore)
            self.assertFalse(any(scratch.iterdir()))
        self.assertEqual((stage / "pending/source").read_bytes(), b"pending")

    @unittest.skipUnless(shutil.which(os.environ.get("RESTIC_BIN", "restic")), "requires restic")
    def test_real_encrypted_roundtrip_and_no_overwrite(self):
        key = self.root / "secret"
        key.write_text(secrets.token_hex(32))
        key.chmod(0o600)
        env = {
            "RESTIC_BIN": shutil.which(os.environ.get("RESTIC_BIN", "restic")),
            "RESTIC_REPOSITORY": str(self.root / "repository"),
            "RESTIC_PASSWORD_FILE": str(key),
            "RESTIC_CACHE_DIR": str(self.root / "cache"),
            "PATH": os.environ["PATH"], "HOME": str(self.root),
        }
        dest = self.root / "output"
        with patch.dict(os.environ, env, clear=True):
            b._restic("init")
            snapshot = b.push(self.point, full=True)
            self.assertEqual(b.verify(b.fetch(snapshot, dest)), self.meta)
            with self.assertRaises(ValueError):
                b.fetch(snapshot, dest)
            with self.assertRaises(ValueError):
                b.fetch("latest", self.root / "other")
            self.assertEqual(b.verify(dest), self.meta)

    def test_restic_payload_read_is_explicit_only(self):
        key = self.root / "secret"
        key.write_text("fake")
        snapshot = "a" * 64
        for full in (False, True):
            with patch.dict(os.environ, RESTIC_PASSWORD_FILE=str(key), RESTIC_REPOSITORY="s3:example"), \
                 patch.object(b.secrets, "token_hex", return_value="batch"), \
                 patch.object(b, "_restic", side_effect=[
                     json.dumps({"snapshot_id": snapshot}), json.dumps(self.meta), b"", b"",
                     json.dumps([{"id": snapshot, "tags": ["single-batch", b.TAG]}]),
                 ]) as restic:
                self.assertEqual(b.push(self.point, full=full), snapshot)
                self.assertEqual(restic.call_args_list[2].args, ("check", "--read-data") if full else ("check",))
                self.assertEqual([c.args[0] for c in restic.call_args_list],
                                 ["backup", "dump", "check", "tag", "snapshots"])
