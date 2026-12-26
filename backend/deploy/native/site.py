#!/usr/bin/env python3
"""Manage one Debian systemd site. Only the application runs continuously."""
import argparse
from contextlib import closing, contextmanager
import fcntl
import grp
import http.client
import json
import os
from pathlib import Path
import pwd
import re
import secrets
import shutil
import socket
import stat
import subprocess
import sys
import time
from urllib.parse import urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parent))
import backup
import db
import release
import retention

BASE = Path("/srv")
POINTS = Path("/var/backups/nwuicu")


def need(ok, message):
    if not ok:
        raise ValueError(message)


def failure_summary(argv, result):
    # Diagnostic strings are constants. Never echo storage keys, paths, SQL,
    # addresses, signed URLs or snapshot identifiers from arguments or stderr.
    stage = argv[0]
    if stage == "storage" and len(argv) > 1 and argv[1] in (
            "verify", "prepare", "save-staging", "restore-staging"):
        stage += " " + argv[1]
    elif argv == ["migrate", "--plan"]:
        stage = "migration plan"
    reason = "check service logs"
    for pattern, label in (
        (rb"invalid (SITE_ORIGIN|FRONTEND_URL)|FRONTEND_URL must", "invalid site URL configuration"),
        (rb"migration required|incomplete .*schema|altered migration history", "schema migration mismatch"),
        (rb"staged file|staging checksum|source reference|invalid staging", "upload staging verification failed"),
        (rb"authority mismatch|storage mount changed", "storage authority or mount mismatch"),
        (rb"missing media file|media reference mismatch", "media verification failed"),
        (rb"no space left on device", "disk full"),
        (rb"permission denied", "permission denied"),
        (rb"connection refused|pool timed out|error returned from database", "database connection or query failed"),
        (rb"timed out|timeout", "operation timed out"),
    ):
        if re.search(pattern, result.stderr, re.I):
            reason = label
            break
    return f"{stage} failed (exit {result.returncode}): {reason}"


@contextmanager
def backup_environment(path):
    """Use the site's private settings only for the off-site phase of a manual backup."""
    cfg = backup._environment(path)
    need(all(cfg.get(key) for key in ("RESTIC_REPOSITORY", "RESTIC_PASSWORD_FILE"))
         and all(key.startswith(("RESTIC_", "AWS_")) or key in ("GOMAXPROCS", "GOGC", "GOMEMLIMIT")
                 for key in cfg)
         and all("<" not in value and ">" not in value for value in cfg.values()),
         "complete the private backup environment before uploading")
    if ".r2.cloudflarestorage.com/" in cfg["RESTIC_REPOSITORY"]:
        need(cfg.get("AWS_ACCESS_KEY_ID") and cfg.get("AWS_SECRET_ACCESS_KEY"),
             "configure R2 backup credentials")
    # A shell may already point to another repository or credentials profile.
    previous = {k: v for k, v in os.environ.items()
                if k in cfg or k.startswith(("RESTIC_", "AWS_"))}
    try:
        for key in previous:
            del os.environ[key]
        os.environ.update(cfg)
        yield
    finally:
        for key in cfg:
            os.environ.pop(key, None)
        os.environ.update(previous)


def command(*args):
    return subprocess.check_output(args, text=True, cwd="/").strip()


def property_of(unit, key):
    return command("systemctl", "show", "-p", key, "--value", unit)


def trusted_dir(path):
    need(path.is_absolute() and path.resolve(strict=True) == path, "unsafe directory")
    st = path.stat()
    need(stat.S_ISDIR(st.st_mode) and st.st_uid == 0 and not st.st_mode & 0o022,
         f"unsafe owner or permissions: {path}")


