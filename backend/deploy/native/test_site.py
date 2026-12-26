"""Exercise the native lifecycle using real maintenance markers and an isolated release tree."""

from contextlib import redirect_stdout
import configparser
import importlib.util
import io
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch


# The stdlib site module has already been imported at interpreter startup.
spec = importlib.util.spec_from_file_location("native_site", Path(__file__).with_name("site.py"))
site = importlib.util.module_from_spec(spec)
spec.loader.exec_module(site)


def settings(data):
    return dict(DB_NAME="catalog", DB_USER="operator", DB_HOST="127.0.0.1",
                DB_PORT="25777", DB_PASSWORD="0" * 64, SECRET_KEY="x" * 40,
                SITE_HOST="test.invalid", SITE_ORIGIN="https://test.invalid",
                NWU_MODE="web", AUTO_INIT="false", DEBUG="false", FILE_STORAGE_MODE="r2",
                LISTEN_ADDR="127.0.0.1:18000", TMPDIR=str(data / "tmp"),
                MEDIA_ROOT=str(data / "media"), GUEST_UPLOAD_ROOT=str(data / "guest-uploads"),
                RESOURCE_STORAGE_ROOT=str(data / "resources"))


class Environment(unittest.TestCase):
    def test_packaged_backup_defaults(self):
        directory = Path(__file__).parent
        units = configparser.ConfigParser(interpolation=None)
        for suffix in ("timer", "service"):
            units.read(directory / f"nwuicu-backup@.{suffix}", encoding="utf-8")
        self.assertEqual(units["Timer"]["OnCalendar"], "*-*-* 06:00:00")
        self.assertEqual(units["Timer"]["RandomizedDelaySec"], "5min")
        self.assertTrue(units["Timer"].getboolean("Persistent"))
        self.assertEqual(units["Service"]["EnvironmentFile"], "/etc/nwuicu/%i.backup.env")
        self.assertEqual(units["Service"]["ExecStart"].split()[-5:],
                         ["--site", "%i", "backup", "--push", "--rotate"])
        template = (directory / "backup.env.example").read_text().splitlines()
        settings = dict(line.split("=", 1) for line in template if line and not line.startswith("#"))
        self.assertIn(".r2.cloudflarestorage.com/", settings["RESTIC_REPOSITORY"])
        self.assertEqual(settings["RESTIC_PASSWORD_FILE"], "/etc/nwuicu/<site>.restic-key")
        self.assertEqual(settings["RESTIC_CACHE_DIR"], "/var/cache/nwuicu-restic-<site>")
        self.assertEqual(settings["GOMEMLIMIT"], "128MiB")
        for name in ("AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"):
            self.assertEqual(settings[name], "")

    def test_live_settings_must_match_values_and_original_keys(self):
        raw = b"K=v\0PASSWORD=123\0PATH=/bin\0"
        cfg = {"K": "v", "PASSWORD": "123"}
        site.check_environment(cfg, raw, cfg.keys())
        for changed in ({"K": "v"}, dict(cfg, PASSWORD="234"), dict(cfg, OTHER="123")):
            with self.assertRaisesRegex(ValueError, "settings differ"):
                site.check_environment(changed, raw, cfg.keys())

    def test_permitted_modes(self):
        data = Path("/srv/nwuicu-sample/native/data")
        for mode in ("web", "serve"):
            for storage in ("local", "mirror", "r2"):
                cfg = dict(settings(data), NWU_MODE=mode, FILE_STORAGE_MODE=storage,
                           SITE_NAVIGATION_LINKS='[{"label":"Info","url":"https://example.org"}]')
                self.assertEqual(site.checked_settings(cfg, data), 18000)

    def test_rejects_unsafe_settings(self):
        data = Path("/srv/nwuicu-sample/native/data")
        bad = [
            ("NWU_MODE", "migrate"), ("AUTO_INIT", "true"), ("DEBUG", "true"),
            ("FILE_STORAGE_MODE", "other"), ("SECRET_KEY", ""),
            ("SITE_ORIGIN", "http://test.invalid"), ("SITE_ORIGIN", "https://other.invalid"),
            ("SITE_ORIGIN", "https://test.invalid/api"), ("LISTEN_ADDR", "0.0.0.0:18000"),
            ("LISTEN_ADDR", "127.0.0.1:25777"), ("LISTEN_ADDR", "127.0.0.1:65536"),
            ("DB_HOST", "localhost"), ("DB_PORT", "5432"), ("DB_USER", "postgres"),
            ("DB_NAME", "template1"), ("DB_PASSWORD", "bad"),
            ("LD_PRELOAD", "lib"), ("PGOPTIONS", "foo"), ("PYTHONPATH", "/tmp"),
            ("PATH", "/tmp"), ("SYSTEMD_LOG_LEVEL", "debug"),
            ("NAME", " leading"), ("NAME", "value\nDEBUG=true"), ("NAME", "'quoted'"),
            ("NAME", '"quoted"'), ("NAME", "continued\\"),
        ]
        for key in ("TMPDIR", "MEDIA_ROOT", "RESOURCE_STORAGE_ROOT", "GUEST_UPLOAD_ROOT"):
            bad.append((key, "/srv/nwuicu-other/native/data/media"))
        for key, value in bad:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                site.checked_settings(dict(settings(data), **{key: value}), data)

    def test_account_cannot_share_a_group_or_keep_extra_permissions(self):
        account = SimpleNamespace(pw_name="nwu-sample", pw_uid=10001, pw_gid=10001,
                                  pw_shell="/usr/sbin/nologin", pw_dir="/nonexistent")
        group = SimpleNamespace(gr_gid=10001, gr_mem=[])
        with patch.object(site.grp, "getgrnam", return_value=group), \
                patch.object(site.pwd, "getpwall", return_value=[account]), \
                patch.object(site.os, "getgrouplist", return_value=[10001]) as groups:
            site.check_account(account)
            groups.return_value = [10001, 0]
            with self.assertRaises(ValueError):
                site.check_account(account)
            groups.return_value = [10001]
            group.gr_mem = ["another-user"]
            with self.assertRaises(ValueError):
                site.check_account(account)


