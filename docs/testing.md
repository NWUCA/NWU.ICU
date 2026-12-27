# 测试

## 仓库检查

在仓库根目录使用 Python 3.11 运行以下检查。最后一项需要 PowerShell 7。

```sh
python -B scripts/check_privacy.py --all
python -B scripts/check_privacy_test.py
python -B scripts/verify_gateway_test.py
python -B scripts/test_start_windows.py -v
```

隐私检查读取 Git 索引，测试会验证旧目录和新目录里的本地数据及嵌套 ZIP 即使强制暂存也会被拦截。网关测试模拟按摘要拉取镜像、核对标签和检查首页引用的脚本。Windows 启动测试在临时目录中模拟 Docker，覆盖原地升级、不同检出共用数据库、残留数据库卷和检查失败时保留原配置。这两组模拟测试都不会启动容器。

代码风格检查使用根目录的 [.pre-commit-config.yaml](../.pre-commit-config.yaml)。使用本地 pre-commit 时也选用 Python 3.11，避免旧版 flake8 在更高版本的 Python 下无法启动。

## 原生部署演练

在 Linux 上从仓库根执行下方命令。使用临时文件、模拟数据库与 systemd 操作，覆盖制品校验、权限、既有集群保护、配置漂移、升级回退、中断保护、存储空间和恢复点校验，无需 Docker 或 root。

```sh
python3 -IB -m unittest discover -s backend/deploy/native
```

