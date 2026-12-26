#!/usr/bin/env python3
"""Operate a single Rust site from prebuilt images. No production host defaults."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request

if __package__:
    from . import backup
else:
    import backup

HERE = Path(__file__).resolve().parent
SHA = re.compile("[0-9a-f]{40}")
PIN = re.compile(r"(?:[a-z0-9][a-z0-9.:/_-]*@)?sha256:[0-9a-f]{64}")
MOUNTS = {"media": "/app/media", "resources": "/resource-storage",
          "guest-uploads": "/app/guest-uploads", "tmp": "/app/tmp"}


def check(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def command(*args, **kw):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, **kw).stdout


def compose_model(output):
    # Compose serializes the resolved model as reusable Compose input.
    # A literal dollar in a quoted password is escaped again in this output,
    # while Docker inspect reports the actual bytes in the container.
    model = json.loads(output)
    for service in model["services"].values():
        for key, value in service.get("environment", {}).items():
            if isinstance(value, str):
                service["environment"][key] = value.replace("$$", "$")
    return model


def inspect(name, kind="container"):
    result, = json.loads(command("docker", "inspect", "--type", kind, name))
    return result


def pinned_image(ref, commit=None):
    check(PIN.fullmatch(ref), "pin image by repository digest or full local image ID")
    image = inspect(ref, "image")
    cfg = image["Config"]
    if commit:
        check((cfg.get("Labels") or {}).get("org.opencontainers.image.revision") == commit,
              "backend image revision mismatch")
        check(cfg["User"] == "10001:10001", "single host expects uid:gid 10001:10001")
    else:
        check("PG_MAJOR=17" in cfg["Env"], "requires PostgreSQL 17")
    return image["Id"]


def directory(path, private=False):
    check(not path.is_symlink(), f"symlink directory refused: {path}")
    if not path.exists():
        path.mkdir(mode=0o700 if private else 0o755)
        path.chmod(0o700 if private else 0o755)
    info = path.stat()
    check(path.is_dir() and info.st_uid == os.geteuid()
          and not info.st_mode & (0o077 if private else 0o022), f"unsafe directory: {path}")
    return path


def project_name(root, lab):
    if lab:
        check(re.fullmatch(r"nwuicu-test-[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}", lab),
              "lab requires a fresh nwuicu-test-UUID")
        return lab
    return "nwuicu-single-" + hashlib.sha256(os.fsencode(root)).hexdigest()[:12]


def prepare(args, private):
    # Use a clean checkout, never copy an untracked .env or operator's local data.
    repo = HERE.parents[2]
    git = ("git", "-C", repo)
    rev = command(*git, "rev-parse", "HEAD").decode().strip()
    check(SHA.fullmatch(rev) and rev == args.commit, "checkout revision mismatch")
    check(not command(*git, "status", "--porcelain", "--untracked-files=no"),
          "dirty release checkout")
    check(args.env.is_file() and not args.env.is_symlink() and not args.env.stat().st_mode & 0o077, "site env must be private")
    check(not any(b"CHANGE_ME" in line for line in args.env.read_bytes().splitlines()
                  if not line.lstrip().startswith(b"#")), "replace template placeholders")
    app = pinned_image(args.image, rev)
    pg = pinned_image(args.postgres)
    target = args.root / "releases" / rev
    env = private / (rev + ".env")
    check(not target.exists() and not env.exists(), "version already staged")
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        release = Path(tmp) / "release"
        release.mkdir()
        release.chmod(0o755)
        names = command(*git, "ls-files", "-z", "--", "backend/deploy", "backend/.env.test",
                        "backend/docker-compose.yaml", "backend/docker-compose.test.yaml")
        for name in names.decode().split("\0"):
            if name:
                check(not (repo / name).is_symlink(), "symlink in release tools")
                (release / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(repo / name, release / name)
        tool = HERE / "pack-frontend.py"
        src = ["--dist", args.dist] if args.dist else ["--gateway", args.gateway, "--backend", args.image]
        manifest = command(sys.executable, "-B", tool, "--commit", rev, *src,
                           "--output", release / "dist").decode().strip()
        meta = dict(commit=rev, image=args.image, image_id=app, postgres=args.postgres,
                    postgres_id=pg, frontend=manifest, config=digest(args.env),
                    compose=digest(HERE / "compose.yaml"))
        (release / "release.json").write_text(json.dumps(meta, indent=2) + "\n")
        shutil.copyfile(args.env, env)
        env.chmod(0o600)
        release.rename(target)
    print("staged", rev, "frontend", manifest)


class Site:
    def __init__(self, args, revision):
        check(SHA.fullmatch(revision), "expected full commit SHA")
        self.lab = args.lab
        self.rev = revision
        self.root = args.root
        self.release = args.root / "releases" / revision
        check(self.release.resolve() == self.release, "invalid release path")
        self.backend = self.release / "backend"
        folder = self.backend / "deploy/single"
        self.env = self.root / "private" / (revision + ".env")
        self.data = self.root / "data"
        self.project = project_name(self.root, args.lab)
        self.meta = m = json.loads((self.release / "release.json").read_text())
        check(m["commit"] == revision and m["config"] == digest(self.env)
              and not self.env.stat().st_mode & 0o077, "release or environment changed")
        check(m["compose"] == digest(folder / "compose.yaml"), "compose changed")
        check(m["image_id"] == pinned_image(m["image"], revision)
              and m["postgres_id"] == pinned_image(m["postgres"]), "image identity changed")
        command(sys.executable, "-B", folder / "pack-frontend.py", "--commit", revision,
                "--verify", self.release / "dist", "--sha256", m["frontend"])
        self.vars = {key: os.environ[key] for key in ("PATH", "HOME", "LANG") if key in os.environ}
        self.vars.update(SINGLE_ENV=str(self.env), SINGLE_DATA=str(self.data),
                         SINGLE_IMAGE=m["image"], SINGLE_POSTGRES=m["postgres"],
                         SINGLE_PROXY="", ENV_FILE=str(self.env), RESOURCE_STORAGE_HOST_PATH=str(self.data / "resources"))
        self.cmd = ["docker", "compose", "-p", self.project, "--profile", "node"]
        if args.lab:
            self.cmd += ["--env-file", ".env.test", "-f", "docker-compose.yaml", "-f", "docker-compose.test.yaml"]
        self.cmd += ["--env-file", str(self.env), "-f", str(folder / "compose.yaml")]
        if args.lab:
            self.cmd += ["-f", str(folder / "lab.yaml")]
        config = compose_model(self.dc("config", "--format", "json"))
        self.spec = config["services"]
        web, db, node = (self.spec[k] for k in ("web", "db", "node"))
        check(config["name"] == self.project and not db.get("ports")
              and all(not s.get("build") for s in (web, db, node)), "unexpected services or ports")
        if args.lab:
            check(config["networks"]["app-network"].get("internal")
                  and db["environment"]["POSTGRES_DB"] == "nwuicu_test", "lab isolation failed")
        for service in (web, node):
            port, = service["ports"]
            check(port["host_ip"] == "127.0.0.1", "non-loopback port")
        self.port = int(web["ports"][0]["published"])
        self.cfg = cfg = web["environment"]
        self.host = cfg["SITE_HOST"]
        check(re.fullmatch(r"[a-zA-Z0-9.-]+", self.host)
              and cfg["FRONTEND_URL"].rstrip("/") == "https://" + self.host
              and self.host in cfg["ALLOWED_HOSTS"].split(","), "site origin mismatch")
        check(all(cfg.get(k, "").lower() == "false" for k in ("DEBUG", "CAPTCHA_TEST_MODE"))
              and len(cfg["SECRET_KEY"]) >= 32, "disable debug/test modes and set a strong secret")
        self.mode = cfg["FILE_STORAGE_MODE"]
        check(self.mode in ("local", "r2", "mirror"), "invalid FILE_STORAGE_MODE")
        check(int(cfg.get("SPOOL_MIN_FREE_BYTES", 1073741824)) > 0,
              "keep a positive minimum free space for uploads")
        self.apps = ["web"]
        self.node_port = int(node["ports"][0]["published"])
        if self.mode != "local":
            check(all(cfg.get(k) for k in ("R2_ACCOUNT_ID", "R2_BUCKET", "R2_ACCESS_KEY_ID",
                  "R2_SECRET_ACCESS_KEY", "R2_UPLOAD_BUCKET"))
                  and bool(cfg.get("R2_UPLOAD_ACCESS_KEY_ID")) == bool(cfg.get("R2_UPLOAD_SECRET_ACCESS_KEY"))
                  and cfg["R2_UPLOAD_BUCKET"] != cfg["R2_BUCKET"],
                  "configure separate resource and private staging buckets")
        if self.mode == "r2" and cfg.get("DOWNLOAD_HK_HOST"):
            token = cfg.get("DOWNLOAD_HK_TOKEN", "")
            check(re.fullmatch("[a-z0-9.-]+", cfg["DOWNLOAD_HK_HOST"])
                  and self.host != cfg["DOWNLOAD_HK_HOST"] and self.port != self.node_port
                  and len(token) >= 32 and token not in (cfg.get("DOWNLOAD_US_TOKEN"), cfg.get("DOWNLOAD_ORIGIN_TOKEN")),
                  "invalid download node domain, port or token")
            options = node["environment"]
            check(1 <= int(options.get("NODE_MAX_TRANSFERS", 4)) <= 4,
                  "40 MiB download node supports 1 to 4 active transfers")
            check(1 <= int(options.get("NODE_MAX_MBPS", 80)) <= 10000, "invalid proxy rate")
            self.apps.append("node")
        self.db = None

    def dc(self, *argv, stdin=None):
        return command(*self.cmd, *argv, cwd=self.backend, env=self.vars, input=stdin)

    def run(self, args, stdin=None, *, mode=None):
        override = ["-e", f"FILE_STORAGE_MODE={mode}"] if mode else []
        return self.dc("run", "--rm", "--no-deps", "-T", *override, "web", "/nwuicu", *args, stdin=stdin)

    def saved_config(self, env):
        # Resolve quoting and defaults using the same Compose interpreter.
        cmd = [str(env) if v == str(self.env) else v for v in self.cmd]
        values = dict(self.vars, SINGLE_ENV=str(env), ENV_FILE=str(env))
        cfg = compose_model(command(*cmd, "config", "--format", "json", cwd=self.backend, env=values))
        return cfg["services"]["web"]["environment"]

    def container(self, service):
        cid = self.dc("ps", "--all", "-q", service).decode().strip()
        check(re.fullmatch("[0-9a-f]{12,64}", cid), f"expected one {service} container")
        obj = inspect(cid)
        labels = obj["Config"]["Labels"]
        check(labels["com.docker.compose.project"] == self.project
              and labels["com.docker.compose.service"] == service, "different Compose project")
        return obj

    def connect(self, fresh=False):
        volume = self.project + "_pgdata"
        if fresh:
            check(not self.dc("ps", "--all", "-q").strip() and not self.data.exists(),
                  "install and restore require a new project and data tree")
            check(volume not in command("docker", "volume", "ls", "-q").decode().splitlines(),
                  "existing database volume, refusing initialization")
            directory(self.data, True)
            for name in MOUNTS:
                sub = directory(self.data / name, True)
                os.chown(sub, 10001, 10001)
            self.dc("up", "--no-build", "--wait", "--wait-timeout", "100", "-d", "db")
        db = self.container("db")
        cfg = dict(v.split("=", 1) for v in db["Config"]["Env"] if "=" in v)
        check(db["Image"] == self.meta["postgres_id"] and db["State"]["Health"]["Status"] == "healthy"
              and all(cfg.get(k) == v for k, v in self.spec["db"]["environment"].items()),
              "wrong PostgreSQL image, credentials or health")
        check(any(m.get("Name") == volume and m["Destination"] == "/var/lib/postgresql/data"
                  for m in db["Mounts"]), "unexpected PostgreSQL volume")
        network = db["NetworkSettings"]["Networks"][self.project + "_app-network"]
        self.vars["SINGLE_PROXY"] = network["Gateway"]
        self.cfg["DOWNLOAD_TRUSTED_PROXIES"] = network["Gateway"]
        self.db = db["Id"]
        for name in MOUNTS:
            path = self.data / name
            check(path.is_dir() and not path.is_symlink() and path.stat().st_uid == 10001,
                  f"missing or mismatched bind directory {path}")

    def healthy(self):
        upstream = f"127.0.0.1:{self.port}"
        for service in self.apps:
            obj = self.container(service)
            check(obj["Image"] == self.meta["image_id"] and obj["State"]["Running"]
                  and obj["State"]["Health"]["Status"] == "healthy", f"{service} image/health mismatch")
            actual = dict(v.split("=", 1) for v in obj["Config"]["Env"] if "=" in v)
            intended = self.spec[service]["environment"]
            check(all(actual.get(k) == value for k, value in intended.items() if value is not None),
                  f"{service} configuration drift")
            if service == "web":
                if self.lab:
                    # Internal Docker bridges do not publish ports on every Engine.
                    address = obj["NetworkSettings"]["Networks"][self.project + "_app-network"]["IPAddress"]
                    upstream = f"{address}:8000"
                mounts = {v["Destination"]: v["Source"] for v in obj["Mounts"]}
                check(all(mounts.get(dst) == str(self.data / src) for src, dst in MOUNTS.items()),
                      "unexpected web mount")
        client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        for url in ("/api/user/csrf/", "/api/site-config/"):
            req = urllib.request.Request(f"http://{upstream}{url}",
                                         headers={"Host": self.host, "X-Forwarded-Proto": "https"})
            with client.open(req, timeout=6) as response:
                check(response.status == 200 and response.geturl() == req.full_url, "local route failed")
                json.load(response)

    def stop(self):
        self.dc("stop", *reversed(self.apps))
        for service in self.apps:
            state = self.container(service)["State"]
            check(not state["Running"] and not state["OOMKilled"] and state["ExitCode"] == 0,
                  f"unclean shutdown of {service}, inspect before continuing")

    def start(self):
        self.dc("up", "--no-build", "--no-deps", "-d", "--wait", "--wait-timeout", "100", *self.apps)
        self.healthy()


def current(root):
    link = root / "current"
    if not link.is_symlink():
        check(not link.exists(), "current must be a managed symlink")
        return None
    release = link.resolve(strict=True)
    check(release.parent == root / "releases" and SHA.fullmatch(release.name), "bad current symlink")
    return release.name


def switch(site):
    link = site.root / (".next-" + str(os.getpid()))
    link.symlink_to(site.release)
    link.replace(site.root / "current")


def consistent(old, new, keys):
    for key in keys:
        check(old.get(key, "") == new.get(key, ""), f"separate migration required for {key}")


IDENTITY = ("SITE_HOST", "SECRET_KEY", "THROTTLE_BROWSER_COOKIE_NAME", "WEBAUTHN_RP_ID")
BUCKETS = ("R2_ACCOUNT_ID", "R2_BUCKET", "R2_UPLOAD_BUCKET")


def compatible(active, target, promote):
    check(active.db == target.db, "unexpected database")
    consistent(active.cfg, target.cfg, IDENTITY)
    check(active.port == target.port, "upstream port change requires Caddy maintenance")
    if promote:
        check(active.mode == "local" and target.mode == "r2",
              "promotion requires local source and R2 target")
        return
    check(active.mode == target.mode and active.apps == target.apps,
          "storage or service change requires separate migration")
    if active.mode != "local":
        consistent(active.cfg, target.cfg, BUCKETS)
    if "node" in active.apps:
        check(active.node_port == target.node_port, "node port change requires Caddy maintenance")
        consistent(active.cfg, target.cfg, ("DOWNLOAD_HK_HOST",))


def freeze(site, target=None):
    gate = site.root / "maintenance"
    with gate.open("x") as file:
        json.dump({"current": site.rev if target is not site else None,
                   "candidate": target.rev if target else None}, file)
        os.fchmod(file.fileno(), 0o644)
        file.flush()
        os.fsync(file.fileno())
    return gate


def promote_storage(site):
    # Only with all writers stopped and a verified local source. Never approve
    # unexpected removals automatically. The last operation changes authority.
    check(site.mode == "r2", "promotion requires FILE_STORAGE_MODE=r2")
    baseline = site.run(["storage", "scan"], mode="local")
    check(baseline.strip(), "empty source inventory")
    site.run(["storage", "sync", "--frozen"], mode="mirror")
    site.run(["storage", "promote", "--frozen", "--baseline", "-"], baseline, mode="mirror")
    site.run(["index"])


def activate(site, *, storage_prepared=False):
    site.run(["check"])
    if site.mode != "local" and not storage_prepared:
        site.run(["storage", "verify", "--verify-staging"])
    try:
        site.start()
        switch(site)
    except BaseException:
        # A partially healthy release must not keep running its scheduler.
        site.dc("stop", *site.apps)
        raise


def initialize(site, args):
    if args.action == "restore":
        saved = backup.verify(args.point)
        check((saved["commit"], saved["mode"]) == (site.rev, site.mode),
              "restore original revision and storage mode before upgrading")
        source = json.loads((args.point / "config/release.json").read_text())
        for key in ("image_id", "postgres_id", "frontend"):
            check(source[key] == site.meta[key], "restore artifacts differ from snapshot")
        consistent(site.saved_config(args.point / "config/site.env"), site.cfg, IDENTITY)
    elif args.action == "adopt":
        if __package__:
            from . import adopt
        else:
            import adopt
        adopt.verify(args.source, args.manifest_sha256, mode=site.mode)
    else:
        check((site.mode, args.promote) in (("local", False), ("r2", True)),
              "install requires local or an explicit --promote to R2")
    site.connect(fresh=True)
    if args.action == "restore":
        backup.restore(site.db, site.data, args.point, run_app=site.run)
    elif args.action == "adopt":
        site.run(["site-config"])
        adopt.restore(site.db, site.data, args.source, args.manifest_sha256, mode=site.mode, run_app=site.run)
    else:
        site.run(["init"], mode="local")
        if args.promote:
            promote_storage(site)
    # Nothing can start before the import and verification have completed.
    gate = freeze(site, site)
    # On R2, prepare just verified the catalog, inventory and staging.
    activate(site, storage_prepared=site.mode == "r2" and args.action in ("restore", "adopt"))
    gate.unlink()


def resume(args, rev, gate):
    candidate = args.commit or rev
    if gate.exists():
        record = json.loads(gate.read_text())
        check(candidate and candidate in (record["current"], record["candidate"]),
              "resume must select the recorded active or candidate commit")
        check(rev in (record["current"], record["candidate"]), "unexpected current link")
    else:
        check(candidate and candidate == rev, "no pending release")
    site = Site(args, candidate)
    site.connect()
    if gate.exists():
        # Includes an optional node from an interrupted promotion.
        site.dc("stop", "node", "web")
    activate(site)
    gate.unlink(missing_ok=True)
    print("ready", site.rev)


def change(active, target, args, points):
    gate = freeze(active, target)
    active.stop()
    try:
        point = backup.snapshot(active.db, active.data, active.env, active.release, points,
                                mode=active.mode, run_app=active.run)
        print("snapshot", point, flush=True)
    finally:
        if target is None or sys.exc_info()[0] is not None:
            active.start()
            gate.unlink()
    if target:
        try:
            if args.action == "promote":
                promote_storage(target)
            elif getattr(args, "migrate", False):
                target.run(["migrate"])
            activate(target)
        except Exception:
            if args.action != "promote" and not getattr(args, "migrate", False):
                # No schema or storage transition. Keep all live writes.
                activate(active)
                gate.unlink()
                print("previous release restored", active.rev, file=sys.stderr)
            raise
        gate.unlink()
        print("ready", target.rev)
    elif args.push:
        snapshot = backup.push(point, full=args.full)
        print("verified remote snapshot", snapshot)
        if args.ephemeral:
            check(point.parent == points and not point.is_symlink(), "unsafe temporary point")
            shutil.rmtree(point)


def operate(args):
    root = args.root
    check(root.is_absolute() and root == root.resolve() and root != Path("/"),
          "use an absolute, physical site root")
    directory(root)
    private = directory(root / "private", True)
    directory(root / "releases")
    with (private / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.action == "prepare":
            return prepare(args, private)
        rev = current(root)
        gate = root / "maintenance"
        if args.action == "resume":
            return resume(args, rev, gate)
        check(not gate.exists(), "maintenance active, inspect the previous operation before resume")
        if args.action in ("install", "restore", "adopt"):
            check(not rev, "refusing to replace a running site")
            new = Site(args, args.commit)
            initialize(new, args)
            print("ready", new.rev)
            return
        check(rev, "no active release")
        active = Site(args, rev)
        active.connect()
        active.healthy()
        if args.action == "status":
            print("healthy", active.project, active.rev, ",".join(active.apps), active.mode)
            print(active.dc("exec", "-T", "web", "/nwuicu", "queue-probe").decode().strip())
            return
        if args.action == "run":
            check(args.argv, "expected Rust management command")
            check(args.argv[0] in {"check", "queue-probe", "storage", "check-resource-access",
                                   "index", "reindex", "passkey", "create-admin", "recalculate", "recount-reviews",
                                   "crawl-course-list", "update-semester"}, "unsupported command")
            check(args.argv[0] != "storage" or args.argv[1:2] in (["verify"], ["usage"]),
                  "offline storage changes require a separate maintenance window")
            print(active.dc("exec", "-T", "web", "/nwuicu", *args.argv).decode().strip())
            return

        points = directory(args.points or private / "points", True)
        target = None
        if args.action in ("upgrade", "rollback", "promote"):
            check(args.commit != rev, "already running this revision")
            target = Site(args, args.commit)
            target.connect()
            compatible(active, target, args.action == "promote")
            print(target.run(["migrate", "--plan"]).decode().strip(), flush=True)
            if getattr(args, "migrate", False):
                # Full checks require the new schema. Validate origins and
                # throttle settings before closing the gate or changing data.
                target.run(["site-config"])
            else:
                target.run(["check"], mode=active.mode)
        change(active, target, args, points)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--points", type=Path)
    parser.add_argument("--lab", metavar="nwuicu-test-UUID", help="isolated test overlay, never for a live site")
    cmds = parser.add_subparsers(dest="action", required=True)
    prep = cmds.add_parser("prepare")
    prep.add_argument("--commit", required=True)
    prep.add_argument("--env", type=Path, required=True)
    prep.add_argument("--image", required=True)
    prep.add_argument("--postgres", required=True)
    source = prep.add_mutually_exclusive_group(required=True)
    source.add_argument("--gateway")
    source.add_argument("--dist", type=Path)
    for name in ("install", "upgrade", "rollback", "restore", "adopt", "promote"):
        sub = cmds.add_parser(name)
        sub.add_argument("commit")
        if name == "install":
            sub.add_argument("--promote", action="store_true")
        if name == "adopt":
            sub.add_argument("source", type=Path)
            sub.add_argument("manifest_sha256")
        if name == "restore":
            sub.add_argument("point", type=Path)
        if name == "upgrade":
            sub.add_argument("--migrate", action="store_true")
    cmds.add_parser("run").add_argument("argv", nargs=argparse.REMAINDER)
    cmds.add_parser("status")
    cmds.add_parser("resume").add_argument("--commit")
    snap = cmds.add_parser("backup")
    snap.add_argument("--push", action="store_true")
    snap.add_argument("--full", action="store_true", help="Read all restic backup packs")
    snap.add_argument("--ephemeral", action="store_true")
    args = parser.parse_args()
    if args.action == "backup" and (args.full or args.ephemeral) and not args.push:
        parser.error("--full and --ephemeral require --push")
    os.umask(0o077)
    operate(args)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, RuntimeError, subprocess.CalledProcessError) as exc:
        sys.exit(f"single host operation failed: {exc}")
