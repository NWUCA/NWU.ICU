#!/usr/bin/env python3
"""Read-only sampler for a local single-host rehearsal on Linux cgroup v2.

Start this on the Docker host while generating load in a separate process.
Pass host PIDs from 'docker inspect -f "{{.State.Pid}}"' for the isolated
DB, web and optional node and the host PID of the test Caddy instance.
Each service must have a separate leaf cgroup, memory + swap ceilings and
the same single CPU affinity. A root shell may be needed for smaps_rollup.

Example:
    python3 scripts/single_probe.py --db "$db" --web "$web" --node "$node" \
        --caddy "$edge" --cpu 0 --seconds 60 > results.json

No Docker commands, network connections or changes to cgroups are made.
The simultaneous peak is sampled. Individual kernel peaks can include
earlier activity. Working set is memory.current minus inactive_file.
"""

import argparse
import json
import statistics
import time
from pathlib import Path

MIB = 1 << 20
LIMITS = {"db": 210, "web": 236, "node": 40, "caddy": 48}


def group_for(pid):
    parts = Path(f"/proc/{pid}/cgroup").read_text().splitlines()
    [name] = [line[3:] for line in parts if line.startswith("0::/")]
    if name == "/" or ".." in Path(name).parts:
        raise ValueError("expected an isolated service cgroup")
    return Path("/sys/fs/cgroup") / name.lstrip("/")


def number(path):
    return int(path.read_text().strip())


def fields(path):
    return {k: int(v) for k, v in map(str.split, path.read_text().splitlines())}


def check(name, group, pid, cpu):
    expected = {
        "memory.max": str(LIMITS[name] * MIB),
        "memory.swap.max": "0",
        "cpuset.cpus.effective": str(cpu),
    }
    for key, value in expected.items():
        actual = (group / key).read_text().strip()
        if actual != value:
            raise ValueError(f"{name}: {key} expected {value}, got {actual}")
    if group_for(pid) != group or str(pid) not in (group / "cgroup.procs").read_text().split():
        raise ValueError(f"{name}: original process exited or moved")
    if fields(group / "cgroup.stat")["nr_descendants"]:
        raise ValueError(f"{name}: expected a leaf cgroup")


def sample(group):
    current = number(group / "memory.current")
    inactive = fields(group / "memory.stat")["inactive_file"]
    pss = 0
    for pid in (group / "cgroup.procs").read_text().split():
        try:
            data = Path(f"/proc/{pid}/smaps_rollup").read_text()
        except (FileNotFoundError, ProcessLookupError):
            continue  # A transient DB process may exit during sampling.
        pss += sum(int(line.split()[1]) for line in data.splitlines() if line.startswith("Pss:"))
    if not pss:
        raise ValueError("empty service cgroup")
    return {"pss": pss * 1024, "charged": current, "working": max(0, current - inactive)}


def monitor(groups, seconds):
    start = time.monotonic()
    usage = {k: fields(g / "cpu.stat")["usage_usec"] for k, g in groups.items()}
    peak = {k: {} for k in [*groups, "total"]}
    pss = []
    while True:
        readings = {k: sample(g) for k, g in groups.items()}
        readings["total"] = {metric: sum(s[metric] for s in readings.values())
                             for metric in ("pss", "working", "charged")}
        for k, values in readings.items():
            for metric, value in values.items():
                peak[k][metric] = max(peak[k].get(metric, 0), value)
        pss.append(readings["total"]["pss"])
        elapsed = time.monotonic() - start
        if elapsed >= seconds:
            break
        time.sleep(min(0.05, seconds - elapsed))

    cpu = {k: round((fields(g / "cpu.stat")["usage_usec"] - usage[k]) / elapsed / 10000, 3)
           for k, g in groups.items()}
    return {
        "seconds": round(elapsed, 3),
        "samples": len(pss),
        "cpu_percent": dict(cpu, total=round(sum(cpu.values()), 3)),
        "median_total_pss_mib": round(statistics.median(pss) / MIB, 3),
        "sampled_peak_mib": {k: {m: round(v / MIB, 3) for m, v in metrics.items()}
                             for k, metrics in peak.items()},
        "lifetime_peak_mib": {k: round(number(g / "memory.peak") / MIB, 3)
                              for k, g in groups.items()},
        "lifetime_events": {k: fields(g / "memory.events") for k, g in groups.items()},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for name in LIMITS:
        parser.add_argument("--" + name, type=int, required=name != "node", metavar="PID")
    parser.add_argument("--cpu", type=int, default=0)
    parser.add_argument("--seconds", type=int, default=60)
    args = parser.parse_args()
    if not 1 <= args.seconds <= 86400:
        parser.error("--seconds must be between 1 and 86400")
    pids = {name: getattr(args, name) for name in LIMITS if getattr(args, name) is not None}
    try:
        groups = {name: group_for(pid) for name, pid in pids.items()}
        if len(set(groups.values())) != len(groups):
            raise ValueError("use separate cgroups for each service")
        for name, group in groups.items():
            check(name, group, pids[name], args.cpu)
        report = monitor(groups, args.seconds)
        for name, group in groups.items():
            check(name, group, pids[name], args.cpu)
        print(json.dumps(report, indent=2))
        if any(e["oom"] or e["oom_kill"] for e in report["lifetime_events"].values()):
            raise ValueError("OOM events in this service lifetime")
    except (ValueError, OSError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
