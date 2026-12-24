"""Native PG17 recovery points. The caller holds the site lock throughout."""

import argparse
from contextlib import contextmanager
from copy import copy
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import stat
import subprocess
import sys
import tempfile
from datetime import datetime, timezone

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import online_pg
import recovery as common
from recovery import inventory, physical, require
from single import backup as shared

FORMAT = "nwuicu-native-v1"
BIN = Path("/usr/lib/postgresql/17/bin")
MANIFEST = "manifest.json"
MODES = ("local", "mirror", "r2")


def _private(path):
    root = shared.private_dir(path)
    require(root.stat().st_uid == 0, "Use a root-owned recovery directory")
    return root


def _environment(path):
    path = physical(path)
    require(path.is_file() and path.stat().st_uid == 0 and not path.stat().st_mode & 0o077,
            "Use a private root-owned environment file")
    values = {}
    for line in path.read_text().splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        key, sep, value = line.partition("=")
        require(sep and re.fullmatch(r"[A-Z][A-Z_0-9]*", key) and key not in values,
                "Malformed or duplicate site environment setting")
        values[key] = value
    return values


class Database:
    def __init__(self, cfg):
        self.user, self.name = (common.identifier(cfg[k]) for k in ("DB_USER", "DB_NAME"))
        require(self.name not in ("template0", "template1", "postgres") and self.user != "postgres",
                "Expected a dedicated database and owner")
        port = cfg["DB_PORT"]
        require(cfg["DB_HOST"] == "127.0.0.1" and port.isascii() and port.isdecimal()
                and 1 <= int(port) <= 65535 and cfg["DB_PASSWORD"], "Expected local PostgreSQL")
        require(re.fullmatch("[0-9a-fA-F]{32,128}", cfg["DB_PASSWORD"]), "Expected a hex database password")
        self._passline = f"127.0.0.1:{port}:{self.name}:{self.user}:" + cfg["DB_PASSWORD"] + "\n"
        self.env = dict(PGHOST="127.0.0.1", PGPORT=port, PGUSER=self.user, PGDATABASE=self.name,
                        PGCONNECT_TIMEOUT="5", LC_ALL="C.UTF-8")
        self.mode = cfg["FILE_STORAGE_MODE"]
        require(self.mode in MODES, "Unexpected storage mode")
        self.token = None

    @contextmanager
    def auth(self):
        # Do not inherit PGOPTIONS, service files, or print data-bearing diagnostics.
        with tempfile.NamedTemporaryFile(dir="/run", mode="w") as auth:
            auth.write(self._passline)
            auth.flush()
            yield dict(self.env, PGPASSFILE=auth.name)

    @contextmanager
    def consistent(self):
        with self.auth() as env, online_pg.exported(env) as token:
            view = copy(self)
            view.token = token
            yield view

    def run(self, program, *args, **kwargs):
        with self.auth() as env:
            return common.run(BIN / program, *args, env=env, stderr=subprocess.DEVNULL, **kwargs)

    def sql(self, query):
        if self.token:
            script = online_pg.sql_at(self.token, query).encode()
            return self.run("psql", "-XqAtw", "-v", "ON_ERROR_STOP=1", "-f", "-", input=script).decode().strip()
        return self.run("psql", "-XqAtw", "-v", "ON_ERROR_STOP=1", "-c", query).decode().strip()

    def preflight(self, *, empty, online=False):
        require(not (empty and online), "Empty database checks always require quiescence")
        idle = "" if online else """AND NOT EXISTS (SELECT FROM pg_stat_activity WHERE datid=d.oid
                                      AND pid<>pg_backend_pid() AND backend_type='client backend')"""
        ok = self.sql(f"""
            SELECT current_setting('server_version_num')::int / 10000 = 17
              AND d.datdba = r.oid AND NOT (r.rolsuper OR r.rolcreatedb OR r.rolcreaterole)
              {idle}
              AND NOT EXISTS (SELECT FROM pg_namespace WHERE nspname NOT LIKE 'pg_%'
                              AND nspname NOT IN ('public','information_schema'))
              AND NOT EXISTS (SELECT FROM pg_extension WHERE extname NOT IN ('plpgsql','pg_trgm'))
            FROM pg_database d JOIN pg_roles r ON r.rolname=current_user
            WHERE d.datname=current_database()""")
        require(ok == "t", "Check PG17, dedicated unprivileged owner, extensions and connection requirements")
        if empty:
            require(self.sql("""
                SELECT NOT EXISTS (SELECT FROM pg_class WHERE relnamespace='public'::regnamespace)
                  AND NOT EXISTS (SELECT FROM pg_proc p WHERE pronamespace='public'::regnamespace
                        AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.objid=p.oid
                          AND d.classid='pg_proc'::regclass AND d.deptype='e'))
                  AND NOT EXISTS (SELECT FROM pg_type t WHERE typnamespace='public'::regnamespace
                        AND typcategory <> 'A'
                        AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.objid=t.oid
                          AND d.classid='pg_type'::regclass AND d.deptype='e'))""") == "t",
                    "Restore requires an empty database")
        else:
            require(self.sql("SELECT EXISTS(SELECT FROM public.nwu_rust_schema)") == "t",
                    "Expected a migrated application database")
        return json.loads(self.sql("""
            SELECT json_build_array(encoding,datcollate,datctype,datlocprovider,datlocale)
            FROM pg_database WHERE datname=current_database()"""))

    def summary(self):
        tables = self.sql("SELECT tablename FROM pg_tables WHERE schemaname='public' ORDER BY 1").splitlines()
        require("common_storageentry" in tables, "Invalid site schema")
        query = " UNION ALL ".join(
            f"""SELECT '{common.identifier(t)}' AS tbl, count(*) AS n FROM public."{t}" """ for t in tables
        )
        rows = json.loads(self.sql(f"SELECT json_object_agg(tbl,n) FROM ({query}) totals"))
        extensions = self.sql("SELECT extname||'='||extversion FROM pg_extension ORDER BY 1")
        return {"rows": rows, "extensions": extensions}

    def dump(self, stage):
        archive = stage / "site.dump"
        options = [f"--snapshot={self.token}", "--compress=zstd:1"] if self.token else []
        with archive.open("xb") as f:
            self.run("pg_dump", "-w", "-Fc", "-d", self.name, "--no-privileges",
                     "--lock-wait-timeout=10s", *options, stdout=f)

    def verify_dump(self, stage):
        archive = stage / "site.dump"
        with (stage / "site.list").open("xb") as f:
            self.run("pg_restore", "--list", archive, stdout=f)
        self.run("pg_restore", "--exit-on-error", "-f", "/dev/null", archive)

    def load(self, point):
        # Debian's pg_trgm may already belong to the DBA. Its comment is not
        # writable by the restoring role. Keep all application object comments.
        toc = (point / "site.list").read_bytes().splitlines(keepends=True)
        selected = b"".join(line for line in toc if b" COMMENT - EXTENSION " not in line)
        with tempfile.NamedTemporaryFile(dir="/run") as listing:
            listing.write(selected)
            listing.flush()
            self.run("pg_restore", "--single-transaction", "--exit-on-error", "--no-owner",
                     "--no-privileges", "-w", "-d", self.name, "--use-list", listing.name,
                     point / "site.dump")

    def catalog(self):
        # The application checks the directory tree, media references and object
        # sizes. Retain the digest inventory and copy only locally owned media.
        rows = self.sql("""
            SELECT json_build_array(name,size,digest,local_only) FROM common_storageentry
            WHERE NOT directory ORDER BY token""")
        objects, local = {}, {}
        for row in rows.split("\n") if rows else ():
            name, size, digest, on_host = json.loads(row)
            require(re.fullmatch("[0-9a-f]{64}", digest) and size >= 0, "Bad catalog version")
            if on_host:
                require(name.startswith("media/") and not set(name.split("/")) & {"", ".", ".."}
                        and "\\" not in name and name not in local, "Invalid local media path")
                local[name] = [size, digest]
            else:
                require(objects.setdefault(digest, size) == size, "Conflicting digest sizes")
        return objects, local

    def storage_version(self):
        # Storage revisions change on publication or catalog edits. A
        # pending mirror must finish reconciling before it can be captured.
        version = self.sql("""
            SELECT json_build_array(
                (SELECT json_build_array(authority,epoch,revision) FROM common_storagestate WHERE id=1),
                (SELECT revision FROM resource_index_revision WHERE id),
                EXISTS(SELECT FROM common_storagechange))""")
        state, _, changes = json.loads(version)
        if self.mode != "local":
            authority = "r2" if self.mode == "r2" else "local"
            require(state and state[0] == authority and not changes, "Storage catalog is not ready")
        else:
            require(not state or state[0] == "local", "Expected local storage")
        return version

    def staged_rows(self):
        rows = {}
        for table, columns in (("common_resourceuploadrequest", "id,status"),
                               ("common_resourceuploadfile", "upload_request_id,file,staging_key,size,content_hash")):
            items = self.sql(f"SELECT row_to_json(t) FROM (SELECT {columns} FROM {table}) t")
            rows[table] = [json.loads(line) for line in items.split("\n")] if items else []
        return rows

    def staging(self, files):
        shared._staging(self.staged_rows(), files)

    def media_references(self):
        if self.mode == "r2":
            # Remote media lives in the catalog, not in the backup directory.
            require(self.sql("""
                SELECT NOT EXISTS (
                  SELECT FROM (
                    SELECT file,file_size AS size,file_hash AS hash FROM common_uploadedfile
                    UNION ALL SELECT file,size,content_hash FROM common_resourceuploadfile
                  ) f LEFT JOIN common_storageentry e ON e.name='media/'||f.file
                  WHERE f.file<>'' AND (e.name IS NULL OR e.directory OR e.size<>f.size
                                        OR e.digest<>nullif(f.hash,'')))""") == "t",
                    "Missing or changed media reference in snapshot")
            return None
        else:
            entries = self.sql("""
                SELECT row_to_json(t) FROM (
                  SELECT file,file_size,file_hash FROM common_uploadedfile WHERE file<>''
                ) t""")
            return [json.loads(line) for line in entries.split("\n")] if entries else []


