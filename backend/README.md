# NWU.ICU Rust 后端

`nwuicu` 是一个 Rust 2024 程序。HTTP、管理后台、定时任务、投稿发布、对象存储操作和可选下载节点使用同一份源代码和锁文件。生产镜像仅包含程序、必要动态库、证书、时区和公开的反代模板，使用非 root 用户。Python 仅用于宿主机的发布检查、备份编排、测试及基准工具。服务进程不需要 Python、Go、Redis 或独立消息中间件。

## 结构与资源边界

| 模块 | 责任和约束 |
| --- | --- |
| [main](src/main.rs)、[lib](src/lib.rs)、[config](src/config.rs) | Axum 和 Tokio，统一响应、错误、配置、主机名、请求体、CSRF 入口和优雅退出。默认 4 个异步执行线程、128 个并发处理中的请求。长连接与流式正文还应由入口代理限制。 |
| [db](src/db.rs)、[migrations](migrations/) | 标准 PostgreSQL 17、SQLx、显式事务与行锁。默认每进程 1 到 8 个连接，池上限可调至 4 到 64，获取超时 5 秒。迁移有事务级互斥锁，启动检查版本、关键列、约束和索引。 |
| [auth](src/auth/)、[console](src/console/)、[admin](src/admin.rs) | 会话摘要、CSRF、注册激活、改密、校邮、验证码、限流、用户资料和隐私设置。旧 PBKDF2-SHA256 口令登录成功后转 Argon2id，散列计算最多同时两项。员工权限、Passkey 临时提升、凭据撤销和后台审计独立检查。 |
| [community](src/community/)、[import](src/import.rs) | 学院、教师、学期、课程、评价与回复、评分统计、互动、举报、公告、留言、私信、未读通知和教务导入。审核和计数更新在事务内串行处理相同目标。 |
| [files](src/files/) | 资料目录、权限继承、搜索、SSR 与旧链接、限流与票据、上传和审核、回收站、附件、投稿状态机及后台发布。上传接收上限 `UPLOAD_RECEIVERS` 默认 8，完整收件后并行处理上限 `UPLOAD_CONCURRENCY` 默认 3。普通表单限制 2 MiB。 |
| [storage](src/storage/)、[transfer](src/transfer.rs) | 本地目录、镜像同步、R2 对象目录、内容校验、灾备清单、统计与可选下载节点。读写进程检查数据库权威端，配置与已切换的权威端冲突时停止启动。 |
| [ops](src/ops.rs) | 按上海时区调度，记录最后成功的时间段，下一轮补做未完成的周期。会话锁保证同一时间只有一个调度器执行。 |

开发和[小内存单机](deploy/native/README.md)用 `serve` 共用连接池。独立 gateway 部署按发布顺序将 `web`、`resource-worker`、`cron` 拆成三个独立进程，复用同一镜像。使用容器部署时优先在构建机产出镜像，按[发布说明](deploy/registry-images.md)验证固定摘要。

### 运行检查

- 生产环境的 `FRONTEND_URL` 用于账号邮件，填写 HTTPS 来源，不带账号、路径、查询串或片段。与 `SITE_ORIGIN` 同源时，把主机名明确列入 `ALLOWED_HOSTS`。前端单独部署时，在 `CSRF_TRUSTED_ORIGINS` 中列出完整前端来源。缺省的 `SITE_ORIGIN` 沿用 `FRONTEND_URL`。可用 `nwuicu site-config` 提前校验。
- 全站搜索、`/api/resources/search/` 和 `/disk?q=…` 共用搜索额度。超限返回 HTTP 429 和 `Retry-After`。资料页首次加载复用服务端的搜索结果或限流提示。匿名搜索同时受 `SEARCH_ANON_RATE`（每浏览器默认每分钟 30 次）和 `SEARCH_ANON_IP_RATE`（每个 IPv4 地址或 IPv6 /64 默认每分钟 300 次）限制。任一维度拒绝请求时，另一维度不扣额度。登录用户沿用账号限额。反向代理后请核对 `DOWNLOAD_TRUSTED_PROXIES` 或 `TRUSTED_PROXY_COUNT`，避免全站共用代理地址。配额留空会停用对应维度，`SEARCH_RATE_LIMIT_ENABLED` 控制整个搜索限流。
- `healthcheck` 用 CSRF 接口检查 HTTP 存活。直接向应用发起 `GET /readyz` 会用服务的连接池查询数据库，限时两秒，成功返回 200，失败返回 503。队列和存储需要分别检查。处理请求时出现的 5xx 可通过响应头 `x-request-id` 关联日志。在 `RUST_LOG=warn` 下也能按该标识查找路由模板和可识别的错误类别。日志省略请求参数及原始错误正文。

### 投稿与通知队列

