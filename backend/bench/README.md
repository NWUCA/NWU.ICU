# 单机基准复测

在与生产隔离的 Linux 或 WSL 主机上，从本仓库的 `backend/` 开始。需要 Python 3.11+ 标准库、Docker Engine、Compose、可读取容器的 cgroup v2 和可执行的本机临时目录。不要导入生产配置。预留镜像、容器和独立测试卷的空间。运行前暂停其它测试或编译，记录 CPU 型号、可用内存、Docker 版本和各提交号。归档构建只使用 Git 跟踪内容，输出目录放在仓库外。

## 准备客户端和服务

```bash
set -euo pipefail
OUT=$(mktemp -d)
export RESULTS="$OUT" HTTPBENCH="$OUT/httpbench"
docker run --rm -v "$PWD/bench:/in:ro" -v "$OUT:/out" -e CGO_ENABLED=0 \
  golang:1.26.9-alpine go build -o /out/httpbench /in/httpbench.go
export RUST_IMAGE=nwuicu-rust:bench
docker build --target runtime -t "$RUST_IMAGE" .
export FILE_WORKLOAD=1
```

[负载客户端](httpbench.go)来自 Go 对照版，独立于应用镜像。固定四并发和二十四并发两组，每组分别给每个客户端一套 Cookie 和 CSRF 令牌，逐项预热一次。每个场景使用新建 HTTP 连接跑三轮，每轮总计 120 次。测试模拟 HTTPS 反代头，只访问本机回环端口。包含 JSON 解析和校验，不含 TLS、浏览器、网关或公网。

### 官方 PostgreSQL 17 全新库

```bash
unset BASELINE_IMAGE GO_IMAGE FILES_ONLY
python3 -B bench/compare.py
```

### Django、Go 和 Rust 共用一个 PostgreSQL 实例

保留起点和 Go 提交对象。不需要检出、修改或启动其它工作树。只比较原版和 Rust 时，跳过 Go 对应的三行命令并取消 `GO_IMAGE`。

```bash
mkdir "$OUT/base" "$OUT/go"
git -C .. archive 47f65dd2da2d5d224862984a4ffc090d854549d9:backend | tar -x -C "$OUT/base"
export BASELINE_IMAGE=nwuicu-django:bench
docker build --target runtime -t "$BASELINE_IMAGE" "$OUT/base"
git -C .. archive f8b45e8ba723ee3d7100d9a8b68b2bf80d78b820:backend | tar -x -C "$OUT/go"
export GO_IMAGE=nwuicu-go:bench
docker build --target runtime -t "$GO_IMAGE" "$OUT/go"
unset FILES_ONLY
python3 -B bench/compare.py
```

镜像可重用，保留实际 ID。若只有 Go 候选版和 Rust，请仍提供基线镜像以生成相同的起点库。工具先在独立的 `abcfy2/zhparser:17` 测试实例迁移旧应用表，再加载[固定数据](fixture.ddl)。在任何计时请求前以模板克隆候选库，依次迁移、检查和 `VACUUM ANALYZE`。原版 Gunicorn 使用 3 个进程，两个新版本各使用一个 `web` 进程。HTTP 阶段不启动后台进程。每次测试显式使用 `.env.test`、两份 Compose 文件和随机项目名。结束时只停止自己的服务并保留数据库卷，前后比对默认开发栈。

### 报告与读数

```bash
# RUN_ID 取自开头 RUN 后的完整项目名
python3 -B bench/summary.py "$RESULTS/$RUN_ID"
cat "$RESULTS/$RUN_ID/results.md"
```