def _pending(data, stage, run_app, uid, gid, *, restore, token=None):
    # Rust accepts a single physical child below its TMPDIR.
    with tempfile.TemporaryDirectory(dir=physical(data / "tmp"), prefix="staging-") as tmp:
        work = Path(tmp)
        if restore:
            shutil.copytree(stage / "pending", work, dirs_exist_ok=True)
        shared._owned(work, uid, gid)
        op = "restore-staging" if restore else "save-staging"
        require(not (token and restore), "Cannot restore into a read-only snapshot")
        scope = ["--snapshot", token] if token else ["--frozen"]
        run_app(["storage", op, *scope, "--target", str(work)], None)
        if not restore:
            shutil.copytree(work, stage / "pending", symlinks=True)


def _files(db, data, stage):
    if db.mode == "r2":
        objects, local = db.catalog()
        common.save(stage / "objects.json", objects)
        for name in ("media", "resources"):
            (stage / name).mkdir()
        for name in local:
            source = physical(data / name)
            require(source.is_file(), "Missing local image")
            target = stage / name
            target.parent.mkdir(exist_ok=True, parents=True)
            shutil.copy2(source, target)
        actual = {"media/" + k: v for k, v in inventory(stage / "media").items() if v}
        require(actual == local, "Local image digest mismatch")
    for name in (("guest-uploads",) if db.mode == "r2" else shared.LOCAL):
        source = physical(data / name)
        shutil.copytree(source, stage / name, symlinks=True)
        require(inventory(source) == inventory(stage / name), "Storage changed during backup")


