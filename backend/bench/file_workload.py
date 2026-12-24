"""Loopback-only file transfer and publication benchmarks for the synthetic fixture."""

import base64
import hashlib
import http.client
import json
import secrets
import statistics
import tempfile
import threading
import time
import uuid
from http.cookies import SimpleCookie
from pathlib import Path
from urllib.parse import urlsplit

MIB = 1 << 20
SIZE = 8 * MIB
START = MIB + 127
PART = 2 * MIB
N = 3
TARGET = "/submission"
FIXTURE = """
    current_database() IN ('nwuicu_test','go_fixture','rust_fixture') AND
    id=1 AND username='synthetic' AND email='fixture@example.org' AND
    NOT is_superuser AND NOT is_staff AND is_active AND
    (SELECT count(*) FROM user_user)=1
"""


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


class Browser:
    """Send the same host and proxy headers as an HTTPS-terminating test gateway."""

    def __init__(self, port):
        self.port = int(port)
        require(0 < self.port <= 65535, "invalid benchmark port")
        self.jar = {}

    def request(self, route, status=200, data=None, content_type=None, partial=False):
        parsed = urlsplit(route)
        require(
            not parsed.scheme and not parsed.netloc and parsed.path.startswith("/api/"),
            "expected a local API response URL",
        )
        headers = {
            "Host": "localhost",
            "Origin": "https://localhost",
            "X-Forwarded-Proto": "https",
            "User-Agent": "nwuicu-benchmark",
            "Cookie": "; ".join(f"{k}={v}" for k, v in self.jar.items()),
            "Connection": "close",
        }
        if data is not None:
            headers["X-CSRFToken"] = self.jar["csrftoken"]
            headers["Content-Type"] = content_type or "application/json"
            if content_type is None:
                data = json.dumps(data).encode()
        if partial:
            headers["Range"] = f"bytes={START}-{START + PART - 1}"
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=60)
        try:
            conn.request("GET" if data is None else "POST", route, data, headers)
            with conn.getresponse() as response:
                require(
                    response.status == status,
                    f"{parsed.path} returned {response.status}",
                )
                for cookie in response.headers.get_all("Set-Cookie", []):
                    for key, item in SimpleCookie(cookie).items():
                        self.jar[key] = item.value
                if parsed.path == "/api/resources/file/":
                    length = PART if partial else SIZE
                    if partial:
                        expected = f"bytes {START}-{START + PART - 1}/{SIZE}"
                        require(
                            response.getheader("Content-Range") == expected,
                            "unexpected Content-Range",
                        )
                    body = response.read(length + 1)
                    require(len(body) == length, "download length mismatch")
                    return body
                return json.loads(response.read(1 << 20))["contents"]
        finally:
            conn.close()

    def login(self, db):
        password = secrets.token_urlsafe(16)
        salt = secrets.token_hex(12)
        digest = hashlib.pbkdf2_hmac(
            "sha256", password.encode(), salt.encode(), 1_000_000
        )
        verifier = "$".join(
            ("pbkdf2_sha256", "1000000", salt, base64.b64encode(digest).decode())
        )
        changed = db(
            f"UPDATE user_user SET password='{verifier}' WHERE {FIXTURE} AND password='!' RETURNING id;"
        )
        require(changed == "1", "requires a disposable, unmodified synthetic fixture")
        try:
            self.request("/api/user/csrf/")
            self.request(
                "/api/user/login/", data={"username": "synthetic", "password": password}
            )
            require(
                self.jar.get("sessionid") and self.jar.get("csrftoken"),
                "login did not issue cookies",
            )
        except BaseException:
            db(f"UPDATE user_user SET password='!' WHERE {FIXTURE};")
            raise


def multipart(index, content):
    boundary = uuid.uuid4().hex
    name = f"notes-{index}.pdf"
    header = (
        f'--{boundary}\r\nContent-Disposition: form-data; name="target_path"\r\n\r\n{TARGET}\r\n'
        f'--{boundary}\r\nContent-Disposition: form-data; name="client_request_id"\r\n\r\n{uuid.uuid4()}\r\n'
        f'--{boundary}\r\nContent-Disposition: form-data; name="files"; filename="{name}"\r\n'
        "Content-Type: application/pdf\r\n\r\n"
    )
    body = b"".join((header.encode(), content, f"\r\n--{boundary}--\r\n".encode()))
    return body, "multipart/form-data; boundary=" + boundary


