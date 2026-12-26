import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from deploy.single import site


def fake(root, revision):
    obj = Mock(root=root, rev=revision, mode="local", db="fixed", port=18000, apps=["web"])
    obj.release = root / "releases" / revision
    obj.release.mkdir(parents=True)
    obj.cfg = dict(SITE_HOST="hk.test", SECRET_KEY="same")
    return obj


class Lifecycle(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.active = fake(self.root, "a"*40)
        self.target = fake(self.root, "b"*40)
        site.switch(self.active)
        self.gate = self.root / "maintenance"
        self.args = SimpleNamespace(action="upgrade", migrate=False)

    def test_compose_dollars_are_decoded_exactly_once(self):
        rendered = {"services": {
            "web": {"environment": {"LITERAL": "$$one$$$$two$$$$$$three", "EMPTY": None}},
            "db": {"environment": {"POSTGRES_PASSWORD": "pass$$$$word"}},
            "node": {"command": ["$$untouched"]},
        }}
        services = site.compose_model(json.dumps(rendered))["services"]
        self.assertEqual(services["web"]["environment"], {"LITERAL": "$one$$two$$$three", "EMPTY": None})
        self.assertEqual(services["db"]["environment"]["POSTGRES_PASSWORD"], "pass$$word")
        self.assertEqual(services["node"]["command"], ["$$untouched"])

    def test_site_identity(self):
        site.compatible(self.active, self.target, False)
        for key in site.IDENTITY:
            self.target.cfg[key] = "different"
            with self.assertRaisesRegex(ValueError, key):
                site.compatible(self.active, self.target, False)
            self.target.cfg = self.active.cfg.copy()
        self.target.port = 10000
        with self.assertRaisesRegex(ValueError, "Caddy"):
            site.compatible(self.active, self.target, False)

    def test_r2_restore_skips_duplicate_inventory_but_new_activation_rechecks(self):
        self.target.mode = "r2"
        self.target.meta = {"image_id": "web", "postgres_id": "db", "frontend": "dist"}
        self.target.saved_config.return_value = self.target.cfg
        (self.root / "config").mkdir()
        (self.root / "config/release.json").write_text(json.dumps(self.target.meta))
        saved = {"commit": self.target.rev, "mode": "r2"}
        with patch.object(site.backup, "verify", return_value=saved), \
                patch.object(site.backup, "restore") as restore:
            site.initialize(self.target, SimpleNamespace(action="restore", point=self.root))
        restore.assert_called_once()
        self.target.run.assert_called_once_with(["check"])
        site.activate(self.target)
        self.target.run.assert_called_with(["storage", "verify", "--verify-staging"])

    def test_authority_change_only_through_promote(self):
        self.target.mode = "r2"
        with self.assertRaisesRegex(ValueError, "storage"):
            site.compatible(self.active, self.target, False)
        site.compatible(self.active, self.target, True)
        self.active.mode = "r2"
        self.target.cfg["R2_BUCKET"] = "other"
        with self.assertRaisesRegex(ValueError, "R2_BUCKET"):
            site.compatible(self.active, self.target, False)
        with self.assertRaisesRegex(ValueError, "promotion"):
            site.compatible(self.active, self.target, True)

    def test_migration_rejects_invalid_config_before_maintenance(self):
        self.args.root = self.root
        self.args.points = None
        self.args.commit = self.target.rev
        self.args.migrate = True
        self.target.run.side_effect = [
            b"[X] 001\n[ ] upload edit receipts\n", ValueError("invalid quota in SEARCH_ANON_IP_RATE"),
        ]
        with patch.object(site, "Site", side_effect=[self.active, self.target]), \
                patch.object(site.backup, "snapshot") as snapshot, \
                self.assertRaisesRegex(ValueError, "invalid quota"):
            site.operate(self.args)
        self.assertEqual([c.args[0] for c in self.target.run.call_args_list], [["migrate", "--plan"], ["site-config"]])
        self.active.stop.assert_not_called()
        snapshot.assert_not_called()
        self.assertFalse(self.gate.exists())
        self.assertEqual(site.current(self.root), self.active.rev)

    def test_adoption_checks_config_before_importing_archive(self):
        from deploy.single import adopt
        self.target.run.side_effect = ValueError("invalid FRONTEND_URL")
        args = SimpleNamespace(action="adopt", source=self.root, manifest_sha256="a" * 64)
        with patch.object(adopt, "verify"), patch.object(adopt, "restore") as restore, \
                self.assertRaisesRegex(ValueError, "invalid FRONTEND_URL"):
            site.initialize(self.target, args)
        self.target.run.assert_called_once_with(["site-config"])
        restore.assert_not_called()
        self.assertFalse(self.gate.exists())

    @patch.object(site.backup, "snapshot", side_effect=OSError("full"))
    def test_failed_snapshot_restores_service(self, snapshot):
        with self.assertRaisesRegex(OSError, "full"):
            site.change(self.active, self.target, self.args, self.root)
        self.active.start.assert_called_once()
        self.target.start.assert_not_called()
        self.assertFalse(self.gate.exists())

    @patch.object(site.backup, "snapshot", return_value="verified")
    def test_failed_cutover_rolls_back_compatible_release(self, snapshot):
        self.target.start.side_effect = ValueError("unhealthy")
        with self.assertRaisesRegex(ValueError, "unhealthy"):
            site.change(self.active, self.target, self.args, self.root)
        self.target.dc.assert_called_once_with("stop", "web")
        self.active.start.assert_called_once()
        self.assertEqual(site.current(self.root), self.active.rev)
        self.assertFalse(self.gate.exists())

    @patch.object(site.backup, "snapshot", return_value="verified")
    def test_migration_failure_keeps_gate_and_permits_verified_resume(self, snapshot):
        self.args.migrate = True
        self.target.start.side_effect = ValueError("unhealthy")
        with self.assertRaisesRegex(ValueError, "unhealthy"):
            site.change(self.active, self.target, self.args, self.root)
        self.target.dc.assert_called_once_with("stop", "web")
        self.active.start.assert_not_called()
        self.assertEqual(json.loads(self.gate.read_text())["candidate"], self.target.rev)
        with self.assertRaisesRegex(ValueError, "recorded"):
            site.resume(SimpleNamespace(commit="c"*40), self.active.rev, self.gate)
        self.target.start.side_effect = None
        with patch.object(site, "Site", return_value=self.target):
            site.resume(SimpleNamespace(commit=self.target.rev), self.active.rev, self.gate)
        self.assertEqual(site.current(self.root), self.target.rev)
        self.assertFalse(self.gate.exists())

    def test_unclean_stop_keeps_gate(self):
        self.active.stop.side_effect = ValueError("shutdown")
        with self.assertRaisesRegex(ValueError, "shutdown"):
            site.change(self.active, self.target, self.args, self.root)
        self.assertTrue(self.gate.exists())
        self.target.start.assert_not_called()

    def test_lab_name_cannot_be_default(self):
        with self.assertRaisesRegex(ValueError, "UUID"):
            site.project_name(self.root, "nwuicu")

    def test_no_reuse_of_existing_root_or_volume(self):
        fake_site = Mock(project="nwuicu-test", data=self.root)
        fake_site.dc.return_value = b""
        with self.assertRaisesRegex(ValueError, "new project"):
            site.Site.connect(fake_site, fresh=True)
        fake_site.data = self.root/"absent"
        with patch.object(site, "command", return_value=b"nwuicu-test_pgdata\n"):
            with self.assertRaisesRegex(ValueError, "existing database"):
                site.Site.connect(fake_site, fresh=True)