def _copy_live(data, stage, name, size):
    # The service owns the source tree. Resolve each component relative to a
    # pinned directory, never following a symlink during concurrent renames.
    parts = name.split("/")
    require(parts[0] in shared.LOCAL and not {"", ".", ".."}.intersection(parts)
            and "\\" not in name and size >= 0, "Invalid snapshot path")
    target = stage / name
    target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    directory = os.O_DIRECTORY | os.O_RDONLY | os.O_NOFOLLOW
    parent = os.open(data, directory)
    try:
        for part in parts[:-1]:
            child = os.open(part, directory, dir_fd=parent)
            os.close(parent)
            parent = child
        fd = os.open(parts[-1], os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW, dir_fd=parent)
    finally:
        os.close(parent)
    with os.fdopen(fd, "rb") as src:
        initial = os.fstat(fd)
        require(stat.S_ISREG(initial.st_mode) and initial.st_size == size, "Source size or type changed")
        with target.open("xb") as out:
            shutil.copyfileobj(src, out, length=256 << 10)
            require(out.tell() == size and os.fstat(fd).st_ctime_ns == initial.st_ctime_ns,
                    "Source changed during copy")
        os.utime(target, ns=(initial.st_atime_ns, initial.st_mtime_ns))


def _tree(data):
    # Local and mirror storage include empty directories and files without
    # database references. Check identity and ctime on both sides of export.
    def failed(exc):
        raise exc

    result = {}
    for root in ("media", "resources"):
        for path, dirs, files, fd in os.fwalk(physical(data / root), onerror=failed):
            for leaf in [".", *dirs, *files]:
                st = os.stat(leaf, dir_fd=fd, follow_symlinks=False)
                folder = stat.S_ISDIR(st.st_mode)
                require(folder or stat.S_ISREG(st.st_mode), "Unexpected local storage entry")
                name = (Path(path) / leaf).relative_to(data).as_posix()
                result[name] = (None if folder else st.st_size, st.st_dev, st.st_ino, st.st_ctime_ns)
    return result