def sample(usage, cpu, calls, byte_count=0):
    """Time HTTP calls only. Hash/compare and fixture generation run outside them."""
    samples = [usage()]
    stopped = threading.Event()

    def poll():
        while not stopped.wait(0.002):
            samples.append(usage())

    thread = threading.Thread(target=poll, daemon=True)
    thread.start()
    results, times = [], []
    initial = cpu()
    try:
        for call in calls:
            before = time.perf_counter()
            value = call()
            times.append(time.perf_counter() - before)
            results.append(value)
            samples.append(usage())
    finally:
        stopped.set()
        thread.join()
    stats = {
        "durations_s": times,
        "median_ms": statistics.median(times) * 1000,
        "cpu_s": cpu() - initial,
        "start_mib": samples[0],
        "peak_mib": max(samples),
        "mean_mib": statistics.mean(samples),
        "samples": len(samples),
    }
    if byte_count:
        stats["bytes"] = byte_count * len(times)
        stats["mib_s"] = stats["bytes"] / MIB / sum(times)
    return stats, results


def transfers(browser, fixture_dir, db, usage, cpu):
    # Each upload differs to prevent accidental storage deduplication. Read from
    # an independent fixture to isolate download time from worker throughput.
    files = [hashlib.shake_256(f"bench-{i}".encode()).digest(SIZE) for i in range(N)]
    forms = [multipart(i, content) for i, content in enumerate(files)]
    stats = {}
    with tempfile.NamedTemporaryFile(dir=fixture_dir, suffix=".pdf") as f:
        f.write(files[0])
        f.flush()
        local = Path(f.name)
        local.chmod(0o644)
        path = "/" + local.name
        stats["upload"], uploaded = sample(
            usage,
            cpu,
            [
                lambda form=form: browser.request("/api/upload/request/", 201, *form)
                for form in forms
            ],
            SIZE,
        )
        ids = [int(v["upload_request"]["id"]) for v in uploaded]
        require(len(set(ids)) == N and min(ids) > 0, "duplicate submission IDs")
        verified = db(f"""
            SELECT count(*) FROM common_resourceuploadrequest r
            JOIN common_resourceuploadfile f ON f.upload_request_id=r.id
            WHERE r.id IN ({",".join(map(str, ids))}) AND r.total_size={SIZE}
            AND f.size={SIZE} AND r.status='pending' AND r.uploaded_by_id=1;
        """)
        require(verified == str(N), "upload did not persist as pending")
        stats["authorize"], granted = sample(
            usage,
            cpu,
            [
                lambda: browser.request(
                    "/api/resources/file/authorize/", data={"path": path}
                )
                for _ in range(N)
            ],
        )
        urls = [v["url"] for v in granted]
        for key, partial, expected in (
            ("download", False, files[0]),
            ("range", True, files[0][START : START + PART]),
        ):
            stats[key], bodies = sample(
                usage,
                cpu,
                [
                    lambda u=u, partial=partial: browser.request(
                        u, 206 if partial else 200, partial=partial
                    )
                    for u in urls
                ],
                len(expected),
            )
            digest = hashlib.sha256(expected).digest()
            require(
                all(hashlib.sha256(b).digest() == digest for b in bodies),
                f"{key} SHA-256 mismatch",
            )
            stats[key]["sha256_ok"] = True
            del bodies
    return stats, dict(zip(ids, (hashlib.sha256(v).hexdigest() for v in files)))


