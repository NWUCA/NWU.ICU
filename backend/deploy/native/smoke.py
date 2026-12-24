#!/usr/bin/env python3
"""Verify a newly initialized site through its local Caddy HTTPS listener."""

import argparse
from contextlib import closing
import hashlib
import http.client
from http.cookies import CookieError, SimpleCookie
import json
from pathlib import Path
import re
import socket
import ssl
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import backup


class Failure(Exception):
    """Only fixed diagnostics and HTTP status codes may reach the terminal."""


def check(ok, message):
    if not ok:
        raise Failure(message)


class LoopbackHTTPS(http.client.HTTPConnection):
    """Use the original name for SNI, hostname verification and Host, bypassing DNS."""

    def __init__(self, host, context):
        super().__init__(host, 443, timeout=15)
        self.context = context

    def connect(self):
        with socket.create_connection(("127.0.0.1", self.port), self.timeout) as raw:
            self.sock = self.context.wrap_socket(raw, server_hostname=self.host)


class Browser:
    def __init__(self, host, ca_file):
        self.host = host
        self.context = ssl.create_default_context(cafile=ca_file)
        self.cookies = {}

    def receive_cookies(self, headers):
        for line in headers.get_all("Set-Cookie", []):
            for key, item in SimpleCookie(line).items():
                check(item["secure"] and item["path"] == "/" and not item["domain"],
                      "expected secure host-only cookies")
                if key == "sessionid":
                    check(item["httponly"], "session cookie missing HttpOnly")
                if item["max-age"] == "0":
                    self.cookies.pop(key, None)
                else:
                    self.cookies[key] = item.value

    def request(self, path, data=None, expected=200):
        headers = {"Host": self.host, "Accept-Encoding": "identity"}
        if self.cookies:
            headers["Cookie"] = "; ".join(f"{k}={v}" for k, v in self.cookies.items())
        body = None
        if data is not None:
            body = json.dumps(data).encode()
            headers.update({"Origin": "https://" + self.host, "Content-Type": "application/json",
                            "X-CSRFToken": self.cookies["csrftoken"]})
        # Neither follow redirects nor consult HTTP proxy settings.
        with closing(LoopbackHTTPS(self.host, self.context)) as conn:
            conn.request("POST" if body is not None else "GET", path, body, headers)
            with conn.getresponse() as response:
                check(response.status == expected, f"{path} returned HTTP {response.status}")
                self.receive_cookies(response.headers)
                payload = response.read((2 << 20) + 1)
                check(len(payload) <= 2 << 20, f"{path} exceeded response size limit")
                if path == "/":
                    check(response.headers.get_content_type() == "text/html", "expected HTML homepage")
                    return payload
                check(response.headers.get_content_type() == "application/json", f"{path} expected JSON")
        obj = json.loads(payload)
        check(isinstance(obj, dict), f"{path} expected a JSON object")
        if path == "/release.json" or expected != 200:
            return obj
        check(obj.get("errors") == [] and isinstance(obj.get("contents"), dict),
              f"{path} invalid API response")
        return obj["contents"]


def authenticated(browser, admin_file):
    cfg = backup._environment(admin_file)
    check(set(cfg) == {"DEFAULT_SUPER_USER_USERNAME", "DEFAULT_SUPER_USER_EMAIL",
                       "DEFAULT_SUPER_USER_PASSWORD"} and all(
        value and value == value.strip() and not value.startswith(("'", '"')) for value in cfg.values()
    ), "invalid bootstrap file")
    username = cfg["DEFAULT_SUPER_USER_USERNAME"]
    original = browser.cookies["csrftoken"]
    login = browser.request("/api/user/login/", {"username": username,
                                                "password": cfg["DEFAULT_SUPER_USER_PASSWORD"]})
    session = browser.cookies.get("sessionid")
    check(session, "login did not issue a session")
    try:
        check(browser.cookies.get("csrftoken") != original, "login did not rotate CSRF")
        profile = browser.request("/api/user/profile/")
        check(login.get("username") == profile.get("username") == username
              and profile.get("email") == cfg["DEFAULT_SUPER_USER_EMAIL"]
              and profile.get("is_me") is True and profile.get("is_staff") is True,
              "administrator identity check failed")
    finally:
        browser.request("/api/user/logout/", {})
    check("sessionid" not in browser.cookies, "logout did not clear the session cookie")
    # Confirm server-side revocation, not just removal from the browser.
    browser.cookies["sessionid"] = session
    browser.request("/api/user/profile/", expected=401)


def verify(site, commit, ca_file=None, admin_file=None):
    check(re.fullmatch("[a-z][a-z0-9]{0,15}", site), "invalid site")
    check(re.fullmatch("[0-9a-f]{40}", commit), "use a full git SHA")
    cfg = backup._environment(Path("/etc/nwuicu") / (site + ".env"))
    host = cfg["SITE_HOST"]
    label = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
    check(len(host) <= 253 and re.fullmatch(rf"(?:{label}\.)+[a-z]{{2,63}}", host)
          and cfg["SITE_ORIGIN"] == "https://" + host, "invalid hostname or HTTPS origin")
    browser = Browser(host, ca_file)
    release = browser.request("/release.json")
    check(release.get("commit") == commit and isinstance(release.get("files"), dict),
          "unexpected release")
    home = browser.request("/")
    check(b'id="app"' in home and hashlib.sha256(home).hexdigest() == release["files"].get("index.html"),
          "homepage does not match release.json")
    schools = browser.request("/api/assessment/school/").get("schools")
    check(isinstance(schools, list) and schools and all(
        isinstance(row, dict) and row.get("id") is not None and row.get("name") for row in schools
    ), "missing school data")
    terms = browser.request("/api/assessment/semester/")
    check(terms and all(k.isdecimal() and isinstance(v, str) and v for k, v in terms.items()),
          "missing semester data")
    root = browser.request("/api/resources/browse/")
    check(root.get("path") == "/" and root.get("type") == "directory" and root.get("entries") == [],
          "expected an empty resource root on a new site")
    csrf = browser.request("/api/user/csrf/").get("csrf_token")
    check(csrf and csrf == browser.cookies.get("csrftoken"), "CSRF token and cookie mismatch")
    if admin_file:
        authenticated(browser, admin_file)
    print(f"HTTPS OK  commit={commit}  homepage=verified  schools={len(schools)}  "
          f"semesters={len(terms)}  resources=empty  csrf=ok  "
          f"admin={'login/logout verified' if admin_file else 'skipped'}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--site", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--ca-file", type=Path, help="root certificate for isolated internal TLS")
    parser.add_argument("--admin-file", type=Path, help="private bootstrap file used by init")
    try:
        verify(**vars(parser.parse_args()))
    except Failure as exc:
        raise SystemExit(f"HTTPS verification failed: {exc}") from None
    except (ValueError, KeyError, OSError, CookieError, http.client.HTTPException) as exc:
        # Environment parsing and HTTP exceptions can contain credentials.
        raise SystemExit(f"HTTPS verification failed: {type(exc).__name__}") from None


if __name__ == "__main__":
    main()