def checked_settings(cfg, data):
    db.parse_env("\n".join(f"{k}={v}" for k, v in cfg.items()))
    for key, val in cfg.items():
        # systemd preserves quotes inside unquoted values such as JSON arrays.
        need(val == val.strip() and not any(c in val for c in "\0\n\r\\")
             and not val.startswith(("'", '"'))
             and not key.startswith(("LD_", "PG", "PYTHON", "SYSTEMD_"))
             and key not in ("PATH", "HOME", "BASH_ENV", "ENV"), "unsafe environment syntax or key")
    need(cfg.get("NWU_MODE") in ("web", "serve") and cfg.get("AUTO_INIT") == "false",
         "set NWU_MODE=serve or web and AUTO_INIT=false")
    need(cfg.get("FILE_STORAGE_MODE") in ("local", "mirror", "r2"), "invalid storage mode")
    need(cfg.get("SECRET_KEY") and cfg.get("DEBUG", "false").lower() == "false",
         "a private secret and disabled debug are required")
    need(re.fullmatch(r"127\.0\.0\.1:[1-9]\d{3,4}", cfg["LISTEN_ADDR"]), "use loopback only")
    port = int(cfg["LISTEN_ADDR"].split(":")[1])
    need(port <= 65535 and port != int(cfg["DB_PORT"]), "invalid port")
    host = cfg["SITE_HOST"]
    need(re.fullmatch(r"[a-z0-9][a-z0-9.-]*", host) and urlsplit(cfg["SITE_ORIGIN"]).netloc == host
         and cfg["SITE_ORIGIN"].rstrip("/") == "https://" + host, "invalid site origin")
    for key, name in (("TMPDIR", "tmp"), ("RESOURCE_STORAGE_ROOT", "resources"),
                      ("MEDIA_ROOT", "media"), ("GUEST_UPLOAD_ROOT", "guest-uploads")):
        need(cfg.get(key) == str(data / name), f"wrong {key}")
    return port


def init_settings(cfg, admin_file):
    mode = cfg["FILE_STORAGE_MODE"]
    need(mode in ("local", "r2"), "mirror is for migration, not new sites")
    if mode == "r2":
        need(all(cfg.get(k) for k in ("R2_ACCOUNT_ID", "R2_ACCESS_KEY_ID", "R2_SECRET_ACCESS_KEY",
                                       "R2_BUCKET", "R2_UPLOAD_BUCKET"))
             and cfg["R2_BUCKET"] != cfg["R2_UPLOAD_BUCKET"],
             "configure two distinct empty buckets and R2 access")
        need(bool(cfg.get("R2_UPLOAD_ACCESS_KEY_ID")) == bool(cfg.get("R2_UPLOAD_SECRET_ACCESS_KEY")),
             "supply both or neither of the private staging credentials")
        if cfg["R2_ACCOUNT_ID"] == "local":
            need(cfg.get("R2_BROWSER_DIRECT_ENABLED") == "false"
                 and re.fullmatch(r"http://127\.0\.0\.1:[0-9]{1,5}", cfg.get("R2_ENDPOINT", "")),
                 "local rehearsal requires a loopback S3 endpoint and disabled browser direct mode")
        else:
            need(not cfg.get("R2_ENDPOINT"), "use the default R2 endpoint for a real account")
    need(not cfg.get("DEFAULT_SUPER_USER_PASSWORD"), "keep the initial password in --admin-file only")
    if not admin_file:
        return {}
    admin = backup._environment(admin_file)
    need(set(admin) == {"DEFAULT_SUPER_USER_USERNAME", "DEFAULT_SUPER_USER_EMAIL",
                        "DEFAULT_SUPER_USER_PASSWORD"}
         and all(v and v == v.strip() and not v.startswith(("'", '"')) and "\0" not in v
                 for v in admin.values())
         and len(admin["DEFAULT_SUPER_USER_USERNAME"]) <= 30
         and len(admin["DEFAULT_SUPER_USER_PASSWORD"]) >= 16
         and len(admin["DEFAULT_SUPER_USER_PASSWORD"].encode()) <= 4096
         and len(admin["DEFAULT_SUPER_USER_EMAIL"]) <= 254
         and re.fullmatch(r"[^@\s]+@[^@\s]+", admin["DEFAULT_SUPER_USER_EMAIL"]),
         "incomplete or invalid bootstrap credentials")
    return admin