def _live_space(data, stage, rows, dump_size, floor):
    # Large uploads may have committed since the initial preflight. Reserve
    # space from this snapshot and leave the site's upload headroom intact.
    private = guest = 0
    for item in rows["common_resourceuploadfile"]:
        key = item["staging_key"]
        if key:
            require(item["size"] >= 0, "Invalid staging size")
            if key.startswith("pending/v1/"):
                private += item["size"]
            else:
                guest += item["size"]
    scratch = physical(data / "tmp")
    if stage.stat().st_dev == scratch.stat().st_dev:
        shared._space(stage, floor + guest + private + max(private, dump_size))
    else:
        shared._space(stage, guest + private + dump_size)
        if private:
            shared._space(scratch, floor + private)


def _online(db, data, stage, run_app, uid, gid, floor):
    version = db.storage_version()
    tree = None if db.mode == "r2" else _tree(data)
    # A Rust verification scan uses live connections. Bracket it with the
    # catalog generation to prove it validated the version selected below.
    run_app(["storage", "verify"], None)
    if tree is not None:
        for name, (size, _, _, _) in tree.items():
            if size is None:
                (stage / name).mkdir(parents=True, exist_ok=True)
            else:
                _copy_live(data, stage, name, size)
    with db.consistent() as view:
        require(view.storage_version() == version, "Storage changed before database snapshot")
        if tree is not None:
            # Detect in-flight local publication even before its SQL commit.
            require(view.sql("SELECT pg_try_advisory_xact_lock_shared(854733162)") == "t"
                    and _tree(data) == tree and db.storage_version() == version,
                    "Local publication or file change during backup")
        else:
            objects, local = view.catalog()
            common.save(stage / "objects.json", objects)
            for name in ("media", "resources"):
                (stage / name).mkdir()
            for name, (size, _) in local.items():
                _copy_live(data, stage, name, size)
        rows = view.staged_rows()
        _live_space(data, stage, rows, int(view.sql("SELECT pg_database_size(current_database())")), floor)
        private = False
        (stage / "guest-uploads").mkdir()
        for item in rows["common_resourceuploadfile"]:
            key = item["staging_key"]
            if not key:
                continue
            if key.startswith("pending/v1/"):
                private = True
                continue
            require(re.fullmatch(r"[0-9a-f]{32}-[0-9]{1,10}/[0-9a-f]{32}", key), "Bad guest path")
            _copy_live(data, stage, "guest-uploads/" + key, item["size"])
        if private:
            require(db.mode != "local", "Unexpected private staging")
            _pending(data, stage, run_app, uid, gid, restore=False, token=view.token)
        else:
            (stage / "pending").mkdir()
        summary = view.summary()
        media = view.media_references()
        view.dump(stage)
    # Release the exporter's xmin before decoding the archive or hashing files.
    db.verify_dump(stage)
    files = inventory(stage)
    shared._staging(rows, files)
    if tree is None:
        require({k: v for k, v in files.items() if k.startswith("media/") and v} == local,
                "Local image digest mismatch")
    else:
        common.check_media(dict(rows, common_uploadedfile=media), files)
    return summary, files