[Native Linux release](../.github/workflows/ci.yml) 还会在 Linux x86_64 上运行[真实构建与校验](../backend/deploy/native/release.md#一键生成应用包和运维包)。验证脚本从同一提交重新生成运维包比对内容，核对两份 SHA-256，解包并复验前端、清单和 ELF 架构，最后执行包内程序的 `version --capabilities`。这一步无需生产配置或数据库。服务启动、反代和升级回退仍需在隔离站点演练。

验证新站从[全新安装](../backend/deploy/native/fresh.md)开始。需要无上下文复验时，只提供受信任的仓库检出、干净虚拟机访问方式、测试域名和三个空桶的本地模拟地址与合成凭据。禁止复用生产密钥或业务目录。核对制品、登录、重启、维护、异地备份取回、空实例还原和拒绝二次初始化。记录真实可见的 CPU、内存、交换和磁盘容量，单次记录放在 Git 之外。

存量站点的真实演练按[主手册](../backend/deploy/native/README.md)和[恢复说明](../backend/deploy/native/backup.md)使用独立站点、回环地址、空 PG17 集群和新目录。保留旧服务和原始恢复点。记录目标机器配置、提交号、二进制摘要、数据清单及 PostgreSQL 补丁版本。验证从备份恢复到暂停状态、显式启动、兼容版本回滚与再次升级。每轮验证搜索、目录、预览、直连、断流续传和统计。恢复后按[迁入说明](../backend/deploy/native/migration.md)核对内容差异，验收结束停止演练专用实例并核实启动策略。

在线备份额外检查以下场景。

1. 在测试站先预热并持续请求首页、CSRF、课程、资料目录和预览。用相同频率覆盖 `site.py --site "$SITE" backup` 前、中、后三段。分开报告浏览分位延迟与下载结果，记录样本数、失败数和发起位置。核对应用和数据库的 `MainPID`、`InvocationID` 及维护标志始终未变。
2. 让一条限速的 HTTP 206 下载跨越整个备份窗口，确认期间持续收到数据。另从 R2 直连读取前段，再经中继请求剩余字节，核对 Content-Range、ETag、总长度和拼接后的 SHA-256。勿记录签名 URL 或凭据。
3. 在备份期间持续产生测试下载记录。恢复到新空库后，在首次业务请求前核对每表行数和归档清单，确认快照后的新记录仅留在源库。另用隔离暂存桶或模拟对象服务测试匿名与私有投稿、引用被并发清理、暂存缺件和快照过期。失败时不应发布残缺恢复点、落下维护标志或重启服务。

**主桶访问与历史恢复。** 在本地 S3 模拟服务上使用合成数据，按[核验方式](../backend/deploy/native/backup.md#r2-核验)分开统计各桶的请求和字节数。关闭其他下载，清空本轮请求计数，保留桶中数据。

1. 建立多个目录项共用同一内容、空文件、超过 16 MiB 的文件和至少 6 个小文件。日常 R2 备份不应访问主桶。确认恢复点含 `objects.json`、本地图片、匿名与私有暂存，且没有已发布正文。
2. 主桶保留一个快照之后新增的对象。单独运行 `storage verify` 只应产生清单请求。常规恢复先核对所有清单页，再 GET 最多 5 个不同的非空引用对象，总计不超过 16 MiB。确认额外对象未下载或删除。仅有超大或空文件时应报告回读 0 个。
3. 分别模拟缺件、长度错误和仅一个可抽样对象的等长篡改。前两种应在主桶 GET 前失败，第三种应在抽样校验时失败。用独立的微型数据集验证 `storage verify --full` 能检出未抽中对象的损坏。首次迁入和审核发布仍须核对内容摘要。
4. 恢复带历史私有暂存清理任务的快照。确认清单核验失败时保留队列，成功后仅撤销私有暂存的过时清理任务，已有对象不被覆盖或删除。另用无私有待审文件的快照测试 `--rehearsal`，确认不改队列、不写桶。

前后测量固定机器、二进制和请求组合。分别记录应用与数据库 cgroup 的 CPU 时间增量、内存事件和 `smaps_rollup` 的 PSS。辅助进程与共享容器引擎单列，整机另报 `MemAvailable`。同样预热后多轮测量串行及并发 4 的本机请求，分别报告分位延迟、吞吐中位数和离散范围。公网下载、备份和恢复分别计时，避免混入接口测试。一次性日志只保留在 Git 之外。

## 单机精简部署演练

详见[单机发布手册](../backend/deploy/single/README.md)。在独立 Linux 主机上使用本地 rootful Docker、Compose 2.24.4+、Python 3.11+、Git、OpenSSL、Caddy 与 restic。确保 CPU 0 可用。主机工具测试需从 `backend/` 运行，真实入口测试只在隔离网络中启动。

```bash
export SINGLE_CADDY=$(command -v caddy)
unshare -n bash -ec 'ip link set lo up && python3 -B -m unittest discover -s deploy/tests -v'
```

准备两份不同提交的干净 Git 检出、对应预构建 runtime 镜像、带相同前后端 SHA 的原始前端 dist，以及固定 PostgreSQL 17 镜像。镜像已存在于本机，传给脚本的是完整 ID 或仓库摘要。禁止给脚本提供生产凭据、生产目录、生产项目名或真实外部服务。以下命令使用合成文件、随机测试密码及本地加密仓库，**不使用生产数据**。

```bash
python3 -B scripts/rehearse-single.py \
  --source "$OLD_CHECKOUT" "$OLD_IMAGE" "$OLD_DIST" \
  --target "$NEW_CHECKOUT" "$NEW_IMAGE" "$NEW_DIST" \
  --postgres "$POSTGRES"
```

脚本使用两组新建的 `nwuicu-test-UUID` 项目、`.env.test`、两份标准测试 Compose 配置和单机隔离覆盖，禁止容器访问外部网络。执行首装、拒绝二次初始化、拒绝受损的前端制品、升级、回滚、再升级、维护中断续作、加密备份、全仓校验、取回、新卷恢复、拒绝非空目标及损坏检测。核对原库容器 ID、隐藏文件字节、版本及队列。省略 `--target` 可单独演练首装和备份恢复。退出时仅停止该脚本创建的项目服务，复核默认开发栈。保留卷和脚本开头输出的私有目录，包含合成凭据和演练明文点。按隔离项目保存记录，不把私有日志写入 Git。

### 复核资源上限

使用单独测试机或网络命名空间。将 db、web、node、测试 Caddy 绑到同一逻辑核。四个叶 cgroup v2 分别设置 210、236、40、48 MiB 上限，禁止额外 Swap。用独立盘或文件系统配额约束数据库、前端、资料和上传可用空间，单独记录机器上未计入的系统与维护服务。仅在测试网络中对模拟站点进出方向分别整形。禁止改动宿主生产或共享网络。用 `docker inspect` 取得隔离项目的 Linux 宿主 PID，在负载期间采集。

```bash
python3 scripts/single_probe.py --db "$DB_PID" --web "$WEB_PID" \
  --node "$NODE_PID" --caddy "$CADDY_PID" --cpu 0 --seconds 60
```

按[性能测试](../backend/bench/README.md)固定数据、路径权重和请求数，客户端与模拟桶置于站点预算之外。预热和正式样本分开。检查吞吐、尾延迟、错误码、普通浏览对象请求数、PSS、扣除 inactive_file 的工作集、cgroup 总计费内存、CPU、OOM 和重启。各服务独立峰值可能不同时发生。模拟条件和时长必须跟随结果保存。

在无外部路由的网络内使用独立 CA 及测试桶模拟服务。至少测试直连失败后的同偏移 Range 接管、对象服务全故障与恢复、节点满载与超额 429、慢速匿名及账号投稿、低盘和传输中耗尽空间、审核发布、正文 SHA-256、私有待审对象被清理后从旧快照恢复。通过后再单独验证[历史归档接管](../backend/deploy/single/adopt.md)。模拟桶无法验证真实服务商鉴权、跨境时延与计费。

## 前端

在 `frontend/` 运行 `pnpm check`。首次使用或锁文件变更后先运行 `pnpm install --frozen-lockfile`。检查包括类型检查、ESLint、开发代理配置测试、Vitest 和生产构建。

前端 CI 还会验证网关启动时的站点配置和下载访问记录。要在本地复现，先完成前端构建，再在有 Docker 的 Linux 或 WSL 中进入 `frontend/` 执行。

```bash
python3 scripts/test_gateway_bootstrap.py
python3 scripts/test_download_observation.py
python3 scripts/browser-resume/run.py
```

浏览器测试还需 Node.js 和 Chromium，使用独立数据库和合成附件，详见[断点续传说明](../frontend/scripts/browser-resume/README.md)。

网关测试核对普通下载、下载观测与暂停新请求时的在途传输。后端的发布脚本测试另用模拟 Docker 命令检查切换顺序、同一 ID 的网关重启、暂停目录丢失、替换和失败清理。

### 交互回归

以下用例使用隔离环境中的样例账号和文件。浏览器回放时同时检查页面表现和服务端回读。

| 场景 | 验收条件 |
|---|---|
| 课程评价 | 准备一学期无三星、另一学期有三星的课程。选择前者后，三星显示 0 且禁用。反向选择星级检查学期数。手机翻页和切换条件后，编辑按钮完整可见。同名课的星号与详情均分一致。 |
| 深层回复 | 让通知指向预览以外的第 22 楼，阻断第一次目标请求。初次进入可看到重试入口，主动滚动或打字后保留位置。重试成功定位目标，不清空回复草稿。 |
| 全局搜索 | 从首页搜索并打开结果，在详情打开空搜索后关闭。返回首页再打开，条件保留并刷新结果。切换账号或主动清空后不可恢复旧关键词。 |
| 批量下载 | 搜索同名文件，按父目录区分并勾选，翻页后展开清单。微调关键词、进入文件详情再返回，核对仍匹配的文件。替换其中一项，确认只移除失效文件。搜索失败不显示零结果。打包完成后按 Esc，仍可选择保存。 |
| 投稿 | 修改待审核稿的目录和文件。关闭、按 Esc 或离开页面均需确认，继续编辑保留原修改。提交成功后延迟额度响应，历史记录立即出现，下一次提交等待额度更新。 |
| 公告 | 两个管理会话同时打开一条公告，分别改正文和优先级。后保存者应看到只读最新版，可合并到草稿，需再次保存。已过期的发布、隐藏、删除均应被拒绝，核对最新版本后再操作。 |

## 后端

在有 Docker Engine、Compose、Bash 和 `ss` 的 Linux 或 WSL 环境中，从 `backend/` 运行下列命令。Rust 工具链由构建镜像提供。

```bash
bash scripts/test.sh
```

脚本先后检查开发栈，以独立的 `nwuicu-test-<UUID>` 项目启动 PostgreSQL 和 Rust 测试容器。始终显式传递 `--env-file .env.test`、`docker-compose.yaml`、`docker-compose.test.yaml`。测试库只发布回环端口 `55432`，被占用时等待前一个任务结束。脚本只停止本次测试的 `db`，保留卷，不执行 `docker compose down`。如果曾用 `-p`、`-f` 或 `--env-file` 启动开发栈，先按原配置提供 `COMPOSE_PROJECT_NAME`、`COMPOSE_FILE` 或 `COMPOSE_ENV_FILES`。请避开含生产变量的终端。

可在 `backend/` 用 `bash scripts/test.sh community::` 筛选测试。使用同一锁文件运行 `cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings` 和 `cargo test --locked` 做本地检查。数据库用例默认显示为 `ignored`，完整脚本验证隔离环境后为主进程和 R2 测试子进程启用 `--include-ignored`。在完整脚本的最终汇总中核对 `0 ignored`。历史数据与基准见[后端验证说明](../backend/README.md)。

CI 使用校验过 SHA-256 的 `cargo-audit` 0.23.0 扫描整个 `backend/Cargo.lock`。本地安装同版本工具后，在 `backend/` 运行 `python3 -B scripts/audit.py`。[检查脚本](../backend/scripts/audit.py)用 `cargo tree --locked --target all` 核对默认功能下所有平台的正常、构建和测试依赖，按包名和版本精确匹配。已启用依赖的漏洞、依赖图错误和扫描失败都会阻止 CI 通过。锁文件中未启用的可选依赖和停止维护等警告仍会列出。直接运行 `cargo audit` 会对锁文件中的所有漏洞返回失败。

测试编排只在隔离库预加载 `pg_stat_statements`。[查询次数测试](../backend/src/community/integration/query_counts.rs)在同一请求前后读取计数差值，核对课程列表、搜索、最新评价、回复预览、未读数和会话列表的 SQL 次数上限。脚本串行运行测试，以免其他请求干扰计数。无需重置统计或调整开发库及生产库。

### 功能核对范围

[接口清单](../backend/src/api_routes.txt)以历史客户端可用的路径和请求方法为基础，展开留言、公告和各类消息。隔离测试向真实路由发送 OPTIONS 并核对 Allow，额外检查旧管理入口的重定向和退役的 ZIP 路径。它不验证每一组请求参数、响应正文和权限。下列测试使用构造数据覆盖行为。

| 领域 | 对应测试与人工复查项 |
| --- | --- |
| 资料目录与搜索 | [目录回归](../backend/src/files/integration/directories.rs)覆盖按层选择、目录改名与撤销、权限和黑名单、待审投稿、索引增量同步、变更缺失回退，以及本地、镜像与 R2 数据库目录。R2 用例使用隔离的 PostgreSQL 目录和合成数据。 |
| 登录、找回、校邮、Passkey、管理后台 | [账号](../backend/src/auth/tests.rs)覆盖账号生命周期、注册邮件发送失败后的重发和激活、空口令恢复、一次性证明、校邮链接并发消费、凭据注册和撤销。[注册表单](../frontend/src/components/user/loginNRegister/RegisterTabContent.test.ts)覆盖登录重发流程和注册响应丢失时的提示。[控制台](../backend/src/console/tests.rs)覆盖角色、内容编辑、并发锁与审核。邮件送达与真实设备认证仍需在受控测试站检查。 |
| 教师、课程、互动、私信 | [社区](../backend/src/community/integration.rs)覆盖检索、列表、软删除、并发重试、审核、公告可见性、未读状态与通知。[读音与高亮](../backend/src/community/phonetic.rs)覆盖词组与混输，前端另测字符区间。在线教务导入按[导入指南](../backend/deploy/course-import.md)验证。 |
| 文件、票据和审核 | [投稿测试](../backend/src/files/integration.rs)覆盖匿名归属、配额、慢速接收、超时、幂等、版本、篡改、审核、发布回滚和人工重试。[发布并发测试](../backend/src/files/integration/publication.rs)在 R2 读写、回读和删除期间检查单连接池可用、认领失效、目标冲突和清理重试。[通知测试](../backend/src/files/notice.rs)覆盖历史版本、顺序、邮件转义及无快照回退。[浏览器验收](../frontend/scripts/browser-resume/README.md)验证真实传输、过期、续传和本地 ZIP。另在实际移动设备检查临时容量、取消与保存。 |
| 远端文件和灾备 | [对象存储替身](../backend/src/files/r2/fixture.rs)及[镜像和恢复测试](../backend/src/storage/tests.rs)覆盖条件写、范围读取、暂存、清单核对、抽样预算、损坏修复和私有数据范围。按[历史迁移](../backend/deploy/rust-migration.md)核对原值与授权。实际桶的权限、时钟、预签名、浏览器跨域和故障切换需用独立测试桶验证。 |
| 账号权限和头像 | [改密](../backend/src/auth/tests.rs)核对历史密码的错误码和失败后的登录状态。[管理会话](../backend/src/console/tests.rs)核对连续续期和过期失效。[头像](../backend/src/files/integration/avatars.rs)核对图片校验、压缩、文件归属和系统头像。 |
| 附件并发与评价 | [媒体并发测试](../backend/src/community/integration/media.rs)在模拟 R2 写入和回读时暂停请求，核对无附件评价可提交、同内容去重、配额竞争和引用清理。另用独立连接持有文件锁，验证超时返回 503 和 `Retry-After`，释放后重试成功。 |
| 资料目录与下载统计 | [Sitemap 和统计接口](../backend/src/files/integration/reports.rs)核对父目录权限即时生效、多条件筛选、历史缺失字段、用户改名与分页。[XML 分页](../backend/src/files/document.rs)检查公开条目达到和超过一万条的边界。 |
| 评分与私信 | [课程评分](../backend/src/community/integration/ratings.rs)核对跨课程归一化、并发提交、回滚和重算。[私信接口](../backend/src/community/integration/messaging.rs)核对双向翻页、积压未读、跨设备回执与中途退出。[聊天窗口](../frontend/src/components/message/ChatView.test.ts)覆盖可见范围、前后台切换、遮挡、发送和重试。[消息中心](../frontend/src/views/message/PMLayout.test.ts)核对跨栏目草稿与换号隔离。 |
| 通知与告警重试 | [投递测试](../backend/src/files/worker/delivery_tests.rs)注入站内信确认失败，检查回滚、退避和去重。暂停外部发送后用同一连接池重入队列，核对接管前不会重复认领，旧任务也不能覆盖新结果。[R2 告警](../backend/src/storage/objects/usage_tests.rs)核对 UTC 跨月阈值、未配置渠道、发送失败和中断恢复，使用模拟发送器。 |

旧框架的调试页、自动生成的管理页面和历史服务端 ZIP 收据不纳入客户端合约。管理入口由新的控制台处理。客户端批量选择仍读取配置，后端只处理各文件的授权和传输。

单核 HTTPS 对照的请求组合、计时范围、投稿核验和内存采样见[单机基准](../backend/bench/README.md#单核-https-和慢速投稿)。

### 部署专项检查

```bash
bash scripts/test.sh --deploy-checks
python3 -B -m unittest discover -s deploy/tests
python3 -B scripts/recovery_smoke.py
```

第一条还会构建正式运行镜像并解析编排。主机侧 Python 标准库测试负责发布检查、快照、回滚、网关和恢复工具。检查跳过原因，部分主机用例需要 Linux 下的 root 权限、Docker CLI 或 restic。最后一条使用另一个独立项目验证双库备份恢复，不要与占用同一测试端口的任务并行执行。

[CI](../.github/workflows/ci.yml) 并行构建运行镜像和测试镜像。两项任务分别缓存编译好的依赖，PR 仅读取缓存。即使命中缓存，`runtime` 仍执行版本自检，`checks` 仍执行格式检查、Clippy 和单元测试。发布工具测试在 `Privacy and pre-commit` 中运行。配置分支保护时，保留 `Rust runtime image` 等原有检查，增加 `Native Linux release`。原生和容器两种发布都要求完整 CI 通过。

要在本地复现 CI 复用测试镜像的步骤，在 `backend/` 执行以下命令。只使用本次构建并载入本机的镜像，`--test-image` 跳过构建，镜像缺失时直接失败。日常开发仍使用 `bash scripts/test.sh`。

```bash
image="nwuicu-ci-test:$(cat /proc/sys/kernel/random/uuid)"
docker buildx build --target test --no-cache-filter checks --load -t "$image" . &&
  bash scripts/test.sh --test-image "$image"
```

核对 PostgreSQL 测试实际运行、开发栈前后状态相同。测试容器必须设置 `NWU_INTEGRATION=1`，否则脚本会在执行测试前报错。

### 中断与恢复

如果终端被强制关闭导致清理未执行，核对脚本打印的测试项目名，确认测试已结束后再手动停止该项目的数据库。

```bash
read -r -p '本次测试项目全名 ' project
[[ "$project" =~ ^nwuicu-test-[0-9a-f-]{36}$ ]] &&
  ENV_FILE=.env.test docker compose --env-file .env.test -p "$project" \
    -f docker-compose.yaml -f docker-compose.test.yaml stop db
```

如果误影响了原本运行的开发数据库，先核对原开发项目名、配置和数据卷，使用原开发参数恢复。以下适用于默认开发栈。若环境和 `.env` 均未配置资料目录，先执行 `export RESOURCE_STORAGE_HOST_PATH="$PWD/resource-storage"`。原本已停止的开发栈保持停止。在全新检出目录执行测试时，缺少本地 `.env` 则仅在只读状态查询中使用测试模板的默认值。

```bash
(
  set -eu
  docker compose up -d --wait --wait-timeout 90 db
  docker compose ps --all
  address=$(docker compose port web 8000)
  status=$(curl -sS -o /dev/null -w '%{http_code}' "http://$address/api/user/csrf/")
  printf 'HTTP %s\n' "$status"
  test "$status" = 200
)
```

确认数据库为 `healthy`，开发栈的 `web` 已恢复 HTTP、投稿、通知和定时任务，CSRF 接口返回 HTTP 200。若某个进程仍反复重启，先查看该服务日志，按需单独重启该服务并复查。
