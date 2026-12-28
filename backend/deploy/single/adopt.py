"""Adopt a trusted, offline business archive on a new single-host site."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

if __package__:
    from . import backup
else:
    import backup

pg = backup.pg
TAG = "nwuicu-adoption-v1"
MANIFEST = "adopt.json"
MODES = ("local", "mirror", "r2")
BUSINESS = {"user_user", "course_assessment_course", "common_uploadedfile", "common_resourceuploadrequest"}
# Keep this explicit and in the order printed by db::migrate. A pinned older
# release may emit any subset, but never an unknown or repeated step.
INDEX_STEP = b"[ ] resource index changes"
ADDITIVE = (
    b"[ ] download metrics", b"[ ] review search", b"[ ] submission receipts",
    b"[ ] upload edit receipts", b"[ ] course classification", b"[ ] course indexes", INDEX_STEP,
    b"[ ] frontend monitoring", b"[ ] frontend diagnostics", b"[ ] migration ledger",
)


def _migration_steps(plan):
    if plan == b"[ ] 001 adopt business tables":
        return []
    steps = plan.split(b"\n")
    pg.require(steps[0] == b"[X] 001" and steps[1:] == [s for s in ADDITIVE if s in steps[1:]],
               "Unsupported migration plan")
    return steps[1:]


def _inputs(source, mode):
    pg.require(mode in MODES, "Unknown storage mode")
    source = backup.private_dir(source)
    names = {p.name for p in source.iterdir()} - {MANIFEST}
    required = {"site.dump", *backup.LOCAL}
    allow = required if mode == "local" else required | {"pending"}
    pg.require(required <= names <= allow, "Unexpected or missing import paths")
    for root in names - {"site.dump"}:
        pg.require(pg.physical(source / root).is_dir(), "Physical directories required")
    dump = pg.physical(source / "site.dump")
    pg.require(dump.is_file(), "Expected a regular archive")
    with dump.open("rb") as stream:
        pg.require(stream.read(5) == b"PGDMP", "Expected a PostgreSQL custom archive")
    files = pg.inventory(source)
    files.pop(MANIFEST, None)
    return files


def manifest(source, dump_sha256, mode="local"):
    source = backup.private_dir(source)
    pg.require(not (source / MANIFEST).exists(), "Keep the previous manifest, use a fresh source")
    files = _inputs(source, mode)
    pg.require(files["site.dump"][1] == dump_sha256, "Archive SHA-256 mismatch")
    record = source / MANIFEST
    pg.save(record, {"format": TAG, "mode": mode, "files": files})
    return hashlib.sha256(record.read_bytes()).hexdigest()


def verify(source, manifest_sha256, *, mode=None):
    source = backup.private_dir(source)
    record = pg.physical(source / MANIFEST)
    pg.require(record.is_file(), "Expected a regular manifest")
    raw = record.read_bytes()
    pg.require(hashlib.sha256(raw).hexdigest() == manifest_sha256, "Manifest SHA-256 mismatch")
    meta = json.loads(raw)
    pg.require(meta["format"] == TAG and (mode is None or meta["mode"] == mode), "Wrong format or mode")
    pg.require(meta["files"] == _inputs(source, meta["mode"]), "Frozen source changed")
    return meta


def _catalog(catalog):
    # pg_restore -L reads numeric dump IDs. Pass only digits and delimiters
    # to a separate descriptor, keeping stdin available for the archive.
    keep, removed, tables, data = [], [], set(), set()
    for line in catalog.decode().splitlines():
        if not line or line.startswith(";"):
            continue
        m = re.fullmatch(r"(\d+); \d+ \d+ (.+)", line)
        pg.require(m, "Unsupported PostgreSQL catalog")
        ident, entry = m.groups()
        if re.fullmatch(r"(?:EXTENSION - zhparser|COMMENT - EXTENSION zhparser|"
                        r"TEXT SEARCH CONFIGURATION public chinese_zh(?: \S+)?) *", entry):
            removed.append(ident)
            continue
        table = re.fullmatch(r"TABLE( DATA)? public (\w+) .*", entry)
        if table:
            (data if table[1] else tables).add(table[2])
        keep.append(ident + ";")
    pg.require(BUSINESS <= (tables & data), "Expected a complete business archive")
    print(f"catalog kept={len(keep)} skipped_zhparser={len(removed)}", flush=True)
    return "\n".join(keep)


def _import(db, user, name, dump, expected):
    with dump.open("rb") as source:
        ids = _catalog(pg.docker(db, "pg_restore", "--list", stdin=source))
        source.seek(0)
        pg.docker(db, "pg_restore", "--exit-on-error", "--file=/dev/null", stdin=source)
        source.seek(0)
        pg.require(hashlib.file_digest(source, "sha256").hexdigest() == expected, "Archive changed")
        source.seek(0)
        # No archive data or maintenance files are written to the DB volume.
        pg.docker(db, "sh", "-ec", """pg_restore -U "$1" -d "$2" --exit-on-error --single-transaction \