常驻的 `resource-worker` 和 `serve` 独立轮询发布和通知队列。`resource-worker --once` 仍先处理一份投稿，再尝试投递一批通知。两条队列用 `processing` 和数据库时间 `locked_at` 标识本次认领，时间戳缺失或超过 15 分钟可重新认领。旧 worker 的确认和失败回写只对原认领有效。用 `queue-probe` 观察等待、重试和失败数量。

[资料发布](src/files/worker/publication.rs)先检查整批目标路径。R2 私有暂存读取、不可变对象条件写入、完整回读与预览生成在事务外完成，长任务每分钟续期。安装时重新核对投稿归属、版本、文件清单、目标路径和同名冲突，目录、审核结果和发件箱记录一起提交。本地文件安装保留原来的硬链接凭据和回滚流程。私有暂存引用与清理日志一起更新，提交后再删除无人引用的对象，失败由定时任务重试。并发冲突留下的主桶对象按[恢复策略](deploy/native/backup.md)保留。

本地原件、匿名投稿、发布硬链接和远端暂存对象都通过 `pending_cleanup` 记录清理意图。发布时解除暂存引用、登记清理和审核通过在同一事务提交。提交后先清理本地文件和硬链接，再用最多 2 秒尝试删除整批远端暂存。正常停机时仍执行本地清理。

每日任务处理到期投稿，并按每页 100 条重试本地清理。匿名投稿从接收开始到提交结束持续锁住 `.receiving`，即使超过 24 小时也跳过正在接收的目录。

镜像和 R2 模式的 `upload-delete` 任务每 10 分钟选取最多 100 个到期的远端暂存键，逐个核对引用。每轮共 15 秒，包含等待数据库连接、查询和保存进度的时间。单键最多 5 秒，扣除保存进度所需时间后，若不足 5 秒就把下一个键留到下一轮优先处理。已引用的键会跳过，删除失败的键在游标回绕后重试。

`queue-probe` 的 `publish.cleanup` 给出到期清理记录数 `due` 和最早到期时间 `oldest_due`。`referenced` 和 `receipts_due` 分别统计到期记录中仍有引用的文件和待清理的发布硬链接。`requests_due` 单独统计符合清理条件、尚未解除暂存引用的投稿。若持续积压，先检查存储权限和引用，保留日志行供重试。尚未建立清理表的旧库返回 `null`。

[通知投递](src/files/worker.rs)在事务内认领至多 50 条同组、同渠道、同收件人的记录，释放连接后发送邮件或 Telegram，再用短事务确认或记录退避。站内信与发送状态在同一事务中提交。外部服务已接收、本地确认前进程退出时仍可能重复投递。

## 开发、命令和测试

按[开发说明](../docs/development.md)核对原有卷、媒体和配置。新安装从 `.env.sample` 开始，更换密钥及测试邮箱参数，确保挂载可写。开发 Compose 仅 `web` 和 `db` 两个服务，`AUTO_INIT=true` 会自动迁移和初始化，切勿指向未经演练的历史库。新单机使用[原生安装](deploy/native/fresh.md)，独立 gateway 部署使用[首装流程](deploy/first-install.md)，`web` 本身不执行迁移。

