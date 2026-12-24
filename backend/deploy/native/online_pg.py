"""Keep a PostgreSQL 17 MVCC snapshot alive for pg_dump and read-only checks."""

from contextlib import contextmanager
import os
import re
import selectors
import subprocess
import time


PSQL = "/usr/lib/postgresql/17/bin/psql"
READY_TIMEOUT = 12
EXIT_TIMEOUT = 5
BEGIN = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;"
TOKEN = re.compile(r"[0-9A-F]{8}-[0-9A-F]{8}-[1-9][0-9]{0,9}")


def sql_at(snapshot, query):
    """Run a trusted SELECT on the same snapshot as pg_dump --snapshot."""
    if not isinstance(snapshot, str) or not TOKEN.fullmatch(snapshot):
        raise ValueError("Invalid PostgreSQL snapshot ID")
    return f"{BEGIN}\nSET TRANSACTION SNAPSHOT '{snapshot}';\n{query}\n; COMMIT;"


def _send(proc, command):
    data = (command + "\n").encode("ascii")
    try:
        if proc.stdin.write(data) == len(data):
            return
    except BrokenPipeError:
        pass
    raise RuntimeError("Snapshot exporter disconnected")


def _receive(proc):
    # A buffered readline could block indefinitely on a partial response.
    deadline = time.monotonic() + READY_TIMEOUT
    data = bytearray()
    with selectors.DefaultSelector() as selector:
        selector.register(proc.stdout, selectors.EVENT_READ)
        while len(data) < 32:
            if not selector.select(deadline - time.monotonic()):
                raise RuntimeError("Timeout acquiring PostgreSQL snapshot")
            chunk = os.read(proc.stdout.fileno(), 32 - len(data))
            if not chunk:
                break
            data.extend(chunk)
            if b"\n" in data:
                if data.endswith(b"\n") and data.isascii():
                    token = data[:-1].decode("ascii")
                    if TOKEN.fullmatch(token):
                        return token
                break
    raise RuntimeError("Failed to acquire PostgreSQL snapshot")


@contextmanager
def exported(env):
    """Yield an ID while its exporting transaction is open. Pass only DB settings."""
    proc = subprocess.Popen(
        [PSQL, "-XqAtw", "-v", "ON_ERROR_STOP=1"], env=env, bufsize=0,
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    )
    try:
        # stdin stays open across the yield. Even an abrupt parent exit closes
        # its sole writer, so psql sees EOF and disconnects. Bound server-side
        # retention too, in case the supervisor hangs while processing files.
        _send(proc, f"{BEGIN} SET LOCAL idle_in_transaction_session_timeout='30min'; "
                    "SELECT pg_export_snapshot();")
        yield _receive(proc)
        _send(proc, "COMMIT;")
        proc.stdin.close()
        try:
            result = proc.wait(timeout=EXIT_TIMEOUT)
        except subprocess.TimeoutExpired:
            raise RuntimeError("Timeout closing PostgreSQL snapshot") from None
        if result:
            raise RuntimeError("Snapshot exporter failed")
    finally:
        proc.stdin.close()
        proc.stdout.close()
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=EXIT_TIMEOUT)