--no-owner --no-acl --use-list=/dev/fd/3 3<<IDS
$3
IDS
""", "adopt", user, name, ids, stdin=source)


def _projection(db, user, name, *, seed_revision=False):
    # Preserve all original columns except the three search tables' derived
    # fields. PostgreSQL sorts row hashes with work_mem and may spill to disk.
    tables = json.loads(pg.sql(db, user, """
        SELECT json_object_agg(table_name, cols) FROM (
            SELECT table_name, json_agg(column_name ORDER BY ordinal_position) cols
            FROM information_schema.columns
            WHERE table_schema='public' AND table_name IN (
                SELECT tablename FROM pg_tables WHERE schemaname='public'
            ) GROUP BY table_name
        ) t""", name))
    sequences = pg.sql(db, user, "SELECT sequencename FROM pg_sequences WHERE schemaname='public' "
                                 "ORDER BY sequencename", name).splitlines()
    statements = []
    for table, columns in sorted(tables.items()):
        if table == "resource_index_revision" and seed_revision:
            # No original row to hash. Check the newly inserted singleton
            # separately, without skipping any pre-existing revision.
            continue
        if table in {"course_assessment_teacher", "course_assessment_course", "course_assessment_review"}:
            columns = [col for col in columns if col not in {"search_vector", "pinyin"}]
        if table == "course_assessment_review":
            columns = [col for col in columns if col not in {"visible_text", "search_indexed_at", "search_layout_at"}]
        # Optional extensions may add rows to an existing ledger. Include
        # every original row in both hashes, including its recorded time.
        where = ""
        if table == "nwu_rust_migrations":
            versions = pg.sql(db, user, "SELECT version FROM public.nwu_rust_migrations ORDER BY version",
                              name).splitlines()
            pg.require(versions and all(re.fullmatch(r"[0-9]+", v) for v in versions),
                       "Invalid migration history")
            where = f" WHERE version IN ({','.join(versions)})"
        fields = ",".join('"' + pg.identifier(col) + '"' for col in columns)
        statements.append(f"""SELECT '{pg.identifier(table)}';
            SELECT encode(sha256(convert_to(row_to_json(r)::text,'UTF8')), 'hex')
            FROM (SELECT {fields} FROM public."{table}"{where}) r ORDER BY 1;""")
    for sequence in sequences:
        statements.append(f"""SELECT '{pg.identifier(sequence)}',last_value,is_called FROM public."{sequence}";""")
    print(f"original tables={len(tables)} sequences={len(sequences)}", flush=True)
    return "\n".join(statements).encode()


def _digest(db, user, name, projection):
    # Only hashes, sequence states and relation names leave PostgreSQL.
    with tempfile.TemporaryFile() as out:
        pg.docker(db, "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-U", user, "-d", name,
                  input=projection, stdout=out)
        out.seek(0)
        return hashlib.file_digest(out, "sha256").digest()


def restore(db_container, data_root, source, manifest_sha256, *, mode, run_app, uid=10001, gid=10001):
    source, data = backup.private_dir(source), pg.physical(data_root)
    meta = verify(source, manifest_sha256, mode=mode)
    files = meta["files"]
    user, name = backup.empty_database(db_container, 17)
    backup.copy_mounts(data, source, files, uid, gid)
    for root in backup.LOCAL:
        saved = {key.removeprefix(root + "/"): val for key, val in files.items() if key.startswith(root + "/")}
        pg.require(saved == pg.inventory(data / root), "Target file mismatch")
    _import(db_container, user, name, source / "site.dump", files["site.dump"][1])
    steps = _migration_steps(run_app(["migrate", "--plan"], None).strip())
    # Older Rust databases only created this singleton on the first file edit.
    seed_revision = INDEX_STEP in steps and pg.sql(
        db_container, user, "SELECT NOT EXISTS (SELECT FROM public.resource_index_revision)", name) == "t"
    projection = _projection(db_container, user, name, seed_revision=seed_revision)
    before = _digest(db_container, user, name, projection)
    run_app(["migrate"], None)
    run_app(["migrate", "--check"], None)
    run_app(["reindex"], None)
    if seed_revision:
        pg.require(pg.sql(db_container, user, """
            SELECT count(*)=1 AND bool_and(id IS TRUE AND revision IS NOT NULL AND directory_revision IS NOT NULL)
            FROM public.resource_index_revision""", name) == "t", "Invalid seeded resource revision")
    pg.require(before == _digest(db_container, user, name, projection), "Original data or sequence mismatch")
    print("original columns and sequences matched", flush=True)
    receipt = run_app(["recount-reviews"], None).strip()
    pg.require(re.fullmatch(rb"course_review_counts_updated=[0-9]+", receipt),
               "Missing or invalid review count receipt")
    print(receipt.decode("ascii"), flush=True)
    pg.sql(db_container, user, "ANALYZE", name)
    if "pending" in files:
        backup._private(data, source, uid, gid, run_app, restore=True)
    backup.prepare_storage(mode, run_app, files, initial_import=True,
                           restored_sql=lambda query: pg.sql(db_container, user, query, name))
    run_app(["check"], None)
    return meta


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    create = commands.add_parser("manifest")
    create.add_argument("source", type=Path)
    create.add_argument("--dump-sha256", required=True)
    create.add_argument("--mode", choices=MODES, default="local")
    check = commands.add_parser("verify")
    check.add_argument("source", type=Path)
    check.add_argument("manifest_sha256")
    args = parser.parse_args()
    os.umask(0o077)
    if args.action == "manifest":
        print(manifest(args.source, args.dump_sha256, args.mode))
    else:
        print(verify(args.source, args.manifest_sha256)["mode"])


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as exc:
        sys.exit(f"Adoption failed: {exc}")
