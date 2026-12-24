"""Local retention tests, using only temporary files and the native verifier."""

from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import backup
import retention


class LocalRetention(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.points = self.root / "points"
        self.points.mkdir(mode=0o700)
        # Preserve the physical-path and 0700 permission checks on a non-root runner.
        self.enterContext(patch.object(backup, "_private", backup.shared.private_dir))
        self.old = self.point(1)
        self.previous = self.point(2)
        self.fresh = self.point(3)

    def point(self, day, *, microsecond=0, suffix="0123456789ab", business="sample", user="owner"):
        created = datetime(2026, 1, day, microsecond=microsecond, tzinfo=timezone.utc)
        point = self.points / (created.strftime("%Y%m%dT%H%M%SZ-") + suffix)
        point.mkdir(mode=0o700)
        for folder in (*backup.shared.LOCAL, "pending", "config", "release/dist"):
            (point / folder).mkdir(parents=True)
        for name in ("site.dump", "site.list", "config/site.env", "release/nwuicu", "release/dist/index.html"):
            (point / name).write_bytes(b"data")
        commit = "1" * 40
        release = json.dumps(dict(commit=commit)).encode()
        (point / "release/dist/release.json").write_bytes(release)
        backup.common.save(point / "release/native.json", dict(
            commit=commit, nwuicu=hashlib.sha256(b"data").hexdigest(),
            frontend=hashlib.sha256(release).hexdigest()))
        manifest = point / backup.MANIFEST
        backup.common.save(manifest, dict(
            format=backup.FORMAT, created=created.isoformat(), commit=commit, mode="local",
            postgres=dict(major=17, business=business, user=user), files=backup.inventory(point)))
        (point / "SHA256SUMS").write_text(f"{hashlib.sha256(manifest.read_bytes()).hexdigest()}  {manifest.name}\n")
        return point

    def prune(self, **kw):
        return retention.prune_local(self.points, self.fresh, 2, backup.verify, **kw)

    def test_name_parser_is_utc_and_rejects_invalid_dates_and_suffixes(self):
        self.assertEqual(retention.point_time(self.old), datetime(2026, 1, 1, tzinfo=timezone.utc))
        for name in ("20260229T000000Z-0123456789ab", "20260101T240000Z-0123456789ab",
                     "20260101T000000Z-0123456789Ax", self.old.name + ".bak"):
            with self.assertRaises(ValueError):
                retention.point_time(Path(name))

    def test_preview_and_retry_keep_two_ignore_staging_and_foreign_names(self):
        unrelated = [self.points / name for name in (".capture-working", "notes", self.old.name + ".tmp")]
        for directory in unrelated:
            directory.mkdir()
        self.assertEqual(self.prune(dry_run=True), [self.old])
        self.assertTrue(self.old.exists())
        self.assertEqual(self.prune(), [self.old])
        self.assertEqual(set(self.points.iterdir()), {*unrelated, self.previous, self.fresh})
        self.assertEqual(self.prune(), [])

    def test_microseconds_override_random_suffix_and_mtime(self):
        later = self.point(2, microsecond=123, suffix="000000000000")
        self.old.touch()
        self.assertEqual(self.prune(), [self.old, self.previous])
        self.assertEqual(set(self.points.iterdir()), {later, self.fresh})

    def test_corrupt_survivor_or_candidate_blocks_all_deletions(self):
        for path in (self.previous, self.old, self.fresh):
            with self.subTest(point=path.name):
                (path / "site.dump").write_bytes(b"oops")
                with self.assertRaises(ValueError):
                    self.prune()
                self.assertTrue(self.old.exists())
                (path / "site.dump").write_bytes(b"data")

    def test_mixed_owners_or_databases_block_all_deletions(self):
        for key in ("business", "user"):
            with self.subTest(key=key):
                other = self.point(1, microsecond=1, suffix="0123456789ac", **{key: "other"})
                with self.assertRaisesRegex(ValueError, "identities"):
                    self.prune()
                self.assertTrue(self.old.exists())
                other.rename(self.root / key)

    def test_time_reversal_or_duplicate_timestamp_never_deletes_fresh(self):
        for day in (3, 4):
            with self.subTest(day=day):
                newer = self.point(day, suffix="0123456789ac")
                with self.assertRaisesRegex(ValueError, "times conflict"):
                    self.prune()
                self.assertTrue(self.fresh.exists() and self.old.exists())
                newer.rename(self.root / str(day))

    def test_renamed_point_must_match_its_manifest_timestamp(self):
        self.previous.rename(self.points / self.previous.name.replace("20260102", "20251201"))
        with self.assertRaisesRegex(ValueError, "metadata"):
            self.prune()
        self.assertTrue(self.old.exists())

    def test_symlink_is_never_followed(self):
        target = self.old.rename(self.root / "protected")
        self.old.symlink_to(target, target_is_directory=True)
        with self.assertRaises(ValueError):
            self.prune()
        self.assertTrue((target / "site.dump").is_file())

    def test_unsafe_parent_fresh_or_keep_never_delete(self):
        alias = self.root / "alias"
        alias.symlink_to(self.points, target_is_directory=True)
        for root, fresh, keep in ((alias, alias / self.fresh.name, 2),
                                  (self.points, self.root / self.fresh.name, 2),
                                  (self.points, self.fresh, 0),
                                  (self.points, self.fresh, True)):
            with self.assertRaises(ValueError):
                retention.prune_local(root, fresh, keep, backup.verify)
        self.points.chmod(0o755)
        with self.assertRaises(ValueError):
            self.prune()
        self.assertTrue(self.old.exists())

    def test_directory_swap_during_validation_aborts_before_removal(self):
        def swapped(path):
            result = backup.verify(path)
            if path == self.previous:
                self.old.rename(self.root / "original")
                self.old.mkdir()
            return result

        with self.assertRaisesRegex(ValueError, "directory changed"):
            retention.prune_local(self.points, self.fresh, 2, swapped)
        self.assertTrue(self.old.is_dir())
        self.assertTrue((self.root / "original/site.dump").exists())

    def remote(self, path, char):
        return dict(id=char * 64, tags=["native-" + char * 24, backup.FORMAT], paths=[str(path)])

    def repository(self, failure=None):
        first = self.remote(self.fresh.with_name("20260102T235959Z-111111111111"), "a")
        newest = self.remote(self.fresh, "f")
        extra = self.remote(self.old, "b")
        extra["tags"].append("protected")
        rows = [first, newest, extra]
        calls = []

        def restic(command, *args):
            calls.append(command)
            if command == failure:
                raise RuntimeError("remote error")
            if command == "snapshots":
                return json.dumps(rows)
            if command == "dump":
                return (self.fresh / backup.MANIFEST).read_bytes()
            if command == "forget":
                self.assertEqual(args, (first["id"],))
                rows.remove(first)
            if command == "prune":
                self.assertEqual(args, ("--max-repack-size", "64M"))

        self.enterContext(patch.object(backup, "_restic", side_effect=restic))
        return newest["id"], rows, calls

    def test_retry_verifies_pair_then_reclaims_remote_and_local(self):
        hong_kong(self)
        sid, rows, calls = self.repository()
        retention.rotate(self.points, sid)
        self.assertEqual(calls, ["snapshots", "dump"])
        self.assertTrue(self.old.exists())
        calls.clear()
        retention.rotate(self.points, sid, dry_run=False)
        self.assertEqual(calls, ["snapshots", "dump", "check", "forget", "prune", "check", "snapshots"])
        self.assertEqual([x["id"][0] for x in rows], ["f", "b"])
        self.assertFalse(self.old.exists())
        self.assertTrue(self.previous.is_dir() and self.fresh.is_dir())
        calls.clear()
        retention.rotate(self.points, sid, pushed=self.fresh, dry_run=False)
        self.assertNotIn("forget", calls)

    def test_post_prune_failure_preserves_all_local_copies(self):
        hong_kong(self)
        sid, _, calls = self.repository("check")
        with self.assertRaisesRegex(RuntimeError, "remote error"):
            retention.rotate(self.points, sid, pushed=self.fresh, dry_run=False)
        self.assertIn("prune", calls)
        self.assertTrue(self.old.exists() and self.previous.exists() and self.fresh.exists())

    def test_unsafe_or_mixed_snapshots_never_trigger_mutation(self):
        sid, rows, calls = self.repository()
        for changes in ({"id": "--prune"}, {"paths": [str(self.root / self.old.name)]},
                        {"paths": [str(self.old), str(self.fresh)]}, {"id": sid}):
            with self.subTest(changes=changes), patch.dict(rows[0], changes), self.assertRaises(ValueError):
                retention.rotate(self.points, sid, pushed=self.fresh, dry_run=False)
        with self.assertRaises(ValueError):
            retention.rotate(self.points, "a" * 64, dry_run=False)
        with self.assertRaises(ValueError):
            retention.rotate(self.points, sid, pushed=self.previous, dry_run=False)
        self.assertEqual(set(calls), {"snapshots"})
        self.assertTrue(self.old.exists())


def hong_kong(test):
    test.addCleanup(time.tzset)
    test.enterContext(patch.dict(os.environ, TZ="Asia/Hong_Kong"))
    time.tzset()


class RemoteRetention(unittest.TestCase):
    def test_latest_per_hong_kong_day_iso_week_and_month_across_two_years(self):
        hong_kong(self)
        # 2026-01-01 06:00 HKT is in the ISO week beginning 2025-12-29.
        end = datetime(2025, 12, 31, 22, tzinfo=timezone.utc)
        points = {offset: Path((end - timedelta(days=offset)).strftime("%Y%m%dT%H%M%SZ-0123456789ab"))
                  for offset in range(750)}
        keep = points.keys() - set(retention.remote_expired(points, 0))
        expected = set(range(7)) | {4, 11, 18}  # Sundays + current week
        self.assertEqual(keep, expected | {(end.astimezone().date() -
                         (datetime(2025, month, 1).date() - timedelta(days=1))).days
                         for month in range(3, 13)})

    def test_sparse_days_and_same_day_retries(self):
        hong_kong(self)
        # 15:59 UTC and 16:00 UTC are on different Hong Kong dates.
        points = {stamp: Path(stamp + "Z-0123456789ab")
                  for stamp in ("20261230T160000", "20261230T155900", "20261230T145900", "20251201T000000")}
        self.assertEqual(retention.remote_expired(points, "20261230T160000"), ["20261230T145900"])
        with self.assertRaises(ValueError):
            retention.remote_expired(points, "20261230T155900")