从 `backend/` 运行下列检查。工具链由 Dockerfile 固定到 Rust Stable 1.91.1。容器内测试使用临时文件和隔离数据库，不读取真实邮箱、对象桶或通知令牌。

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
bash scripts/test.sh --deploy-checks
python3 -B -m unittest discover -s deploy/tests
python3 -B -m scripts.recovery_smoke
```

普通 `cargo test --locked` 将数据库集成用例列为 `ignored`。运行 `bash scripts/test.sh` 可在隔离库中执行全部用例。安装 `cargo-audit` 0.23.0 后运行 `python3 -B scripts/audit.py` 可复现 CI 的 RustSec 检查。完整的隔离约束、前端、网关、Chrome 和恢复步骤见[测试说明](../docs/testing.md)。详细的负载模型与环境变量见[基准方法](bench/README.md)。

在已经过发布预检的容器内使用 `/nwuicu` 及下列子命令。一次性操作使用该发布配套的一次性容器。

| 子命令 | 用途 |
| --- | --- |
| `migrate --plan`、`migrate`、`migrate --check` | 查看版本、事务迁移、只读检查。已有业务库不要运行 `init`。 |
| `init`、`create-admin` | 新站初始化和按环境变量创建管理员。空 R2 新站要求空库、空目录、两个可列举的独立空业务桶。核对持久化的两个头像与账号。 |
| `passkey enroll USER`、`passkey list USER`、`passkey revoke USER --credential-id ID` | 管理凭据，注册结果只在私有终端使用。全部撤销使用 `--all`。 |
| `web`、`serve`、`resource-worker`、`cron` | 生产 HTTP、合并开发运行、发布及通知、周期调度。两个后台命令均可用 `--once` 运行一次，cron 会立即执行清理。 |
| `update-semester`、`recalculate`、`reindex` | 更新学期、重算评分和有效评价统计（`recount-reviews` 只修正评价数和最近评价时间）、按主键每批 128 行重建课程、教师及评价的拼音与向量和评价显示文字。 |
| `crawl-course-list` | [离线教务导入和旧课合并](deploy/course-import.md)。 |
| `index`、`storage`、`download-node` | 资料索引、[存储迁移](deploy/recovery.md)和可选只读下载节点。 |
| `download-stats` | 查看 [R2 下载测速记录](deploy/single/README.md#可选的下载线路统计)。启用后，通过 Passkey 验证的资料管理员也可在「资料管理 → 资料维护 → 下载测速」按普通下载或预览筛选，查看速度与完整来源 IP。 |
| `storage verify`、`storage prepare` | [R2 核验](deploy/native/backup.md#r2-核验)。`verify` 默认只核对清单，`--sample` 追加随机抽样，`--full` 按需回读全部引用，`--catalog-only` 供日常备份检查库内目录并跳过主桶访问。`prepare` 在 R2 恢复时默认抽样。`--verify-staging` 另查暂存正文。 |
| `clean-auth`、`clean-uploads`、`clean-unused-file` | 清理到期认证记录和投稿暂存。无引用附件默认仅预览，核对结果和备份后才能给最后一项传 `--yes`。 |
| `recover-publication-receipts` | [原生维护工具](deploy/native/README.md)在本地或镜像站点停机时调用。仅清理能与已批准投稿及目标文件核对的发布硬链接，保留暂存原件。单次限时 30 秒，可重复执行。 |
| `site-config`、`publish-site-bootstrap`、`check`、`healthcheck` | 生成公开配置、原子发布页面片段、核对站点和数据库、探测 HTTP 就绪。 |

## 搜索与文件

[词典](src/community/readings/README.md)编入只读区。中文与拉丁字母混合输入按短语匹配读音，记录原文字符边界，统一大小写并合并重叠高亮。PostgreSQL 的 `pg_trgm`、GIN 和全文向量做候选选择，按原文和拼音相似度排序，以主键打破平局。单条查询共享命中集和计数，只补当前页的关联数据。极短检索词、宽泛查询和深分页仍需衡量候选集规模。词典外的人名和歧义读音需要用真实错例持续补充。

[浏览器打包](deploy/resource-archives.md)逐个文件取票，服务器不生成 ZIP。单文件支持 Range，浏览器流式下载校验版本，R2 直连有失败接管。匿名投稿使用独立本地暂存和约 3 GiB 共享预算。登录投稿在配置的对象存储模式下使用私有暂存桶。自动图片和页面预览优先使用本地数据。仅保留 AVIF 原件传输，不引入 AVIF 编解码器。R2 主桶是已发布资料的唯一在线权威存储。数据库保存目录、权限和哈希。用户图片及未发布的匿名和私有暂存另随恢复点保存。

### 管理面板 IP 归属地

资料管理员通过二次验证后，下载统计的 IP 排行、下载明细、测速明细和单个 IP 筛选会显示网络出口的大致归属地和运营商。每次仅查询当前报表可见的地址和明确指定的单个 IP，结果以 `ip_locations` 随原接口返回。历史记录按当前库查询，无需迁移。网段筛选不推测整个网段的位置。代理、校园网或漫游可能改变出口，未收录的字段显示未知。下载分流仍使用[独立的大陆网段表](deploy/recovery.md#按网络出口限制中转)。

`serve` 和 `web` 启动后先在后台加载缓存，再从 [ip2region 官方仓库](https://github.com/lionsoul2014/ip2region/tree/master/data) 分别检查 `ip2region_v4.xdb` 和 `ip2region_v6.xdb`。仅访问 `raw.githubusercontent.com` 上的两个固定文件，不发送访客 IP 或请求信息。上游[不定期发布数据](https://github.com/lionsoul2014/ip2region/blob/master/README_zh.md#xdb-更新)。默认每 24 小时检查一次，使用 ETag 避免重复下载。设置 `IP2REGION_UPDATE_INTERVAL_SECONDS` 可调整周期，正数限制在 1 小时到 365 天之间。`0` 或本地模拟桶 `R2_ACCOUNT_ID=local` 只读已有库。隔离演练可设为 `0`。

缓存位于服务私有的绝对路径 `$TMPDIR/nwuicu-ip2region/`，不放进站点发布目录或业务备份。Linux 下要求 `TMPDIR` 为真实目录，组和其他用户不可写，缓存子目录权限为 0700。容器未持久化临时目录时，重建后会重新下载。离线安装可在启动前将上述两份 XDB v3 放入该目录，确保服务用户有读取权限。

两份库各自定时检查，依次写临时文件，每份上限 64 MiB。空间检查为匿名投稿保留完整额度，另留投稿、暂存和媒体三个磁盘下限的最大值。通过文件头、索引、地址段及文本校验后原子替换，立即生效。更新失败保留上次可用库，可在应用日志中查找 `ip2region`。网络错误从 15 分钟起逐次加倍重试，最长等待一个检查周期。空间不足或文件校验失败则等到下个周期。首次下载完成前或缓存目录不可用时，报表仍可显示原 IP 和统计数据。

### 慢速上传与单机容量

在 R2 模式下，`POST /api/upload/` 先检查个人配额和可复用的附件。新非图片附件在事务外执行条件写入和完整回读校验，再按文件生命周期锁、用户行锁的顺序复查配额与去重结果，最后提交目录和附件记录。并发上传相同内容时可共用一个存储路径，每个 UUID 单独计入配额。若上传期间额度已被占用，接口返回 413，不登记附件，主桶中的不可变对象按[恢复策略](deploy/native/backup.md)保留。数据库等锁超时（`55P03`）和连接池获取超时统一返回 503、`server/busy` 和 `Retry-After: 2`。

用户投稿、媒体和管理上传共享两项进程内限制。接收名额从读取正文前一直持有到请求结束，默认最多 8 个请求持有临时文件。收完全部文件后才申请存储处理名额，默认最多 3 批并行校验、入库和写入对象存储。等待上传数据不占用数据库连接。任一表单字段或数据块等待超过 `UPLOAD_IDLE_SECONDS`（默认 60 秒）就终止请求，持续传输的大文件没有固定总时长限制。

接收名额已满时返回 429 和 `Retry-After`，此时未消费匿名验证码凭证，也未划拨匿名磁盘配额。网页只有在明确收到 `429` 和单一的 `files/throttled` 错误后，才允许同一笔匿名投稿在取得验证码后的 30 秒内手动复用一次凭证。更换目标、文件、登录身份或离开页面时清除凭证。服务端配置的有效期更短时以服务端为准。代理提前关闭连接时浏览器也可能只收到网络错误，此时再次提交需要重新验证。超过空闲时间返回 408，提交时请重新验证。高峰前核对代理缓冲策略、主机临时目录、匿名卷和每批大小上限。不要用大幅增加并发数的方法缓解磁盘不足。接收名额和存储名额均按进程计，多个实例不会共享，匿名共享额度仍由数据库互斥和实际目录用量控制。

隔离 HTTPS 复测可给服务和下载节点分别设置 `HTTP_EXTRA_CA_FILE`，文件内放单张用于测试服务的 PEM 根证书。它会增加该进程共用 HTTP 客户端的信任范围。普通公网部署留空，私钥不得挂载给业务服务。

### 审核通知和失败重试

审核通过和退回时保存当时的版本、目录或退回理由。登录用户的站内信和邮件按接收人及渠道合并，同一批内按事件编号排列，历史记录缺少快照时沿用原正文。匿名用户回到原浏览器查看进度。

站内信写入和同批任务的 `sent` 确认一起提交。确认失败时回滚该批新增的站内信，累计各任务的失败次数，依次等待 1、5、15、60 分钟后重试。第五次失败后任务进入 `failed`。

已入队的 Telegram 消息如果缺少机器人凭据或目标会话，任务按失败退避，连续五次失败后进入 `failed`。设置了部分参数、迁移旧任务或轮换凭据时检查 `common_resourcenotificationoutbox` 的渠道、状态和尝试次数。只记录任务标识和状态，避免在日志中输出通知正文或凭据。

### 测试通知渠道

拥有通知管理权限的管理员通过 Passkey 验证后，可在「通知设置」页（`/manage/notifications`）单独测试各渠道。Telegram 使用服务器配置的管理群组。邮件发往当前管理员的主邮箱，主邮箱为空时使用已验证的校邮。调试模式下停用邮件测试。邮件服务器接受请求后，仍需查看收件箱确认送达。

测试直接发送固定内容，不保存或读取事件开关，不进重试队列。每位管理员每个渠道每分钟最多发起 3 次。新增渠道时，在 [渠道清单和发送逻辑](src/admin/channels.rs) 中登记渠道并接入发送函数，管理页会自动显示测试按钮。

## 迁移与回滚

首次升级先完整阅读[历史数据核验](deploy/rust-migration.md)、[生产手册](deploy/production-runbook.md)和[更新速查](deploy/quick-update.md)。核对旧版数据库镜像、数据库卷、文件挂载、暂存桶、权限与两份备份。禁止将已经创建的数据库目录直接换给另一发行版。登录升级口令、管理权限变更和新投稿一旦发生，回滚必须核对并处理切换后的写入。
