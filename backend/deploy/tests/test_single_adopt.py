import hashlib
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from deploy.single import adopt as a


def catalog():
    entries = [
        "EXTENSION - zhparser ", "COMMENT - EXTENSION zhparser ",
        "TEXT SEARCH CONFIGURATION public chinese_zh site",
        "EXTENSION - zhparser_backup ", "COMMENT - EXTENSION zhparser_backup ",
        "TEXT SEARCH CONFIGURATION other chinese_zh site", "EXTENSION - pg_trgm ",
    ]
    for table in sorted(a.BUSINESS):
        entries += [f"TABLE public {table} site", f"TABLE DATA public {table} site"]
    return ("; header\n" + "\n".join(f"{i}; 0 1 {line}" for i, line in enumerate(entries, 1))).encode()


class CatalogTests(unittest.TestCase):
    def test_known_additions_match_rust_order_without_repeats(self):
        edit = b"[ ] upload edit receipts"
        index = b"[ ] resource index changes"
        monitoring = b"[ ] frontend monitoring"
        diagnostics = b"[ ] frontend diagnostics"
        for pending in ([edit], [index], [edit, index], [edit, b"[ ] course classification", index],
                        [monitoring], [diagnostics], [monitoring, diagnostics],
                        [index, monitoring, diagnostics, b"[ ] migration ledger"]):
            with self.subTest(pending=pending):
                self.assertEqual(a._migration_steps(b"[X] 001\n" + b"\n".join(pending)), pending)
        for pending in ([edit, edit], [index, edit], [edit, b"[ ] unknown"], [index, b"[ ] course indexes"],
                        [monitoring, index], [monitoring, monitoring], [diagnostics, monitoring]):
            with self.subTest(pending=pending), self.assertRaisesRegex(ValueError, "Unsupported migration plan"):
                a._migration_steps(b"[X] 001\n" + b"\n".join(pending))

    def test_ledger_is_last_and_preserves_preexisting_rows(self):
        step = b"[ ] migration ledger"
        self.assertEqual(a._migration_steps(b"[X] 001\n" + step), [step])
        self.assertEqual(a._migration_steps(b"[X] 001\n" + a.INDEX_STEP + b"\n" + step), [a.INDEX_STEP, step])
        for bad in (step, a.INDEX_STEP, b"[ ] unknown"):
            with self.assertRaisesRegex(ValueError, "Unsupported migration plan"):
                a._migration_steps(b"[X] 001\n" + step + b"\n" + bad)
        tables = '{"nwu_rust_migrations":["version","digest","recorded_at"],"user_user":["id"]}'
        with patch.object(a.pg, "sql", side_effect=[tables, "", "3\n4\n5"]):
            projection = a._projection("db", "user", "name")
        self.assertIn(b'"recorded_at" FROM public."nwu_rust_migrations" WHERE version IN (3,4,5)', projection)
        self.assertIn(b'FROM public."user_user")', projection)

    def test_only_a_previously_empty_revision_table_can_be_seeded(self):
        tables = '{"resource_index_revision":["id","revision"],"user_user":["id"]}'
        for seed in (False, True):
            with self.subTest(seed=seed), patch.object(a.pg, "sql", side_effect=[tables, "existing_seq"]):
                sql = a._projection("db", "user", "name", seed_revision=seed)
                self.assertEqual(b'FROM public."resource_index_revision"' in sql, not seed)
                self.assertIn(b'FROM public."user_user"', sql)
                self.assertIn(b'FROM public."existing_seq"', sql)

    def test_skip_only_exact_legacy_search_objects(self):
        ids = a._catalog(catalog()).splitlines()
        self.assertEqual(ids, [f"{i};" for i in range(4, 16)])

    def test_unknown_or_incomplete_database_fails_closed(self):
        for blob in (b"", b"invalid", catalog().replace(b"TABLE DATA public user_user ", b"OTHER ")):
            with self.assertRaises(ValueError):
                a._catalog(blob)


