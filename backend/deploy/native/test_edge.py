"""Contracts for the native single-domain Caddyfile."""

from pathlib import Path
import sys
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import edge


class NativeEdge(unittest.TestCase):
    def setUp(self):
        self.cfg = dict(SITE_HOST="new.example.org", SITE_ORIGIN="https://new.example.org",
                        LISTEN_ADDR="127.0.0.1:17001", DB_PORT="25777",
                        SECRET_KEY="never-export-this", R2_ACCESS_KEY_ID="do-not-export")
        self.reader = self.enterContext(patch.object(edge.backup, "_environment", return_value=self.cfg))

    def test_only_public_settings_reach_caddy(self):
        output = edge.render("demo")
        self.reader.assert_called_once_with(Path("/etc/nwuicu/demo.env"))
        for text in ("https://new.example.org {", "http://new.example.org {",
                     "https://new.example.org:18443 {\n\tbind 127.0.0.1",
                     "root * /srv/nwuicu-demo/current/dist", "root /srv/nwuicu-demo\n",
                     "reverse_proxy 127.0.0.1:17001", "header_up -X-Legacy-URI",
                     "import nwuicu_maintenance", "respond @private 404"):
            self.assertIn(text, output)
        for text in ("{$", "LEGACY_HOST", "header_up X-Legacy-URI", "tls internal",
                     "skip_install_trust", "never-export-this", "do-not-export", "25777"):
            self.assertNotIn(text, output)

    def test_management_image_preview(self):
        manage = edge.render("demo").split("handle @manage {", 1)[1].split("rewrite * /manage.html", 1)[0]
        self.assertIn("img-src 'self' data: blob:;", manage)
        self.assertIn("connect-src 'self';", manage)

    def test_lab_needs_explicit_internal_ca(self):
        self.cfg.update(SITE_HOST="new.test", SITE_ORIGIN="https://new.test")
        with self.assertRaisesRegex(ValueError, "internal-tls"):
            edge.render("demo")
        output = edge.render("demo", internal_tls=True, admin_port=19000)
        self.assertIn("skip_install_trust", output)
        self.assertIn("tls internal", output)
        self.assertIn("https://new.test:19000 {\n\tbind 127.0.0.1", output)

    def test_reject_injection_and_conflicts(self):
        with self.assertRaises(ValueError):
            edge.render("../demo")
        self.reader.assert_not_called()
        for port in (443, 2019, 17001, 25777, 65536):
            with self.subTest(port=port), self.assertRaises(ValueError):
                edge.render("demo", admin_port=port)
        for host in ("*.example.org", "a..org", "a-.org", "x.org\nimport *", "{$SECRET_KEY}", "127.0.0.1"):
            with patch.dict(self.cfg, SITE_HOST=host, SITE_ORIGIN="https://" + host), self.assertRaises(ValueError):
                edge.render("demo")
        for key, value in (("SITE_ORIGIN", "https://other.example.org"),
                           ("LISTEN_ADDR", "0.0.0.0:17001"), ("LISTEN_ADDR", "127.0.0.1:1234\nlog"),
                           ("DB_PORT", "invalid")):
            with patch.dict(self.cfg, {key: value}), self.assertRaises(ValueError):
                edge.render("demo")

    def test_reject_template_drift(self):
        source = edge.TEMPLATE.read_text()
        for change in (source.replace("{$LEGACY_HOST}", "alias.example.org"),
                       source.replace("{$SITE_HOST}", "{$UNSUPPORTED}"),
                       source.replace("# SINGLE_TLS", "# removed")):
            template = Mock()
            template.read_text.return_value = change
            with patch.object(edge, "TEMPLATE", template), self.assertRaises(ValueError):
                edge.render("demo")
