#!/usr/bin/env python3
"""Create a fresh, site-specific Debian PostgreSQL 17 cluster. No in-place updates."""

import argparse
import os
from pathlib import Path
import re
import socket
import stat
import subprocess
import sys


PG = Path("/usr/lib/postgresql/17/bin")
SOCKET_DIR = "/var/run/postgresql"
SETTINGS = """\
listen_addresses = '127.0.0.1'
password_encryption = 'scram-sha-256'
shared_buffers = '48MB'
work_mem = '2MB'
max_connections = 40
maintenance_work_mem = '32MB'
max_parallel_workers_per_gather = 0
max_wal_size = '256MB'
min_wal_size = '64MB'
"""


def require(ok, message):
    if not ok:
        raise ValueError(message)


def parse_env(text):
    db = {}
    required = {"DB_HOST", "DB_PORT", "DB_NAME", "DB_USER", "DB_PASSWORD"}
    for line in text.splitlines():
        key, sep, value = line.partition("=")
        if key.strip() in required:
            require(sep and key not in db and key in required, "invalid or duplicate DB key")
            db[key] = value
    require(required == db.keys(), "missing DB settings")
    require(db["DB_HOST"] == "127.0.0.1", "only IPv4 loopback is supported")
    port = db["DB_PORT"]
    require(re.fullmatch("[1-9][0-9]{4}", port) and int(port) <= 65535, "use port 10000-65535")
    for name in (db["DB_USER"], db["DB_NAME"]):
        require(re.fullmatch("[a-z][a-z0-9_]{0,62}", name) and not name.startswith("pg_")
                and name not in {"postgres", "template0", "template1", "public", "all", "none",
                                 "replication", "samerole", "samegroup", "sameuser"},
                "invalid or reserved database or role name")
    require(re.fullmatch("[0-9a-fA-F]{32,128}", db["DB_PASSWORD"]), "use a random hex DB password")
    return db


def run(*args, secret=None):
    # psql reads passwords from stdin only, including for \password. Never
    # include the password in SQL, argv, environment, exceptions or stderr.
    p = subprocess.run(args, input=secret or "", capture_output=True, text=True,
                       cwd="/", start_new_session=True, timeout=180,
                       env={"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C.UTF-8",
                            "PGCONNECT_TIMEOUT": "5", "PGSSLMODE": "disable"})
    if p.returncode:
        if not secret:
            print(p.stderr.strip()[:1500], file=sys.stderr)
        raise RuntimeError(f"{args[0]} failed ({p.returncode})")
    return p.stdout.strip()


def require_unused(cluster, port, listing):
    for line in listing.splitlines():
        cols = line.split()
        require(len(cols) >= 4 and cols[1] != cluster and cols[2] != port,
                "cluster name or port already registered")
    require(not os.path.lexists(f"{SOCKET_DIR}/.s.PGSQL.{port}"), "database socket already exists")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", int(port)))


