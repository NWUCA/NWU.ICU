"""Frozen recovery points for a single PostgreSQL, Caddy and Rust host.

site.py owns the service lock, pins the active release, and stops all writers.
Off-site transfer deliberately operates on a finished point, after service resumes.
"""

import argparse
import hashlib
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from itertools import chain
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import recovery as pg  # noqa: E402

TAG = "nwuicu-single-v1"
MANIFEST = "manifest.json"
LOCAL = ("media", "resources", "guest-uploads")
CONFIG = {
    "release.json": "release.json",
    "frontend.json": "dist/release.json",
    "Caddyfile": "backend/deploy/single/Caddyfile",
    "node.caddy": "backend/deploy/single/node.caddy",
    "compose.yaml": "backend/deploy/single/compose.yaml",
}


def private_dir(path):
    path = pg.physical(path)
    pg.require(path.is_dir() and path.stat().st_mode & 0o077 == 0, "Expected private directory (0700)")
    return path


def _space(root, size):
    pg.require(shutil.disk_usage(root).free >= size + (64 << 20), "Insufficient recovery workspace")


def _local_size(root):
    total = 0
    for item in pg.physical(root).rglob("*"):
        pg.require(not item.is_symlink() and (item.is_dir() or item.is_file()), "Invalid storage entry")
        if item.is_file():
            total += item.stat().st_size
    return total


def _preflight(db, data, parent, mode):
    # pg_database_size includes indexes. Actual dump size and filesystem
    # allocation can differ, so also leave room for metadata and a failed run.
    user, name = _connection(db)
    estimate = int(pg.sql(db, user, "SELECT pg_database_size(current_database())", name))
    estimate += _local_size(data / "guest-uploads")
    if mode == "r2":
        estimate += int(pg.sql(db, user,
                               "SELECT coalesce(sum(size),0) FROM common_storageentry WHERE local_only", name))
    else:
        estimate += _local_size(data / "media") + _local_size(data / "resources")
    if mode != "local":
        pending = int(pg.sql(db, user, "SELECT coalesce(sum(size),0) FROM common_resourceuploadfile "
                             "WHERE staging_key LIKE 'pending/v1/%'", name))
        _space(pg.physical(data / "tmp"), pending)
        estimate += pending
    _space(parent, estimate)


def _connection(db):
    pg.require(re.fullmatch(r"[0-9a-f]{12,64}", db), "Pass the exact database container ID")
    user, name = pg.docker(db, "printenv", "POSTGRES_USER", "POSTGRES_DB").decode().splitlines()
    pg.require(name not in ("postgres", "template0", "template1"), "Expected a dedicated database")
    return pg.identifier(user), pg.identifier(name)


def _counts(db, user, name):
    # No table contents or user data in the manifest. Use quoted names supplied by PostgreSQL.
    statement = pg.sql(
        db, user, "SELECT string_agg(format('SELECT %L AS tbl, count(*) AS n FROM %I.%I',"
        "tablename,schemaname,tablename),' UNION ALL ') FROM pg_tables WHERE schemaname='public'", name,
    )
    return json.loads(pg.sql(db, user, f"SELECT json_object_agg(tbl,n) FROM ({statement}) totals", name))


def _database(db, stage):
    user, name = _connection(db)
    meta = pg.database_metadata(db, user, [name])
    meta.update(user=user, business=name)
    pg.require(meta["databases"][name]["owner"] == user, "Expected the dedicated site owner")
    meta["rows"] = _counts(db, user, name)
    dump = stage / "site.dump"
    meta["databases"][name]["dump"] = dump.name
    with dump.open("xb") as out:
        pg.docker(db, "pg_dump", "-Fc", "-U", user, "-d", name, stdout=out)
    with dump.open("rb") as source, (stage / "site.list").open("xb") as out:
        pg.docker(db, "pg_restore", "--list", stdin=source, stdout=out)
    with dump.open("rb") as source:
        pg.docker(db, "pg_restore", "--exit-on-error", "-f", "/dev/null", stdin=source)
    return meta


def _owned(root, uid, gid):
    for item in chain((root,), root.rglob("*")):
        pg.require(not item.is_symlink(), "Unexpected symlink in storage")
        os.chown(item, uid, gid, follow_symlinks=False)
        item.chmod(0o700 if item.is_dir() else 0o600)


