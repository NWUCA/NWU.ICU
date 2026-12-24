"""Run a native Chromium attachment-resume test against isolated Rust/Postgres/Nginx."""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import time
import urllib.request
import uuid
import zipfile
from pathlib import Path


HERE = Path(__file__).resolve().parent
NGINX = HERE.parents[1] / "nginx"
SIZE = 8 * 1024 * 1024
TTL = 40


def command(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def dev_ids():
    return command("docker", "ps", "-a", "--filter", "label=com.docker.compose.project=nwuicu",
                   "--format", "{{.Names}} {{.ID}} {{.State}}")


def run(backend, legacy_expiry=False, zip_only=False, zip_runs=1):
    backend = backend.resolve(strict=True)
    driver = str(HERE / "native-download.mjs")
    node = os.getenv("RESUME_TEST_NODE") or shutil.which("node") or shutil.which("node.exe")
    if not node:
        raise RuntimeError("Set RESUME_TEST_NODE to Node 22+ (or Node 20.16+).")
    def node_path(path):
        return command("wslpath", "-w", str(path)) if node.lower().endswith(".exe") else str(path)

    driver = node_path(driver)
    if zip_runs and len(list((NGINX.parent / "dist/assets").glob("resourceDownload.worker-*.js"))) != 1:
        raise RuntimeError("Expected one production download Worker. Run pnpm build first.")
    before = dev_ids()
    suite = "nwuicu-test-resume-" + uuid.uuid4().hex[:12]
    web, gateway = suite + "-web", suite + "-gateway"
    with tempfile.TemporaryDirectory(prefix=suite) as temp:
        root = Path(temp)
        root.chmod(0o755)
        resources = root / "resources"
        resources.mkdir(mode=0o755)
        expected = {}
        for index, filename in enumerate(("resume-fixture.bin", "中文样本.bin")):
            fixture = resources / filename
            # Distinct files and blocks reveal switched entries and bad resume offsets.
            with fixture.open("wb") as f:
                for i in range(SIZE // 65536):
                    f.write(hashlib.shake_256(f"{index}:{i}".encode()).digest(65536))
            fixture.chmod(0o644)
            with fixture.open("rb") as f:
                expected[filename] = hashlib.file_digest(f, "sha256").hexdigest()
        settings = {
            "RESOURCE_DOWNLOAD_GATE_ENABLED": "true",
            "RESOURCE_DOWNLOAD_TICKET_TTL": str(TTL), "RESOURCE_DOWNLOAD_X_ACCEL": "true",
            "AUTO_INIT": "true", "RESOURCE_STORAGE_ROOT": "/fixture", "TELEGRAM_BOT_API_TOKEN": "", "TELEGRAM_CHAT_ID": "",
        }
        # Use only the new project's network. Do not expose Postgres or use dev volumes.
        override = root / "compose.yaml"
        override.write_text("services:\n  db:\n    ports: !reset []\n  test:\n"
                            + ("    image: " + json.dumps(os.environ["RESUME_TEST_BACKEND_IMAGE"]) + "\n"
                               if os.getenv("RESUME_TEST_BACKEND_IMAGE") else "")
                            + "    environment: " + json.dumps(settings) + "\n"
                            + "    build:\n      target: runtime\n"
                            + "    volumes: !override " + json.dumps([str(resources) + ":/fixture:ro"]) + "\n"
                            + "    networks:\n      app-network:\n        aliases: [web]\n")
        env = {**os.environ, "ENV_FILE": ".env.test", "RESOURCE_STORAGE_HOST_PATH": str(resources)}
        dc = ["docker", "compose", "--env-file", ".env.test", "-p", suite, "-f", "docker-compose.yaml",
              "-f", "docker-compose.test.yaml", "-f", str(override)]

        def compose(*args):
            return command(*dc, *args, cwd=backend, env=env)

        try:
            compose("up", "-d", "--wait", "db")
            if not os.getenv("RESUME_TEST_BACKEND_IMAGE"):
                compose("build", "test")
            # A comparison image may need a different entry command in the
            # isolated test container. Never interpret it on the host.
            server = os.getenv("RESUME_TEST_COMMAND")
            argv = ["sh", "-ec", server] if server else ["/nwuicu", "serve"]
            compose("run", "-d", "--rm", "--no-deps", "--use-aliases", "--name", web, "test", *argv)
            command("docker", "run", "-d", "--rm", "--network", suite + "_app-network", "--name", gateway,
                    "-p", "127.0.0.1::80", "-v", f"{resources}:/srv/resources:ro",
                    "-v", f"{NGINX}/default.conf:/etc/nginx/conf.d/default.conf:ro",
                    "-v", f"{NGINX}/snippets:/etc/nginx/snippets:ro",
                    os.getenv("GATEWAY_TEST_IMAGE", "nginx:1.30.7-alpine"))
            port = command("docker", "port", gateway, "80/tcp").rsplit(":", 1)[1]
            last = "no response"
            for _ in range(180):
                try:
                    with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/user/csrf/", timeout=2) as res:
                        if json.load(res)["contents"]["csrf_token"]:
                            break
                except (OSError, ValueError) as error:
                    last = str(getattr(error, "code", type(error).__name__))
                    if subprocess.run(["docker", "inspect", "-f", "{{.State.Running}}", web],
                                      capture_output=True, text=True).stdout.strip() != "true":
                        raise RuntimeError("Isolated server exited before its first CSRF response.") from None
                    time.sleep(.5)
            else:
                raise RuntimeError(f"Isolated backend did not become ready (last probe: {last}).")
            driver_args = [node, "--experimental-websocket", driver, port, expected["resume-fixture.bin"],
                           str(SIZE), str(TTL), "legacy" if legacy_expiry else "current"]
            if not zip_only:
                subprocess.run(driver_args, check=True, timeout=180)
            for sample in range(1, zip_runs + 1):
                output = root / f"archive-{sample}.zip"
                metrics = json.loads(command(*driver_args, node_path(output), timeout=120))
                with zipfile.ZipFile(output) as archive:
                    if archive.namelist() != list(expected):
                        raise AssertionError("Worker returned an unexpected ZIP entry list")
                    for filename, sha in expected.items():
                        if archive.getinfo(filename).file_size != SIZE:
                            raise AssertionError("Unexpected ZIP entry size")
                        with archive.open(filename) as f:
                            if hashlib.file_digest(f, "sha256").hexdigest() != sha:
                                raise AssertionError("ZIP entry digest mismatch")
                if metrics["zip_bytes"] != output.stat().st_size:
                    raise AssertionError("Incorrect ZIP download length")
                print(json.dumps({**metrics, "sample": sample, "sha256_verified": True}), flush=True)
        finally:
            for container in (gateway, web):
                # Both names are unique to this invocation and --rm handles their deletion.
                subprocess.run(["docker", "stop", "-t", "2", container], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            compose("stop", "db")
            if before != dev_ids():
                raise RuntimeError("Default development stack changed during the isolated test.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", type=Path, default=HERE.parents[2] / "backend")
    parser.add_argument("--legacy-expiry", action="store_true", help="For older backends with captcha_required on expiry")
    parser.add_argument("--zip-only", action="store_true", help="Only run the production Worker benchmark")
    parser.add_argument("--zip-runs", type=int, default=1, help="Fresh Chrome sessions per ZIP benchmark (0 skips)")
    args = parser.parse_args()
    if not (int(args.zip_only) <= args.zip_runs <= 100):
        parser.error("zip-runs must be between 0 and 100 and positive for --zip-only")
    run(args.backend, args.legacy_expiry, args.zip_only, args.zip_runs)
