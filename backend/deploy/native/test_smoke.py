"""Exercise HTTPS checks with synthetic HTTP exchanges and no external listener."""

from contextlib import redirect_stdout
import hashlib
import io
import json
from pathlib import Path
import ssl
import sys
import unittest
from unittest.mock import Mock, call, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import smoke

COMMIT = "a" * 40
HOST = "new.example.test"
ADMIN = Path("/private/bootstrap.env")
HOME = b'<html><div id="app"></div></html>'
ADMIN_DATA = dict(DEFAULT_SUPER_USER_USERNAME="adminfixture", DEFAULT_SUPER_USER_EMAIL="test@example.test",
                  DEFAULT_SUPER_USER_PASSWORD="fixture=abc")


def response(obj, *cookies, status=200):
    html = isinstance(obj, bytes)
    body = obj if html else json.dumps(obj).encode()
    wire = f"HTTP/1.1 {status} Test\r\nContent-Length: {len(body)}\r\n"
    wire += "Content-Type: " + ("text/html" if html else "application/json") + "\r\n"
    for cookie in cookies:
        wire += "Set-Cookie: " + cookie + "; Path=/; Secure; SameSite=Lax\r\n"
    return (wire + "\r\n").encode() + body


def api(contents, *cookies):
    return response({"contents": contents, "errors": []}, *cookies)


class Smoke(unittest.TestCase):
    def setUp(self):
        self.cfg = dict(SITE_HOST=HOST, SITE_ORIGIN="https://" + HOST)
        self.reader = self.enterContext(patch.object(
            smoke.backup, "_environment", side_effect=lambda path: ADMIN_DATA if path == ADMIN else self.cfg))
        self.tcp = self.enterContext(patch.object(smoke.socket, "create_connection"))
        self.context = ssl.create_default_context()
        self.tls = self.enterContext(patch.object(smoke.ssl, "create_default_context", return_value=self.context))
        self.wrap = self.enterContext(patch.object(self.context, "wrap_socket", side_effect=self.exchange))
        self.requests = []
        self.responses = [
            response({"commit": COMMIT, "files": {"index.html": hashlib.sha256(HOME).hexdigest()}}),
            response(HOME),
            api({"schools": [{"id": 1, "name": "学院"}]}),
            api({"1": "2026-春"}),
            api({"type": "directory", "path": "/", "entries": []}),
            api({"csrf_token": "prelogin"}, "csrftoken=prelogin"),
            api({"username": "adminfixture"}, "sessionid=private-session; HttpOnly", "csrftoken=afterlogin"),
            api({"username": "adminfixture", "email": "test@example.test", "is_me": True, "is_staff": True}),
            api({}, "sessionid=; HttpOnly; Max-Age=0", "csrftoken=loggedout"),
            response({}, status=401),
        ]
        self.output = self.enterContext(redirect_stdout(io.StringIO()))

    def exchange(self, raw, *, server_hostname):
        self.assertEqual(server_hostname, HOST)
        self.assertTrue(self.context.check_hostname)
        self.assertEqual(self.context.verify_mode, ssl.CERT_REQUIRED)
        wire = bytearray()
        self.requests.append(wire)
        sock = Mock()
        sock.sendall.side_effect = wire.extend
        sock.makefile.return_value = io.BytesIO(self.responses.pop(0))
        return sock

    def test_complete_https_login_rotation_and_revocation(self):
        root = Path("/local/caddy-ca.crt")
        smoke.verify("demo", COMMIT, root, ADMIN)
        self.reader.assert_has_calls([call(Path("/etc/nwuicu/demo.env")), call(ADMIN)])
        self.tls.assert_called_once_with(cafile=root)
        self.assertEqual(len(self.requests), 10)
        for peer, request in zip(self.tcp.call_args_list, self.requests, strict=True):
            self.assertEqual(peer.args[0], ("127.0.0.1", 443))
            self.assertIn(b"\r\nHost: new.example.test\r\n", request)
        login, profile, logout, replay = self.requests[-4:]
        self.assertTrue(login.startswith(b"POST /api/user/login/ "))
        self.assertIn(b"Origin: https://new.example.test\r\n", login)
        self.assertIn(b"X-CSRFToken: prelogin\r\n", login)
        self.assertEqual(json.loads(login.split(b"\r\n\r\n")[1])["password"],
                         ADMIN_DATA["DEFAULT_SUPER_USER_PASSWORD"])
        self.assertIn(b"sessionid=private-session", profile)
        self.assertTrue(logout.startswith(b"POST /api/user/logout/ "))
        self.assertIn(b"X-CSRFToken: afterlogin\r\n", logout)
        self.assertIn(b"sessionid=private-session", replay)
        report = self.output.getvalue()
        self.assertIn("login/logout verified", report)
        for secret in [*ADMIN_DATA.values(), "private-session", "prelogin"]:
            self.assertNotIn(secret, report)

    def test_no_admin_and_no_custom_ca(self):
        smoke.verify("demo", COMMIT)
        self.tls.assert_called_once_with(cafile=None)
        self.assertEqual(len(self.requests), 6)
        self.assertIn("admin=skipped", self.output.getvalue())

    def test_invalid_target_never_connects(self):
        for site, rev in [("../demo", COMMIT), ("demo", COMMIT[:7])]:
            with self.assertRaises(smoke.Failure):
                smoke.verify(site, rev)
        self.reader.assert_not_called()
        self.cfg.update(SITE_ORIGIN="https://another.test")
        with self.assertRaises(smoke.Failure):
            smoke.verify("demo", COMMIT)
        self.tcp.assert_not_called()

    def test_bad_data_redirect_or_stale_session_fails_closed(self):
        original = self.responses.copy()
        for index, replacement in [
            (0, response({"commit": "b" * 40})), (1, response(HOME + b"stale")),
            (2, api({"schools": []})), (3, api({})),
            (4, api({"type": "directory", "path": "/", "entries": [{"name": "existing"}]})),
            (5, api({"csrf_token": "different"}, "csrftoken=prelogin")),
            (6, response({}, status=302)), (7, api({"is_staff": False})), (9, api({})),
        ]:
            with self.subTest(index=index):
                self.responses = original.copy()
                self.responses[index] = replacement
                with self.assertRaises(smoke.Failure):
                    smoke.verify("demo", COMMIT, admin_file=ADMIN)
                if index == 7:
                    self.assertTrue(self.requests[-1].startswith(b"POST /api/user/logout/ "))
                else:
                    self.assertEqual(len(self.responses), len(original) - index - 1)
        self.assertEqual(self.output.getvalue(), "")

    def test_tls_error_is_not_retried_or_printed(self):
        self.wrap.side_effect = ssl.SSLCertVerificationError("private detail")
        with patch.object(sys, "argv", ["smoke.py", "--site", "demo", "--commit", COMMIT]):
            with self.assertRaises(SystemExit) as exc:
                smoke.main()
        self.assertIn("SSLCertVerificationError", str(exc.exception))
        self.assertNotIn("private detail", str(exc.exception))
        self.assertEqual(self.tcp.call_count, 1)