def _check_paths(data, cfg, point):
    require(not data.is_relative_to(point) and not point.is_relative_to(data),
            "Storage and backups overlap")
    for path, key in (("tmp", "TMPDIR"), ("resources", "RESOURCE_STORAGE_ROOT"),
                      ("guest-uploads", "GUEST_UPLOAD_ROOT"), ("media", "MEDIA_ROOT")):
        require(str(data / path) == cfg[key], "Inconsistent application storage root")


def snapshot(data, env_file, release_dir, backup_dir, *, run_app, uid, gid, online=False,
             before_publish=None):
    data, env, release = map(physical, (data, env_file, release_dir))
    parent = _private(backup_dir)
    cfg = _environment(env)
    _check_paths(data, cfg, parent)
    require(not release.is_relative_to(parent) and not parent.is_relative_to(release),
            "Backup and release overlap")
    db = Database(cfg)
    locale = db.preflight(empty=False, online=online)
    floor = max(0, *(int(cfg.get(key) or 1073741824) for key in (
        "SPOOL_MIN_FREE_BYTES", "GUEST_UPLOAD_MIN_FREE_BYTES", "MEDIA_MIN_FREE_BYTES"
    ))) if online else 0
    pending = int(db.sql("SELECT coalesce(sum(size),0) FROM common_resourceuploadfile "
                         "WHERE staging_key LIKE 'pending/v1/%'"))
    dump_size = int(db.sql("SELECT pg_database_size(current_database())"))
    estimate = dump_size + pending
    release_size = shared._local_size(release)
    guest_size = (int(db.sql("SELECT coalesce(sum(size),0) FROM common_resourceuploadfile "
                             "WHERE staging_key<>'' AND staging_key NOT LIKE 'pending/v1/%'"))
                  if online else shared._local_size(data / "guest-uploads"))
    estimate += release_size + guest_size
    if db.mode == "r2":
        estimate += int(db.sql("SELECT coalesce(sum(size),0) FROM common_storageentry WHERE local_only"))
    else:
        estimate += shared._local_size(data / "resources") + shared._local_size(data / "media")
    if pending:
        scratch = physical(data / "tmp")
        if scratch.stat().st_dev == parent.stat().st_dev:
            # The pending copy overlaps the temporary download, before pg_dump.
            estimate = (estimate + max(0, pending - dump_size) if online
                        else max(estimate, release_size + 2 * pending))
        else:
            shared._space(scratch, pending)
    shared._space(parent, estimate + floor if parent.stat().st_dev == data.stat().st_dev else estimate)
    now = datetime.now(timezone.utc)
    point = parent / (now.strftime("%Y%m%dT%H%M%SZ-") + secrets.token_hex(6))
    with tempfile.TemporaryDirectory(dir=parent, prefix=".capture-") as tmp:
        stage = Path(tmp)
        (stage / "config").mkdir(mode=0o700)
        shutil.copy2(env, stage / "config/site.env")
        shutil.copytree(release, stage / "release", symlinks=True)
        if online:
            summary, files = _online(db, data, stage, run_app, uid, gid, floor)
        else:
            run_app(["storage", "verify"], None)
            if db.mode in ("r2", "mirror"):
                _pending(data, stage, run_app, uid, gid, restore=False)
            else:
                (stage / "pending").mkdir()
            summary = db.summary()
            db.dump(stage)
            db.verify_dump(stage)
            _files(db, data, stage)
            files = inventory(stage)
            db.staging(files)
            require(db.summary() == summary, "Source changed during capture")
        require(env.read_bytes() == (stage / "config/site.env").read_bytes(), "Configuration changed")
        common.save(stage / MANIFEST, {
            "format": FORMAT, "commit": release.name, "mode": db.mode, "created": now.isoformat(),
            "postgres": dict(summary, major=17, locale=locale, user=db.user, business=db.name),
            "files": files,
        })
        digest = hashlib.sha256((stage / MANIFEST).read_bytes()).hexdigest()
        (stage / "SHA256SUMS").write_text(f"{digest}  {MANIFEST}\n")
        verify(stage)
        if before_publish:
            before_publish(stage)
        stage.rename(point)
    return point


