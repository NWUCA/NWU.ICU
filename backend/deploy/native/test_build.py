"""Exercise the two release paths offline, with fake compilers and a temporary Git repository."""

import gzip
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import verify_ci

DEPLOY = Path(__file__).resolve().parents[1]
SCRIPT = "backend/deploy/native/build.sh"
FAKE = r'''#!/usr/bin/python3
import os
from pathlib import Path
import platform
import sys

cmd, *args = sys.argv
tool = Path(cmd).name
root = Path.cwd()

def frontend(rev):
    dist = root / "dist"
    (dist / "assets").mkdir(parents=True)
    for name in ("startup.css", "favicon.ico", "favicon.png", "assets/app.css"):
        (dist / name).write_text("static")
    (dist / "index.html").write_text("""<meta content="script-src 'self';">
        <link rel="stylesheet" href="/assets/app.css"><script src="/assets/app.js"></script>""")
    (dist / "resource-entry.js").write_text('import "/assets/app.js";\n')
    (dist / "resource-entry.css").write_text('@import url("/assets/app.css");\n')
    (dist / "assets/app.js").write_text(rev * 2)

def backend():
    root.mkdir(parents=True, exist_ok=True)
    arch = 183 if platform.machine().lower() in ("aarch64", "arm64") else 62
    (root / "nwuicu").write_bytes(b"\x7fELF\x02\x01\x01" + bytes(9) + b"\x03\0" +
                                 arch.to_bytes(2, "little") + bytes(120))

if tool == "docker":
    context = Path(args[-1])
    assert not (context / ".env.local").exists() and not (context.parent / ".git").exists()
    assert args[args.index("--target")+1] == "native-export"
    assert args[args.index("--network")+1] == "host"
    assert "HTTPS_PROXY" in args and not any("http://" in arg for arg in args)
    assert "FROM scratch AS native-export\nCOPY --from=build " in sys.stdin.read()
    root = Path(args[args.index("--output")+1].split("dest=", 1)[1])
    if context.name == "frontend":
        rev = next(arg.split("=")[1] for arg in args if arg.startswith("FRONTEND_COMMIT="))
        assert "BACKEND_COMMIT=" + rev in args
        frontend("wrong" if os.getenv("BAD_BUILD") else rev)
    else:
        backend()
else:
    assert "VITE_PRIVATE" not in os.environ and "CARGO_TARGET_DIR" not in os.environ
    assert not (root / ".env.local").exists()
    if tool == "node":
        print("22")
    elif tool == "cargo":
        assert "--locked" in args and "--release" in args
        root = Path(args[args.index("--target-dir")+1]) / "release"
        backend()
    elif args == ["--version"]:
        print("9.10.0")
    elif args[0] == "install":
        assert "--frozen-lockfile" in args
    else:
        assert args == ["build"]
        assert os.environ["VITE_FRONTEND_COMMIT"] == os.environ["VITE_BACKEND_COMMIT"]
        frontend(os.environ["VITE_FRONTEND_COMMIT"])
'''