def provision(cluster, db):
    port, user, name = db["DB_PORT"], db["DB_USER"], db["DB_NAME"]
    unit = f"postgresql@17-{cluster}.service"
    config = Path("/etc/postgresql/17") / cluster
    data = Path("/var/lib/postgresql/17") / cluster
    limits = Path("/etc/systemd/system") / (unit + ".d")
    for path in (config, data, limits, limits.with_suffix(""),
                 Path(f"/var/log/postgresql/postgresql-17-{cluster}.log")):
        require(not os.path.lexists(path), f"already exists: {path}")
    require((PG / "postgres").is_file(), "install postgresql-17 first")
    require("en_US.utf8" in run("locale", "-a").splitlines(), "generate en_US.UTF-8 first")
    require_unused(cluster, port, run("pg_lsclusters", "--no-header"))
    run("pg_createcluster", "--start-conf=manual", "--locale=en_US.utf8", "--encoding=UTF8",
        "--port", port, "--datadir", data, "--socketdir", SOCKET_DIR, "17", cluster, "--",
        "--auth-local=peer", "--auth-host=scram-sha-256")
    # Never modify files through links. A failure leaves the new cluster
    # available for inspection, with no automatic wipe or retry in place.
    def write(filename, content, append=False):
        path = config / filename
        st = path.lstat()
        require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1, "unexpected PostgreSQL config file")
        flags = os.O_WRONLY | os.O_NOFOLLOW | (os.O_APPEND if append else os.O_TRUNC)
        with os.fdopen(os.open(path, flags), "w") as f:
            f.write(content)

    write("postgresql.conf", "\n" + SETTINGS, append=True)
    write("pg_hba.conf", f'local all postgres peer\nhost "{name}" "{user}" 127.0.0.1/32 scram-sha-256\n')
    limits.mkdir(mode=0o755)
    # The installer's private umask must not make public systemd unit
    # settings unreadable to management tools. No credentials live here.
    limits.chmod(0o755)
    limit_file = limits / "memory.conf"
    limit_file.write_text("[Service]\nMemoryMax=210M\nMemorySwapMax=0\n")
    limit_file.chmod(0o644)
    run("systemctl", "daemon-reload")
    run("systemctl", "start", unit)
    run("systemctl", "is-active", unit)
    for prop, value in (("MemoryMax", str(210 << 20)), ("MemorySwapMax", "0")):
        require(run("systemctl", "show", "--value", "-p", prop, unit) == value,
                f"systemd {prop} mismatch")

    def dba(sql, database="template1", secret=None):
        return run("runuser", "-u", "postgres", "--", PG / "psql", "-XqAtw",
                   "-h", SOCKET_DIR, "-p", port, "-U", "postgres", "-d", database,
                   "-v", "ON_ERROR_STOP=1", "-c", sql, secret=secret)

    identity = dba("SELECT current_setting('data_directory'), current_setting('config_file'), "
                   "current_setting('listen_addresses'), current_setting('port'), "
                   "current_setting('server_version_num')::int / 10000")
    require(identity == f"{data}|{config}/postgresql.conf|127.0.0.1|{port}|17", "wrong cluster")
    dba(f'CREATE ROLE "{user}" LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS')
    pw = db["DB_PASSWORD"] + "\n"
    dba(r"\password " + user, secret=pw * 2)
    dba(f'CREATE DATABASE "{name}" OWNER "{user}" TEMPLATE template0')
    dba(f'REVOKE ALL ON DATABASE "{name}" FROM PUBLIC')
    dba("CREATE EXTENSION pg_trgm WITH SCHEMA public", name)
    observed = run("runuser", "-u", "postgres", "--", PG / "psql", "-XqAtW",
                   "-h", "127.0.0.1", "-p", port, "-U", user, "-d", name, "-v", "ON_ERROR_STOP=1",
                   "-c", "SELECT current_database(), current_user, datcollate, datctype, "
                   "pg_encoding_to_char(encoding), similarity('test','test') FROM pg_database "
                   "WHERE datname=current_database()", secret=pw)
    require(observed == f"{name}|{user}|en_US.utf8|en_US.utf8|UTF8|1", "application connection mismatch")
    write("start.conf", "auto\n")
    run("systemctl", "daemon-reload")
    print(f"{unit} ready on 127.0.0.1:{port}, database={name}, role={user}, UTF8, pg_trgm")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("operation", choices=["create"])
    p.add_argument("--site", required=True)
    p.add_argument("--env", required=True, type=Path)
    args = p.parse_args()
    require(re.fullmatch("[a-z][a-z0-9]{0,15}", args.site), "invalid site")
    require(os.geteuid() == 0, "run as root")
    st = args.env.lstat()
    require(stat.S_ISREG(st.st_mode) and st.st_uid == 0 and not st.st_mode & 0o077,
            "use a root-owned private environment file")
    provision("nwu" + args.site, parse_env(args.env.read_text(encoding="utf-8")))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, RuntimeError, subprocess.TimeoutExpired) as exc:
        raise SystemExit(f"Database provisioning stopped: {exc}") from None