def _private(data, stage, uid, gid, run_app, *, restore):
    # TMPDIR is the only additional web-writable mount. Never expose the
    # database dump, host credentials or restic repository to the application.
    tmp = pg.physical(data / "tmp")
    with tempfile.TemporaryDirectory(dir=tmp, prefix="staging-") as scratch:
        work = Path(scratch)
        if restore:
            shutil.copytree(stage / "pending", work, dirs_exist_ok=True)
        _owned(work, uid, gid)
        command = "restore-staging" if restore else "save-staging"
        run_app(["storage", command, "--frozen", "--target", f"/app/tmp/{work.name}"], None)
        if not restore:
            shutil.move(work, stage / "pending")


def _staging(rows, files):
    # Even an old rejected submission can still have editable source files.
    active = {
        row["id"] for row in rows["common_resourceuploadrequest"]
        if row["status"] in {"pending", "publishing", "publish_failed"}
    }
    pending = set()
    for row in rows["common_resourceuploadfile"]:
        key = row["staging_key"]
        if not key:
            pg.require(row["file"] or row["upload_request_id"] not in active, "Missing staged source")
            continue
        pg.require(not row["file"], "Ambiguous staged source")
        if re.fullmatch(r"pending/v1/[0-9a-f]{32}", key):
            path = "pending/" + key.rsplit("/", 1)[1]
            pending.add(path)
        else:
            pg.require(re.fullmatch(r"[0-9a-f]{32}-[0-9]{1,10}/[0-9a-f]{32}", key), "Bad guest path")
            path = "guest-uploads/" + key
        pg.require(files.get(path) == [int(row["size"]), row["content_hash"]], "Staged upload missing or changed")
    pg.require({key for key in files if key.startswith("pending/")} == pending, "Private staging changed")


def verify_snapshot_source(mode, run_app):
    # The dump carries the published hashes. Only mutable private staging
    # needs to be fetched from R2 when taking a recovery point.
    options = ["--catalog-only"] if mode == "r2" else []
    run_app(["storage", "verify", *options], None)


def _capture(db, data, env, release, stage, mode, run_app, uid, gid):
    config = stage / "config"
    config.mkdir(mode=0o700)
    shutil.copyfile(env, config / "site.env")
    for name, relative in CONFIG.items():
        shutil.copyfile(pg.physical(release / relative), config / name)
    info = json.loads((config / "release.json").read_text())
    commit = info["commit"]
    pg.require(re.fullmatch(r"[a-f0-9]{40}", commit), "Expected a pinned release")
    if run_app:
        verify_snapshot_source(mode, run_app)
    if mode != "local":
        _private(data, stage, uid, gid, run_app, restore=False)
    else:
        (stage / "pending").mkdir()
    meta = _database(db, stage)
    rows = pg.dump_tables(stage, meta, [*pg.MEDIA_TABLES, "common_resourceuploadrequest"], container=db)
    if mode == "r2":
        (stage / "media").mkdir()
        (stage / "resources").mkdir()
        objects = pg.snapshot_objects(stage, meta, container=db, media_root=data / "media")
        pg.save(stage / "objects.json", objects)
    for name in (("guest-uploads",) if mode == "r2" else LOCAL):
        source = pg.physical(data / name)
        shutil.copytree(source, stage / name, symlinks=True)
    files = pg.inventory(stage)
    _staging(rows, files)
    if mode != "r2":
        pg.check_media(rows, files)
    for name in (("guest-uploads",) if mode == "r2" else LOCAL):
        saved = {p.removeprefix(name + "/"): v for p, v in files.items() if p.startswith(name + "/")}
        pg.require(saved == pg.inventory(data / name), "Storage changed during capture")
    pg.require(env.read_bytes() == (config / "site.env").read_bytes(), "Configuration changed")
    pg.save(stage / MANIFEST, {
        "format": TAG, "commit": commit, "mode": mode, "created": datetime.now(timezone.utc).isoformat(),
        "postgres": meta, "files": files,
    })
    digest = hashlib.sha256((stage / MANIFEST).read_bytes()).hexdigest()
    (stage / "SHA256SUMS").write_text(f"{digest}  {MANIFEST}\n")


def snapshot(db_container, data_root, env_file, release_dir, backup_dir, *, mode="local",
             run_app=None, uid=10001, gid=10001):
    parent = private_dir(backup_dir)
    data, env, release = map(pg.physical, (data_root, env_file, release_dir))
    pg.require(mode in {"local", "mirror", "r2"} and (mode == "local" or run_app), "Missing storage verifier")
    for root in (data, release):
        pg.require(not root.is_relative_to(parent) and not parent.is_relative_to(root), "Overlapping paths")
    _preflight(db_container, data, parent, mode)
    token = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ-") + secrets.token_hex(6)
    point = parent / token
    with tempfile.TemporaryDirectory(dir=parent, prefix=".capture-") as folder:
        stage = Path(folder)
        _capture(db_container, data, env, release, stage, mode, run_app, uid, gid)
        verify(stage)
        stage.rename(point)
    return point


