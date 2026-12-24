#!/usr/bin/env python3
"""Compare versions using the same isolated database, files, test network and HTTP harness."""

import json
import os
import subprocess as sp
import tempfile
import time
import urllib.request as url
import uuid
from pathlib import Path

here = Path(__file__).resolve().parent
root = here.parent
os.chdir(root)
project = "nwuicu-test-" + str(uuid.uuid4())
record = Path(os.environ["RESULTS"]).resolve() / project
record.mkdir(parents=True)
print("RUN", project, flush=True)


def run(*args, **kw):
    return sp.run(args, check=True, text=True, stdout=sp.PIPE, **kw).stdout.strip()


def development():
    return run(
        "docker",
        "ps",
        "-a",
        "--filter",
        "label=com.docker.compose.project=nwuicu",
        "--format",
        "{{.ID}} {{.Names}} {{.State}}",
    )


before = development()
print("开发栈前", before or "none", flush=True)
old = os.environ.get("BASELINE_IMAGE")
new = os.environ.get("GO_IMAGE")
rust = os.environ.get("RUST_IMAGE")
if not (rust or old) or (new and not old):
    raise RuntimeError(
        "Select either RUST_IMAGE alone, or BASELINE_IMAGE and candidate images"
    )
out = {}
pc = os.environ["HTTPBENCH"]
env = os.environ.copy()
for name in (
    "DB_NAME",
    "DB_USER",
    "DB_PASSWORD",
    "DB_HOST",
    "DB_PORT",
    "COMPOSE_PROJECT_NAME",
    "COMPOSE_FILE",
    "COMPOSE_ENV_FILES",
    "POSTGRES_IMAGE",
):
    env.pop(name, None)
