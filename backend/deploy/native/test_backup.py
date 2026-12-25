"""Offline backup/restore tests. No external database, systemd or bucket."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import backup


def digest(data):
    return hashlib.sha256(data).hexdigest()


class Recovery(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.release = self.base / ("1" * 40)
        self.data, self.target = self.base / "source", self.base / "recovered"
        self.points = self.base / "points"
        self.points.mkdir(mode=0o700)
        self.env = self.base / "site.env"
        self.env.write_bytes(b"fixture only")
        for path in (self.data, self.target):
            for name in (*backup.shared.LOCAL, "tmp"):
                (path / name).mkdir(parents=True)
        (self.data / "media/a.jpg").write_bytes(b"avatar")
        (self.data / "resources/unused").write_bytes(b"old material")
        (self.data / "guest-uploads/somebody").mkdir()
        (self.data / "guest-uploads/somebody/staged").write_bytes(b"anon")
        (self.release / "dist").mkdir(parents=True)
        (self.release / "nwuicu").write_bytes(b"Rust")
        (self.release / "dist/index.html").write_bytes(b"homepage")
        body = json.dumps({"commit": self.release.name}).encode()
        (self.release / "dist/release.json").write_bytes(body)
        (self.release / "native.json").write_text(json.dumps(dict(
            commit=self.release.name, nwuicu=digest(b"Rust"), frontend=digest(body))))
        self.app = MagicMock()
        self.options = dict(run_app=self.app, uid=10001, gid=10001)
        self.cfg = dict(DB_NAME="foo", DB_USER="owner", DB_HOST="127.0.0.1", DB_PORT="25777",
                        DB_PASSWORD="0" * 64, FILE_STORAGE_MODE="r2")
        self.roots(self.data)

    def roots(self, data):
        self.cfg.update(MEDIA_ROOT=str(data / "media"), RESOURCE_STORAGE_ROOT=str(data / "resources"),
                        GUEST_UPLOAD_ROOT=str(data / "guest-uploads"), TMPDIR=str(data / "tmp"))

    def mock(self, obj, attr, **kwargs):
        ctx = patch.object(obj, attr, **kwargs)
        self.addCleanup(ctx.stop)
        return ctx.start()

    def create(self, *, pending=False, private_bytes=20, online=False, mode="r2", change=None,
               check=None):
        self.mock(backup, "_private", side_effect=backup.physical)
        self.mock(backup, "_environment", return_value=self.cfg)
        self.mock(backup.shared, "_owned", return_value=None)
        self.db = self.mock(backup, "Database").return_value
        self.db.mode = self.cfg["FILE_STORAGE_MODE"] = mode
        self.db.name, self.db.user = "foo", "owner"
        self.db.sql.side_effect = lambda sql: str(private_bytes) if "staging_key" in sql else "20"
        self.db.preflight.return_value = ["UTF8", "C"]
        self.db.summary.return_value = {"rows": {"example": 2}, "extensions": "pg_trgm=1.6"}
        self.db.catalog.return_value = ({digest(b"object"): 6}, {"media/a.jpg": [6, digest(b"avatar")]})

        def write(stage):
            (stage / "site.dump").write_bytes(b"archive")
            (stage / "site.list").write_bytes(b"listing")

        self.db.dump.side_effect = write
        key = "a" * 32
        if online:
            view = self.view = self.db.consistent.return_value.__enter__.return_value
            view.token = "00000001-000000A1-1"
            view.storage_version.return_value = self.db.storage_version.return_value = "catalog-1"
            view.summary.return_value = self.db.summary.return_value
            view.dump.side_effect = write
            view.catalog.return_value = self.db.catalog.return_value
            view.sql.side_effect = lambda query: "20" if "database_size" in query else "t"
            view.media_references.return_value = []
            self.guest = "b" * 32 + "-4/" + "c" * 32
            guest = self.data / "guest-uploads" / self.guest
            guest.parent.mkdir()
            guest.write_bytes(b"anon")
            (guest.parent / ".receiving").write_bytes(b"")
            sources = [dict(file="", staging_key=self.guest, size=4, content_hash=digest(b"anon"))]
            if pending:
                sources.append(dict(file="", staging_key="pending/v1/" + key, size=7,
                                    content_hash=digest(b"private")))
            view.staged_rows.return_value = dict(common_resourceuploadrequest=[],
                                                common_resourceuploadfile=sources)
            if change:
                change(view)

        def call(args, stdin):
            if args[1] == "save-staging" and pending:
                (Path(args[-1]) / key).write_bytes(b"private")
            if args[1] == "restore-staging":
                self.assertEqual((Path(args[-1]) / key).read_bytes(), b"private")
            return (b'{"objects":1,"verification":"sample","verified_objects":1,'
                    b'"verified_bytes":6,"unreferenced_retained":[]}\n'
                    b'{"pending_cleanup_cancelled":0}\n')

        self.app.side_effect = call
        point = backup.snapshot(self.data, self.env, self.release, self.points, **self.options,
                                online=online, before_publish=check)
        calls = self.app.call_args_list
        expected = ["verify"] if online and not pending else ["verify", "save-staging"]
        self.assertEqual([c.args[0][1] for c in calls], expected)
        options = ["--catalog-only"] if mode == "r2" else []
        self.assertEqual(calls[0].args, (["storage", "verify", *options], None))
        if online and pending:
            self.assertEqual(calls[-1].args[0][2:4], ["--snapshot", self.view.token])
            self.assertNotIn("--frozen", calls[-1].args[0])
        self.app.reset_mock()
        self.roots(self.target)
        return point

    def test_online_data_and_metadata_share_snapshot_and_exclude_incoming(self):
        def validate(stage):
            self.assertTrue(stage.name.startswith(".capture-"))
            self.assertTrue((stage / "manifest.json").is_file())
            self.db.consistent.return_value.__exit__.assert_called_once()

        point = self.create(online=True, pending=True, check=validate)
        self.db.preflight.assert_called_once_with(empty=False, online=True)
        self.db.summary.assert_not_called()
        self.db.dump.assert_not_called()
        self.view.dump.assert_called_once()
        self.view.summary.assert_called_once()
        self.view.staged_rows.assert_called_once()
        files = backup.verify(point)["files"]
        self.assertEqual(files["guest-uploads/" + self.guest], [4, digest(b"anon")])
        self.assertFalse(any("receiving" in k or "somebody" in k for k in files))
        self.assertTrue(any(k.startswith("pending/") for k in files))

    def test_online_catalog_race_discards_unpublished_point(self):
        def change(view):
            view.storage_version.return_value = "catalog-2"

        with self.assertRaisesRegex(ValueError, "Storage changed"):
            self.create(online=True, change=change)
        self.assertFalse(any(self.points.iterdir()))
        self.view.dump.assert_not_called()

    def test_online_disappearing_guest_file_does_not_publish(self):
        def change(view):
            (self.data / "guest-uploads" / self.guest).unlink()

        with self.assertRaises(FileNotFoundError):
            self.create(online=True, change=change)
        self.assertFalse(any(self.points.iterdir()))

    def test_online_detects_same_size_media_replacement(self):
        def change(view):
            (self.data / "media/a.jpg").write_bytes(b"alter!")

        with self.assertRaisesRegex(ValueError, "image digest"):
            self.create(online=True, change=change)
        self.assertFalse(any(self.points.iterdir()))

    def test_online_rejects_links_in_parent(self):
        def change(view):
            (self.data / "media").rename(self.data / "real")
            (self.data / "media").symlink_to(self.data / "real")

        with self.assertRaises(OSError):
            self.create(online=True, change=change)
        self.assertFalse(any(self.points.iterdir()))

    def test_online_local_preserves_unindexed_and_empty_folders(self):
        (self.data / "resources/.hidden").mkdir()
        point = self.create(online=True, mode="local")
        files = backup.verify(point)["files"]
        self.assertIsNone(files["resources/.hidden"])
        self.assertIn("resources/unused", files)
        self.assertNotIn("objects.json", files)

    def test_online_local_refuses_inflight_publisher(self):
        def change(view):
            view.sql.side_effect = None
            view.sql.return_value = "f"

        with self.assertRaisesRegex(ValueError, "publication"):
            self.create(online=True, mode="mirror", change=change)
        self.assertFalse(any(self.points.iterdir()))

    def test_online_local_refuses_publication_receipt_created_after_verification(self):
        # Rust rejects existing unfinished files. A crash after its scan can
        # leave a new receipt linked to the published file but no active lock.
        def change(view):
            receipt = self.data / "resources" / (".nwu-publish-" + "a" * 64)

            def acquire():
                receipt.hardlink_to(self.data / "resources/unused")
                return view

            self.db.consistent.return_value.__enter__.side_effect = acquire

        with self.assertRaisesRegex(ValueError, "publication"):
            self.create(online=True, mode="local", change=change)
        self.view.dump.assert_not_called()
        self.assertFalse(any(self.points.iterdir()))

    def test_online_callback_failure_leaves_no_point(self):
        def reject(stage):
            raise RuntimeError("restarted")

        with self.assertRaisesRegex(RuntimeError, "restarted"):
            self.create(online=True, check=reject)
        self.assertFalse(any(self.points.iterdir()))

    def test_online_rechecks_space_for_new_pending_uploads(self):
        entries = [{"staging_key": "pending/v1/" + "a" * 32, "size": 400},
                   {"staging_key": "guest", "size": 140}]
        with patch.object(backup.shared, "_space") as space:
            backup._live_space(self.data, self.points, {"common_resourceuploadfile": entries}, 200, 1000)
        space.assert_called_once_with(self.points, 1940)

    def test_snapshot_token_passed_to_dump_and_checks(self):
        db = backup.Database(self.cfg)
        db.run = MagicMock(return_value=b"1\n")
        token = "00000001-000000AB-1"
        with patch.object(backup.online_pg, "exported") as export, patch.object(db, "auth"):
            export.return_value.__enter__.return_value = token
            with db.consistent() as view:
                self.assertEqual(view.sql("SELECT 1"), "1")
                view.dump(self.points)
        sql, dump = db.run.call_args_list[:2]
        self.assertIn(token.encode(), sql.kwargs["input"])
        self.assertIn("--snapshot=" + token, dump.args)
        self.assertIsNone(db.token)
        with self.assertRaisesRegex(ValueError, "quiescence"):
            db.preflight(empty=True, online=True)

    def load(self, point, rehearsal=False):
        return backup.restore(self.target, self.env, point, rehearsal=rehearsal, **self.options)

    def test_snapshot_retains_release_and_only_required_media(self):
        point = self.create()
        self.assertEqual(backup.verify(point)["commit"], self.release.name)
        self.assertEqual((point / "release/nwuicu").read_bytes(), b"Rust")
        self.assertEqual((point / "release/dist/index.html").read_bytes(), b"homepage")
        self.assertFalse(any((point / "resources").iterdir()))
        self.load(point, rehearsal=True)
        self.assertEqual((self.target / "media/a.jpg").read_bytes(), b"avatar")
        self.assertEqual((self.target / "guest-uploads/somebody/staged").read_bytes(), b"anon")
        self.app.assert_called_once_with(["storage", "verify", "--sample", "--verify-staging"], None)

    def test_tamper_stops_before_restore(self):
        point = self.create()
        for name in ("site.dump", "manifest.json", "release/nwuicu", "config/site.env",
                     "release/dist/index.html", "guest-uploads/somebody/staged", "objects.json"):
            with self.subTest(name=name):
                path = point / name
                previous = path.read_bytes()
                path.write_bytes(b"changed")
                with self.assertRaises(ValueError):
                    self.load(point)
                path.write_bytes(previous)
        self.db.load.assert_not_called()

    def test_shared_filesystem_needs_two_temporary_copies_of_pending(self):
        # One large private upload outweighs the rest of the point.
        with patch.object(backup.shared, "_space") as space:
            self.create(pending=True, private_bytes=2**30)
        space.assert_called_once_with(self.points, backup.shared._local_size(self.release) + 2**31)

    def test_private_staging_requires_writable_restore(self):
        point = self.create(pending=True)
        with self.assertRaisesRegex(ValueError, "read-only rehearsal"):
            self.load(point, rehearsal=True)
        self.db.load.assert_not_called()
        self.app.assert_not_called()
        self.load(point)
        self.assertEqual([c.args[0][1] for c in self.app.call_args_list], ["restore-staging", "prepare"])
        self.assertEqual(self.app.call_args_list[-1].args[0],
                         ["storage", "prepare", "--manifest-stdin", "--verify-staging"])
        self.assertEqual(json.loads(self.app.call_args_list[-1].args[1]), backup.verify(point)["files"])

    def test_migrate_single_host_point_from_verified_archive(self):
        point = self.create()
        config = point / "config"
        for filename in ("compose.yaml", "Caddyfile", "node.caddy"):
            (config / filename).write_bytes(b"fixture")
        (config / "frontend.json").write_bytes((point / "release/dist/release.json").read_bytes())
        descriptor = dict(commit=self.release.name)
        for key, filename in (("frontend", "frontend.json"), ("compose", "compose.yaml"), ("config", "site.env")):
            descriptor[key] = digest((config / filename).read_bytes())
        (config / "release.json").write_text(json.dumps(descriptor))
        archive = dict(owner="src", extensions="pg_trgm=1.6", dump="site.dump", tables="public.example")
        pg = dict(major=17, business="src", user="src", databases={"src": archive}, rows={"example": 2})
        files = backup.inventory(point)
        files.pop("SHA256SUMS")
        files.pop("manifest.json")
        manifest = dict(format=backup.shared.TAG, commit=self.release.name, mode="r2", postgres=pg, files=files)

        def seal():
            data = json.dumps(manifest).encode()
            (point / "manifest.json").write_bytes(data)
            (point / "SHA256SUMS").write_text(f"{digest(data)}  manifest.json\n")

        seal()
        with self.assertRaisesRegex(ValueError, "locale"):
            backup.restore(self.target, self.env, point, rehearsal=True, from_compose=True, **self.options)
        pg["major"] = 16
        seal()
        with self.assertRaisesRegex(ValueError, "PG17"):
            backup.verify_compose(point)
        pg["major"] = 17
        seal()
        self.db.preflight.return_value = [6, "en_US.utf8", "en_US.utf8", "c", None]
        backup.restore(self.target, self.env, point, rehearsal=True, from_compose=True, **self.options)
        self.db.load.assert_called_once_with(point)
        (config / "site.env").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "checksum"):
            backup.verify_compose(point)

    def test_refuse_wrong_destination(self):
        point = self.create()
        self.roots(self.data)
        with self.assertRaisesRegex(ValueError, "storage root"):
            self.load(point)
        self.roots(self.target)
        (self.target / "guest-uploads/exists").write_bytes(b"keep")
        with self.assertRaisesRegex(ValueError, "empty physical mounts"):
            self.load(point)
        self.db.load.assert_not_called()

    def test_restored_rows_must_match_before_r2_restore(self):
        point = self.create(pending=True)
        self.db.summary.return_value["rows"]["example"] = 3
        with self.assertRaisesRegex(ValueError, "table counts"):
            self.load(point)
        self.app.assert_not_called()

    def test_legacy_binary_cancels_only_restored_remote_cleanup_tasks(self):
        point = self.create()
        self.db.sql.reset_mock()
        self.app.side_effect = None
        self.app.return_value = b'{"objects":1,"unreferenced_retained":[]}\n'
        self.load(point)
        self.db.sql.assert_called_once()
        self.assertIn("WHERE key LIKE 'pending/v1/%'", self.db.sql.call_args.args[0])

    def test_native_database_guards(self):
        for key, value in (("DB_HOST", "db"), ("DB_NAME", "template0"), ("DB_NAME", "bad;"),
                           ("DB_USER", "postgres"), ("DB_PORT", "0"), ("DB_PASSWORD", "bad")):
            with self.assertRaises(ValueError):
                backup.Database({**self.cfg, key: value})
        db = backup.Database(self.cfg)
        self.assertNotIn(self.cfg["DB_PASSWORD"], str(db.env))
        db.sql = MagicMock(side_effect=["t", "f"])
        with self.assertRaisesRegex(ValueError, "empty database"):
            db.preflight(empty=True)
        db.sql = MagicMock(return_value="f")
        with self.assertRaisesRegex(ValueError, "unprivileged owner"):
            db.preflight(empty=False)

    def test_reject_unsafe_catalog(self):
        db = backup.Database(self.cfg)
        for name in ("media/../secret", "resources/local", "/etc/hosts", "media//double"):
            db.sql = MagicMock(return_value=json.dumps([name, 1, "b" * 64, True]))
            with self.assertRaisesRegex(ValueError, "media path"):
                db.catalog()

    def test_invalid_remote_id_never_reaches_restic(self):
        run = self.mock(backup, "_restic")
        with self.assertRaises(ValueError):
            backup.fetch("latest", self.target)
        run.assert_not_called()

    @unittest.skipUnless(shutil.which(os.environ.get("RESTIC_BIN", "restic")), "requires restic")
    def test_encrypted_r2_point_round_trip_without_published_bodies(self):
        point = self.create(online=True, pending=True)
        key = self.base / "key"
        key.write_text(os.urandom(32).hex())
        key.chmod(0o600)
        env = dict(RESTIC_BIN=shutil.which(os.environ.get("RESTIC_BIN", "restic")),
                   RESTIC_REPOSITORY=str(self.base / "repo"), RESTIC_PASSWORD_FILE=str(key),
                   RESTIC_CACHE_DIR=str(self.base / "cache"), HOME=str(self.base), PATH=os.environ["PATH"])
        with patch.dict(os.environ, env, clear=True):
            backup._restic("init")
            snapshot = backup.push(point)
            fetched = backup.fetch(snapshot, self.points / "fetched")
        self.assertEqual(backup.verify(fetched), backup.verify(point))
        self.assertFalse(any((fetched / "resources").iterdir()))
        self.assertEqual((fetched / "guest-uploads" / self.guest).read_bytes(), b"anon")
        self.assertEqual((fetched / "pending" / ("a" * 32)).read_bytes(), b"private")
        self.load(fetched)

    @unittest.skipUnless(os.name == "posix", "POSIX permissions")
    def test_unsafe_permissions(self):
        self.env.chmod(0o644)
        with self.assertRaises(ValueError):
            backup._environment(self.env)
        self.points.chmod(0o755)
        with self.assertRaises(ValueError):
            backup._private(self.points)


if __name__ == "__main__":
    unittest.main()