def verify(point):
    point = private_dir(point)
    files = pg.inventory(point)
    digest = files.pop(MANIFEST)[1]
    files.pop("SHA256SUMS")
    pg.require((point / "SHA256SUMS").read_text() == f"{digest}  {MANIFEST}\n", "Corrupt manifest")
    meta = json.loads((point / MANIFEST).read_text())
    pg.require(meta["format"] == TAG and meta["files"] == files, "Incorrect format or checksum")
    pg.require(meta["mode"] in ("local", "mirror", "r2"), "Unknown storage mode")
    for name in (*LOCAL, "pending"):
        pg.require(files[name] is None, "Expected a storage directory")
    for name in ("site.dump", "site.list", "config/site.env", *("config/" + k for k in CONFIG)):
        pg.require(files[name][0] > 0, "Missing recovery file")
    if meta["mode"] == "r2":
        pg.require(files["objects.json"][0] > 0, "Missing R2 inventory")
    info = json.loads((point / "config/release.json").read_text())
    frontend = json.loads((point / "config/frontend.json").read_text())
    pg.require(info["commit"] == frontend["commit"] == meta["commit"]
               and re.fullmatch(r"[a-f0-9]{40}", meta["commit"]), "Release mismatch")
    for key, filename in (("config", "site.env"), ("compose", "compose.yaml"), ("frontend", "frontend.json")):
        pg.require(info[key] == files["config/" + filename][1], "Changed release input")
    return meta


def empty_database(db_container, major):
    user, name = _connection(db_container)
    version = int(pg.sql(db_container, user, "SHOW server_version_num")) // 10000
    pg.require(version == major, "PostgreSQL major mismatch")
    pristine = pg.sql(
        db_container, user,
        "SELECT NOT EXISTS (SELECT FROM pg_class WHERE relnamespace='public'::regnamespace)"
        " AND NOT EXISTS (SELECT FROM pg_namespace WHERE nspname NOT LIKE 'pg_%'"
        " AND nspname NOT IN ('public','information_schema'))"
        " AND NOT EXISTS (SELECT FROM pg_proc WHERE pronamespace='public'::regnamespace)"
        " AND NOT EXISTS (SELECT FROM pg_extension WHERE extname<>'plpgsql')", name,
    )
    pg.require(pristine == "t", "Restore requires a fresh empty database")
    return user, name


def copy_mounts(data, point, files, uid, gid):
    pg.require(not data.is_relative_to(point) and not point.is_relative_to(data), "Overlapping data and source")
    for root in (*LOCAL, "tmp"):
        dest = data / root
        dest.mkdir(mode=0o700, exist_ok=True)
        pg.require(not any(pg.physical(dest).iterdir()), "Restore requires empty physical mounts")
    _space(data, sum(val[0] for val in files.values() if val))
    for root in (*LOCAL, "tmp"):
        if root in LOCAL:
            shutil.copytree(point / root, data / root, dirs_exist_ok=True)
        _owned(data / root, uid, gid)


def prepare_storage(mode, run_app, files, *, restored_sql, rehearsal=False, initial_import=False):
    if rehearsal:
        output = run_app(["storage", "verify", "--sample", "--verify-staging"], None)
    else:
        args = ["storage", "prepare", "--manifest-stdin", "--verify-staging"]
        if initial_import and mode == "r2":
            args.append("--full")
        output = run_app(args, json.dumps(files).encode())
    if mode == "local":
        return
    # Report the pinned binary's actual checks. Old releases can silently
    # ignore --sample. Never print the retained object keys or staging paths.
    reported = False
    for report in pg.restored_storage_reports(output, mode, restored_sql, rehearsal=rehearsal):
        if "verification" in report:
            reported = True
            print("R2", report["verification"], "objects", report["objects"],
                  "verified", report["verified_objects"], "bytes", report["verified_bytes"],
                  "unreferenced retained", len(report["unreferenced_retained"]), flush=True)
        if "pending_cleanup_cancelled" in report:
            print("Cancelled historical staging cleanups", report["pending_cleanup_cancelled"], flush=True)
    if mode == "r2" and not reported:
        print("Pinned release did not report R2 verification level. "
              "Legacy rehearsals check inventory only and legacy prepare reads all objects.",
              file=sys.stderr, flush=True)