@unittest.skipUnless(os.name == "posix", "Linux permissions")
class AdoptionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name).resolve()
        self.data = root / "data"
        self.data.mkdir()
        self.src = root / "source"
        self.src.mkdir(mode=0o700)
        for sub in (*a.backup.LOCAL, "resources/目录"):
            (self.src / sub).mkdir()
        (self.src / "resources/目录/.hidden").write_text("before")
        blob = b"PGDMP" + bytes(5000)
        (self.src / "site.dump").write_bytes(blob)
        self.dump = hashlib.sha256(blob).hexdigest()

    def test_trusted_hash_mode_and_closed_file_set(self):
        with self.assertRaises(ValueError):
            a.manifest(self.src, "a" * 64)
        digest = a.manifest(self.src, self.dump)
        self.assertEqual(a.verify(self.src, digest)["mode"], "local")
        with self.assertRaises(ValueError):
            a.manifest(self.src, self.dump)
        with self.assertRaises(ValueError):
            a.verify(self.src, digest, mode="r2")
        with self.assertRaises(ValueError):
            a.verify(self.src, "a" * 64)
        (self.src / "resources/目录/.hidden").write_text("after")
        with self.assertRaises(ValueError):
            a.verify(self.src, digest)

    def test_archive_type_extra_files_and_symlinks_rejected(self):
        extra = self.src / "secret.env"
        extra.write_text("no")
        with self.assertRaises(ValueError):
            a.manifest(self.src, self.dump)
        extra.unlink()
        link = self.src / "media/x"
        link.symlink_to(self.src / "site.dump")
        with self.assertRaises(ValueError):
            a.manifest(self.src, self.dump)
        link.unlink()
        (self.src / "site.dump").write_bytes(b"SQL")
        with self.assertRaises(ValueError):
            a.manifest(self.src, hashlib.sha256(b"SQL").hexdigest())

    def test_tampering_precedes_any_database_command(self):
        sha = a.manifest(self.src, self.dump)
        (self.src / "site.dump").write_bytes(b"PGDMP" + bytes(5001))
        with patch.object(a.pg, "docker") as docker, self.assertRaises(ValueError):
            a.restore("db", self.data, self.src, sha, mode="local", run_app=Mock())
        docker.assert_not_called()
        self.assertFalse(any(self.data.iterdir()))

    def _simulate(self, run, digests, mode="local", *, sql=None):
        sha = a.manifest(self.src, self.dump, mode=mode)
        with patch.object(a.backup, "empty_database", return_value=("test", "test")), \
             patch.object(a, "_import"), patch.object(a, "_projection") as projection, \
             patch.object(a, "_digest", side_effect=digests), patch.object(a.pg, "sql", side_effect=sql):
            a.restore("db", self.data, self.src, sha, mode=mode, run_app=run,
                      uid=os.getuid(), gid=os.getgid())
        return projection

    def test_initial_r2_import_requires_full_content_verification(self):
        run = Mock(side_effect=[b"[ ] 001 adopt business tables", b"", b"", b"",
                                b"course_review_counts_updated=4\n", b"", b""])
        self._simulate(run, [b"a", b"a"], mode="r2")
        self.assertEqual(run.call_args_list[-2].args[0],
                         ["storage", "prepare", "--manifest-stdin", "--verify-staging", "--full"])

    def test_reject_empty_schema_or_modified_original_column(self):
        run = Mock(return_value=b"[ ] 001 initialize database\n")
        with self.assertRaisesRegex(ValueError, "Unsupported migration plan"):
            self._simulate(run, [b"a"])
        run.assert_called_once_with(["migrate", "--plan"], None)

    def test_modified_original_column_blocks_storage_and_activation(self):
        run = Mock(return_value=b"[ ] 001 adopt business tables\n")
        with self.assertRaisesRegex(ValueError, "Original data"):
            self._simulate(run, [b"a", b"b"])
        self.assertFalse(any(c.args[0][0] in {"recount-reviews", "storage", "init", "serve"} for c in run.call_args_list))

    def test_existing_rust_catalogue_accepts_additive_migrations(self):
        run = Mock(return_value=b"[X] 001\n[ ] download metrics\n[ ] review search\n[ ] submission receipts"
                                b"\n[ ] upload edit receipts\n[ ] course classification\n[ ] course indexes"
                                b"\n[ ] resource index changes")
        with self.assertRaisesRegex(ValueError, "Original data"):
            self._simulate(run, [b"a", b"b"], sql=["f"])
        self.assertIn(["reindex"], [c.args[0] for c in run.call_args_list])

    def test_pending_edit_receipts_only_keeps_original_projection(self):
        run = Mock(side_effect=[b"[X] 001\n[ ] upload edit receipts\n", b"", b"", b"",
                                b"course_review_counts_updated=0\n", b"", b""])
        projection = self._simulate(run, [b"a", b"a"])
        projection.assert_called_once_with("db", "test", "test", seed_revision=False)

    def test_index_upgrade_preserves_existing_revision(self):
        run = Mock(side_effect=[b"[X] 001\n[ ] resource index changes\n", b"", b"", b"",
                                b"course_review_counts_updated=0\n", b"", b""])
        projection = self._simulate(run, [b"a", b"a"], sql=["f", ""])
        projection.assert_called_once_with("db", "test", "test", seed_revision=False)

    def test_index_upgrade_checks_new_revision_on_an_empty_table(self):
        run = Mock(side_effect=[b"[X] 001\n[ ] resource index changes\n", b"", b"", b"",
                                b"course_review_counts_updated=0\n", b"", b""])
        projection = self._simulate(run, [b"a", b"a"], sql=["t", "t", ""])
        projection.assert_called_once_with("db", "test", "test", seed_revision=True)

    def test_invalid_seed_stops_before_activation(self):
        run = Mock(return_value=b"[X] 001\n[ ] resource index changes")
        with self.assertRaisesRegex(ValueError, "Invalid seeded resource revision"):
            self._simulate(run, [b"a"], sql=["t", "f"])
        run.assert_called_with(["reindex"], None)

    def test_course_indexes_can_be_the_only_pending_migration(self):
        run = Mock(side_effect=[b"[X] 001\n[ ] course indexes\n", b"", b"", b"",
                                b"course_review_counts_updated=0\n", b"", b""])
        self._simulate(run, [b"a", b"a"])
        self.assertEqual([c.args[0] for c in run.call_args_list[:3]],
                         [["migrate", "--plan"], ["migrate"], ["migrate", "--check"]])

    def test_unrecognized_migration_remains_blocked(self):
        run = Mock(return_value=b"[X] 001\n[ ] course indexes\n[ ] other")
        with self.assertRaisesRegex(ValueError, "Unsupported migration plan"):
            self._simulate(run, [b"a"])
        run.assert_called_once_with(["migrate", "--plan"], None)

    def test_course_indexes_out_of_order_remain_blocked(self):
        run = Mock(return_value=b"[X] 001\n[ ] course indexes\n[ ] course classification")
        with self.assertRaisesRegex(ValueError, "Unsupported migration plan"):
            self._simulate(run, [b"a"])
        run.assert_called_once_with(["migrate", "--plan"], None)

    def test_missing_count_receipt_blocks_storage_and_activation(self):
        run = Mock(side_effect=[b"[ ] 001 adopt business tables", b"", b"", b"", b""])
        with self.assertRaisesRegex(ValueError, "review count receipt"):
            self._simulate(run, [b"a", b"a"])
        run.assert_called_with(["recount-reviews"], None)

    def test_migration_without_seeding_and_explicit_storage_verification(self):
        run = Mock(side_effect=[b"[ ] 001 adopt business tables", b"", b"", b"",
                                b"course_review_counts_updated=4\n", b"", b""])
        self._simulate(run, [b"a", b"a"])
        args = [c.args[0] for c in run.call_args_list]
        self.assertEqual(args, [["migrate", "--plan"], ["migrate"], ["migrate", "--check"],
                                ["reindex"], ["recount-reviews"],
                                ["storage", "prepare", "--manifest-stdin", "--verify-staging"],
                                ["check"]])
        self.assertEqual((self.data / "resources/目录/.hidden").read_text(), "before")
