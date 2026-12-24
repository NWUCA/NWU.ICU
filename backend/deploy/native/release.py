#!/usr/bin/env python3
"""Build and atomically install an offline NWU.ICU native release. Never start it."""

import argparse
import gzip
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import platform
import re
import stat
import tarfile
import tempfile
import zlib


FRONTEND_TOOL = Path(__file__).resolve().parents[1] / "single" / "pack-frontend.py"
spec = importlib.util.spec_from_file_location("static_release", FRONTEND_TOOL)
frontend = importlib.util.module_from_spec(spec)
spec.loader.exec_module(frontend)

BASE = Path("/srv")
MAX_BYTES = 128 << 20
MAX_FILES = 4096
MAX_STATIC = 16 << 20
MACHINES = {"x86_64": 62, "amd64": 62, "aarch64": 183, "arm64": 183}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def revision(commit):
    require(re.fullmatch("[0-9a-f]{40}", commit), "expected full lowercase commit SHA")


def real(path):
    """Reject aliases including a symlink in an input directory's ancestors."""
    path = path.absolute()
    require(".." not in path.parts and not path.is_symlink() and path.resolve(strict=True) == path,
            "paths must be canonical and free of symlinks")


def regular(path):
    st = path.lstat()
    require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1, "expected a single regular file")
    return st.st_size


def trusted(path):
    st = path.lstat()
    require(not stat.S_ISLNK(st.st_mode), "unexpected symlink")
    if os.name == "posix":
        require(st.st_uid in (0, os.geteuid()) and not st.st_mode & 0o7022,
                "unsafe owner, special mode or writable by other users")


def frontend_files(dist):
    real(dist)
    names = ["release.json"]
    for name in frontend.files(dist, packed=True):
        require(len(names) < MAX_FILES - 2, "too many release files")
        names.append(name)
    for name in names:
        require(regular(dist / name) <= MAX_STATIC, "oversized static file")
    return names


def manifest(binary, dist, commit, *, installed):
    revision(commit)
    real(binary)
    total = regular(binary)
    require(64 <= total <= MAX_BYTES, "invalid executable size")
    with binary.open("rb") as f:
        elf = f.read(20)
    machine = int.from_bytes(elf[18:20], "little")
    require(elf[:7] == b"\x7fELF\x02\x01\x01" and int.from_bytes(elf[16:18], "little") in (2, 3)
            and machine in MACHINES.values(), "expected a supported Linux ELF executable")
    if installed:
        require(machine == MACHINES.get(platform.machine().lower()), "wrong CPU architecture")
        if os.name == "posix":
            require(binary.stat().st_mode & 0o111 == 0o111, "binary is not executable")
    names = frontend_files(dist)
    total += sum((dist / name).stat().st_size for name in names)
    require(total + 1024 <= MAX_BYTES, "release payload too large")
    if installed:
        for p in (binary, dist, dist / "assets", *(dist / n for n in names)):
            trusted(p)
    meta = {"commit": commit, "nwuicu": frontend.sha(binary),
            "frontend": frontend.verify(dist, commit)}
    return (json.dumps(meta, sort_keys=True) + "\n").encode(), names


def verify(release_dir: Path, commit: str) -> str:
    """Verify a real installed directory, without following a current symlink."""
    revision(commit)
    real(release_dir)
    trusted(release_dir)
    require(release_dir.name == commit, "version directory and revision disagree")
    require({p.name for p in release_dir.iterdir()} == {"nwuicu", "dist", "native.json"},
            "unexpected release contents")
    record = release_dir / "native.json"
    trusted(record)
    require(regular(record) <= 1024, "invalid release record")
    expected, _ = manifest(release_dir / "nwuicu", release_dir / "dist", commit, installed=True)
    require(record.read_bytes() == expected, "release digest or revision mismatch")
    return hashlib.sha256(expected).hexdigest()


def entry(name, size):
    member = tarfile.TarInfo(name)
    member.mode = 0o755 if name == "nwuicu" else 0o644
    member.size = size
    return member


def pack(binary, dist, commit, output):
    meta, names = manifest(binary, dist, commit, installed=False)
    real(output.parent)
    require(dist.absolute() not in output.absolute().parents, "output inside dist")
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        staged = Path(temp) / "payload"
        with staged.open("xb") as raw, gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=0) as gz:
            with tarfile.open(mode="w|", fileobj=gz, format=tarfile.USTAR_FORMAT) as tar:
                tar.addfile(entry("native.json", len(meta)), io.BytesIO(meta))
                for name, path in [("nwuicu", binary), *(("dist/" + n, dist / n) for n in names)]:
                    with path.open("rb") as f:
                        tar.addfile(entry(name, regular(path)), f)
        digest = frontend.sha(staged)
        os.link(staged, output)  # No replace, even if another builder got there first.
    return digest