def restore(db_container, data_root, point, *, uid=10001, gid=10001, run_app=None):
    point, data = private_dir(point), pg.physical(data_root)
    meta = verify(point)
    db = meta["postgres"]
    pg.require(meta["mode"] == "local" or run_app, "Storage verifier required")
    user, name = empty_database(db_container, db["major"])
    pg.require((user, name) == (db["user"], db["business"]), "Wrong database or owner")
    copy_mounts(data, point, meta["files"], uid, gid)
    with (point / "site.dump").open("rb") as source:
        pg.docker(db_container, "pg_restore", "--single-transaction", "--exit-on-error",
                  "-U", user, "-d", name, stdin=source)
    pg.verify_database(db_container, db)
    pg.require(_counts(db_container, user, name) == db["rows"], "Restored row counts differ")
    if run_app:
        if meta["mode"] != "local":
            _private(data, point, uid, gid, run_app, restore=True)
        prepare_storage(meta["mode"], run_app, meta["files"],
                        restored_sql=lambda query: pg.sql(db_container, user, query, name))
    return meta


def _restic(*args, **kwargs):
    # Limit Go parallelism and multipart buffers alongside the live service.
    repo = os.environ.get("RESTIC_REPOSITORY", "")
    secret = pg.physical(os.environ["RESTIC_PASSWORD_FILE"])
    pg.require(secret.is_file() and not secret.stat().st_mode & 0o077, "Expected a private restic password file")
    pg.require(repo.startswith(("/", "s3:", "sftp:", "rest:", "local:/")),
               "Use an absolute local path or s3, sftp or rest repository")
    env = dict(os.environ, GOMAXPROCS="1", GOGC="20")
    return pg.run(os.environ.get("RESTIC_BIN", "restic"), "-o", "s3.connections=2", *args,
                  env=env, **kwargs)


def _published(snapshot):
    pg.require(re.fullmatch(r"[0-9a-f]{64}", snapshot), "Specify one full restic snapshot ID")
    (point,) = json.loads(_restic("snapshots", "--json", snapshot))
    pg.require(point["id"] == snapshot and TAG in point["tags"], "Unverified restic point")


def push(point, full=False):
    point = private_dir(point)
    manifest = verify(point)
    key = pg.physical(os.environ["RESTIC_PASSWORD_FILE"])
    pg.require(not key.is_relative_to(point), "Keep recovery keys outside the backup")
    repo = os.environ["RESTIC_REPOSITORY"].removeprefix("local:")
    if repo.startswith("/"):
        path = Path(repo).resolve()
        pg.require(not path.is_relative_to(point) and not point.is_relative_to(path), "Overlapping restic repository")
    batch = "single-" + secrets.token_hex(12)
    output = _restic("backup", "--json", "--tag", batch, ".", cwd=point)
    snapshot = json.loads(output.splitlines()[-1])["snapshot_id"]
    pg.require(json.loads(_restic("dump", snapshot, "/" + MANIFEST)) == manifest,
               "Unexpected remote manifest")
    pg.require(verify(point) == manifest, "Source changed during restic backup")
    _restic("check", *(["--read-data"] if full else []))
    _restic("tag", "--add", TAG, snapshot)
    return pg.published_id(_restic("snapshots", "--json", "--tag", batch), batch, TAG)


def fetch(snapshot_id, dest):
    _published(snapshot_id)
    path = Path(dest)
    parent = private_dir(path.parent)
    pg.require(not path.exists() and not path.is_symlink(), "Recovery destination must not exist")
    manifest = json.loads(_restic("dump", snapshot_id, "/" + MANIFEST))
    pg.require(manifest["format"] == TAG, "Different backup format")
    _space(parent, sum(item[0] for item in manifest["files"].values() if item))
    with tempfile.TemporaryDirectory(dir=parent, prefix=".fetch-") as scratch:
        stage = Path(scratch)
        _restic("restore", "--verify", snapshot_id, "--target", stage)
        pg.require(verify(stage) == manifest, "Restored point differs")
        stage.rename(path)
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("verify").add_argument("point", type=Path)
    send = commands.add_parser("push")
    send.add_argument("point", type=Path)
    send.add_argument("--full", action="store_true", help="Read all restic backup packs")
    get = commands.add_parser("fetch")
    get.add_argument("snapshot_id")
    get.add_argument("dest", type=Path)
    args = parser.parse_args()
    if args.command == "push":
        print(push(args.point, args.full))
    elif args.command == "fetch":
        print(fetch(args.snapshot_id, args.dest))
    else:
        print(verify(args.point)["commit"])


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Recovery operation failed: {error}")
