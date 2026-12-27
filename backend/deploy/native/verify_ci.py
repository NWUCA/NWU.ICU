#!/usr/bin/env python3
"""Check and smoke-test this job's own native build. Never run on untrusted downloads."""

import argparse
import hashlib
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release

DEPLOY = Path(__file__).resolve().parents[1]
CAPABILITIES = {"readyz", "publication-drain", "publication-receipts", "upload-drain", "download-drain"}


def git(*args):
    return subprocess.run(["git", "-c", "core.autocrlf=false", *args], cwd=DEPLOY,
                          check=True, stdout=subprocess.PIPE).stdout


def check_binary(stage):
    package = tomllib.loads((DEPLOY.parent / "Cargo.toml").read_text(encoding="utf-8"))["package"]
    lines = subprocess.check_output(
        [stage / "nwuicu", "version", "--capabilities"], cwd=stage, env={},
        stdin=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=15, text=True,
    ).splitlines()
    release.require(len(lines) == 2 and lines[0] == f"NWU.ICU Rust {package['version']}",
                    "unexpected native application version")
    missing = CAPABILITIES.difference(lines[1].split())
    release.require(not missing, f"missing native capabilities: {sorted(missing)}")


def verify(directory, commit):
    release.revision(commit)
    release.require(git("rev-parse", "HEAD").strip() == commit.encode(), "commit must match HEAD")
    release.real(directory)
    archive = directory / f"{commit}.tar.gz"
    tools = directory / "tools.tar"
    sums = directory / "SHA256SUMS"
    release.require(set(directory.iterdir()) == {archive, tools, sums}, "unexpected release output")
    release.require(release.regular(archive) <= release.MAX_BYTES + (8 << 20), "archive too large")
    release.require(release.regular(sums) <= 256, "invalid SHA256SUMS")
    release.regular(tools)
    # Reproduce the tools from the same checkout rather than extracting them
    # or trusting just the commit ID in an archive header.
    expected = git("archive", "--format=tar", commit, "recovery.py", "single/backup.py",
                   "single/pack-frontend.py", "single/Caddyfile", "native")
    tools_sha = release.frontend.sha(tools)
    release.require(tools_sha == hashlib.sha256(expected).hexdigest(), "tools.tar differs from commit")
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp).resolve() / commit
        with archive.open("rb") as raw:
            sha = hashlib.file_digest(raw, "sha256").hexdigest()
            expected_sums = f"{sha}  {archive.name}\n{tools_sha}  tools.tar\n"
            release.require(sums.read_bytes() == expected_sums.encode(), "SHA256SUMS mismatch")
            raw.seek(0)
            release.unpack(raw, stage)
        digest = release.verify(stage, commit)
        check_binary(stage)
        return digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--commit", required=True)
    args = parser.parse_args()
    try:
        digest = verify(args.directory, args.commit)
    except (ValueError, OSError, tarfile.TarError, EOFError, zlib.error, subprocess.SubprocessError) as error:
        parser.error(str(error))
    print(f"Verified {args.commit} (native.json SHA-256 {digest})")


if __name__ == "__main__":
    main()
