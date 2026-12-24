"""Render the per-round medians and resource costs of a successful compare.py run."""

import csv
import json
import sys
from pathlib import Path
from statistics import median

SCENARIOS = {
    "pinyin10k": "教师拼音搜索",
    "guestbook": "留言板",
    "browse100": "资料目录",
    "schools": "学院",
    "csrf": "CSRF",
}
NAMES = {"baseline": "Django", "go": "Go", "rust": "Rust"}


def render(folder):
    if not (folder / "complete").is_file():
        raise ValueError("incomplete run")
    environment = json.loads((folder / "environment.json").read_text())
    lines = []
    rows = []

    def table(headings, values):
        lines.append("| " + " | ".join(headings) + " |")
        lines.append("|" + "---|" * len(headings))
        for values_row in values:
            lines.append("| " + " | ".join(str(v) for v in values_row) + " |")
        lines.append("")

    columns = ["并发", "场景", "版本", "请求数", "失败", "RPS", "P50 ms", "P95 ms", "P99 ms"]
    for concurrency in (4, 24):
        records = {
            label: [
                json.loads(line)
                for line in (folder / f"{label}-{concurrency}.jsonl").read_text().splitlines()
            ]
            for label in environment
        }
        for scenario, title in SCENARIOS.items():
            for label, reports in records.items():
                subset = [item for item in reports if item["Scenario"] == scenario]
                if len(subset) != 3 or {item["Round"] for item in subset} != {1, 2, 3}:
                    raise ValueError("missing measurement round")
                if any(item["Concurrency"] != concurrency or item["Failures"] for item in subset):
                    raise ValueError("failed measurement")
                rows.append(
                    [
                        concurrency,
                        title,
                        NAMES[label],
                        sum(item["Requests"] for item in subset),
                        0,
                        *(
                            round(median(item[key] for item in subset), 3)
                            for key in ("RPS", "P50ms", "P95ms", "P99ms")
                        ),
                    ]
                )
    with (folder / "summary.csv").open("w", encoding="utf-8-sig", newline="") as output:
        writer = csv.writer(output)
        writer.writerow(columns)
        writer.writerows(rows)
    lines.append("## HTTP 三轮中位数\n")
    table(columns, rows)
    lines.append("## 服务启动及空闲资源\n")
    table(
        ["版本", "就绪 s", "空闲 CPU ms/2s", "空闲 MiB", "测后 MiB", "镜像 MiB", "数据库 MiB"],
        [
            [
                NAMES[label],
                round(d["ready_s"], 3),
                round(d["idle_cpu_s"] * 1000, 2),
                round(d["idle_mib"], 2),
                round(d["warm_mib"], 2),
                round(d["image_bytes"] / 2**20, 2),
                round(d["db_bytes"] / 2**20, 2),
            ]
            for label, d in environment.items()
        ],
    )
    lines.append("## 容器与数据库\n")
    costs = []
    for c in ("4", "24"):
        for label, data in environment.items():
            d = data[c]
            db = d["db"]
            costs.append(
                [
                    c,
                    NAMES[label],
                    round(d["mean_mib"], 2),
                    round(d["peak_mib"], 2),
                    round(d["cpu_s"], 3),
                    round(d["cpu_s"] / d["duration"] * 100, 2),
                    round(d["db_cpu_s"], 3),
                    db["calls"],
                    round(db["exec_ms"], 2),
                    db["hits"],
                    db["reads"],
                ]
            )
    table(
        [
            "并发",
            "版本",
            "平均 MiB",
            "峰值 MiB",
            "应用 CPU s",
            "应用单核 %",
            "DB CPU s",
            "SQL 调用",
            "累计 SQL ms",
            "共享块命中",
            "读取",
        ],
        costs,
    )
    if all("files" in d for d in environment.values()):
        lines.append("## 本地投稿与附件\n")
        files = []
        for key in ("upload", "authorize", "download", "range", "worker"):
            for label, data in environment.items():
                d = data["files"][key]
                files.append(
                    [
                        key,
                        NAMES[label],
                        round(d["mib_s"], 2) if "mib_s" in d else "—",
                        round(d["median_ms"], 2) if "median_ms" in d else "—",
                        round(d["cpu_s"], 4),
                        round(d["peak_mib"], 2),
                    ]
                )
        table(["操作", "版本", "MiB/s", "中位 ms", "应用 CPU s", "峰值 MiB"], files)
        lines.append("## 中断后重新领取与发布\n")
        table(
            ["版本", "三次排队至清理 s", "中断任务 s", "本地 SHA 已核对数"],
            [
                [
                    NAMES[label],
                    ", ".join(f"{n:.3f}" for n in data["files"]["worker"]["queue_to_cleanup_s"]),
                    round(data["files"]["worker"]["abandoned_claim_recovered_s"], 3),
                    data["files"]["worker"]["disk_sha256_checked"],
                ]
                for label, data in environment.items()
            ],
        )
    (folder / "results.md").write_text("\n".join(lines), encoding="utf8")


if __name__ == "__main__":
    render(Path(sys.argv[1]))