def allowed(name):
    if name in {"nwuicu", "native.json"}:
        return True
    if not name.startswith("dist/"):
        return False
    leaf = name[5:]
    return (leaf in frontend.ROOT_FILES | {"manage.html", "release.json"}
            or (bool(frontend.ASSET.fullmatch(leaf)) and not leaf.startswith("assets/.")))


def unpack(raw, stage):
    # Only consume our regular USTAR records. Do not let tar interpret embedded
    # PAX metadata, links, sparse files or ownership/permission overrides.
    stage.mkdir()
    (stage / "dist/assets").mkdir(parents=True)
    seen = set()
    left = MAX_BYTES
    with gzip.GzipFile(fileobj=raw, mode="rb") as gz:
        while True:
            header = gz.read(512)
            if header == bytes(512):
                tail = gz.read(tarfile.RECORDSIZE + 1024)
                require(512 <= len(tail) < tarfile.RECORDSIZE + 1024 and not any(tail),
                        "invalid archive trailer")
                break
            item = tarfile.TarInfo.frombuf(header, "utf-8", "strict")
            name, size = item.name, item.size
            require(allowed(name) and name not in seen and len(seen) < MAX_FILES,
                    "unexpected or duplicate archive member")
            require(0 <= size <= left and (name == "nwuicu" or size <= MAX_STATIC),
                    "invalid or oversized archive member")
            canonical = entry(name, size)
            require(header == canonical.tobuf(tarfile.USTAR_FORMAT), "noncanonical archive member")
            left -= size
            seen.add(name)
            dest = stage / name
            with dest.open("xb") as f:
                remaining = size
                while remaining:
                    block = gz.read(min(remaining, 256 << 10))
                    require(block, "truncated archive")
                    f.write(block)
                    remaining -= len(block)
            padding = -size % 512
            require(gz.read(padding) == bytes(padding), "bad archive padding")
            dest.chmod(canonical.mode)
    for p in (stage, stage / "dist", stage / "dist/assets"):
        p.chmod(0o755)


def install(root, archive, sha256, commit):
    revision(commit)
    require(re.fullmatch("[0-9a-f]{64}", sha256), "expected trusted SHA-256")
    require(root.parent == BASE and re.fullmatch("nwuicu-[a-z][a-z0-9]{0,15}", root.name),
            "invalid site root")
    real(BASE)
    trusted(BASE)
    real(archive)
    require(regular(archive) <= MAX_BYTES + (8 << 20), "archive too large")
    releases = root / "native/releases"
    for p in (root, root / "native", releases):
        if not p.exists():
            p.mkdir()
            p.chmod(0o755)
        trusted(p)
        require(p.is_dir(), "invalid site layout")
    target = releases / commit
    with tempfile.TemporaryDirectory(dir=releases) as temp:
        stage = Path(temp) / commit
        # The transport copy may be owned by an unprivileged uploader.
        # Check a private copy before parsing any member.
        with tempfile.TemporaryFile(dir=temp) as raw:
            with archive.open("rb") as src:
                left = MAX_BYTES + (8 << 20)
                while block := src.read(256 << 10):
                    left -= len(block)
                    require(left >= 0, "archive too large")
                    raw.write(block)
            raw.seek(0)
            require(hashlib.file_digest(raw, "sha256").hexdigest() == sha256, "archive SHA-256 mismatch")
            raw.seek(0)
            unpack(raw, stage)
        digest = verify(stage, commit)
        if target.exists() or target.is_symlink():
            require(verify(target, commit) == digest, "refusing to replace an existing release")
        else:
            stage.rename(target)
        return digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    for action, options in (("pack", ["binary", "dist", "output"]),
                            ("install", ["root", "archive", "sha256"]), ("verify", ["release"])):
        cmd = sub.add_parser(action)
        cmd.add_argument("--commit", required=True)
        for name in options:
            cmd.add_argument("--" + name, type=str if name == "sha256" else Path, required=True)
    args = parser.parse_args()
    try:
        if args.action == "pack":
            print(pack(args.binary, args.dist, args.commit, args.output))
        elif args.action == "install":
            print(install(args.root, args.archive, args.sha256, args.commit))
        else:
            print(verify(args.release, args.commit))
    except (ValueError, OSError, tarfile.TarError, EOFError, zlib.error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