def check_account(account):
    group = grp.getgrnam(account.pw_name)
    need(account.pw_uid > 0 and account.pw_gid == group.gr_gid > 0
         and account.pw_shell == "/usr/sbin/nologin" and account.pw_dir == "/nonexistent"
         and set(os.getgrouplist(account.pw_name, account.pw_gid)) == {account.pw_gid}
         and not set(group.gr_mem) - {account.pw_name}
         and not any(p.pw_name != account.pw_name and
                     (p.pw_uid == account.pw_uid or p.pw_gid == account.pw_gid) for p in pwd.getpwall()),
         "site requires a dedicated unprivileged user and group")


def prepare(site):
    user = "nwu-" + site
    try:
        acc = pwd.getpwnam(user)
    except KeyError:
        command("useradd", "--system", "--user-group", "--home-dir", "/nonexistent",
                "--no-create-home", "--shell", "/usr/sbin/nologin", user)
        acc = pwd.getpwnam(user)
    check_account(acc)
    root = BASE / ("nwuicu-" + site)
    for p in (root, root / "native", root / "native/releases", root / "native/data"):
        if not p.exists():
            p.mkdir()
            p.chmod(0o755)
        trusted_dir(p)
    for leaf in ("media", "guest-uploads", "resources", "tmp"):
        p = root / "native/data" / leaf
        if not p.exists():
            p.mkdir(mode=0o700)
            os.chown(p, acc.pw_uid, acc.pw_gid)
        need(not p.is_symlink() and p.is_dir() and p.stat().st_uid == acc.pw_uid
             and not p.stat().st_mode & 0o077, "invalid storage mount")
    print("Prepared private native data roots for", site)


def owns_listener(pid, port):
    address = f"0100007F:{port:04X}"
    proc = Path("/proc") / str(pid)
    sockets = set()
    for entry in (proc / "fd").iterdir():
        try:
            sockets.add(os.readlink(entry))
        except FileNotFoundError:
            pass
    for line in (proc / "net/tcp").read_text().splitlines()[1:]:
        parts = line.split()
        if parts[1] == address and parts[3] == "0A" and f"socket:[{parts[9]}]" in sockets:
            return True
    return False


def check_environment(cfg, raw, keys):
    actual = set(raw.split(b"\0"))
    need(set(cfg) == set(keys) and all(f"{k}={v}".encode() in actual for k, v in cfg.items()),
         "settings differ from the running release, restore the active configuration first")