def verify(point):
    point = _private(point)
    files = inventory(point)
    digest = files.pop(MANIFEST)[1]
    files.pop("SHA256SUMS")
    require((point / "SHA256SUMS").read_text() == f"{digest}  {MANIFEST}\n", "Corrupt manifest")
    meta = json.loads((point / MANIFEST).read_text())
    require(meta["format"] == FORMAT and files == meta["files"], "Invalid recovery point")
    require(meta["mode"] in MODES and meta["postgres"]["major"] == 17, "Unsupported recovery format")
    for name in (*shared.LOCAL, "pending"):
        require(files[name] is None, "Missing storage directory")
    for name in ("site.dump", "site.list", "config/site.env", "release/native.json",
                 "release/nwuicu", "release/dist/release.json", "release/dist/index.html"):
        require(files[name][0] > 0, "Missing recovery file")
    if meta["mode"] == "r2":
        require(files["objects.json"][0] > 0, "Missing R2 inventory")
    frontend = json.loads((point / "release/dist/release.json").read_bytes())
    native = json.loads((point / "release/native.json").read_bytes())
    require(re.fullmatch("[0-9a-f]{40}", meta["commit"]) and
            frontend["commit"] == native["commit"] == meta["commit"] and
            native["nwuicu"] == files["release/nwuicu"][1] and
            native["frontend"] == files["release/dist/release.json"][1],
            "Unexpected application release")
    return meta


def verify_compose(point):
    """Normalize the verified single-host PG17 metadata without modifying its files."""
    meta = shared.verify(_private(point))
    source = meta["postgres"]
    require(source["major"] == 17 and set(source["databases"]) == {source["business"]},
            "Expected one PG17 business database")
    db = source["databases"][source["business"]]
    require(db["dump"] == "site.dump" and db["owner"] == source["user"]
            and set(db["tables"].splitlines()) == {"public." + t for t in source["rows"]},
            "Unexpected source database layout")
    # The previous format did not record locale. Verify the source separately
    # before handoff and only allow our supported destination cluster.
    meta["postgres"] = dict(rows=source["rows"], extensions=db["extensions"],
                            locale=[6, "en_US.utf8", "en_US.utf8", "c", None])
    return meta


def _restic(*args, **kwargs):
    return shared._restic(*args, stderr=subprocess.DEVNULL, **kwargs)


def _published(snapshot):
    require(re.fullmatch("[0-9a-f]{64}", snapshot), "Use a full, verified restic ID")
    (result,) = json.loads(_restic("snapshots", "--json", snapshot))
    require(result["id"] == snapshot and FORMAT in result["tags"], "Unverified restic point")