@unittest.skipUnless(sys.platform == "linux", "Linux build host required")
class BuildTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        base = Path(temp.name).resolve()
        self.out = base / "release output"
        self.repo = base / "repo"
        bindir = base / "bin"
        bindir.mkdir()
        for name in ("docker", "node", "pnpm", "cargo"):
            (bindir / name).write_text(FAKE)
            (bindir / name).chmod(0o700)
        self.env = dict(PATH=f"{bindir}:/usr/bin:/bin", HOME=str(base), GIT_CONFIG_NOSYSTEM="1",
                        VITE_PRIVATE="secret", CARGO_TARGET_DIR="ignored", HTTPS_PROXY="http://localhost:8080")
        for name in ("native/release.py", "native/build.sh", "single/pack-frontend.py",
                     "recovery.py", "single/Caddyfile", "single/backup.py"):
            target = self.repo / "backend/deploy" / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(DEPLOY / name, target)
        (self.repo / "frontend").mkdir()
        (self.repo / "backend/Cargo.toml").write_text('[package]\nversion = "1.2.3"\n')
        for folder in ("backend", "frontend"):
            (self.repo / folder / "Dockerfile").write_text("FROM scratch AS build\n")
            (self.repo / folder / ".env.local").write_text("secret\n")
        (self.repo / ".gitignore").write_text(".env.local\n")
        self.git("init", "-q")
        self.git("add", ".")
        self.git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "commit", "-qm", "fixture")
        self.rev = self.git("rev-parse", "HEAD")
        self.local = ("--allow-local", "--commit", self.rev)

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, env=self.env, text=True).strip()

    def build(self, *args, success=False):
        proc = subprocess.run(["bash", SCRIPT, "--output", self.out, *args], env=self.env,
                              cwd=self.repo, capture_output=True, text=True)
        self.assertNotIn("secret", proc.stdout + proc.stderr)
        self.assertEqual(proc.returncode == 0, success, proc.stdout + proc.stderr)
        if success:
            dest = self.out / self.rev
            subprocess.run(["sha256sum", "-c", "--quiet", "SHA256SUMS"], cwd=dest, check=True)
            with tarfile.open(dest / f"{self.rev}.tar.gz") as app:
                for record in ("native.json", "dist/release.json"):
                    self.assertEqual(json.load(app.extractfile(record))["commit"], self.rev)
            with tarfile.open(dest / "tools.tar") as tools:
                self.assertIn("native/build.sh", tools.getnames())
                self.assertEqual(tools.pax_headers["comment"], self.rev)
                self.assertFalse(any(".env.local" in name for name in tools.getnames()))
        return proc.stderr

    def test_docker_requires_origin_and_never_overwrites(self):
        self.assertIn("origin", self.build())
        self.git("update-ref", "refs/remotes/origin/main", self.rev)
        self.build("--host-network", success=True)
        self.assertIn("already exists", self.build("--host-network"))

    def test_explicit_local_host(self):
        self.build("--builder", "host", *self.local, success=True)

    def test_ci_checks_packaged_binary(self):
        self.build("--host-network", *self.local, success=True)
        dest = self.out / self.rev
        version = "NWU.ICU Rust 1.2.3\nreadyz publication-drain publication-receipts upload-drain download-drain\n"
        with patch.object(verify_ci, "DEPLOY", self.repo / "backend/deploy"), \
                patch.object(subprocess, "check_output", return_value=version) as run:
            self.assertRegex(verify_ci.verify(dest, self.rev), r"^[0-9a-f]{64}$")
            stage = run.call_args.kwargs["cwd"]
            self.assertEqual(run.call_args.args[0], [stage / "nwuicu", "version", "--capabilities"])
            self.assertEqual(run.call_args.kwargs["env"], {})
            self.assertFalse(stage.exists())
            for output in (version.replace("1.2.3", "0.1.0"), version.replace("download-drain", "")):
                run.return_value = output
                with self.assertRaises(ValueError):
                    verify_ci.verify(dest, self.rev)

    def test_ci_rejects_bad_output_before_execution(self):
        self.build("--host-network", *self.local, success=True)
        dest = self.out / self.rev
        archive = dest / f"{self.rev}.tar.gz"
        tools = dest / "tools.tar"
        sums = dest / "SHA256SUMS"

        def rehash():
            with sums.open("wb") as output:
                subprocess.run(["sha256sum", archive.name, tools.name], cwd=dest, stdout=output, check=True)

        with patch.object(verify_ci, "DEPLOY", self.repo / "backend/deploy"), \
                patch.object(subprocess, "check_output") as run:
            with self.assertRaisesRegex(ValueError, "HEAD"):
                verify_ci.verify(dest, "0" * 40)
            sums.write_bytes(sums.read_bytes() + b"extra\n")
            with self.assertRaisesRegex(ValueError, "SHA256SUMS"):
                verify_ci.verify(dest, self.rev)
            original = archive.read_bytes()
            archive.write_bytes(gzip.compress(gzip.decompress(original).replace(self.rev.encode(), b"0" * 40, 1)))
            rehash()
            with self.assertRaisesRegex(ValueError, "revision mismatch"):
                verify_ci.verify(dest, self.rev)
            archive.write_bytes(original)
            tools.write_bytes(tools.read_bytes() + b"extra")
            rehash()
            with self.assertRaisesRegex(ValueError, "tools.tar"):
                verify_ci.verify(dest, self.rev)
            run.assert_not_called()

    def test_fail_closed(self):
        self.assertIn("requires --commit", self.build("--allow-local"))
        self.assertIn("must match", self.build("--commit", "0" * 40))
        self.assertIn("outside", self.build(*self.local, "--output", self.repo))
        self.env["BAD_BUILD"] = "1"
        self.assertIn("FRONTEND_COMMIT", self.build("--host-network", *self.local))
        self.assertEqual(list(self.out.iterdir()), [])
        self.env["HTTPS_PROXY"] = "https://secret@proxy"
        self.assertIn("credential-free", self.build(*self.local))
        (self.repo / "frontend/Dockerfile").write_text("dirty")
        self.assertIn("clean checkout", self.build(*self.local))


if __name__ == "__main__":
    unittest.main()