def publish(checksums, db, start_worker, published_dir, usage, cpu):
    """One fresh worker, three synthetic publications, one abandoned claim.

    Record server timestamps at staging cleanup: Docker/psql polling would skew
    timings, and SQL now() is the transaction *start* in the atomic workers.
    All outbox deliveries are deferred on this disposable fixture.
    """
    folder = Path(published_dir) / TARGET.lstrip("/")
    folder.mkdir(exist_ok=True)
    folder.chmod(0o777)
    require(not any(folder.iterdir()), "worker output directory must be empty")
    ids = ",".join(map(str, checksums))
    stale = max(checksums)
    db(f"""
        BEGIN;
        DO $$ BEGIN
          IF NOT EXISTS (SELECT FROM user_user WHERE {FIXTURE})
             OR EXISTS (SELECT FROM common_resourcepublishjob)
             OR EXISTS (SELECT FROM common_resourceuploadrequest WHERE id NOT IN ({ids}))
          THEN RAISE EXCEPTION 'worker benchmark requires a fresh disposable fixture'; END IF;
        END $$;
        CREATE UNLOGGED TABLE bench_clocks(id integer PRIMARY KEY, finished timestamptz DEFAULT clock_timestamp());
        CREATE FUNCTION bench_done() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            INSERT INTO bench_clocks(id) VALUES (NEW.id);
            RETURN NEW;
        END $$;
        CREATE TRIGGER bench_cleanup AFTER UPDATE ON common_resourceuploadrequest
            FOR EACH ROW WHEN (OLD.files_deleted_at IS NULL AND NEW.files_deleted_at IS NOT NULL
              AND NEW.status='approved') EXECUTE FUNCTION bench_done();
        CREATE FUNCTION bench_defer() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            NEW.available_at := now()+interval '1 day';
            RETURN NEW;
        END $$;
        CREATE TRIGGER bench_offline BEFORE INSERT ON common_resourcenotificationoutbox
            FOR EACH ROW EXECUTE FUNCTION bench_defer();
        UPDATE common_resourcenotificationoutbox SET available_at=now()+interval '1 day';
        UPDATE common_resourceuploadrequest SET status='publishing',reviewed_at=now()
            WHERE id IN ({ids}) AND status='pending';
        INSERT INTO common_resourcepublishjob(upload_request_id,revision,target_path,status,
            attempts,available_at,locked_at,last_error,created_at,updated_at)
          SELECT id,revision,target_path,CASE WHEN id={stale} THEN 'processing' ELSE 'pending' END,
            0,now(),CASE WHEN id={stale} THEN now()-interval '20 minutes' END,'',now(),now()
            FROM common_resourceuploadrequest WHERE id IN ({ids}) ORDER BY id;
        INSERT INTO bench_clocks(id) VALUES(0);
        COMMIT;
    """)

    def wait_for_cleanup():
        start_worker()
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            result = db("""
                -- Django changes all abandoned claims to retry before selecting
                -- the first job. With zero attempts that is recovery, not failure.
                SELECT count(*) FILTER (WHERE status='failed' OR status='retry' AND attempts>0),
                  (SELECT count(*) FROM bench_clocks WHERE id<>0)
                FROM common_resourcepublishjob;
            """)
            errors, done = map(int, result.split("|"))
            if errors:
                category = db("""
                    SELECT CASE
                       WHEN last_error LIKE '%Permission denied%' THEN 'permissions'
                       WHEN last_error LIKE '%Read-only%' THEN 'read-only storage'
                       WHEN last_error LIKE '%No such file or directory%' THEN 'missing file'
                       WHEN last_error LIKE '%不存在%' THEN 'missing reference'
                       WHEN last_error LIKE '%已存在%' THEN 'duplicate file'
                       WHEN last_error LIKE '%校验%' THEN 'integrity check'
                       WHEN last_error LIKE '%缓存%' THEN 'directory cache'
                       WHEN last_error LIKE '%目标%' THEN 'target directory'
                       WHEN last_error LIKE '%未配置%' THEN 'configuration'
                       ELSE 'publication'
                    END FROM common_resourcepublishjob WHERE status='failed' OR status='retry' AND attempts>0 LIMIT 1
                """)
                raise RuntimeError(
                    f"publication worker failed or scheduled a retry ({category})"
                )
            if done == N:
                return
            time.sleep(0.02)
        raise TimeoutError("publication worker did not finish in time")

    samples, _ = sample(usage, cpu, [wait_for_cleanup])
    rows = db("""
        SELECT j.upload_request_id,f.content_hash,
               extract(epoch FROM c.finished - base.finished)
        FROM common_resourcepublishjob j
        JOIN bench_clocks c ON c.id=j.upload_request_id CROSS JOIN bench_clocks base
        JOIN common_resourceuploadfile f ON f.upload_request_id=j.upload_request_id
        WHERE base.id=0 AND j.status='succeeded' AND f.published_path<>'' AND f.published_at IS NOT NULL
        ORDER BY c.finished;
    """)
    timings = {}
    for row in rows.splitlines():
        key, digest, elapsed = row.split("|")
        require(
            digest == checksums[int(key)],
            "published file hash did not match submission",
        )
        timings[int(key)] = float(elapsed)
    require(checksums.keys() == timings.keys(), "missing publication receipts")
    readable = 0
    for index, digest in enumerate(checksums.values()):
        path = folder / f"notes-{index}.pdf"
        require(path.stat().st_size == SIZE, "published length mismatch")
        try:
            require(
                hashlib.sha256(path.read_bytes()).hexdigest() == digest,
                "published disk digest mismatch",
            )
            readable += 1
        except PermissionError:
            # A rootless harness may only have stat access to the worker's 0640 files.
            pass
    total = max(timings.values())
    return {
        "cpu_s": samples["cpu_s"],
        "start_mib": samples["start_mib"],
        "peak_mib": samples["peak_mib"],
        "samples": samples["samples"],
        "jobs": N,
        "queue_to_cleanup_s": sorted(timings.values()),
        "abandoned_claim_recovered_s": timings[stale],
        "bytes": N * SIZE,
        "mib_s": (N * SIZE) / MIB / total,
        "metadata_sha256_ok": True,
        "disk_sha256_checked": readable,
    }


def measure(
    port, fixture_dir, db, usage, cpu, *, start_worker=None, published_dir=None
):
    """Measure local multipart upload and authenticated transfer with fresh TCP connections."""
    client = Browser(port)
    client.login(db)
    try:
        report, checksums = transfers(client, fixture_dir, db, usage, cpu)
        if start_worker is not None:
            require(
                published_dir is not None,
                "worker benchmark requires an isolated output directory",
            )
            report["worker"] = publish(
                checksums, db, start_worker, published_dir, usage, cpu
            )
        client.request("/api/user/logout/", data={})
        return report
    finally:
        db(f"UPDATE user_user SET password='!' WHERE {FIXTURE};")