class Site:
    def __init__(self, name, points=None):
        need(re.fullmatch("[a-z][a-z0-9]{0,15}", name), "invalid site")
        self.name = name
        self.root = BASE / ("nwuicu-" + name)
        self.base = self.root / "native"
        self.data = self.base / "data"
        self.current = self.root / "current"
        self.gate = self.root / "maintenance"
        self.pause = self.base / "paused"
        self.restoring = self.base / "restoring"
        self.unit = f"nwuicu@{name}.service"
        self.pgunit = f"postgresql@17-nwu{name}.service"
        self.env = Path("/etc/nwuicu") / (name + ".env")
        self.points = points or POINTS / name
        for p in (self.root, self.base, self.base / "releases", self.data, self.env.parent):
            trusted_dir(p)
        self.cfg = backup._environment(self.env)
        self.port = checked_settings(self.cfg, self.data)
        self.owner = pwd.getpwnam("nwu-" + name)
        check_account(self.owner)
        need(self.env.stat().st_nlink == 1, "refuse linked settings")
        for leaf in ("media", "resources", "guest-uploads", "tmp"):
            st = (self.data / leaf).lstat()
            need(stat.S_ISDIR(st.st_mode) and st.st_uid == self.owner.pw_uid
                 and not st.st_mode & 0o077, "wrong storage ownership or permissions")

    def check_db(self):
        pid = int(property_of(self.pgunit, "MainPID"))
        expected = Path("/var/lib/postgresql/17") / ("nwu" + self.name)
        need(pid > 1 and Path(f"/proc/{pid}/cwd").resolve() == expected,
             "unexpected PostgreSQL instance")
        info = (expected / "postmaster.pid").read_text().splitlines()
        need(info[0] == str(pid) and info[3] == self.cfg["DB_PORT"], "wrong cluster port")
        need(property_of(self.unit, "LoadState") == "loaded", "install application unit first")
        return pid

    def resolve(self, rev):
        need(re.fullmatch("[0-9a-f]{40}", rev), "use a full git SHA")
        target = self.base / "releases" / rev
        release.verify(target, rev)
        return target

    def active_release(self):
        link = os.readlink(self.current)
        need(re.fullmatch(r"native/releases/[0-9a-f]{40}", link), "unexpected active link")
        return self.resolve(Path(link).name)

    def run(self, target, argv, stdin=None, *, bootstrap=None):
        result = subprocess.run([target / "nwuicu", *argv], cwd=target, user=self.owner.pw_uid,
                                group=self.owner.pw_gid, extra_groups=[], input=stdin, umask=0o077,
                                env=dict(self.cfg, PATH="/usr/bin:/bin", **(bootstrap or {})),
                                capture_output=True)
        if result.returncode:
            if argv == ["init"]:
                for diagnostic in ("R2_BUCKET must be empty and listable",
                                   "R2_UPLOAD_BUCKET must be empty and listable",
                                   "R2 initialization requires an empty database"):
                    if diagnostic.encode() in result.stderr:
                        raise RuntimeError(diagnostic)
            raise RuntimeError(failure_summary(argv, result))
        return result.stdout

    def verify_app(self, target):
        self.run(target, ["check"])
        self.verify_storage(target)

    def verify_storage(self, target):
        self.run(target, ["storage", "verify", "--verify-staging"])

    def capabilities(self, target):
        # Ask the verified binary, not the HTTP endpoint. An unavailable
        # readiness endpoint on a new release must never look like a legacy site.
        lines = self.run(target, ["version", "--capabilities"]).splitlines()
        need(len(lines) in (1, 2) and lines[0].startswith(b"NWU.ICU Rust "), "unexpected application version")
        return set(lines[1].split()) if len(lines) == 2 else set()

    def probe(self, target):
        headers = {"Host": self.cfg["SITE_HOST"], "X-Forwarded-Proto": "https"}
        with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=3)) as conn:
            conn.request("GET", "/api/user/csrf/", headers=headers)
            resp = conn.getresponse()
            need(resp.status == 200 and json.loads(resp.read(16384))["contents"]["csrf_token"],
                 "unexpected application response")
        if b"readyz" in self.capabilities(target):
            with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=3)) as conn:
                conn.request("GET", "/readyz", headers=headers)
                need(conn.getresponse().status == 200, "database readiness probe failed")

    def healthy(self, target):
        pid = int(property_of(self.unit, "MainPID"))
        need(pid > 1 and Path(f"/proc/{pid}/exe").samefile(target / "nwuicu")
             and Path(f"/proc/{pid}").stat().st_uid == self.owner.pw_uid
             and owns_listener(pid, self.port),
             "wrong active process")
        names = self.base / "active-keys"
        check_environment(self.cfg, Path(f"/proc/{pid}/environ").read_bytes(),
                          names.read_text().splitlines() if names.exists() else self.cfg)
        self.probe(target)
        need(property_of(self.unit, "MainPID") == str(pid) and owns_listener(pid, self.port),
             "service restarted during probe")
        return pid

    def require_ungated(self):
        need(not any(os.path.lexists(p) for p in (self.gate, self.pause, self.restoring)),
             "existing maintenance or incomplete recovery, inspect the previous operation")

    def stopped(self):
        return property_of(self.unit, "ActiveState") in ("inactive", "failed")

    def local_publications(self):
        return self.cfg["NWU_MODE"] == "serve" and self.cfg["FILE_STORAGE_MODE"] in ("local", "mirror")

    def publications_idle(self, old):
        # Some releases can requeue preparation but skip post-commit link
        # cleanup on SIGTERM. Require a quiet interval after the last job.
        idle = False
        for attempt in range(16):
            if attempt:
                time.sleep(2)
            jobs = json.loads(self.run(old, ["queue-probe"]))["publish"]
            need(all(type(jobs[k]) is int and jobs[k] >= 0 for k in ("active", "due")),
                 "invalid publication queue status")
            clear = jobs["active"] == 0 and jobs["due"] == 0
            if clear and idle:
                return True
            idle = clear
        return False

    def check_and_recover_receipts(self, target, *, required=False):
        if not self.local_publications() or b"publication-receipts" not in self.capabilities(target):
            need(not required, "receipt recovery requires a compatible local or mirror serve release")
            return False
        # An explicitly selected helper needs its own schema and storage
        # checks. Never migrate or run a broad upload cleanup here.
        self.run(target, ["check"])
        need(self.stopped() and not os.path.lexists(self.restoring)
             and all(stat.S_ISREG(p.lstat().st_mode) for p in (self.gate, self.pause)),
             "receipt recovery requires a stopped site under maintenance")
        self.run(target, ["recover-publication-receipts"])
        return True

    def transfers_idle(self):
        # Two observations allow a request already being forwarded before the
        # gate closed to enter the transfer handlers. The original endpoint
        # also counts open response streams on download-drain releases.
        idle = False
        for attempt in range(31):
            if attempt:
                time.sleep(0.5 if idle else 2)
            with closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=3)) as conn:
                conn.request("GET", "/readyz/uploads", headers={
                    "Host": self.cfg["SITE_HOST"], "X-Forwarded-Proto": "https"})
                status = conn.getresponse().status
                need(status in (204, 503), "unexpected transfer drain response")
                if idle and status == 204:
                    return True
                idle = status == 204
        return False

    def freeze(self, old=None):
        need(not self.gate.exists() and not self.pause.exists(), "maintenance already set")
        features = set()
        if old is not None:
            pid = self.healthy(old)
            features = self.capabilities(old)
        wait_jobs = old is not None and self.cfg["NWU_MODE"] == "serve" and (
            b"publication-drain" not in features
            or (self.local_publications() and b"publication-receipts" not in features))
        wait_transfers = features & {b"upload-drain", b"download-drain"}
        with self.gate.open("x") as f:
            os.fchmod(f.fileno(), 0o644)
            if wait_transfers or wait_jobs:
                busy = None
                if wait_transfers and not self.transfers_idle():
                    kind = "transfers" if b"download-drain" in features else "uploads"
                    busy = f"{kind} still active"
                elif wait_jobs and not self.publications_idle(old):
                    busy = "legacy publication queue still busy"
                # Only undo a busy timeout on the original, still healthy
                # release. A replaced gate or interrupted operation needs inspection.
                need(self.active_release() == old and self.healthy(old) == pid
                     and os.path.samestat(os.fstat(f.fileno()), self.gate.lstat())
                     and not os.path.lexists(self.pause) and not os.path.lexists(self.restoring),
                     "site changed during drain, inspect maintenance state")
                if busy:
                    self.gate.unlink()
                    raise RuntimeError(f"{busy}, site kept online, retry after it drains")
        self.pause.touch(exist_ok=False)
        if not self.stopped():
            command("systemctl", "stop", self.unit)
            need(self.stopped() and property_of(self.unit, "Result") == "success",
                 "unclean shutdown, inspect logs before resuming")
        return features

    def recover_after_stop(self, old, features, *, candidate=None):
        if self.local_publications():
            if b"publication-receipts" in features:
                self.check_and_recover_receipts(old, required=True)
            elif candidate is not None and candidate != old:
                self.check_and_recover_receipts(candidate)

    def start(self, target, *, unchanged=False, already_verified=False, resume=False, receipt_helper=None):
        need(self.stopped() and self.gate.is_file() and self.pause.is_file(),
             "expected a stopped site under maintenance")
        need(not self.restoring.exists(), "incomplete restore, do not activate")
        with socket.socket() as probe:
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            probe.bind(("127.0.0.1", self.port))
        if unchanged:
            # Never make a previously healthy, unchanged site wait for R2
            # to recover after a failed snapshot.
            need(self.active_release() == target, "unexpected release during backup")
            self.run(target, ["check"])
        elif not already_verified:
            checked = False
            if resume:
                helper = self.resolve(receipt_helper) if receipt_helper is not None else target
                recovered = self.check_and_recover_receipts(helper, required=receipt_helper is not None)
                checked = recovered and helper == target
            if not checked:
                self.run(target, ["check"])
            self.verify_storage(target)
        link = self.root / (".next-" + secrets.token_hex(8))
        link.symlink_to(target.relative_to(self.root))
        os.replace(link, self.current)
        keys = self.base / (".keys-" + secrets.token_hex(8))
        keys.write_text("\n".join(sorted(self.cfg)))
        os.replace(keys, self.base / "active-keys")
        self.pause.unlink()
        try:
            command("systemctl", "start", self.unit)
            for _ in range(40):
                try:
                    self.healthy(target)
                    break
                except (OSError, http.client.HTTPException, ValueError, KeyError):
                    time.sleep(0.5)
            else:
                raise RuntimeError("readiness probe failed")
        except BaseException:
            self.pause.touch()
            command("systemctl", "stop", self.unit)
            raise
        self.gate.unlink()
        print("Ready", self.unit, target.name, flush=True)

    def callbacks(self, target):
        return dict(run_app=lambda args, stdin: self.run(target, args, stdin),
                    uid=self.owner.pw_uid, gid=self.owner.pw_gid)

    def capture(self, old, *, before_publish=None):
        self.points.mkdir(mode=0o700, parents=True, exist_ok=True)
        point = backup.snapshot(self.data, self.env, old, self.points, online=before_publish is not None,
                                before_publish=before_publish, **self.callbacks(old))
        print("Recovery point", point, flush=True)
        return point

    def capture_online(self, old, pg_pid):
        app_pid = self.healthy(old)
        record = (old / "native.json").read_bytes()

        def validate(stage):
            # Reject the temporary point before the atomic rename. Never
            # attempt to restart or change a live service on backup failure.
            self.require_ungated()
            need(self.active_release() == old
                 and (old / "native.json").read_bytes() == record
                 and (stage / "release/native.json").read_bytes() == record,
                 "release changed during backup")
            need(backup._environment(self.env) == self.cfg
                 and backup._environment(stage / "config/site.env") == self.cfg,
                 "configuration changed during backup")
            need(self.check_db() == pg_pid and self.healthy(old) == app_pid,
                 "service restarted during backup")

        return self.capture(old, before_publish=validate)

    def change(self, args, old):
        target = old
        migrate = False
        if args.command != "backup":
            target = self.resolve(args.commit)
            plan = self.run(target, ["migrate", "--plan"])
            print(plan.decode().strip(), flush=True)
            migrate = b"[ ]" in plan
            if migrate:
                need(args.command == "upgrade" and args.migrate, "review migration and specify --migrate")
                # The full check needs the new schema. Validate public URLs
                # and rate settings before taking the running site offline.
                self.run(target, ["site-config"])
            else:
                self.verify_app(target)
        features = self.freeze(old)
        try:
            # A candidate requiring migrations cannot operate on the old
            # database. Until the snapshot succeeds we can still restart
            # the original site if either recovery or capture fails.
            self.recover_after_stop(old, features, candidate=None if migrate else target)
            point = self.capture(old)
        except Exception:
            self.start(old, unchanged=True)
            raise
        if migrate:
            # Never automatically start old code against a changed schema.
            self.run(target, ["migrate"])
            self.start(target)
        else:
            try:
                self.start(target, unchanged=old == target)
            except Exception:
                if old != target and self.stopped() and self.pause.exists():
                    command("systemctl", "reset-failed", self.unit)
                    self.start(old)
                raise
        return point

    def run_backup(self, args, old, pg_pid):
        point = self.change(args, old) if args.offline else self.capture_online(old, pg_pid)
        if args.push:
            self.publish_backup(point, rotate=args.rotate, ephemeral=args.ephemeral)
        elif not args.local_only and not args.offline and self.points == POINTS / self.name:
            private = self.env.with_suffix(".backup.env")
            if not os.path.lexists(private):
                print("Local only: no private backup environment configured", flush=True)
                return
            with backup_environment(private):
                self.publish_backup(point, rotate=True)

    def publish_backup(self, point, *, rotate, ephemeral=False):
        snapshot = backup.push(point)
        print("Off-site snapshot", snapshot, flush=True)
        if rotate:
            retention.rotate(self.points, snapshot, pushed=point, dry_run=False)
        elif ephemeral:
            need(point.parent == self.points and not point.is_symlink()
                 and re.fullmatch(r"\d{8}T\d{6}Z-[0-9a-f]{12}", point.name),
                 "unexpected temporary recovery path")
            shutil.rmtree(point)

    def operate(self, args):
        pg_pid = self.check_db()
        action = args.command
        if action in ("restore", "init", "activate"):
            need(self.stopped(), "stop the native application first")
            self.require_ungated()
            if action == "activate" and args.from_static:
                need(os.readlink(self.current) == "releases/" + args.commit,
                     "expected matching previous static release")
            else:
                need(not os.path.lexists(self.current), "site already has a release")
            if action == "restore":
                meta = backup.verify_compose(args.point) if args.from_compose else backup.verify(args.point)
                target = self.resolve(meta["commit"])
                if args.from_compose:
                    actual = release.frontend.sha(target / "dist/release.json")
                    expected = meta["files"]["config/frontend.json"][1]
                else:
                    actual = release.verify(target, target.name)
                    expected = meta["files"]["release/native.json"][1]
                need(actual == expected,
                     "installed release differs from recovery point")
                need(not args.rehearsal or self.cfg["NWU_MODE"] == "web",
                     "rehearsal requires web-only mode")
                self.restoring.touch(exist_ok=False)
                self.freeze()
                backup.restore(self.data, self.env, args.point, rehearsal=args.rehearsal,
                               from_compose=args.from_compose, **self.callbacks(target))
                # Restore has just verified staging and the catalog.
                self.run(target, ["check"])
                self.current.symlink_to(target.relative_to(self.root))
                self.restoring.unlink()
                print("Restored, still stopped and gated", target.name)
                return
            target = self.resolve(args.commit)
            if action == "init":
                admin = init_settings(self.cfg, args.admin_file)
                need(all(not any((self.data / leaf).iterdir())
                         for leaf in ("media", "resources", "guest-uploads", "tmp")),
                     "initialization requires empty storage")
                backup.Database(self.cfg).preflight(empty=True)
                self.run(target, ["site-config"])
                self.run(target, ["init"], bootstrap=admin)
            self.verify_app(target)
            self.freeze()
            # No writers have run between verification and the first start.
            self.start(target, already_verified=True)
            return
        if action == "preflight":
            target = self.resolve(args.commit)
            print(self.run(target, ["migrate", "--plan"]).decode().strip())
            self.verify_app(target)
            print("Validated", target.name)
            return
        if action == "resume":
            target = self.resolve(args.commit) if args.commit else self.active_release()
            need(not self.restoring.exists(), "incomplete restore, do not activate")
            helper = getattr(args, "receipt_helper", None)
            if helper is not None:
                need(self.local_publications() and self.stopped(),
                     "receipt helper requires a stopped local or mirror serve site")
            if self.gate.is_file() and not self.pause.exists():
                # Lost the supervisor after dropping the start inhibitor.
                need(self.active_release() == target, "unexpected release after interruption")
                if not self.stopped():
                    self.verify_app(target)
                    self.healthy(target)
                    self.gate.unlink()
                    print("Ready", self.unit, target.name, flush=True)
                    return
                self.pause.touch(exist_ok=False)
            self.start(target, resume=True, receipt_helper=helper)
            return
        self.require_ungated()
        old = self.active_release()
        if action == "status":
            self.healthy(old)
            print("Healthy", self.name, old.name)
        elif action == "pause":
            features = self.freeze(old)
            self.recover_after_stop(old, features)
        elif action == "backup":
            self.run_backup(args, old, pg_pid)
        elif action == "retention":
            self.healthy(old)
            retention.rotate(self.points, args.snapshot, dry_run=not args.apply)
        else:
            self.change(args, old)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--site", required=True)
    parser.add_argument("--points", type=Path)
    sub = parser.add_subparsers(dest="command", required=True)
    for key in ("prepare", "status", "pause"):
        sub.add_parser(key)
    for key in ("init", "activate", "preflight", "upgrade", "rollback"):
        cmd = sub.add_parser(key)
        cmd.add_argument("commit")
        if key == "init":
            cmd.add_argument("--admin-file", type=Path, help="root-only first administrator credentials")
        if key == "upgrade":
            cmd.add_argument("--migrate", action="store_true")
        if key == "activate":
            cmd.add_argument("--from-static", action="store_true")
    resume = sub.add_parser("resume")
    resume.add_argument("commit", nargs="?")
    resume.add_argument("--receipt-helper", help="verified release SHA for offline publication link recovery only")
    snapshot = sub.add_parser("backup")
    snapshot.add_argument("--offline", action="store_true",
                          help="explicitly stop and restart this application for a frozen backup")
    destination = snapshot.add_mutually_exclusive_group()
    destination.add_argument("--push", action="store_true",
                             help="use explicit restic environment and opt in to cleanup separately")
    destination.add_argument("--local-only", action="store_true",
                             help="skip the configured off-site backup and retention policy")
    cleanup = snapshot.add_mutually_exclusive_group()
    cleanup.add_argument("--ephemeral", action="store_true",
                         help="remove only this temporary local point after verified push")
    cleanup.add_argument("--rotate", action="store_true",
                         help="after verified push keep 2 local and 7 daily, 4 weekly, 12 monthly remote points")
    policy = sub.add_parser("retention", help="preview or retry retention for the newest verified backup")
    policy.add_argument("snapshot", help="full published restic ID, matching the latest local point")
    policy.add_argument("--apply", action="store_true", help="apply the policy instead of previewing")
    restore = sub.add_parser("restore")
    restore.add_argument("point", type=Path)
    restore.add_argument("--rehearsal", action="store_true")
    restore.add_argument("--from-compose", action="store_true",
                         help="accept a verified nwuicu-single-v1 point from PostgreSQL 17")
    args = parser.parse_args()
    if args.command == "backup" and (args.ephemeral or args.rotate) and not args.push:
        parser.error("--ephemeral and --rotate require --push")
    need(os.geteuid() == 0, "run as root")
    need(re.fullmatch("[a-z][a-z0-9]{0,15}", args.site), "invalid site")
    if args.points:
        need(args.points.is_absolute(), "use an absolute backup path")
    with open(f"/run/nwuicu-{args.site}.lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.command == "prepare":
            prepare(args.site)
        else:
            Site(args.site, args.points).operate(args)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, RuntimeError, subprocess.SubprocessError, OSError, KeyError) as exc:
        raise SystemExit(f"Operation stopped: {exc}") from None