def push(point, full=False):
    point = _private(point)
    meta = verify(point)
    key = physical(os.environ["RESTIC_PASSWORD_FILE"])
    require(not key.is_relative_to(point), "Recovery key inside backup")
    repo = os.environ["RESTIC_REPOSITORY"].removeprefix("local:")
    if repo.startswith("/"):
        dest = Path(repo).resolve()
        require(not point.is_relative_to(dest) and not dest.is_relative_to(point),
                "Overlapping restic repository")
    batch = "native-" + secrets.token_hex(12)
    record = _restic("backup", "--json", "--tag", batch, ".", cwd=point)
    snapshot = json.loads(record.splitlines()[-1])["snapshot_id"]
    require(json.loads(_restic("dump", snapshot, "/" + MANIFEST)) == meta
            and verify(point) == meta, "Restic manifest mismatch")
    _restic("check", *(["--read-data"] if full else []))
    _restic("tag", "--add", FORMAT, snapshot)
    (result,) = json.loads(_restic("snapshots", "--json", "--tag", batch))
    _published(result["id"])
    return result["id"]


def fetch(snapshot, dest):
    _published(snapshot)
    dest = Path(dest)
    parent = _private(dest.parent)
    require(not dest.exists() and not dest.is_symlink(), "Destination must not exist")
    meta = json.loads(_restic("dump", snapshot, "/" + MANIFEST))
    require(meta["format"] == FORMAT, "Different backup format")
    shared._space(parent, sum(v[0] for v in meta["files"].values() if v))
    with tempfile.TemporaryDirectory(dir=parent, prefix=".fetch-") as folder:
        stage = Path(folder)
        _restic("restore", "--verify", snapshot, "--target", stage)
        require(verify(stage) == meta, "Restored manifest differs")
        stage.rename(dest)
    return dest


def restore(data, env_file, point, *, run_app, uid, gid, rehearsal=False, from_compose=False):
    data, point = physical(data), _private(point)
    meta = verify_compose(point) if from_compose else verify(point)
    expected, files = meta["postgres"], meta["files"]
    cfg = _environment(env_file)
    _check_paths(data, cfg, point)
    db = Database(cfg)
    require(meta["mode"] == db.mode, "Storage mode mismatch")
    private = any(name.startswith("pending/") for name in files)
    require(not rehearsal or (db.mode == "r2" and not private), "Unsafe read-only rehearsal")
    require(db.preflight(empty=True) == expected["locale"], "Database locale mismatch")
    shared.copy_mounts(data, point, files, uid, gid)
    db.load(point)
    require(db.summary() == {k: expected[k] for k in ("rows", "extensions")},
            "Restored table counts or extensions differ")
    db.staging(files)
    if db.mode == "r2":
        objects, local = db.catalog()
        require(objects == json.loads((point / "objects.json").read_bytes())
                and local == {k: v for k, v in files.items() if k.startswith("media/") and v},
                "Restored catalog mismatch")
    if rehearsal:
        run_app(["storage", "verify", "--verify-staging"], None)
    else:
        if private:
            _pending(data, point, run_app, uid, gid, restore=True)
        run_app(["storage", "prepare", "--manifest-stdin", "--verify-staging"], json.dumps(files).encode())
    return meta


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("verify").add_argument("point", type=Path)
    send = commands.add_parser("push")
    send.add_argument("point", type=Path)
    send.add_argument("--full", action="store_true")
    get = commands.add_parser("fetch")
    get.add_argument("snapshot")
    get.add_argument("dest", type=Path)
    args = parser.parse_args()
    require(os.geteuid() == 0, "Run as root")
    os.umask(0o077)
    if args.command == "verify":
        print(verify(args.point)["commit"])
    elif args.command == "push":
        print(push(args.point, args.full))
    else:
        print(fetch(args.snapshot, args.dest))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, TypeError, subprocess.CalledProcessError) as exc:
        raise SystemExit(f"Recovery operation failed ({type(exc).__name__})") from None
