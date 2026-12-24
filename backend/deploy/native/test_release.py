"""Offline native packaging regression tests. Never execute fixture files."""

import gzip
import os
from pathlib import Path
import platform
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release

COMMIT = "a" * 40


class NativeReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        base = patch.object(release, "BASE", self.base)
        base.start()
        self.addCleanup(base.stop)
        self.site = self.base / "nwuicu-test"
        self.target = self.site / "native/releases" / COMMIT
        self.dist = self.base / "dist"
        self.bin = self.base / "backend"
        self.archive = self.base / "release.tar.gz"
        arch = release.MACHINES[platform.machine().lower()]
        self.bin.write_bytes(b"\x7fELF\x02\x01\x01" + bytes(9) + b"\x03\0" +
                             arch.to_bytes(2, "little") + bytes(120))
        src = self.base / "raw"
        (src / "assets").mkdir(parents=True)
        for name in release.frontend.ROOT_FILES:
            (src / name).write_bytes(b"static")
        html = """<meta content="script-src 'self';">
            <link rel="stylesheet" href="/assets/app.css"><script src="/assets/app.js"></script>"""
        (src / "index.html").write_text(html)
        (src / "resource-entry.js").write_text('import "/assets/app.js";\n')
        (src / "resource-entry.css").write_text('@import url("/assets/app.css");\n')
        (src / "assets/app.js").write_text(COMMIT * 2)
        (src / "assets/app.css").write_text(".app {}")
        release.frontend.pack(src, self.dist, COMMIT)
        self.sha = release.pack(self.bin, self.dist, COMMIT, self.archive)

    def install(self):
        return release.install(self.site, self.archive, self.sha, COMMIT)

    def test_round_trip_reproducible_and_idempotent(self):
        self.assertEqual(self.sha, release.pack(self.bin, self.dist, COMMIT, self.base / "copy"))
        self.assertEqual(self.sha, release.frontend.sha(self.archive))
        with self.assertRaises(FileExistsError):
            release.pack(self.bin, self.dist, COMMIT, self.archive)
        digest = self.install()
        self.assertEqual(self.install(), digest)
        self.assertEqual(release.verify(self.target, COMMIT), digest)
        self.assertEqual((self.target / "nwuicu").read_bytes(), self.bin.read_bytes())
        self.assertFalse((self.site / "current").exists())

    def test_no_overwrite_on_different_binary_same_revision(self):
        old_digest = self.install()
        self.bin.write_bytes(self.bin.read_bytes() + b"different build")
        self.archive = self.base / "new.tar.gz"
        self.sha = release.pack(self.bin, self.dist, COMMIT, self.archive)
        with self.assertRaises(ValueError):
            self.install()
        self.assertEqual(release.verify(self.target, COMMIT), old_digest)

    def test_tamper_and_extras_detected(self):
        self.install()
        for name in ("nwuicu", "dist/index.html", "dist/release.json", "native.json", "dist/assets/app.css"):
            path = self.target / name
            old = path.read_bytes()
            path.write_bytes(old + b"!")
            with self.assertRaises(ValueError, msg=name):
                release.verify(self.target, COMMIT)
            path.write_bytes(old)
        (self.target / "extra").write_bytes(b"other")
        with self.assertRaises(ValueError):
            release.verify(self.target, COMMIT)

    def test_invalid_trust_root_hash_or_commit(self):
        for root, sha, rev in [(self.site, "0" * 64, COMMIT), (self.site, self.sha, "../a"),
                               (self.site, self.sha, "b" * 40), (self.base, self.sha, COMMIT),
                               (self.base / "nwuicu-foo.bar", self.sha, COMMIT)]:
            with self.assertRaises(ValueError):
                release.install(root, self.archive, sha, rev)
            self.assertFalse(self.target.exists())

    def test_invalid_archive_members(self):
        for name, kind in [("../sibling", tarfile.REGTYPE), ("/etc/passwd", tarfile.REGTYPE),
                           ("dist/../nwuicu", tarfile.REGTYPE), ("dist/assets/.a.js", tarfile.REGTYPE),
                           ("dist/assets/inner/a.js", tarfile.REGTYPE), ("dist/.env", tarfile.REGTYPE),
                           ("nwuicu", tarfile.SYMTYPE), ("nwuicu", tarfile.LNKTYPE),
                           ("nwuicu", tarfile.FIFOTYPE), ("nwuicu", tarfile.REGTYPE)]:
            with self.subTest(name=name, kind=kind):
                with tarfile.open(self.archive, "w:gz", format=tarfile.USTAR_FORMAT) as tar:
                    info = release.entry(name, 0)
                    info.type = kind
                    if not info.isfile():
                        info.linkname = "../sibling"
                    tar.addfile(info)
                    if name == "nwuicu" and info.isfile():
                        tar.addfile(info)
                self.sha = release.frontend.sha(self.archive)
                with self.assertRaises(ValueError):
                    self.install()
                self.assertFalse((self.base / "sibling").exists())
                self.assertFalse(self.target.exists())

    def test_oversized_truncated_and_hidden_payloads(self):
        raw = gzip.decompress(self.archive.read_bytes())
        oversized = release.entry("nwuicu", release.MAX_BYTES + 1).tobuf(tarfile.USTAR_FORMAT)
        for payload in [oversized, raw[:1030], raw + b"hidden"]:
            self.archive.write_bytes(gzip.compress(payload))
            self.sha = release.frontend.sha(self.archive)
            with self.assertRaises((ValueError, tarfile.TarError)):
                self.install()
            self.assertFalse(self.target.exists())

    def test_reject_hardlinks(self):
        self.install()
        os.link(self.target / "nwuicu", self.base / "alias")
        with self.assertRaises(ValueError):
            release.verify(self.target, COMMIT)
        os.link(self.dist / "index.html", self.base / "other")
        with self.assertRaises(ValueError):
            release.pack(self.bin, self.dist, COMMIT, self.base / "new")

    @unittest.skipUnless(os.name == "posix", "Unix filesystem modes")
    def test_reject_symlinks_and_unsafe_permissions(self):
        other = self.base / "other"
        other.mkdir()
        self.site.symlink_to(other)
        with self.assertRaises(ValueError):
            self.install()
        self.site.unlink()
        self.install()
        binary = self.target / "nwuicu"
        binary.chmod(0o777)
        with self.assertRaises(ValueError):
            release.verify(self.target, COMMIT)
        binary.unlink()
        binary.symlink_to(self.bin)
        with self.assertRaises(ValueError):
            release.verify(self.target, COMMIT)


if __name__ == "__main__":
    unittest.main()