env["ENV_FILE"] = ".env.test"
with tempfile.TemporaryDirectory(prefix=project) as td:
    t = Path(td)
    t.chmod(0o755)
    database = "nwuicu_test"

    def layout(label):
        fixtures = t / f"files-{label}"
        fixtures.mkdir(mode=0o755)
        for i in range(100):
            (fixtures / f"资料{i + 1}.txt").write_bytes(b"x" * 1024)
        published = t / f"published-{label}"
        published.mkdir()
        published.chmod(0o1777)
        return fixtures, published

    fixtures, published = layout("baseline")
    config = t / "isolated.yaml"

    def select(image):
        config.write_text(f'''services:
  db:
    image: {"abcfy2/zhparser:17" if old else "postgres:17"}
    command: ["postgres", "-c", "shared_preload_libraries=pg_stat_statements"]
    ports: !reset []
  test:
    image: "{image}"
    pull_policy: never
    restart: "no"
    volumes: !override ["{fixtures}:/resource-storage:ro","{published}:/workload-published:rw"]
    environment:
      DB_NAME: {database}
      DEBUG: "False"
      SECURE_SSL_REDIRECT: "True"
      TRUST_X_FORWARDED_PROTO: "True"
      FRONTEND_URL: https://localhost
      SITE_ORIGIN: https://localhost
      ALLOWED_HOSTS: localhost,127.0.0.1
      RESOURCE_STORAGE_ROOT: /resource-storage
      RESOURCE_DIRECTORY_CACHE_FILE: /app/data/resource_directories.json
      TELEGRAM_BOT_API_TOKEN: ""
      TELEGRAM_CHAT_ID: ""
      SEARCH_RATE_LIMIT_ENABLED: "True"
      EMAIL_HOST: ""
      {"DJANGO_SETTINGS_MODULE: settings.settings" if image == old else ""}
''')

    dc = [
        "docker",
        "compose",
        "--env-file",
        ".env.test",
        "-p",
        project,
        "-f",
        "docker-compose.yaml",
        "-f",
        "docker-compose.test.yaml",
        "-f",
        str(config),
    ]

    def compose(*args, **kw):
        return run(*dc, *args, env=env, **kw)

    def once(*args):
        return compose(
            "run", "--no-deps", "--pull", "never", "-T", "--rm", "test", *args
        )

    def db(sql):
        return compose(
            "exec",
            "-T",
            "db",
            "psql",
            "-X",
            "-q",
            "-U",
            "nwuicu_test",
            "-d",
            database,
            "-v",
            "ON_ERROR_STOP=1",
            "-At",
            input=sql,
        )

    def group(name):
        pid = run("docker", "inspect", "--format", "{{.State.Pid}}", name)
        line = Path("/proc", pid, "cgroup").read_text().split("::", 1)[-1].strip()
        cgrp = Path("/sys/fs/cgroup") / line.lstrip("/")
        return cgrp

    def usage(cgrp):
        stat = dict(x.split() for x in (cgrp / "memory.stat").read_text().splitlines())
        return (
            int((cgrp / "memory.current").read_text()) - int(stat["inactive_file"])
        ) / 1048576

    def cpu(cgrp):
        return (
            int(
                dict(
                    row.split() for row in (cgrp / "cpu.stat").read_text().splitlines()
                )["usage_usec"]
            )
            / 1e6
        )

    def measured(label, image, cmd):
        select(image)
        db("VACUUM (ANALYZE);")
        name = project + "-" + label
        start = time.perf_counter()
        compose(
            "run",
            "--no-deps",
            "--pull",
            "never",
            "-d",
            "--rm",
            "--name",
            name,
            "-p",
            "127.0.0.1::8000",
            "test",
            *cmd,
        )
        try:
            port = run("docker", "port", name, "8000/tcp").split(":")[-1]
            for i in range(100):
                try:
                    with url.urlopen(
                        url.Request(
                            f"http://127.0.0.1:{port}/api/user/csrf/",
                            headers={"X-Forwarded-Proto": "https"},
                        ),
                        timeout=2,
                    ) as res:
                        if json.load(res)["contents"]["csrf_token"]:
                            break
                except Exception:
                    if (
                        i % 10 == 0
                        and run(
                            "docker", "inspect", "--format", "{{.State.Running}}", name
                        )
                        != "true"
                    ):
                        raise
                    time.sleep(0.1)
            else:
                raise RuntimeError("readiness failed")
            elapsed = time.perf_counter() - start
            cgrp = group(name)
            c0 = cpu(cgrp)
            time.sleep(2)
            idle_cpu = cpu(cgrp) - c0
            size = int(
                run("docker", "image", "inspect", image, "--format", "{{.Size}}")
            )
            data = {
                "image": image,
                "image_bytes": size,
                "ready_s": elapsed,
                "idle_cpu_s": idle_cpu,
                "idle_mib": usage(cgrp),
                "db_bytes": int(db("SELECT pg_database_size(current_database());")),
            }
            print(label, data, flush=True)
            data["image_id"] = run(
                "docker", "image", "inspect", image, "--format", "{{.Id}}"
            )
            dbgroup = group(compose("ps", "-q", "db"))
            for concurrency in () if os.getenv("FILES_ONLY") else (4, 24):
                db("SELECT pg_stat_statements_reset();")
                db_cpu = cpu(dbgroup)
                start_cpu = cpu(cgrp)
                start = time.perf_counter()
                samples = []
                with open(record / f"{label}-{concurrency}.jsonl", "w") as output:
                    proc = sp.Popen(
                        [
                            pc,
                            "-port",
                            port,
                            "-n",
                            "120",
                            "-c",
                            str(concurrency),
                            "-rounds",
                            "3",
                        ],
                        stdout=output,
                    )
                    while proc.poll() is None:
                        samples.append(usage(cgrp))
                        time.sleep(0.025)
                    if proc.returncode:
                        raise RuntimeError("workload failed")
                data[concurrency] = {
                    "cpu_s": cpu(cgrp) - start_cpu,
                    "db_cpu_s": cpu(dbgroup) - db_cpu,
                    "duration": time.perf_counter() - start,
                    "peak_mib": max(samples),
                    "mean_mib": sum(samples) / len(samples),
                    "db": json.loads(
                        db(
                            """SELECT json_build_object('calls',sum(calls),'exec_ms',sum(total_exec_time),'hits',sum(shared_blks_hit),'reads',sum(shared_blks_read)) FROM pg_stat_statements WHERE dbid=(SELECT oid FROM pg_database WHERE datname=current_database()) AND query NOT LIKE '%pg_stat_statements%'"""
                        )
                    ),
                }
                queries = db("""SELECT coalesce(json_agg(q),'[]') FROM
                (SELECT query,calls,total_exec_time,rows,shared_blks_hit,shared_blks_read
                 FROM pg_stat_statements WHERE dbid=(SELECT oid FROM pg_database WHERE datname=current_database())
                 AND query NOT LIKE '%pg_stat_statements%' ORDER BY total_exec_time DESC LIMIT 12) q""")
                (record / f"{label}-{concurrency}-sql.json").write_text(queries)
            data["warm_mib"] = usage(cgrp)
            (record / f"{label}-plan.json").write_text(
                db("""EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)
                SELECT id FROM course_assessment_teacher
                WHERE search_vector @@ plainto_tsquery('chongqingyinhang') OR upper(name) LIKE '%CHONGQINGYINHANG%'
                OR upper(pinyin) LIKE '%CHONGQINGYINHANG%'""")
            )
            data["teacher_io"] = json.loads(
                db("""SELECT row_to_json(q) FROM (SELECT seq_scan,idx_scan,seq_tup_read,idx_tup_fetch
              FROM pg_stat_user_tables WHERE relname='course_assessment_teacher') q""")
            )
            if os.getenv("FILE_WORKLOAD") == "1":
                import file_workload

                def start_worker():
                    entry = (
                        ["python", "manage.py", "process_resource_upload_tasks"]
                        if image == old
                        else ["/nwuicu", "resource-worker"]
                    )
                    run(
                        "docker",
                        "exec",
                        "-d",
                        "-e",
                        "RESOURCE_STORAGE_ROOT=/workload-published",
                        name,
                        *entry,
                    )

                data["files"] = file_workload.measure(
                    port,
                    fixtures,
                    db,
                    lambda: usage(cgrp),
                    lambda: cpu(cgrp),
                    start_worker=start_worker,
                    published_dir=published,
                )
            print("warm", data["warm_mib"], flush=True)
            out[label] = data
            (record / "environment.json").write_text(json.dumps(out, indent=2))
        except Exception:
            print(f"{label} workload interrupted", flush=True)
            raise
        finally:
            sp.run(["docker", "stop", "-t", "8", name], check=False, stdout=sp.DEVNULL)

    select(old or rust)
    try:
        compose("up", "-d", "--wait", "--no-build", "db")
        print("PG", db("select version();show default_text_search_config;"), flush=True)
        db("CREATE EXTENSION IF NOT EXISTS pg_stat_statements;")
        if old:
            once(
                "bash",
                "-ec",
                "python manage.py migrate --noinput && python manage.py createcachetable",
            )
        else:
            once("/nwuicu", "migrate")
        db((here / "fixture.ddl").read_text())
        if old:
            for label, image in [("go", new), ("rust", rust)]:
                if image:
                    db(f"CREATE DATABASE {label}_fixture TEMPLATE nwuicu_test")
            measured(
                "baseline",
                old,
                [
                    "gunicorn",
                    "settings.wsgi:application",
                    "--bind",
                    "0.0.0.0:8000",
                    "--workers",
                    "3",
                    "--timeout",
                    "60",
                    "--error-logfile",
                    "-",
                ],
            )
        for label, image in [("go", new), ("rust", rust)]:
            if not image:
                continue
            if old:
                database = label + "_fixture"
                fixtures, published = layout(label)
            select(image)
            print(once("/nwuicu", "migrate", "--plan"))
            once("/nwuicu", "migrate")
            print(once("/nwuicu", "migrate", "--check"))
            measured(label, image, ["/nwuicu", "web"])
        (record / "complete").write_text("47f65dd2da2d5d224862984a4ffc090d854549d9\n")
    finally:
        compose("stop", "db")
        after = development()
        print("开发栈后", after or "none", flush=True)
        if after != before:
            raise RuntimeError("Development project changed during benchmark")