class Lifecycle(unittest.TestCase):
    def setUp(self):
        self.enterContext(redirect_stdout(io.StringIO()))
        root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        app = self.app = site.Site.__new__(site.Site)
        app.root = root
        app.base = root / "native"
        app.data = app.base / "data"
        app.env = root / "app.env"
        app.current = root / "current"
        app.pause = app.base / "paused"
        app.restoring = app.base / "restoring"
        app.gate = root / "maintenance"
        app.name = "example"
        app.unit = "nwuicu@example.service"
        app.owner = SimpleNamespace(pw_uid=10001, pw_gid=10001)
        app.cfg = settings(app.data)
        app.port = site.checked_settings(app.cfg, app.data)
        app.points = root / "points"
        self.old, self.new = (app.base / "releases" / (char * 40) for char in "ab")
        for release in (self.old, self.new):
            release.mkdir(parents=True)
            (release / "native.json").write_text(release.name)
        app.check_db = Mock()
        app.run = Mock(return_value=b"[X] 001")
        app.healthy = Mock()
        app.capabilities = Mock(return_value=set())
        self.running = False
        self.shutdown = "success"
        self.actions = []
        self.enterContext(patch.object(site.time, "sleep"))
        self.probe = self.enterContext(patch.object(site.socket, "socket")).return_value.__enter__.return_value
        self.verify = self.enterContext(patch.object(site.release, "verify", return_value="a" * 64))
        self.control = self.enterContext(patch.object(site, "command", side_effect=self.command))
        self.snapshot = self.enterContext(patch.object(site.backup, "snapshot", return_value=root / "point"))
        self.restore = self.enterContext(patch.object(site.backup, "restore"))
        manifest = {"commit": self.new.name, "files": {"release/native.json": [1, "a" * 64]}}
        self.enterContext(patch.object(site.backup, "verify", return_value=manifest))

    def command(self, binary, action, *args):
        self.assertEqual((binary, args[-1]), ("systemctl", self.app.unit))
        if action == "show":
            return {"ActiveState": "active" if self.running else "inactive",
                    "Result": self.shutdown}[args[1]]
        self.actions.append(action)
        if action == "reset-failed":
            self.assertEqual(args, (self.app.unit,))
            self.assertFalse(self.running)
            self.assertTrue(self.app.gate.exists())
            return ""
        self.assertIn(action, ("start", "stop"))
        self.assertTrue(self.app.gate.is_file())
        self.assertEqual(self.app.pause.exists(), action == "stop")
        self.running = action == "start"

    def live(self):
        self.app.current.symlink_to(self.old.relative_to(self.app.root))
        self.running = True

    def operate(self, command="upgrade", **kwargs):
        options = dict(command=command, commit=self.new.name, point=self.app.root / "point",
                       migrate=False, rehearsal=False, from_static=False, from_compose=False, admin_file=None,
                       push=False, ephemeral=False, rotate=False, offline=False, local_only=False)
        self.app.operate(SimpleNamespace(**dict(options, **kwargs)))

    def state(self, current, active):
        self.assertEqual(self.running, active)
        self.assertEqual(self.app.pause.exists(), not active)
        self.assertEqual(self.app.gate.exists(), not active)
        if current:
            self.assertEqual(self.app.current.resolve(strict=True), current)
        else:
            self.assertFalse(os.path.lexists(self.app.current))

    def test_upgrade_checks_snapshot_before_activation(self):
        self.live()
        self.snapshot.side_effect = lambda *a, **kw: self.state(self.old, False)
        self.operate()
        self.snapshot.assert_called_once()
        self.assertFalse(self.snapshot.call_args.kwargs["online"])
        self.state(self.new, True)
        self.assertEqual(self.actions, ["stop", "start"])

    def test_database_probe_required_only_when_advertised_by_verified_release(self):
        del self.app.capabilities
        csrf = Mock(status=200)
        csrf.read.return_value = b'{"contents":{"csrf_token":"ok"}}'
        headers = {"Host": "test.invalid", "X-Forwarded-Proto": "https"}
        for status in (None, 200, 404, 503):
            with self.subTest(status=status), patch.object(site.http.client, "HTTPConnection") as client:
                self.app.run.return_value = b"NWU.ICU Rust 0.1.0\n"
                if status is not None:
                    self.app.run.return_value += b"readyz publication-drain\n"
                conn = client.return_value
                conn.getresponse.side_effect = [csrf, Mock(status=status)]
                if status in (404, 503):
                    with self.assertRaisesRegex(ValueError, "database readiness"):
                        self.app.probe(self.old)
                else:
                    self.app.probe(self.old)
                self.app.run.assert_called_with(self.old, ["version", "--capabilities"])
                conn.request.assert_any_call("GET", "/api/user/csrf/", headers=headers)
                self.assertEqual(conn.request.call_count, 1 if status is None else 2)
                if status is not None:
                    conn.request.assert_called_with("GET", "/readyz", headers=headers)
                client.assert_called_with("127.0.0.1", self.app.port, timeout=3)

    def test_busy_legacy_release_stays_online_until_publication_drains(self):
        self.live()
        del self.app.capabilities
        self.app.cfg["NWU_MODE"] = "serve"
        old = b"NWU.ICU Rust 0.1.0\n"
        active = b'{"publish":{"active":1,"due":0}}'
        due = b'{"publish":{"active":0,"due":1}}'
        idle = b'{"publish":{"active":0,"due":0}}'
        self.app.run.side_effect = [old] + [active, due] * 8
        with self.assertRaisesRegex(RuntimeError, "still busy"):
            self.operate("backup", offline=True)
        self.state(self.old, True)
        self.assertEqual(self.actions, [])
        self.snapshot.assert_not_called()
        self.app.run.side_effect = [old, active, due, idle, idle]
        self.operate("pause")
        self.state(self.old, False)
        self.assertEqual(self.actions, ["stop"])

    def test_legacy_local_drain_waits_for_transfers_then_two_quiet_queue_probes(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="local")
        # 8360083 can return preparation to the queue, but lacks recovery.
        self.app.capabilities.return_value = {b"publication-drain", b"upload-drain"}
        events = []
        queues = iter(((0, 0), (0, 1), (1, 0), (0, 0), (0, 0)))

        def probe(target, args):
            self.assertEqual((target, args), (self.old, ["queue-probe"]))
            self.assertTrue(self.app.gate.is_file() and self.running)
            self.assertFalse(self.app.pause.exists())
            events.append("publish")
            active, due = next(queues)
            return f'{{"publish":{{"active":{active},"due":{due}}}}}'.encode()

        self.app.run.side_effect = probe
        with patch.object(self.app, "transfers_idle", side_effect=lambda: events.append("transfer") or True):
            self.operate("pause")
        self.assertEqual(events, ["transfer"] + ["publish"] * 5)
        self.state(self.old, False)

    def test_legacy_mirror_busy_timeout_only_reopens_an_unchanged_site(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="mirror")
        self.app.capabilities.return_value = {b"publication-drain"}
        self.app.run.return_value = b'{"publish":{"active":1,"due":0}}'
        with self.assertRaisesRegex(RuntimeError, "still busy"):
            self.operate("backup", offline=True)
        self.state(self.old, True)
        self.assertEqual(self.app.run.call_count, 16)
        self.snapshot.assert_not_called()
        self.app.healthy.side_effect = [100, 101]
        with self.assertRaisesRegex(ValueError, "site changed"):
            self.operate("pause")
        self.assertTrue(self.running and self.app.gate.exists())
        self.assertFalse(self.app.pause.exists())
        self.assertEqual(self.actions, [])

    def test_invalid_publication_probe_preserves_gate_for_inspection(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="local")
        self.app.capabilities.return_value = {b"publication-drain"}
        self.app.run.return_value = b'{"publish":{"active":false,"due":0}}'
        with self.assertRaisesRegex(ValueError, "invalid publication queue"):
            self.operate("pause")
        self.assertTrue(self.running and self.app.gate.is_file())
        self.assertFalse(self.app.pause.exists())
        self.assertEqual(self.actions, [])

    def test_receipt_recovery_is_offline_and_before_capture_or_resume_verification(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="mirror")
        self.app.capabilities.return_value = {b"publication-drain", b"publication-receipts"}
        stages = []

        def run(target, args):
            self.state(self.old, False)
            self.assertEqual(target, self.old)
            stages.append(args[0])

        self.app.run.side_effect = run
        self.snapshot.side_effect = lambda *a, **kw: stages.append("snapshot")
        self.operate("backup", offline=True)
        self.state(self.old, True)
        self.assertEqual(stages, ["check", "recover-publication-receipts", "snapshot", "check"])
        stages.clear()
        self.operate("pause")
        self.state(self.old, False)
        self.assertEqual(stages, ["check", "recover-publication-receipts"])
        stages.clear()
        self.operate("resume", commit=None)
        self.state(self.old, True)
        self.assertEqual(stages, ["check", "recover-publication-receipts", "storage"])

    def test_receipt_failure_before_offline_snapshot_restarts_the_unchanged_site(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="local")
        self.app.capabilities.return_value = {b"publication-drain", b"publication-receipts"}
        self.app.run.side_effect = [b"", RuntimeError("receipt recovery timeout"), b""]
        with self.assertRaisesRegex(RuntimeError, "receipt recovery timeout"):
            self.operate("backup", offline=True)
        self.snapshot.assert_not_called()
        self.app.run.assert_called_with(self.old, ["check"])
        self.assertEqual(self.actions, ["stop", "start"])
        self.state(self.old, True)

    def test_paused_recovery_failure_is_retryable_and_unknown_links_still_block_resume(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="local")
        self.app.capabilities.return_value = {b"publication-drain", b"publication-receipts"}
        self.app.run.side_effect = [b"", OSError("link cleanup failed")]
        with self.assertRaisesRegex(OSError, "link cleanup failed"):
            self.operate("pause")
        self.state(self.old, False)
        self.snapshot.assert_not_called()
        self.app.run.side_effect = [b"", b"", RuntimeError("unknown file")]
        with self.assertRaisesRegex(RuntimeError, "unknown file"):
            self.operate("resume", commit=None)
        self.app.run.assert_called_with(self.old, ["storage", "verify", "--verify-staging"])
        self.state(self.old, False)
        self.app.run.side_effect = None
        self.operate("resume", commit=None)
        self.state(self.old, True)
        self.assertEqual(sum(c.args[1] == ["recover-publication-receipts"]
                             for c in self.app.run.call_args_list), 3)
        self.assertEqual(self.actions, ["stop", "start"])

    def test_compatible_upgrade_recovers_with_verified_candidate_but_never_before_migration(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="local")
        self.app.capabilities.side_effect = lambda target: (
            {b"publication-drain"} if target == self.old else {b"publication-receipts"})
        stages = []
        migrate = True

        def run(target, args):
            if args == ["queue-probe"]:
                self.assertEqual(target, self.old)
                return b'{"publish":{"active":0,"due":0}}'
            if target == self.old:
                self.assertEqual(args, ["check"])
                return b""
            self.assertEqual(target, self.new)
            if args == ["migrate", "--plan"]:
                return b"[ ] upload edit receipts" if migrate else b"[X] 001"
            if args[0] in ("recover-publication-receipts", "migrate"):
                self.state(self.old, False)
                stages.append(args[0])
            return b""

        self.app.run.side_effect = run
        self.snapshot.side_effect = OSError("failed capture")
        with self.assertRaisesRegex(OSError, "failed capture"):
            self.operate(migrate=True)
        self.state(self.old, True)
        self.assertEqual(stages, [])
        migrate = False
        self.snapshot.side_effect = lambda *a, **kw: stages.append("snapshot")
        self.operate()
        self.state(self.new, True)
        self.assertEqual(stages, ["recover-publication-receipts", "snapshot"])

    def test_legacy_resume_uses_an_explicit_verified_helper_without_switching_release(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="local")
        self.app.capabilities.return_value = {b"publication-drain"}
        self.app.run.return_value = b'{"publish":{"active":0,"due":0}}'
        self.operate("pause")
        self.app.run.reset_mock()
        with self.assertRaisesRegex(ValueError, "compatible"):
            self.operate("resume", commit=None, receipt_helper=self.new.name)
        self.app.run.assert_not_called()
        self.state(self.old, False)
        self.app.capabilities.side_effect = lambda target: (
            {b"publication-receipts"} if target == self.new else {b"publication-drain"})
        self.app.run.side_effect = RuntimeError("incomplete schema")
        with self.assertRaisesRegex(RuntimeError, "incomplete schema"):
            self.operate("resume", commit=None, receipt_helper=self.new.name)
        self.app.run.assert_called_once_with(self.new, ["check"])
        self.state(self.old, False)
        self.app.run.reset_mock(side_effect=True)
        self.verify.reset_mock()
        self.operate("resume", commit=None, receipt_helper=self.new.name)
        self.verify.assert_any_call(self.new, self.new.name)
        self.assertEqual([c.args for c in self.app.run.call_args_list], [
            (self.new, ["check"]), (self.new, ["recover-publication-receipts"]),
            (self.old, ["check"]), (self.old, ["storage", "verify", "--verify-staging"])])
        self.state(self.old, True)

    def test_preflight_online_backup_and_live_resume_never_recover_receipts(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="local")
        self.app.capabilities.return_value = {b"publication-drain", b"publication-receipts"}
        self.operate("preflight")
        self.operate("backup")
        self.app.gate.touch()
        with self.assertRaisesRegex(ValueError, "stopped"):
            self.operate("resume", commit=None, receipt_helper=self.new.name)
        self.operate("resume", commit=None)
        self.assertNotIn(["recover-publication-receipts"], [c.args[1] for c in self.app.run.call_args_list])
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_web_and_r2_never_recover_publication_receipts(self):
        self.live()
        self.app.capabilities.return_value = {b"publication-drain", b"publication-receipts"}
        for mode, storage in (("serve", "r2"), ("web", "local"), ("web", "mirror")):
            with self.subTest(mode=mode, storage=storage):
                self.app.cfg.update(NWU_MODE=mode, FILE_STORAGE_MODE=storage)
                self.operate("pause")
                with self.assertRaisesRegex(ValueError, "local or mirror"):
                    self.operate("resume", commit=None, receipt_helper=self.new.name)
                self.state(self.old, False)
                self.operate("resume", commit=None)
                self.state(self.old, True)
        self.assertNotIn(["recover-publication-receipts"], [c.args[1] for c in self.app.run.call_args_list])

    def test_current_release_can_requeue_inflight_publication_on_stop(self):
        self.live()
        del self.app.capabilities
        self.app.cfg["NWU_MODE"] = "serve"
        self.app.run.return_value = b"NWU.ICU Rust 0.1.0\nreadyz publication-drain upload-drain download-drain\n"
        statuses = iter((503, 204, 503, 204, 204))

        def drain():
            self.assertTrue(self.app.gate.is_file())
            self.assertFalse(self.app.pause.exists())
            self.assertTrue(self.running)
            return Mock(status=next(statuses))

        with patch.object(site.http.client, "HTTPConnection") as client:
            conn = client.return_value
            conn.getresponse.side_effect = drain
            self.operate("pause")
            conn.request.assert_called_with("GET", "/readyz/uploads", headers={
                "Host": "test.invalid", "X-Forwarded-Proto": "https"})
            self.assertEqual(conn.request.call_count, 5)
        self.state(self.old, False)
        self.app.run.assert_called_once_with(self.old, ["version", "--capabilities"])
        self.assertEqual(self.actions, ["stop"])

    def test_legacy_upload_timeout_removes_only_our_gate_without_stopping_or_backing_up(self):
        self.live()
        self.app.capabilities.return_value = {b"upload-drain"}
        with patch.object(site.http.client, "HTTPConnection") as client:
            client.return_value.getresponse.return_value.status = 503
            with self.assertRaisesRegex(RuntimeError, "uploads still active"):
                self.operate()
            self.assertEqual(client.call_count, 31)
        self.state(self.old, True)
        self.assertEqual(self.actions, [])
        self.snapshot.assert_not_called()

    def test_download_timeout_reopens_original_site_without_a_stop(self):
        self.live()
        self.app.capabilities.return_value = {b"publication-drain", b"upload-drain", b"download-drain"}
        with patch.object(site.http.client, "HTTPConnection") as client:
            conn = client.return_value
            conn.getresponse.return_value.status = 503
            with self.assertRaisesRegex(RuntimeError, "transfers still active"):
                self.operate("backup", offline=True)
            self.assertEqual(conn.request.call_count, 31)
            self.assertEqual(conn.request.call_args.args, ("GET", "/readyz/uploads"))
        self.state(self.old, True)
        self.assertEqual(self.actions, [])
        self.snapshot.assert_not_called()

    def test_drain_never_clears_replaced_marker_or_restarted_site(self):
        self.live()
        self.app.capabilities.return_value = {b"upload-drain"}

        def replace_gate():
            self.app.gate.unlink()
            self.app.gate.write_text("another operation")
            return False

        with patch.object(self.app, "transfers_idle", side_effect=replace_gate), \
                self.assertRaisesRegex(ValueError, "site changed"):
            self.operate("pause")
        self.assertEqual(self.app.gate.read_text(), "another operation")
        self.app.gate.unlink()
        self.app.healthy.side_effect = [100, 101]
        with patch.object(self.app, "transfers_idle", return_value=True), \
                self.assertRaisesRegex(ValueError, "site changed"):
            self.operate("pause")
        self.assertTrue(self.app.gate.is_file())
        self.assertFalse(self.app.pause.exists())
        self.assertEqual(self.actions, [])

    def test_failed_checks_report_only_the_stage_and_known_error_class(self):
        del self.app.run
        secret = "private-key-do-not-log"
        for args, text, expected in (
                (["storage", "verify", "--verify-staging"], "staged file 23 failed verification",
                 "storage verify failed (exit 1): upload staging verification failed"),
                (["storage", "save-staging", "--snapshot", secret], "no space left on device",
                 "storage save-staging failed (exit 1): disk full"),
                (["check"], "invalid FRONTEND_URL", "check failed (exit 1): invalid site URL configuration"),
                (["migrate", "--plan"], "unknown", "migration plan failed (exit 1): check service logs")):
            result = SimpleNamespace(returncode=1, stderr=f"Error: {text} {secret}".encode())
            with self.subTest(args=args[:1]), patch.object(site.subprocess, "run", return_value=result), \
                    self.assertRaises(RuntimeError) as error:
                self.app.run(self.new, args)
            self.assertEqual(str(error.exception), expected)

    def test_capture_failed_resumes_old_release(self):
        self.live()
        self.snapshot.side_effect = OSError("out of space")
        with self.assertRaisesRegex(OSError, "out of space"):
            self.operate()
        self.state(self.old, True)
        self.assertEqual(self.actions, ["stop", "start"])

    def online_capture(self, *args, online, before_publish, **kwargs):
        self.assertTrue(online)
        self.state(self.old, True)
        point = self.snapshot.return_value
        (point / "release").mkdir(parents=True)
        (point / "release/native.json").write_text(self.old.name)
        before_publish(point)
        return point

    def test_online_backup_revalidates_live_site_before_publish(self):
        self.live()
        self.snapshot.side_effect = self.online_capture
        with patch.object(site.backup, "_environment", return_value=self.app.cfg):
            self.operate("backup")
        self.snapshot.assert_called_once()
        self.assertEqual(self.app.healthy.call_count, 2)
        self.assertEqual(self.app.check_db.call_count, 2)
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_configured_manual_backup_defaults_to_site_repository_and_rotation(self):
        self.live()
        self.enterContext(patch.object(site, "POINTS", self.app.root))
        self.app.points = self.app.root / self.app.name
        private = self.app.env.with_suffix(".backup.env")
        private.touch()
        cfg = dict(RESTIC_REPOSITORY="/site-repo", RESTIC_PASSWORD_FILE="/site-key")
        self.enterContext(patch.dict(os.environ, RESTIC_REPOSITORY="/other", AWS_PROFILE="other"))
        load = self.enterContext(patch.object(site.backup, "_environment", return_value=cfg))
        rotate = self.enterContext(patch.object(site.retention, "rotate"))

        def publish(point):
            self.assertEqual(os.environ["RESTIC_REPOSITORY"], "/site-repo")
            self.assertNotIn("AWS_PROFILE", os.environ)
            return "a" * 64

        with patch.object(site.backup, "push", side_effect=publish):
            self.operate("backup")
        load.assert_called_once_with(private)
        rotate.assert_called_once_with(self.app.points, "a" * 64, pushed=self.snapshot.return_value,
                                       dry_run=False)
        self.assertEqual(os.environ["RESTIC_REPOSITORY"], "/other")
        self.assertEqual(os.environ["AWS_PROFILE"], "other")
        self.assertEqual(self.actions, [])

    def test_local_only_custom_directories_and_unconfigured_sites_do_not_rotate(self):
        self.live()
        self.enterContext(patch.object(site, "POINTS", self.app.root))
        self.app.points = self.app.root / self.app.name
        with patch.object(site.backup, "push") as push, patch.object(site.retention, "rotate") as rotate:
            self.operate("backup")
            self.app.env.with_suffix(".backup.env").touch()
            self.operate("backup", local_only=True)
            self.app.points = self.app.root / "isolated"
            self.operate("backup")
            push.assert_not_called()
            rotate.assert_not_called()

    def test_incomplete_configuration_or_failed_upload_never_rotates(self):
        self.live()
        self.enterContext(patch.object(site, "POINTS", self.app.root))
        self.app.points = self.app.root / self.app.name
        self.app.env.with_suffix(".backup.env").touch()
        self.snapshot.return_value.mkdir()
        load = self.enterContext(patch.object(site.backup, "_environment", return_value={}))
        push = self.enterContext(patch.object(site.backup, "push", side_effect=RuntimeError("offline")))
        rotate = self.enterContext(patch.object(site.retention, "rotate"))
        with self.assertRaisesRegex(ValueError, "backup environment"):
            self.operate("backup")
        push.assert_not_called()
        load.return_value = dict(RESTIC_REPOSITORY="/repo", RESTIC_PASSWORD_FILE="/key")
        with patch.dict(os.environ, RESTIC_REPOSITORY="/other"):
            with self.assertRaisesRegex(RuntimeError, "offline"):
                self.operate("backup")
            self.assertEqual(os.environ["RESTIC_REPOSITORY"], "/other")
        self.assertTrue(self.snapshot.return_value.is_dir())
        rotate.assert_not_called()
        self.assertEqual(self.actions, [])

    def test_gated_or_restoring_site_cannot_be_backed_up(self):
        self.live()
        for marker in (self.app.gate, self.app.pause, self.app.restoring):
            marker.touch()
            with self.subTest(marker=marker.name), self.assertRaisesRegex(ValueError, "maintenance"):
                self.operate("backup")
            self.assertTrue(marker.is_file())
            marker.unlink()
        self.snapshot.assert_not_called()
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_restarted_service_or_database_aborts_publication(self):
        self.live()
        for name, probe in (("web", self.app.healthy), ("db", self.app.check_db)):
            probe.side_effect = [101, 102]
            self.snapshot.return_value = self.app.root / f"point-{name}"
            self.snapshot.side_effect = self.online_capture
            with patch.object(site.backup, "_environment", return_value=self.app.cfg), \
                    patch.object(site.backup, "push") as push, \
                    self.assertRaisesRegex(ValueError, "restarted during backup"):
                self.operate("backup", push=True)
            probe.side_effect = None
            push.assert_not_called()
            self.assertEqual(self.actions, [])
            self.state(self.old, True)

    def test_online_config_drift_aborts_publish_without_logging_secrets(self):
        self.live()
        self.snapshot.side_effect = self.online_capture
        changed = dict(self.app.cfg, SECRET_KEY="never-log-this")
        with patch.object(site.backup, "_environment", side_effect=[self.app.cfg, changed]), \
                patch.object(site.backup, "push") as push, \
                self.assertRaisesRegex(ValueError, "configuration changed") as error:
            self.operate("backup", push=True)
        self.assertNotIn(changed["SECRET_KEY"], str(error.exception))
        push.assert_not_called()
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_online_release_drift_aborts_publish_without_switching_back(self):
        self.live()

        def changed(*args, **kwargs):
            self.app.current.unlink()
            self.app.current.symlink_to(self.new.relative_to(self.app.root))
            kwargs["before_publish"](self.snapshot.return_value)

        self.snapshot.side_effect = changed
        with patch.object(site.backup, "push") as push, \
                self.assertRaisesRegex(ValueError, "release changed"):
            self.operate("backup", push=True)
        push.assert_not_called()
        self.assertEqual(self.actions, [])
        self.state(self.new, True)

    def test_offsite_failure_does_not_stop_live_service(self):
        self.live()
        self.snapshot.return_value.mkdir()
        with patch.object(site.backup, "push", side_effect=RuntimeError("offline")), \
                self.assertRaisesRegex(RuntimeError, "offline"):
            self.operate("backup", push=True, ephemeral=True)
        self.assertTrue(self.snapshot.return_value.is_dir())
        self.snapshot.assert_called_once()
        self.assertTrue(self.snapshot.call_args.kwargs["online"])
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_only_verified_temporary_point_is_discarded(self):
        self.live()
        earlier = self.app.points / "20000101T101010Z-111111111111"
        current = self.app.points / "20000102T101010Z-222222222222"
        earlier.mkdir(parents=True)
        current.mkdir()
        self.snapshot.return_value = current
        with patch.object(site.backup, "push", return_value="a" * 64) as push:
            self.operate("backup", push=True, ephemeral=True)
        push.assert_called_once_with(current)
        self.assertTrue(earlier.is_dir())
        self.assertFalse(current.exists())
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_daily_job_rotates_only_after_verified_push(self):
        self.live()
        point = self.snapshot.return_value
        point.mkdir()
        with patch.object(site.retention, "rotate") as rotate, patch.object(site.backup, "push") as push:
            push.side_effect = RuntimeError("incomplete")
            with self.assertRaisesRegex(RuntimeError, "incomplete"):
                self.operate("backup", push=True, rotate=True)
            rotate.assert_not_called()
            push.side_effect = None
            push.return_value = "f" * 64
            self.operate("backup", push=True, rotate=True)
            rotate.assert_called_once_with(self.app.points, push.return_value, pushed=point, dry_run=False)
        self.assertTrue(point.is_dir())
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_retention_preview_and_retry_do_not_capture_or_restart(self):
        self.live()
        with patch.object(site.retention, "rotate") as rotate:
            for apply in (False, True):
                self.operate("retention", snapshot="e" * 64, apply=apply)
                rotate.assert_called_with(self.app.points, "e" * 64, dry_run=not apply)
        self.snapshot.assert_not_called()
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_online_capture_failure_never_falls_back_to_stop(self):
        self.live()
        self.snapshot.side_effect = RuntimeError("R2 unavailable")
        with patch.object(site.backup, "push") as push, \
                self.assertRaisesRegex(RuntimeError, "R2 unavailable"):
            self.operate("backup", push=True)
        push.assert_not_called()
        self.snapshot.assert_called_once()
        self.assertTrue(self.snapshot.call_args.kwargs["online"])
        self.app.run.assert_not_called()
        self.assertEqual(self.actions, [])
        self.state(self.old, True)

    def test_explicit_offline_backup_preserves_frozen_snapshot_semantics(self):
        self.live()
        self.snapshot.side_effect = lambda *a, **kw: self.state(self.old, False)
        self.operate("backup", offline=True)
        self.assertFalse(self.snapshot.call_args.kwargs["online"])
        self.assertEqual(self.actions, ["stop", "start"])
        self.state(self.old, True)

    def test_r2_unavailable_during_offline_capture_does_not_block_recovery(self):
        self.live()
        self.snapshot.side_effect = RuntimeError("R2 unavailable")
        self.app.verify_app = Mock(side_effect=RuntimeError("R2 unavailable"))
        with self.assertRaisesRegex(RuntimeError, "R2 unavailable"):
            self.operate("backup", offline=True)
        self.app.verify_app.assert_not_called()
        self.app.run.assert_called_once_with(self.old, ["check"])
        self.state(self.old, True)

    def test_resume_interrupted_start_with_live_or_stopped_process(self):
        self.live()
        for running in (True, False):
            self.running = running
            self.app.gate.touch()
            self.operate("resume", commit=None)
            self.state(self.old, True)
            self.app.healthy.assert_called_with(self.old)
        self.assertEqual(self.actions, ["start"])

    def test_resume_cannot_unblock_unchecked_release(self):
        self.live()
        self.app.gate.touch()
        with self.assertRaisesRegex(ValueError, "unexpected release"):
            self.operate("resume")
        self.app.restoring.touch()
        with self.assertRaisesRegex(ValueError, "incomplete restore"):
            self.operate("resume", commit=None)
        self.assertTrue(self.app.gate.exists())
        self.app.healthy.assert_not_called()

    def test_failed_readiness_rolls_back_compatible_upgrade(self):
        self.live()

        def probe(release):
            if release == self.new:
                raise ValueError("invalid response")
        self.app.healthy.side_effect = probe
        with self.assertRaises(RuntimeError):
            self.operate()
        self.state(self.old, True)
        self.app.healthy.assert_called_with(self.old)
        self.assertEqual(self.actions, ["stop", "start", "stop", "reset-failed", "start"])

    def test_pending_migration_rejected_before_freeze(self):
        self.live()
        self.app.run.return_value = b"[ ] 002"
        for action in ("upgrade", "rollback"):
            with self.subTest(action=action), self.assertRaises(ValueError):
                self.operate(action)
            self.state(self.old, True)
            self.snapshot.assert_not_called()

    def test_invalid_config_before_migration_keeps_old_release_running(self):
        self.live()
        self.app.run.side_effect = [b"[ ] upload edit receipts", RuntimeError("invalid site URL")]
        with self.assertRaisesRegex(RuntimeError, "invalid site URL"):
            self.operate(migrate=True)
        self.app.run.assert_called_with(self.new, ["site-config"])
        self.snapshot.assert_not_called()
        self.state(self.old, True)
        self.assertEqual(self.actions, [])

    def test_migration_error_keeps_site_frozen(self):
        self.live()
        self.app.run.side_effect = [b"[ ] 002", b"config", RuntimeError("migration failed")]
        with self.assertRaisesRegex(RuntimeError, "migration failed"):
            self.operate(migrate=True)
        self.snapshot.assert_called_once()
        self.app.run.assert_called_with(self.new, ["migrate"])
        self.state(self.old, False)
        self.assertEqual(self.actions, ["stop"])

    def test_unhealthy_migrated_release_does_not_start_old_code(self):
        self.live()
        self.app.run.return_value = b"[ ] 002"
        self.app.healthy.side_effect = [None, RuntimeError("bad schema")]
        with self.assertRaisesRegex(RuntimeError, "bad schema"):
            self.operate(migrate=True)
        self.state(self.new, False)
        self.assertEqual(self.actions, ["stop", "start", "stop"])

    def test_unclean_stop_does_not_back_up_or_restart(self):
        self.live()
        self.app.cfg.update(NWU_MODE="serve", FILE_STORAGE_MODE="local")
        self.app.capabilities.return_value = {b"publication-drain", b"publication-receipts"}
        self.shutdown = "timeout"
        with self.assertRaises(ValueError):
            self.operate("backup", offline=True)
        self.app.run.assert_not_called()
        self.snapshot.assert_not_called()
        self.state(self.old, False)

    def test_restore_requires_explicit_resume(self):
        self.operate("restore")
        self.restore.assert_called_once()
        self.state(self.new, False)
        self.assertFalse(self.app.restoring.exists())
        self.app.healthy.assert_not_called()
        self.operate("resume", commit=None)
        self.state(self.new, True)

    def test_failed_restore_has_no_current_release(self):
        self.restore.side_effect = RuntimeError("invalid inventory")
        with self.assertRaisesRegex(RuntimeError, "invalid inventory"):
            self.operate("restore", rehearsal=True)
        self.state(None, False)
        self.assertTrue(self.app.restoring.exists())
        with self.assertRaises(ValueError):
            self.operate("resume")
        self.state(None, False)

    def test_compose_restore_requires_exact_frontend_before_activating(self):
        meta = {"commit": self.new.name, "files": {"config/frontend.json": [10, "b" * 64]}}
        with patch.object(site.backup, "verify_compose", return_value=meta), \
                patch.object(site.release.frontend, "sha", side_effect=["a" * 64, "b" * 64]):
            with self.assertRaisesRegex(ValueError, "differs"):
                self.operate("restore", from_compose=True)
            self.restore.assert_not_called()
            self.operate("restore", from_compose=True)
            self.assertTrue(self.restore.call_args.kwargs["from_compose"])
            self.state(self.new, False)

    def test_wrong_artifact_rejected_before_restore(self):
        self.verify.return_value = "c" * 64
        with self.assertRaises(ValueError):
            self.operate("restore")
        self.restore.assert_not_called()
        self.assertFalse(self.app.restoring.exists())

    def test_port_conflict_does_not_open_gate_or_switch_code(self):
        self.live()
        self.operate("pause")
        self.probe.bind.side_effect = OSError("address in use")
        with self.assertRaisesRegex(OSError, "address in use"):
            self.operate("resume")
        self.state(self.old, False)

    def test_rehearsal_refuses_worker_or_existing_site(self):
        self.app.cfg["NWU_MODE"] = "serve"
        with self.assertRaises(ValueError):
            self.operate("restore", rehearsal=True)
        self.app.cfg["NWU_MODE"] = "web"
        self.live()
        with self.assertRaises(ValueError):
            self.operate("restore", rehearsal=True)
        self.restore.assert_not_called()
        self.state(self.old, True)

    def test_rejects_wrong_legacy_commit_before_activation(self):
        self.app.current.symlink_to("releases/" + self.old.name)
        with self.assertRaises(ValueError):
            self.operate("activate", from_static=True)
        self.assertFalse(self.running)
        self.assertEqual(os.readlink(self.app.current), "releases/" + self.old.name)

    def configure_fresh_r2(self):
        self.app.cfg.update(R2_ACCOUNT_ID="local", R2_ENDPOINT="http://127.0.0.1:9000",
                            R2_ACCESS_KEY_ID="demo", R2_SECRET_ACCESS_KEY="secret",
                            R2_BUCKET="course", R2_UPLOAD_BUCKET="pending", R2_BROWSER_DIRECT_ENABLED="false")
        for leaf in ("media", "resources", "guest-uploads", "tmp"):
            (self.app.data / leaf).mkdir(parents=True)

    def test_empty_r2_site_only_passes_bootstrap_secrets_to_init(self):
        self.configure_fresh_r2()
        admin = dict(DEFAULT_SUPER_USER_USERNAME="owner", DEFAULT_SUPER_USER_EMAIL="owner@example.org",
                     DEFAULT_SUPER_USER_PASSWORD="x" * 32)
        with patch.object(site.backup, "_environment", return_value=admin), \
                patch.object(site.backup.Database, "preflight") as preflight:
            self.operate("init", admin_file=self.app.root / "admin")
        preflight.assert_called_once_with(empty=True)
        self.state(self.new, True)
        self.assertEqual([c.args[1] for c in self.app.run.call_args_list if c.kwargs.get("bootstrap")],
                         [["init"]])
        self.app.run.assert_any_call(self.new, ["init"], bootstrap=admin)
        self.assertEqual([c.args[1] for c in self.app.run.call_args_list if c.args[1][0] == "storage"],
                         [["storage", "verify", "--verify-staging"]])
        self.assertFalse(self.app.cfg.keys() & admin.keys())

    def test_invalid_new_site_does_not_touch_database(self):
        self.configure_fresh_r2()
        with patch.object(site.backup.Database, "preflight") as preflight:
            for invalid in (dict(FILE_STORAGE_MODE="mirror"), dict(R2_UPLOAD_BUCKET="course"),
                            dict(R2_UPLOAD_ACCESS_KEY_ID="half"), dict(R2_ACCESS_KEY_ID=""),
                            dict(R2_BROWSER_DIRECT_ENABLED="true"), dict(R2_ENDPOINT="http://example.org"),
                            dict(R2_ACCOUNT_ID="a" * 32), dict(DEFAULT_SUPER_USER_PASSWORD="plaintext")):
                with self.subTest(invalid=invalid), patch.dict(self.app.cfg, invalid), \
                        self.assertRaises(ValueError):
                    self.operate("init")
            with patch.object(site.backup, "_environment", return_value={"DEBUG": "true"}), \
                    self.assertRaisesRegex(ValueError, "bootstrap"):
                self.operate("init", admin_file=self.app.root / "admin")
            preflight.assert_not_called()
            preflight.side_effect = ValueError("nonempty db")
            with self.assertRaisesRegex(ValueError, "nonempty db"):
                self.operate("init")
        self.app.run.assert_not_called()

    def test_rejects_unusable_admin_before_initialization(self):
        self.configure_fresh_r2()
        admin = dict(DEFAULT_SUPER_USER_USERNAME="operator", DEFAULT_SUPER_USER_EMAIL="test@example.org",
                     DEFAULT_SUPER_USER_PASSWORD="x" * 32)
        for field, value in (("USERNAME", " operator"), ("USERNAME", "x" * 31),
                             ("PASSWORD", "x" * 32 + " "), ("PASSWORD", "长" * 1400),
                             ("PASSWORD", "'quoted-password'"), ("EMAIL", "@example.org")):
            bad = {**admin, "DEFAULT_SUPER_USER_" + field: value}
            with self.subTest(field=field), patch.object(site.backup, "_environment", return_value=bad), \
                    self.assertRaisesRegex(ValueError, "bootstrap"):
                self.operate("init", admin_file=self.app.root / "admin")
        self.app.run.assert_not_called()

    def test_init_protects_existing_files_and_interrupted_recovery(self):
        self.app.cfg["FILE_STORAGE_MODE"] = "local"
        for leaf in ("media", "resources", "guest-uploads", "tmp"):
            (self.app.data / leaf).mkdir(parents=True)
        (self.app.data / "guest-uploads/prior").touch()
        with self.assertRaisesRegex(ValueError, "empty storage"):
            self.operate("init")
        self.app.restoring.touch()
        with self.assertRaisesRegex(ValueError, "incomplete recovery"):
            self.operate("init")
        self.app.run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
