"""Test the shipping gateway and, when provided, the paired OpenResty location file."""
import http.client
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
import uuid


FRONT = Path(__file__).resolve().parents[1]
NGINX = FRONT / "nginx"
EDGE_CONF = Path(os.getenv("NWU_EDGE_DOWNLOAD_CONF", FRONT.parent / "backend/deploy/openresty-downloads.locations.conf"))
SITE_CONF = EDGE_CONF.with_name("openresty-site.locations.conf")
LEGACY_CONF = EDGE_CONF.with_name("resour-redirect.locations.conf")
LEGACY_HOSTS = ("resour.nwu.icu", "resource.nwu.icu", "r.nwu.icu")
IMAGE = os.getenv("GATEWAY_TEST_IMAGE", "nginx:1.30.7-alpine")
TRACE = "1" + "b" * 31
FAKE = "f" * 32
ZIP = "/api/resources/file/archives/cccccccc-cccc-4ccc-aaaa-cccccccccccc/"


def docker(*args):
    return subprocess.run(["docker", *map(str, args)], text=True, capture_output=True, check=True).stdout.strip()


class TestObservation(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        name = "nwuicu-observe-" + uuid.uuid4().hex[:12]
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        root = Path(tmp.name)
        root.chmod(0o755)
        (root / "private-fixture.pdf").write_bytes(b"abcdefghij")
        docker("network", "create", name)
        cls.addClassCleanup(docker, "network", "rm", name)

        def start(label, *args, aliases=()):
            container = name + "-" + label
            flags = [flag for alias in (label, *aliases) for flag in ("--network-alias", alias)]
            docker("run", "-d", "--network", name, *flags, "--name", container, *args)
            cls.addClassCleanup(docker, "rm", "-f", container)
            return container

        start("web", "-v", f"{FRONT}/scripts/download-observation/mock.py:/mock.py:ro",
              "python:3.11-slim", "python", "/mock.py", aliases=("zip-transfer",))
        common = ("-p", "127.0.0.1::80", "-v", f"{NGINX}/zip-download-limit.conf:/etc/nginx/conf.d/00-limit.conf:ro",
                  "-v", f"{NGINX}/snippets:/etc/nginx/snippets:ro")
        cls.gateway = start("gateway", *common, "-v", f"{NGINX}/default.conf:/etc/nginx/conf.d/default.conf:ro",
                            "-v", f"{root}:/srv/resources:ro", IMAGE)
        cls.edge = None
        if EDGE_CONF.exists():
            def fragment(path):
                return path.read_text().replace("http://127.0.0.1:18080", "http://gateway")

            conf = ("include /etc/nginx/snippets/download-observation-http.conf;\n"
                    "map $host $nwuicu_edge_hsts { default max-age=31536000; }\n"
                    "server { listen 80; server_name nwu.icu; add_header Strict-Transport-Security $nwuicu_edge_hsts always;\n"
                    + (fragment(SITE_CONF) if SITE_CONF.exists() else "") + fragment(EDGE_CONF) + "\n}")
            if SITE_CONF.exists():
                conf += ("\nserver { listen 80; server_name " + " ".join(LEGACY_HOSTS) + ";\n"
                         + fragment(LEGACY_CONF) + "\n}")
            (root / "edge.conf").write_text(conf)
            cls.edge = start("edge", *common, "-v", f"{root}/edge.conf:/etc/nginx/conf.d/default.conf:ro", IMAGE)
        else:
            raise FileNotFoundError(EDGE_CONF)
        cls.ports = {c:int(docker("port", c, "80/tcp").rsplit(":",1)[1]) for c in (cls.gateway, cls.edge) if c}
        for container in cls.ports:
            for _ in range(50):
                try:
                    if cls.get(container, "/api/resources/file/?denied")[0] == 403:
                        break
                except (OSError, http.client.HTTPException):
                    pass
                time.sleep(.1)
            else:
                raise AssertionError(subprocess.run(["docker","logs",container],capture_output=True,text=True).stderr)

    @classmethod
    def get(cls, container, path, host="nwu.icu", method="GET", **headers):
        c = http.client.HTTPConnection("127.0.0.1", cls.ports[container], timeout=5)
        try:
            c.request(method, path, headers={"Host":host, **headers})
            r=c.getresponse()
            return r.status, r.headers, r.read()
        finally:
            c.close()

    @staticmethod
    def records(container):
        return [json.loads(s) for s in docker("logs", container).splitlines() if s.startswith('{"event":"resource_download"')]

    def observe(self, endpoint, path, **headers):
        start = len(self.records(endpoint))
        result = self.get(endpoint,path, **headers)
        for _ in range(20):
            new = self.records(endpoint)[start:]
            if new:
                self.assertEqual(len(new),1)
                return result, new[0]
            time.sleep(.05)
        self.fail("missing download access record")

    def test_browser_transfer_is_an_authorization_and_never_logs_the_grant(self):
        for target in (self.gateway, self.edge):
            (code, headers, body), row = self.observe(target, "/api/resources/file/transfer/", method="POST")
            self.assertEqual((code, row["route"], row["method"]), (200, "authorize", "POST"))
            self.assertIn("no-store", headers["Cache-Control"])
            self.assertIn(b"private-ticket", body)
            self.assertNotIn("private-ticket", docker("logs", target))

    def test_gateway_and_edge(self):
        for target in (self.gateway, self.edge):
            if not target:
                continue
            for path, status, mode, expected_trace in (
                ("/api/resources/file/?path=private-fixture.pdf&inline=1&access=private-ticket",206,"inline",TRACE),
                ("/api/resources/file/legacy/?path=private-fixture.pdf",206,"attachment",TRACE),
                ("/api/resources/file/?compat=1",200,"attachment",TRACE),
                (ZIP+"?access=private-ticket",200,"zip",TRACE),
                ("/api/resources/file/?denied&nwu_trace="+FAKE,403,"unknown",""),
            ):
                with self.subTest(layer=target, path=path):
                    (code,h,data), row = self.observe(target,path,Range="bytes=2-5",**{
                        "X-NWU-Transfer-Request":FAKE,"X-NWU-Download-Trace":FAKE,
                        "Cookie":"private-cookie","User-Agent":"private-agent","Referer":"https://x/private-ticket"})
                    self.assertEqual(code,status)
                    self.assertEqual((row["status"],row["mode"],row["trace"],row["site"],row["method"]),
                                     (status,mode,expected_trace,"nwu.icu","GET"))
                    self.assertEqual(row["body_bytes_sent"],len(data))
                    self.assertEqual(row["request_range"],"bytes=2-5")
                    self.assertGreaterEqual(row["request_time"],0)
                    self.assertRegex(row["request_id"], r"^[0-9a-f]{32}$")
                    self.assertNotEqual(row["request_id"], FAKE)
                    self.assertIsNone(h.get("X-NWU-Download-Trace"))
                    self.assertIsNone(h.get("X-NWU-Transfer-Request"))
                    if status==206:
                        self.assertEqual((data,row["content_length"],row["response_range"]), (b"cdef","4","bytes 2-5/10"))
                    if target==self.edge:
                        self.assertEqual(h.get_all("Strict-Transport-Security"), ["max-age=31536000"])
                        pair=[r for r in self.records(self.gateway) if r["request_id"]==row["request_id"]]
                        self.assertEqual(len(pair),1)
                        self.assertEqual((row['layer'],pair[0]['layer'],pair[0]['trace']),("edge","gateway",expected_trace))
                    else:
                        self.assertEqual(row["layer"],"gateway")
            stdout=docker("logs",target)
            for sensitive in ("private-fixture.pdf","private-ticket","private-cookie","private-agent",ZIP,FAKE):
                self.assertNotIn(sensitive,stdout)

    def test_pause_retry_logged_at_both_hops(self):
        gate = "/run/nwuicu-drain-downloads"
        path = "/api/resources/file/?denied"
        docker("exec", self.gateway, "mkdir", gate)
        try:
            for target in (self.gateway, self.edge):
                (code, headers, _), row = self.observe(target, path)
                self.assertEqual((code, headers["Retry-After"]), (503, "15"))
                self.assertIs(row["pause_retry"], True)
        finally:
            docker("exec", self.gateway, "rmdir", gate)
        self.assertIs(self.observe(self.edge, path)[1]["pause_retry"], False)

    def test_conditional_requests_and_resume(self):
        path = "/api/resources/file/?path=private-fixture.pdf"
        tag = '"private-validator"'
        date = "Sat, 24 Apr 2021 15:36:28 GMT"
        for target in filter(None, (self.gateway, self.edge)):
            for headers, status, data, outcome in (
                ({"If-None-Match": tag}, 304, b"", "not_modified"),
                ({"If-Modified-Since": date}, 304, b"", "not_modified"),
                ({"If-None-Match": tag, "If-Modified-Since": date, "Range": "bytes=1-3"},
                 304, b"", "not_modified"),
                ({"If-None-Match": '"stale"', "If-Modified-Since": date}, 200, b"abcdefghij", "transfer"),
                ({"If-None-Match": '"stale"', "If-Range": tag, "Range": "bytes=1-3"},
                 206, b"bcd", "transfer"),
                ({"If-Range": '"stale"', "Range": "bytes=1-3"}, 200, b"abcdefghij", "none"),
            ):
                with self.subTest(layer=target, headers=headers):
                    (code, h, body), row = self.observe(
                        target, path, **headers, **{"User-Agent": "private-agent (Bingbot/2.0)"}
                    )
                    self.assertEqual((code, body), (status, data))
                    self.assertEqual(h.get_all("ETag"), [tag])
                    self.assertEqual(h.get_all("Cache-Control"), ["private, no-cache"])
                    self.assertEqual(row["body_bytes_sent"], len(data))
                    self.assertIs(row["if_none_match"], "If-None-Match" in headers)
                    self.assertIs(row["if_modified_since"], "If-Modified-Since" in headers)
                    self.assertIs(row["bingbot_ua"], True)
                    self.assertEqual(row["revalidation"], outcome)
                    if code == 304:
                        self.assertEqual(h["Last-Modified"], date)
                        self.assertIsNone(h.get("Content-Range"))
            (code, _, _), row = self.observe(target, path + "&denied", **{"If-None-Match": tag})
            self.assertEqual((code, row["revalidation"]), (403, "other"))
            self.assertIs(row["bingbot_ua"], False)
            logs = docker("logs", target)
            for private in ("private-validator", "private-agent", date, "stale"):
                self.assertNotIn(private, logs)

    def test_legacy_links_reach_the_main_site_in_one_hop(self):
        targets = [self.gateway]
        if self.edge and SITE_CONF.exists():
            targets.append(self.edge)
            self.assertEqual(self.get(self.edge, "/admin/login/")[0], 404)
            self.assertEqual(self.get(self.edge, "/media/release-check")[0], 404)
        for target in targets:
            for host in LEGACY_HOSTS:
                self.assertEqual(self.get(target, "/sitemap.xml", host)[1]["Location"], "https://nwu.icu/sitemap.xml")
                self.assertIn(b"Sitemap: https://nwu.icu/sitemap.xml", self.get(target, "/robots.txt", host)[2])
                for kind in ("d", "p"):
                    with self.subTest(target=target, host=host, kind=kind):
                        status, headers, _ = self.get(target, f"/{kind}/local/a%20%2523.pdf?sign=expired", host, **{
                            "Cookie": "old-session", "Authorization": "Bearer expired", "X-Legacy-URI": "/forged",
                        })
                        path = "/api/resources/file/legacy/?path=%2Fa+%2523.pdf" + ("&inline=1" if kind=="p" else "")
                        self.assertEqual((status, headers.get("Location")), (301, "https://nwu.icu" + path))
                        code, headers, body = self.get(target, path, Range="bytes=2-5")
                        self.assertEqual((code, headers["Content-Range"], body), (206, "bytes 2-5/10", b"cdef"))
                        self.assertEqual(headers.get_content_disposition(), "inline" if kind=="p" else "attachment")

    def test_outer_capacity(self):
        if not self.edge:
            self.skipTest("edge template from paired backend not supplied")
        held=[]
        try:
            for path in (ZIP, "/api/resources/archives/cccccccc-cccc-4ccc-aaaa-cccccccccccc/download/"):
                conn=http.client.HTTPConnection("127.0.0.1",self.ports[self.edge],timeout=5)
                held.append(conn)
                conn.request("GET",path+"?slow=1",headers={"Host":"nwu.icu"})
                resp=conn.getresponse()
                self.assertEqual(resp.status,200)
                self.assertEqual(resp.read(1),b"x")
            (code,h,b), row=self.observe(self.edge,ZIP+"?access=private-ticket")
            self.assertEqual((code,h["Retry-After"]),(429,"15"))
            self.assertEqual(h.get_all("Strict-Transport-Security"),["max-age=31536000"])
            self.assertIn("无需重新打包",b.decode("utf-8"))
            self.assertNotIn("Content-Disposition",h)
            self.assertEqual((row["layer"],row["trace"],row["route"]),("edge","","zip"))
            self.assertFalse(any(g["request_id"]==row["request_id"] for g in self.records(self.gateway)))
        finally:
            for conn in held: conn.close()
            self.get(self.gateway,"/api/release/")
        code,h,b=self.get(self.edge,"/api/resources/file/?quota")
        self.assertEqual((code,h["Retry-After"],b),(429,"77",b'{"code":"quota"}'))


if __name__=="__main__":
    unittest.main()
