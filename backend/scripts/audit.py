"""Report the whole lockfile, fail on vulnerabilities in enabled Cargo dependencies."""

import json
import re
import subprocess
from pathlib import Path

BACKEND = Path(__file__).resolve().parents[1]


def enabled_packages(tree):
    # Cargo.lock also lists optional drivers (e.g. SQLx MySQL and SQLite).
    # Include build and dev dependencies for every target, with exact versions.
    packages = set()
    for line in tree.splitlines():
        match = re.fullmatch(r"([\w-]+) v(\S+)(?: .*)?", line)
        if not match:
            raise ValueError(f"unexpected cargo tree output: {line!r}")
        packages.add(match.groups())
    if not any(name == "nwuicu" for name, _ in packages) or len(packages) < 2:
        raise ValueError("missing backend dependency graph")
    return packages


def check(report, status, enabled):
    vulnerabilities = report["vulnerabilities"]
    findings = vulnerabilities["list"]
    if (status != int(bool(findings)) or vulnerabilities["count"] != len(findings)
            or not report["database"]["advisory-count"]):
        raise ValueError(f"incomplete cargo audit report (exit {status})")

    def describe(kind, entry):
        package = entry["package"]
        pair = package["name"], package["version"]
        advisory = entry.get("advisory") or {}
        scope = "enabled" if pair in enabled else "lockfile only"
        print(f"{kind} ({scope}) {pair[0]} {pair[1]} "
              f"{advisory.get('id', '')} {advisory.get('title', '')}")
        return pair in enabled

    failures = sum(describe("vulnerability", entry) for entry in findings)
    for kind, entries in report["warnings"].items():
        for entry in entries:
            describe(kind, entry)
    print(f"{len(enabled)} enabled packages, {failures} applicable vulnerabilities, "
          f"{len(findings) - failures} in inactive packages")
    return failures == 0


def main():
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "--target", "all", "--edges", "normal,build,dev",
         "--prefix", "none", "--format", "{p}", "--color", "never"],
        cwd=BACKEND, text=True, encoding="utf-8",
    )
    enabled = enabled_packages(tree)
    result = subprocess.run(
        ["cargo", "audit", "--format", "json"], cwd=BACKEND, stdout=subprocess.PIPE,
    )
    return check(json.loads(result.stdout), result.returncode, enabled)


if __name__ == "__main__":
    raise SystemExit(0 if main() else 1)