- `summary.csv` 保留每组 RPS、P50、P95、P99 的三轮中位数。每轮延迟及失败数保存在 JSONL。响应状态、业务错误、CSRF、40 个学院、100 个目录条目、1,000 条留言总数和 10,000 教师中命中 20 条的拼音结果首页 ID 都经过校验。任一失败应丢弃整轮并调查。
- `environment.json` 记录容器镜像 ID、大小、数据库分配量和资源采样。启动从发起 Compose run 到首次 CSRF 成功，包含进程、容器和轮询开销，不含建库、下载镜像和编译。空闲 CPU 取随后 2 秒差值。容器内存为 `memory.current - inactive_file`，HTTP 每 25 ms 取样，文件阶段约每 2 ms 取样。峰值为观察到的样本最大值，可能低估瞬时尖峰。应用与数据库 CPU 分开统计。并发组资源和 SQL 含预热，计时请求数不含预热。
- `pg_stat_statements` 在每组开始时清零。SQL JSON 按累计执行时间列出前 12 项，区分调用数、执行时间和共享块命中。计划文件运行相同的教师检索候选条件探针，方便检查索引，实际应用语句以 SQL JSON 为准。共享缓冲命中率不等于索引命中率。
- `FILE_WORKLOAD=1` 通过测试账号实际提交三个不同的 8 MiB 文件，分别授权，校验三次完整下载及三次 2 MiB Range 和响应正文。单独启动一次 worker，验证三件投稿、一个过期处理锁、清理和发布字节。发布耗时含进程启动和调度，排队时间按数据库时钟测量。为隔离外部投递，测试延迟通知。`FILES_ONLY=1` 只测文件流程，读取原始 JSON 即可，不生成完整 HTTP 汇总。
- 实际批量下载另按[浏览器脚本](../../frontend/scripts/browser-resume/README.md)复测。三版使用同一前端生产构建、同一 Chrome 和两个 8 MiB 文件，核对 Worker 摘要及解压后字节。后端没有打包作业。
- 合成数据可比较实现开销，无法代表线上流量。比较时保持相同镜像、资源限制和请求参数，重复测量、轮换顺序，检查磁盘缓存和其它进程。固定次数的小样本不能代替长时压测。单次测量和私有信息保留在 Git 之外。

## 单核 HTTPS 和慢速投稿

本节用于复现实机入口负载，和上面的合成接口测试分别统计。只在隔离网络中恢复经脱敏的同一快照，应用和数据库固定在同一逻辑核，压测客户端放在其他核上。记录静态构建版本、代理配置、应用镜像、动态库、内存上限、连接池和数据库参数。使用 `serve`、单独下载节点、TLS 入口及模拟对象存储。应用所在容器限 448 MiB，数据库限 512 MiB，均不使用额外交换空间。测试证书只给隔离环境使用。

1. 通过完整 HTTPS 入口发起独立会话，混合浏览使用 1、4、8、16、32 并发，三轮轮换顺序。每轮各 240、480、640、800、960 次请求。首页和课程列表各占 20%，资料首页、目录、搜索、学期、配置、子目录页各占 10%。读完整个响应再发下一次。记录响应码、长度和耗时。总请求数除以总计时秒数得到 RPS，延迟合并原始样本。P50 使用中位数，P95 和 P99 取升序排列第 `ceil(p × n)` 个值（`p` 取 0.95 或 0.99），序号从 1 开始。
2. 各使用独立的登录或匿名会话，完成登录和验证码后同步开始上传。按无人、单人登录、单人匿名、四人登录、四人匿名、八人匿名分组。每人每次上传不同的约 1 MiB PDF，每 125 毫秒发送 16 KiB。32 个浏览客户端从上传开始后 350 毫秒起，每隔 230 毫秒独立发出请求，按课程、目录、课程、搜索的顺序循环。另测前五组传输 256 KiB 后暂停两秒，此时浏览间隔改为 50 毫秒，轮换顺序测四轮。
3. 每次核对投稿 201、入库数、存储写入和浏览响应。分别统计最早一名投稿者发出最后一块数据或恢复发送前，多少次查询拿到了完整响应。另查容器的内存事件和重启数。不能只根据浏览成功率认定投稿功能可用。
4. 测整站内存时另起一轮。按相同时刻汇总应用、节点、代理、数据库和临时统计进程的 PSS，避免重复计算共享页。分别报告预热后空闲、浏览最高、登录投稿与发布最高、停止负载后 6 秒和第 156 至 162 秒的中位数或峰值。单独列出未纳入的服务、临时文件与系统开销。

无需历史快照即可在 `backend/` 执行以下回归。测试通过真实路由、数据库和文件系统控制各请求何时交付正文。测试 Compose 把上传读取空闲超时缩短至 5 秒。

```bash
bash scripts/test.sh files::integration::
```

- 用慢速匿名请求占满接收名额，确认仍可查配额，第一个超额请求被限流，释放名额后能用原证明重试。另测传输中断，核对 408 和配额恢复。
- 让两份投稿文件中的第二份被等长内容替换，确认没有部分发布，修复后由审核员重新触发发布并核对两个成品。
