#!/usr/bin/env python3
"""Rehearse using two clean Git checkouts, pinned images and prebuilt frontend trees."""
import argparse
import json
from pathlib import Path
import os
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import uuid


def run(*args, refuse=False, **kwargs):
    clock = time.monotonic()
    result = subprocess.run(args, stdout=subprocess.PIPE, text=True, **kwargs)
    if (result.returncode == 0) == refuse:
        print(result.stdout)
        raise RuntimeError(f"unexpected exit status {result.returncode} for {args}")
    print(f"{time.monotonic() - clock:.2f}s", "rejected as intended" if refuse else result.stdout.strip(), flush=True)
    return result.stdout


def dev():
    return subprocess.check_output(["docker", "ps", "-a", "--filter", "label=com.docker.compose.project=nwuicu",
                                    "--format", "{{.ID}} {{.Names}} {{.State}}"])


def quoted_secret(size):
    # Exercise both the env_file parser and Compose model re-serialization.
    return f"'{secrets.token_hex(size)}$fixture$$two$$$three'"


def fixture(folder, base):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    env = folder / "fixture.env"
    env.write_text(base + f"\nSINGLE_WEB_PORT={port}\n")
    return env


class Lab:
    def __init__(self, folder, tool, env):
        self.project = "nwuicu-test-" + str(uuid.uuid4())
        self.root = folder / self.project
        self.env = env
        self.tool = tool
        self.args = ["--root", self.root, "--lab", self.project]
        print("project", self.project)

    def cli(self, *args, tool=None, **kwargs):
        print(args[0], flush=True)
        return run(sys.executable, "-B", tool or self.tool, *self.args, *args, **kwargs)

    def stage(self, release, pg):
        source, image, dist = release
        sha = subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True).strip()
        self.cli("prepare", "--commit", sha, "--env", self.env, "--image", image, "--postgres", pg,
                 "--dist", Path(dist).resolve(), tool=Path(source) / "backend/deploy/single/site.py")
        return sha

    def verify(self, rev):
        if (self.root/"maintenance").exists() or (self.root/"current").resolve(strict=True).name != rev:
            raise ValueError("release switch failed")
        if rev not in self.cli("status"):
            raise ValueError("status mismatch")
        db, = self.containers("db")
        return db

    def containers(self, service):
        return subprocess.check_output(["docker", "ps", "-q", "--filter", "label=com.docker.compose.project="+self.project,
                                        "--filter", "label=com.docker.compose.service="+service], text=True).split()

    def stop(self):
        for service in ("node", "web", "db"):
            ids = self.containers(service)
            if ids:
                run("docker", "stop", "-t", "330", *ids)


def drill(args):
    work = Path(tempfile.mkdtemp(dir="/var/tmp", prefix="nwuicu-rehearsal-"))
    print(work)
    key = work/"restic.key"
    key.write_text(secrets.token_hex(32))
    for name in tuple(os.environ):
        if name.startswith("RESTIC_") and name != "RESTIC_BIN":
            del os.environ[name]
    binary = os.environ.get("RESTIC_BIN", "restic")
    os.environ.update(RESTIC_PASSWORD_FILE=str(key), RESTIC_REPOSITORY=str(work/"repository"),
                      RESTIC_CACHE_DIR=str(work/"cache"))
    run(binary, "init")
    base = (Path(args.source[0])/"backend/.env.test").read_text()
    base += f"""
SITE_HOST=hk.test
FRONTEND_URL=https://hk.test
SITE_ORIGIN=https://hk.test
ALLOWED_HOSTS=hk.test,localhost,127.0.0.1
CSRF_TRUSTED_ORIGINS=https://hk.test
SECRET_KEY={quoted_secret(48)}
DEBUG=False
CAPTCHA_TEST_MODE=False
DB_NAME=nwuicu_test
DB_PASSWORD={quoted_secret(24)}
DEFAULT_SUPER_USER_PASSWORD={secrets.token_hex(24)}
FILE_STORAGE_MODE=local
EMAIL_HOST=
"""
    tool = Path((args.target or args.source)[0])/"backend/deploy/single/site.py"
    first = Lab(work, tool, fixture(work, base))
    second = Lab(work, tool, first.env)
    try:
        v1 = first.stage(args.source, args.postgres)
        first.cli("install", v1)
        db = first.verify(v1)
        first.cli("install", v1, refuse=True)
        payload = os.urandom(1024*1024+7)
        filename = Path("data/resources/课程/.hidden")
        item = first.root/filename
        item.parent.mkdir()
        item.write_bytes(payload)
        for path in (item.parent, item):
            os.chown(path, 10001, 10001)
        snaprev = v1
        if args.target:
            v2 = first.stage(args.target, args.postgres)
            # Alter only the copy in this newly created lab. The healthy
            # release must remain online when preflight detects corruption.
            entry = first.root/"releases"/v2/"dist/index.html"
            original = entry.read_bytes()
            try:
                entry.write_bytes(original + b"changed")
                first.cli("upgrade", v2, refuse=True)
                if first.verify(v1) != db:
                    raise ValueError("invalid frontend disrupted the serving release")
            finally:
                entry.write_bytes(original)
            for verb, rev in (("upgrade", v2), ("rollback", v1), ("upgrade", v2)):
                first.cli(verb, rev)
                if first.verify(rev) != db or item.read_bytes() != payload:
                    raise ValueError("unexpected database or data change")
            snaprev = v2
            # Simulate an interruption after the DB check but before activation.
            (first.root/"maintenance").write_text(json.dumps({"current": v2, "candidate": v1}))
            first.cli("resume", "--commit", "0"*40, refuse=True)
            if not (first.root/"maintenance").exists():
                raise ValueError("gate opened for an unrelated release")
            first.cli("resume", "--commit", v2)
            if first.verify(v2) != db:
                raise ValueError("resume replaced database")
        out = first.cli("backup", "--push", "--full")
        snap = re.search(r"verified remote snapshot ([a-f0-9]{64})", out)[1]
        first.verify(snaprev)
        fetched = work/"fetched"
        run(sys.executable, "-B", tool.with_name("backup.py"), "fetch", snap, fetched)
        first.stop()
        if second.stage(args.target or args.source, args.postgres) != snaprev:
            raise ValueError("expected identical revision")
        second.cli("restore", snaprev, fetched)
        if second.verify(snaprev) == db or (second.root/filename).read_bytes() != payload:
            raise ValueError("restore failed")
        second.cli("restore", snaprev, fetched, refuse=True)
        with (fetched/"site.dump").open("ab") as corrupt:
            corrupt.write(b"modified")
        run(sys.executable, "-B", tool.with_name("backup.py"), "verify", fetched, refuse=True)
    finally:
        first.stop()
        second.stop()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("source", "target"):
        parser.add_argument("--"+key, required=key=="source", nargs=3, metavar=("CHECKOUT", "IMAGE", "DIST"))
    parser.add_argument("--postgres", required=True)
    os.umask(0o077)
    before = dev()
    print("dev before", before)
    try:
        drill(parser.parse_args())
    finally:
        after = dev()
        print("dev after", after)
        if before != after:
            raise ValueError("development stack changed")
    print("PASS")
