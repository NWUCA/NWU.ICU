# 单机恢复与资料存储

> systemd 管理的 Rust 和 PostgreSQL 站点使用[原生部署手册](native/README.md)。单站容器使用[单机 Compose 手册](single/README.md)。下文适用于独立 gateway 部署。

本手册用于已有 gateway Compose 项目。systemd 单站见[原生备份和空机恢复](native/backup.md)。PostgreSQL 保存业务数据、权限、文件目录、版本及摘要。启用 R2 后，私有主桶是已发布资料的唯一在线权威存储，独立的备份桶保存 restic 加密恢复点。网页入口和下载节点可单独启用。

所有示例从固定发布的 `backend/` 执行。私有环境、清单、镜像导出、证书和测试记录都放在 Git 外。发布前按[生产手册](production-runbook.md)核对两个数据库、项目、卷、镜像和本次实际挂载。恢复工具在宿主机调用 restic 和 Docker。文件目录同步、校验与切换由应用容器中的 Rust 命令 `/nwuicu storage` 执行。启用投稿前核对[投稿暂存与审核](#投稿暂存与审核)。这份文档不自动安排发布、切流或数据删除。

## 1. 先验证当前网站可以恢复

准备 Linux amd64、Python 3.11 以上、Docker Compose、Git、restic 和一块权限受限的临时空间。建议使用加密磁盘。资料和备份使用不同私有桶及不同访问凭据。把恢复密钥、域名账户、二次验证恢复方式、原始镜像读取权限和可信代码提交保存在主机之外。

| 备份进程需单独设置的变量 | 用途 |
| --- | --- |
| `RECOVERY_SCRIPT` | 当前固定发布内 `deploy/recovery.py` 的绝对路径，每次发布更新定时任务引用 |
| `RESTIC_REPOSITORY`、`RESTIC_PASSWORD_FILE` | restic 仓库地址和独立口令文件。连接备份桶用专属 AWS 环境变量，勿把口令放进待备份目录 |
| `DB_CONTAINER`、`WEB_CONTAINER`、`GATEWAY_CONTAINER`、`UMAMI_CONTAINER`、`PROXY_CONTAINER` | 实际运行的容器名。业务库从数据库容器环境读取，`UMAMI_DATABASE` 默认为 `umami` |
| `ENV_FILE`、`MEDIA_STORAGE_HOST_PATH`、`RESOURCE_STORAGE_HOST_PATH` | 绝对路径，须匹配运行中 web 的环境及挂载 |
| `RECOVERY_CONFIG_DIR` | 至少包含一份非空文件。单独整理入口规则、TLS 恢复材料、Umami 私有环境、网络配置和部署参数，解开符号链接，排除备份密钥 |
| `BACKUP_WORK_DIR` | 独立私有临时目录。切换前预留整个本地资料、媒体和双库归档所需空间 |

初次对**全新空仓库**运行 `restic init`。现有仓库用 `restic snapshots` 确认能解密。在已加载上述变量的环境中执行以下命令。

```bash
umask 077
python3 deploy/recovery.py snapshot
restic snapshots --tag nwuicu-recovery-v1
```

- 备份前使用当前发布的 Compose 预检，核对运行中的 web 环境、数据库实例、网络别名、卷和文件挂载。环境文件或覆盖配置变更时先确认与运行实例一致。恢复资料目录须包含有效的私有配置，脚本仅能确认非空，仍需人工核对证书和各服务配置是否齐全。
- 复用双库备份脚本。归档全部解压检查并生成目录清单及 SHA-256，同批保存角色、扩展、表名、提交、实际镜像标识、服务端覆盖文件和站点摘要。仅支持两套独立专用库，数据库对象按各库原所有者恢复。自定义细粒度 GRANT 或多所有者需另存并复核。
- 本地和镜像模式下复制完整的媒体和资料树，包含空目录、隐藏管理目录、回收站和 README。复制后再比对文件和路径，发生变化时整轮失败。最终迁移前暂停写入、排空队列，避免数据库和文件跨时点。两个数据库分别转储。
- 从同一份业务库转储检查两类媒体引用、长度和已有摘要。本地模式与暂存树比对。R2 模式额外检查当前存储状态、未完成变更、目录父子关系和文件清单。按转储中的 `local_only` 标记将仍在使用的本地图片复制到快照的 `media/` 并校验大小与 SHA-256。按转储生成远端对象清单 `objects.json`。目录说明、回收站清单和缩略图随业务库备份。日常快照无需列举或回读主桶。
- restic 每次备份后回读清单，检查仓库元数据后才添加恢复点标签。默认不回读整个仓库。只有需要专项核查备份内容时，才运行 `python3 deploy/recovery.py snapshot --full`。此选项与主桶正文核验无关。选择带上述标签的 ID，定时任务使用[六小时定时器](systemd/nwuicu-recovery.timer)及[服务](systemd/nwuicu-recovery.service)。暂存目录必须私有。

## 2. 本地资料迁往 R2

使用私有 Standard 桶，禁用公开端点。按[环境示例](../.env.production.example)设置 `R2_ACCOUNT_ID`、`R2_BUCKET`、`R2_ACCESS_KEY_ID`、`R2_SECRET_ACCESS_KEY`。应用凭据只用于资料桶。对象路径为 `blobs/v1/<SHA-256>`，上传使用[条件写入](https://developers.cloudflare.com/r2/api/s3/api/)并回读校验。不要给这个前缀设置自动过期规则。

下文的 `dc` 来自 `source deploy/release-compose.sh registry`。先设置绝对路径 `ENV_FILE`，并按发布手册核对当前服务。每次更改模式都要使 web、投稿 worker 和 cron 加载一致的环境。

### 页面浏览与本地空间

| 内容 | 存放位置和读取方式 |
| --- | --- |
| 用户头像、教师头像、编辑器和公告配图 | 持久化的 `MEDIA_STORAGE_HOST_PATH`。切换后继续挂载到 `/app/media`，保留读写权限。镜像同步只登记这些图片的路径、大小和摘要。 |
| 目录说明和回收站清单 | 资料原件保留在主桶。同步或写入时将不超过 1 MiB 的内容同时写入本机 PostgreSQL。浏览时校验本地副本。 |
| 资料图片详情和目录说明插图 | 在同步或发布时生成本地 WebP 缩略图。页面请求 `inline=1&thumbnail=1`，沿用目录权限和下载验证。缺少缩略图时保留手动打开原图的入口。 |
| 非图片附件、资料原件 | 用户主动预览、下载或打包时从主桶读取。资料投稿中的图片遵循投稿和发布流程。 |

`mirror` 和 `r2` 模式下，保存用户图片前检查媒体盘可用空间，默认预留 1 GiB（`MEDIA_MIN_FREE_BYTES`）。匿名投稿的 3 GiB 上限单独计算。缩略图内容合计默认上限为 256 MiB（`RESOURCE_THUMBNAIL_MAX_BYTES`），数据库索引、日志和备份还需另留空间。单图最长边 1280 像素、最大 256 KiB。原图超过 32 MiB、1600 万像素、格式无法解码或预算不足时跳过生成。浏览时缺失本地内容不会自动从 R2 补取。

### 迁移步骤

1. 默认 `FILE_STORAGE_MODE=local`。在应用容器执行清点。清单含权限、来源版本和哈希，按哈希可识别重复内容。修复大小写冲突、符号链接和特殊文件后重新清点。

   ```bash
   dc exec -T web /nwuicu storage scan > "$PRIVATE_DIR/inventory.jsonl"
   ```

2. 保留上一步的清单至迁移结束。切到 `mirror`。首次同步记录两处根目录的设备和 inode，后续发现挂载变化时停止。同步时将单个文件复制到临时文件，校验和上传共用该副本，容器临时空间需容纳最大单个文件。所有业务读写仍以本地为准。应用记录变更，cron 每五分钟按最新路径处理一批，失败保留待处理记录。先同步存量，再核验。外部直接改盘、任务中断或对账差异都可以重跑全量扫描。并发同步受数据库锁保护。

   ```bash
   dc exec -T web /nwuicu storage sync
   dc exec -T web /nwuicu storage drain
   dc exec -T web /nwuicu storage verify
   ```

3. 可选设置 `R2_TRIAL_PATH` 为一个虚拟目录或文件的绝对路径。只有与本地来源版本匹配的单文件请求才从 R2 试读。清空该值关闭试读。对照同一文件的中文文件名、权限、预览、完整哈希、206、304、416 和 If-Range。存储拒绝读取时终止请求。
4. 暂停所有写入与定时同步，核查挂载和初始清单。只有在停写后才能使用 `--frozen`。对未记录的删除、目录移除、批量移除或清空整棵树，命令会给出差异路径及确认摘要。先排除漏挂和误删，再给同一命令追加输出中的 `--confirm <摘要>`。差异或批次改变时须重新审查。远端对象会保留。先处理校验失败，核对 `unreferenced_retained`，再生成最后一份本地恢复点。

   ```bash
   dc exec -T web /nwuicu storage sync --frozen
   python3 deploy/recovery.py snapshot
   dc exec -T web /nwuicu storage promote --frozen --baseline - < "$PRIVATE_DIR/inventory.jsonl"
   ```

5. `promote` 会完整比对本地、目录、业务引用、桶正文与初始清单。迁移期间发生的增删改也要按上一步核实差异后补充确认摘要。成功后数据库会记录 R2 为权威存储，禁止旧目录再次导入。继续保持停写，改为 `r2`，清空试读路径。验证 `/nwuicu storage verify`、`/nwuicu index`、投稿、管理、媒体、ZIP 和旧域名后开始写入。目录记录由业务库管理，改名和移动复用对象。搜索索引与静态产物可重建。保留原始迁移源和清单供核对及回滚，线上主机无需维护本地资料镜像。创建第一份 R2 模式快照并重复恢复演练。
6. 若要回本地，先停写并创建 R2 恢复点。在容器内挂载一个独立输出盘，执行 `/nwuicu storage export --frozen --target /export/new-tree`。目标必须全新。停写期间先把导出的两个目录挂到应用实际使用的 `/app/media` 和 `/resource-storage`，保持 R2 模式。使用同一套新挂载执行 `dc run --rm -T --no-deps web /nwuicu storage adopt-local --frozen`。命令会逐项核对路径、目录类型、SHA-256 和引用，成功后才登记本地挂载并开启新的迁移批次。随后将各服务改回 `local`，执行 `/nwuicu index` 再开放流量。以后再次迁移须重新清点，不能复用旧清单。
7. 如果本地镜像阶段检测到远端对象内容损坏，先用独立备份确认本地原件无误。停写后可用 `dc exec -T web /nwuicu storage repair --frozen --target 'resources/目录/文件.pdf'`。只允许从当前本地挂载修复对应摘要的错误对象，使用远端当前 ETag 作为写入前提。对象缺失时执行 `sync --full`。修复后重跑 `verify --full`。

### 投稿暂存与审核

`/upload` 允许游客向有权访问且允许投稿的目录提交资料。每次匿名投稿都要通过一次性验证码。签名 Cookie 关联本浏览器的匿名记录，清除 Cookie 会失去查询记录的凭证。匿名投稿不能编辑。

| 投稿来源 | 审核前存放位置 | 发布或拒绝后的处理 |
| --- | --- | --- |
| 匿名 | 本机 `guest-uploads` 持久卷，挂载到 `/app/guest-uploads` | 成功发布或拒绝后清理。发布失败保留原件以供重试 |
| 登录用户的新投稿和编辑中新加的文件 | `mirror` 和 `r2` 模式经后端写入私有桶 `R2_UPLOAD_BUCKET` 的 `pending/v1/`。纯本地开发沿用本机媒体目录 | 成功发布后清理，退回的文件保留 30 天供编辑 |
| 旧投稿 | 按原媒体路径读取 | 沿用原有清理流程 |

- 默认匿名总额度 `GUEST_UPLOAD_MAX_BYTES=3221225472`（3 GiB），每次最多 20 个文件、合计 100 MiB。服务端按文件总量预留空间并逐块检查实际长度。磁盘预留 `GUEST_UPLOAD_MIN_FREE_BYTES=1073741824`（1 GiB）。空间不足时提示注册或登录，账号使用个人额度。匿名总额度设为 0 可暂停新匿名投稿。
- `web`、`resource-worker` 和 `cron` 必须读写同一匿名卷。迁移和切换各组件期间暂停新投稿，避免旧 worker 处理新格式。回滚前核对匿名记录、未处理的暂存文件和待发布任务，旧代码无法识别这些来源。定时任务重试已通过和被拒绝的文件清理，并回收中断超过一天且没有数据库引用的本地目录。
- 登录投稿桶默认名为 `nwu-upload`，与正式资料桶同账户，关闭公开访问。可用 `R2_UPLOAD_ACCESS_KEY_ID` 和 `R2_UPLOAD_SECRET_ACCESS_KEY` 单独授权投稿桶读写和删除。两项均留空时沿用应用凭据，须确认它对两个桶都有所需权限。不要给待审对象统一设置过期规则。投稿桶不可用时不会改写到匿名卷。
- 审核下载和发布时校验新暂存文件的 SHA-256 和大小。发布时按正式存储模式写入资料目录，`r2` 模式使用主桶的 `blobs/v1/`。数据库快照包含投稿记录，正式资料清单不包含独立暂存区的文件。需要跨主机保留待审原件时，在停写后单独保存匿名卷和投稿桶，恢复后核对文件与记录再启动发布任务。

## 3. 主桶故障时的人工恢复

外部任务每天从 R2 主桶向 Dropbox 增量同步一次，只增不删。误删或主桶丢失时按[人工恢复](native/backup.md#主桶故障)补回缺失键。最近一次成功同步后的新增资料可能丢失。代码、容器镜像及其下载授权需另存，恢复清单只记录版本和镜像标识。

历史恢复点可能仍需已下架的原件。数据库回滚后保留主桶额外对象，禁止自动清理。旧版可选的 [NAS 工具](nas-copy.sh)会拉取正文，日常备份、部署和演练无需安装或运行。

R2 和 mirror 模式下，恢复成功后会撤销历史快照中的私有 `pending/v1/` 删除任务，保留实际对象。若绑定的镜像没有 `pending_cleanup_cancelled` 回执，新版 `prepare-restored-site.sh` 会在已核对的独立恢复库内完成这一步。禁止在运行中的站点执行恢复脚本。

## 4. 在空白主机恢复

只接受自己控制的备份仓库及受信任的 SQL 和配置。准备与备份相同的域名和站点身份，演练时隔离 DNS、邮件、推送、统计采集和清理任务，资料桶只读。要测试写入，使用独立测试桶和样例资料。

```bash
python3 deploy/recovery.py inspect --snapshot "$RECOVERY_SNAPSHOT"
python3 deploy/recovery.py preflight --snapshot "$RECOVERY_SNAPSHOT" --target "$RECOVERY_TARGET"
python3 deploy/recovery.py restore --snapshot "$RECOVERY_SNAPSHOT" --target "$RECOVERY_TARGET"
python3 deploy/recovery.py verify --snapshot "$RECOVERY_SNAPSHOT" --target "$RECOVERY_TARGET"
```

1. 用 inspect 查询提交和镜像，按[镜像说明](registry-images.md)准备新的干净检出和固定镜像，核对数据库镜像实际 ID。预检要求新目录、空项目、空闲回环端口和可用空间。另给数据库展开和镜像 预留空间。

   恢复时始终使用快照记录的 PostgreSQL 镜像和扩展版本。将 `POSTGRES_IMAGE` 设为清单 `images.db.ref` 中的完整摘要引用，后续启动继续使用同一配置。新安装可用官方 PostgreSQL 17 和 `pg_trgm`。历史快照若包含 `zhparser`，须先用原镜像、原版本恢复到独立卷并完成验证，再单独安排迁移。保留原卷和原镜像，切勿直接用新镜像启动原数据卷。
2. restore 先解密到新目录，逐文件核对清单，再创建随机命名的新卷，使用无网络的独立容器恢复角色和双库。遇错即停，旧卷不参与。恢复通过后读取 `restored.json` 中的卷名。失败的目录和卷保留，重试使用新目标。
3. 保留 `snapshot/` 原样，以副本适配新主机。把 `snapshot/config/` 的发布清单、站点摘要和覆盖文件复制到新发布根，另在仓库外复制 `site.env` 及 `private/`。配置新的 `POSTGRES_VOLUME_NAME`、`COMPOSE_PROJECT_NAME`、目录、入口和独立统计环境。先禁用可选下载地址。数据库镜像须与清单一致。设置与环境匹配的上传 UID/GID 和空静态、索引目录。
4. 本地版把 `snapshot/media` 与 `snapshot/resources` 复制到新的运行目录。R2 版将快照里的 `snapshot/media` 复制到新的媒体目录，空图片清单的快照可创建空媒体目录。资料目录使用空挂载，清空本地探针 `RESOURCE_TEST_PATH`，确认桶凭据和数据库引用。检查媒体目录的所有者和应用的读写权限。
5. 导出 `ENV_FILE`、`RECOVERY_TARGET`、`RECOVERY_SNAPSHOT` 和 restic 环境，运行 `bash deploy/prepare-restored-site.sh`。首次要求空项目，核对卷及镜像后写入 `preparing.json`。中途出错可原命令重跑，仅接受同一项目、快照、提交及数据库卷，允许已有匹配的 db 和从未启动的 web。它仅启动恢复的数据库，创建停止状态的 web。运行容器会逐项对照快照中的文件、空目录和摘要，R2 版按[主桶清单和随机抽样](native/backup.md#r2-核验)核对引用，保留所有额外对象。旧版镜像仍可能完整回读主桶，先核对版本和流量预算。通过发布预检后，检查迁移状态和文件引用，重建索引与站点摘要。核对待发通知和未完成投稿。默认报告待核验暂存数量。在 R2 模式下，单独运行 `/nwuicu storage verify --catalog-only --verify-staging` 会逐份核验本地匿名暂存和私有桶正文，产生 R2 读取请求。缺失的暂存需单独找回。不要执行首次安装初始化。
6. 按[发布验收](release-validation.md)分阶段启动 web 和 gateway。验证同源 API、登录、Passkey、课程、资料权限、旧域名、中文下载、续传和 ZIP。确认统计库历史。确认唯一写入者后再启动 worker 和 cron。演练保持后台发送和定时任务禁用，真实切换按发布手册观察。

## 5. 可选下载节点

网页入口与下载分离。可在入口主机使用[反向代理模板](download-node/entry.example.conf)，固定回源地址及证书名称。源站只信任该入口的确切来源地址并重写真实 IP。未启用入口时网页继续直达主站。

### 爬虫直连与规则更新

在站点环境文件中配置，修改后按部署方式重新加载应用。独立部署的下载节点也使用这两项配置，需与主站同步升级和配置。单机 Compose 会把站点配置传给节点。

```dotenv
R2_CRAWLER_DIRECT_ONLY=true
R2_CRAWLER_UPDATE_INTERVAL_SECONDS=86400
```

- 默认只允许识别出的爬虫从 R2 获取已发布文件。单文件下载、预览和 ZIP 中的文件授权只给短期直链，不给中转凭据。原生下载、旧链接、已签发的接管链接、远端附件和节点取件会在发送正文前重新检查，命中后返回禁止缓存的 307。即使直连慢或失败也不接管。若关闭浏览器直连或正在使用本地模拟桶，命中的文件正文请求返回 403。设置 `R2_CRAWLER_DIRECT_ONLY=false` 恢复普通传输行为并停止更新。
- 目录、页面、鉴权、HEAD、条件请求和数据库缩略图仍由站点处理。权限、验证码、版本检查及限流照常生效。该策略不改变本地文件、私有投稿或备份的访问方式。
- [ipverse](https://github.com/ipverse/bot-ip-blocks) 中专用于已知爬虫的 IPv4 和 IPv6 网段可单独命中。Meta、Yandex 等共享网段，以及部分由用户触发的服务，需要同时匹配该服务自己的 User-Agent。明确的爬虫产品标识如 `meta-webindexer`、`ClaudeBot` 和 `Googlebot` 仍可独立命中。筛选 [Arcjet](https://github.com/arcjet/well-known-bots) 的爬虫产品规则时检查名称边界和排除条件。普通浏览器、品牌词、通用 HTTP 库和未收录的 `bot` 后缀都不足以独立判定。UA 可以伪装，结果仅用于选择传输路径。
- 反向代理应覆盖外来转发头，在服务端用 `DOWNLOAD_TRUSTED_PROXIES` 明确指定实际可信的代理。仅指定固定跳数时，转发地址不参与爬虫或大陆出口判定。
- 主站和下载节点先用内置规则，启动时在后台分别从 `raw.githubusercontent.com` 检查两个数据源，默认每 24 小时再检查一次。单位为秒，`21600` 为每 6 小时，正数最短 60 秒，`0` 只用内置规则。不会上传访客 IP、请求路径或 User-Agent。本地模拟不联网更新。
- 更新携带 ETag，内容未变时不重复下载。每份数据最多 1 MiB，超时、格式错误、网段过宽或正则校验失败时保留该来源在内存中的上次有效版本，日志记录失败并在下个周期重试。规则更新即时生效。重启后先使用随包快照。维护内置快照时，从仓库根目录执行 `python3 backend/scripts/update_crawlers.py crawlers.json well-known-bots.json`，检查生成的变更并重新运行后端测试。

### 按网络出口限制中转

```dotenv
R2_MAINLAND_RELAY_ONLY=true
R2_MAINLAND_UPDATE_INTERVAL_SECONDS=86400
```

默认开启。上线前确认 `R2_BROWSER_DIRECT_ENABLED=true`，主站和独立节点均能从可信代理链获取客户端地址。已识别的爬虫优先遵循直连限制。其他请求按网络出口和[每月流量保护](#每月流量保护)选择传输方式。

- 大陆出口可按当前档位申请接管。境外用户在资料页主动下载单个文件且直连失败时，只有流量保护处于正常或降速档才可由主站同源续传。速度慢、预览和 ZIP 均不适用，来源未知时只走直连。
- 原生链接、旧链接、远端附件和已签发的接管票据也会复核。下载节点按实际取件方的地址判断。关闭浏览器直连时，受限请求会返回 403。
- 将 `R2_MAINLAND_RELAY_ONLY` 设为 `false` 并重新加载主站和节点后，正常及降速档可对各地普通用户提供中转。更严格的流量保护档位仍限制地区和用途。关闭流量保护后只按原有地区与爬虫配置判断，默认不提供境外失败接管。`R2_ACCOUNT_ID=local` 的本地模拟不启用区域限制。

未设置 `DOWNLOAD_CN_NETWORKS` 时使用随包的 [中国运营商 IPv4/IPv6 路由表](https://github.com/gaoyifan/china-operator-ip/tree/ip-lists) 中的 `china46.txt`。启动和后台刷新策略同上，周期单独配置。设置 `DOWNLOAD_CN_NETWORKS` 后优先使用该文件并停用大陆列表远程更新。主站与节点需挂载一致的自管文件。代理、VPN、漫游会改变网络出口，IP 分类不能确认人的实际位置。启用后建议用真实大陆和海外网络分别检查预览、下载、断点续传以及旧链接的文件名和打开方式，直链由存储端提供响应头。

### 每月流量保护

`TRAFFIC_GUARD_ENABLED=true` 默认在使用真实 R2 的主站 `web` 或 `serve` 进程中生效。每 15 秒读取一次 Linux 网卡，按本账期 **RX + TX** 计算。服务器中转同时消耗从 R2 接收和向客户端发送的流量。网卡上的备份、上传等流量也计入总量。浏览器直连的文件正文不经过 VPS。R2 的 A/B 类操作数另行统计。

首次启用前在[原生站点配置](native/site.env.example)或 [Compose 配置](../.env.production.example)中对照服务商面板填写以下值。配置在进程启动时读取。修改后按部署手册重新加载应用，保留原状态文件。月中首次启用建议填写面板已用总量，避免漏计应用启动前或主机上次重启前的流量。

| 配置与默认值 | 含义 |
| --- | --- |
| `TRAFFIC_MONTHLY_GB=500` | 每月额度，正整数。1 GB 按 1,000,000,000 字节计算 |
| `TRAFFIC_RESET_DAY=1`、`TRAFFIC_RESET_UTC_OFFSET=8` | 每月指定日零点重置，日期可取 1 至 31，短月取月末。UTC 偏移取 −12 至 +14 的整数小时，默认 UTC+8 |
| `TRAFFIC_INTERFACE=auto` | 留空或 `auto` 在 IPv4 和 IPv6 可用默认路由中只选一个出口，优先最小 metric，同值优先 IPv4。多出口主机可指定实际计费网卡名 |
| `TRAFFIC_INITIAL_USED_GB=` | 首次创建状态文件时填写面板本账期已用的双向总量，可带小数。留空且主机在本账期内启动时，采用当前网卡自开机以来的累计值。开机早于本账期时从首次采样起计 |
| `TRAFFIC_STATE_FILE=` | 留空使用 `GUEST_UPLOAD_ROOT/.nwu-traffic.json`。持久保存原子更新的状态文件及同名 `.lock` 文件，目录须可写。重启和新账期均不会重复加上初始用量 |
| `TRAFFIC_THRESHOLDS_PERCENT=60,75,85,90` | 逗号分隔的四个严格递增的整数百分比，取值 1 至 100 |
| `TRAFFIC_DYNAMIC_ENABLED=true` | 允许根据日均用量提前收紧或恢复。关闭后仍执行累计用量分档 |
| `TRAFFIC_TELEGRAM_ENABLED=true` | 复用 `TELEGRAM_BOT_API_TOKEN` 和 `TELEGRAM_CHAT_ID`，通过现有通知队列按账期和事件去重、重试，报告四档阈值、提前收紧和采样异常。首次未填面板用量也会提醒核对。缺少任一凭据时仍执行流量保护 |

以下按默认 500 GB 额度、默认阈值和地区限制说明。浏览器先直连 R2。表中的**失败**包括连接错误、传输中断或连续 3 秒没有新数据。慢速按每个完整的 5 秒窗口判断，表中速度是申请接管的门槛。

| 本账期累计 | 大陆出口可申请接管的条件 | 境外出口可申请接管的条件 |
| --- | --- | --- |
| 未满 300 GB | 失败或低于 500,000 B/s | 主动单文件下载失败 |
| 300 GB 起，60% | 失败或低于 200,000 B/s | 主动单文件下载失败 |
| 375 GB 起，75% | 仅失败，含预览、单文件及 ZIP 内文件 | 仅直连 |
| 425 GB 起，85% | 仅主动单文件下载失败 | 仅直连 |
| 450 GB 起，90% | 仅直连 | 仅直连 |

动态调整至少需要 24 小时的观测。以最后一档（默认 450 GB）为目标，剩余日均预算为目标减去本期已用量，再除以账期剩余天数。初始用量会扣减预算，观测日均只计算后续新增流量。日均超过预算时至少执行降速档，超过两倍时至少执行仅大陆失败接管档。用量放缓后可恢复，但不会放宽已触发的累计档位。动态调整不会提前触发最后两档。

原生站按以下示例替换站点代号，以站点身份执行只读的 `traffic-status`。Compose 在现有 web 容器中执行 `/nwuicu traffic-status`。

```bash
SITE=example
ROOT=/srv/nwuicu-$SITE
systemd-run --quiet --wait --pipe --collect --working-directory="$ROOT/current" \
  -p "EnvironmentFile=/etc/nwuicu/$SITE.env" -p "User=nwu-$SITE" -p "Group=nwu-$SITE" \
  -p UMask=0077 "$ROOT/current/nwuicu" traffic-status
```

- 核对 `interface`、`next_reset`、`opening_source` 和 `decision_at_sample`。其中 `used` 已包含初始用量，单位为字节。`early=true` 表示动态提前收紧。`stale=true` 表示该样本已过期或时钟异常。采样或写盘失败、保护决策满 60 秒未更新时，主站暂时只允许直连。检查服务日志、网卡和状态目录权限。
- 主机重启后追加新计数，某一方向的计数回退时单独按该方向当前值追加。同次开机切换网卡会重建基线，切换间隔可能漏计。跨账期的一次采样增量归入新账期。原生站在线备份只复制被引用的匿名投稿，空机恢复时另行核对状态文件与面板用量。
- Docker 默认仅读取容器网络命名空间，无法覆盖宿主机、其他容器或独立节点的全部流量。分档仅约束后续请求，不会切断在途传输。请预留采样间隔及其他业务的余量，实际计费以服务商为准，无法保证严格封顶。

### 浏览器下载和批量打包

默认启用 `R2_BROWSER_DIRECT_ENABLED=True`。如需临时停用浏览器直连，设置 `R2_BROWSER_DIRECT_ENABLED=False` 并按部署方式重新加载主站配置。关闭期间不再签发新的浏览器直链和接管凭据，已签发的直链在到期前仍可能有效。仅允许中转的请求可改用同源文件接口，消耗主站带宽并受限流。爬虫、区域或流量保护要求直连时可能返回 403。恢复时改回 True 并重新加载配置。

- 在切换到 `r2` 之前，给**私有资料桶**合并一条[只读 CORS 规则](download-node/r2-cors.example.json)，将示例来源替换为网站的完整来源（协议、域名、非默认端口，无路径和尾斜线）。仅在测试桶允许本地开发来源。参考 [Cloudflare 的 CORS 配置](https://developers.cloudflare.com/r2/buckets/cors/)。保持桶私有，投稿桶和备份桶无需网页读取权限。
- 资料页在开始预览、下载或读取 ZIP 内的每个文件时向 `POST /api/resources/file/transfer/` 提交 `path`。预览标记 `inline=true`，主动下载单个文件标记 `single=true`，ZIP 内的文件不属于单文件下载。主站核查目录权限与下载验证。在 `r2` 模式且直连开启时签发该内容版本的 5 分钟 GET 链接。直链在有效期内可复用，修改目录权限不能立即撤回已签发的 R2 链接。日志和错误报告中不要记录链接、票据或响应正文。
- 浏览器按授权返回的[当前档位](#每月流量保护)判断慢速或失败。有 `resume` 凭证且达到条件时，提交原路径、用途、凭证及触发原因，慢速时附带测速窗口数据。慢速申请被拒后继续直连，后续直连失败时还可申请一次。每个文件最多实际接管一次。主站校验客户端上报数据的一致性，无法独立验证浏览器到 R2 的网络状况。主站复核权限、请求者、内容版本、地区、用途和当前档位，签发最长 90 秒的接管地址。取件时再次检查。未上报原因的旧客户端仅在正常档按原范围接管。
- 已收到 N 字节时，接管请求从 N 开始，必须返回 206、正确的区间和总长度，以及与内容摘要匹配的 ETag。原连接在申请期间仍可继续下载。接管方追上进度并返回有效的新字节后才关闭原连接，重叠部分只写一次。如果 10 秒内未追上或校验失败，则继续使用仍然可用的原连接。
- 单机部署可设置 `DOWNLOAD_ACCELERATOR=local`，让主站的同源文件接口接管，无需单独的节点、令牌或回调入口。请求携带版本号和短期接管凭证，主站用原有权限和下载限流规则读取对应 R2 字节区间。此模式支持同一下载任务内的断点续传，不能在关闭页面后恢复，也无法在 R2 整体不可用时提供副本。
- 如使用独立节点，在主站配置一组 `DOWNLOAD_*_HOST` 和 `DOWNLOAD_*_TOKEN`，按下文准备 Rust 节点。将 [HTTPS 模板](download-node/transfer.example.conf) 中允许的来源替换为主站来源，并确认节点暴露 `Content-Range` 和 `ETag`。多组配置可用 `DOWNLOAD_ACCELERATOR` 选定一个节点，留空按 `hk`、`us`、`origin` 顺序取首个已配置的节点。留空且没有配置节点时，普通下载只尝试直连。预览和地区限制下的境外单文件失败接管固定使用主站同源接口。
- 浏览器按选择顺序生成无压缩 ZIP，沿用 `RESOURCE_ARCHIVE_ENABLED`、`RESOURCE_ARCHIVE_MAX_FILES` 和 `RESOURCE_ARCHIVE_MAX_BYTES`。默认每次最多 20 个文件、共 200 MiB。单文件没有打包上限。临时存储不可用时，32 MiB 以内可使用内存，更大的包需拆分，大单文件走浏览器原生下载。完成后点击保存，在此之前保持页面打开。
- 上线前在测试域名核对直连文件、中文路径 ZIP、第二个文件中途切换、取消和重新保存。核对完整内容、实际节点请求数以及 iPhone Safari、Android Chrome 和微信的保存及解压。批量下载只读取选择上限并逐个授权，临时 ZIP 只在用户浏览器中存在。首次切换前按[旧进程退役步骤](production-runbook.md#首次退役旧版打包进程)排空旧任务。

### 旧链接、原生附件和预览

以下地区和文件大小规则仅用于允许中转且未指定版本的同源 GET 入口。原生链接、旧链接和远端附件没有浏览器失败凭据，从仅失败接管档开始只能直连。浏览器分段接管和带 `v` 的原生附件由对应下载流程处理。原生附件在授权后遇到版本变化会返回 412，续传也需刷新目录重新授权。

| 主站配置 | 服务端自动行为 |
| --- | --- |
| 三组下载主机均为空 | 同源请求，主站从私有桶读取。无节点依赖 |
| `DOWNLOAD_HK_HOST` 和对应 `_TOKEN` | 大陆公开预览和普通附件 |
| `DOWNLOAD_US_HOST` 和对应 `_TOKEN` | 大陆公开附件大小达到 `DOWNLOAD_US_MIN_BYTES`，默认 10 MiB |
| `DOWNLOAD_ORIGIN_HOST` 和对应 `_TOKEN` | 非大陆及未知地区直连部署主站的资料虚拟主机。网页入口经中转时必须配置，才能绕开网页入口 |

- 主机名使用中性域名，不带协议或路径。各节点凭据独立随机生成，至少 32 个 ASCII 字符。可选设置 `DOWNLOAD_CN_NETWORKS` 为容器内可读的大陆 IPv4/IPv6 CIDR 文件，每行一个网段，支持 `#` 注释，最大 8 MiB。服务在请求时每 10 秒最多检查一次文件，修改时间或长度变化时重载。自管文件缺失、解析失败或地址未知时视为来源未知，只有允许中转时才使用 origin 线路。
- `DOWNLOAD_TRUSTED_PROXIES` 仅填写实际 gateway 对端及其上游可信跳点的地址或窄网段，逗号分隔。服务从右向左取首个非代理地址。配置有固定跳数但没有可信网段时，转发地址只供统计和限流，下载不进入大陆线路。代理链和直连行为见[访问统计](resource-browser.md)。
- 在与目标系统相同的 Linux 架构和兼容的 glibc 环境中，从 `backend/` 运行 `cargo test --locked` 和 `cargo build --release --locked`，把 `target/release/nwuicu` 安装为 `/usr/local/bin/nwuicu-download`，用 `ldd` 验证动态库完整。部署的每个节点使用[独立服务](systemd/nwuicu-download.service)和[HTTPS 传输模板](download-node/transfer.example.conf)，主站直连地址也使用该服务。各自设置 `NODE` 为 `hk`、`us` 或 `origin`，以及自己的 `NODE_TOKEN`、`R2_ACCOUNT_ID`、`R2_BUCKET` 和可到达主站鉴权接口的 `AUTH_HOST`。不分发 主站密钥、R2 密钥或数据库访问权。
- 路线在服务端自动确定，页面和链接不提供选线入口。浏览器通过 307 直连目标域名。普通附件首次请求的票据有效 5 分钟。公开预览、HEAD 和单段 Range 允许在 `DOWNLOAD_RESUME_TTL` 内再次授权，默认 86400 秒，从签发时起算。每次均复核节点、权限和文件版本。HEAD、304 和无效分段由节点使用授权元数据回答。需要正文的 GET 使用短时[预签名地址](https://developers.cloudflare.com/r2/api/s3/presigned-urls/)取件。超过有效期须重新打开原地址。限权目录、绑定票据和启用下载验证的请求不路由至独立下载节点。浏览器打包按单文件授权决定传输路径。
- 跳转时只暂存统计归属 10 分钟。节点首次写出从文件开头起算的数据后向主站报告，按原去重规则统计发起下载。回执失败可能少计，预览、HEAD 和非起始分段不计。节点日志用匿名跟踪号、票据摘要前缀关联授权、状态、实际写出字节和耗时，包含失败请求。首字节耗时在节点写出时测量，不能证明用户接收成功。外层反代也要避免记录查询串。关闭某条线路时移除对应配置并按正常流程更新主站。没有故障探测、重试切线或动态权重。

### 请求限制与缓存

本版本下载票据升级为 v2。启用节点前先更新 Rust 服务，再启用对应的主站配置。旧票据需要从资料页重新获取。保持网关与节点的 `proxy_cache off`。目录和搜索使用数据库与本地索引。页面自动显示的图片和目录说明由主站本地提供，无需访问下载节点。媒体和资料原件的 HEAD 只读取目录元数据。

主站直读、媒体下载和节点取件在 PostgreSQL 共用每分钟计数。节点使用签发票据时写入的地址摘要，重复使用链接或更换票据仍受限。IPv4 按地址、IPv6 按 /64 计数。优先使用 `DOWNLOAD_TRUSTED_PROXIES`，未配置时限流使用 `TRUSTED_PROXY_COUNT`。确保最外层覆盖访客传入的转发头，检查不同访客的来源能正确区分。校园网共享出口可能需要提高上限。

| 配置 | 默认值 | 含义 |
|---|---:|---|
| `R2_DOWNLOADS_PER_MINUTE` | 240 | 每个来源每自然分钟的取件上限。R2 直链签发和续签共用另一份同等额度，不占用中继取件次数 |
| `R2_SMALL_RANGE_BYTES` | 16384 | 按实际可读长度计算，小于此字节数的单段请求额外计数 |
| `R2_SMALL_RANGES_PER_MINUTE` | 60 | 每个来源每分钟允许的小分段次数，包含在总次数内 |

超限返回 429 和 `Retry-After`，不访问 R2。小分段单独超限时仍可使用剩余的整文件额度。HEAD、304、416、307 和下载回执不扣次数。浏览器打包按文件授权，R2 直连不扣 VPS 的每分钟额度。

### 用量与提醒

在应用容器执行 `/nwuicu storage usage --days 7` 可查看最近七个 UTC 日及对应自然月的汇总。查询只读本地数据库。A 类包括上传、分片和列举，B 类包括对象读取及元数据查询，`node_GET` 已计入 B 类。主站按实际发送请求计数，包含分片与分页。节点按获准读取正文的次数估算。浏览器直连 R2 的 GET 不经过应用。直连授权时系统按预计分片数计入 `node_GET`（小文件为一次），刷新签名不重复计数。实际值会受到取消、过渡版本客户端、重试和中继接管影响。管理页的下载统计包含去重后的直链签发，无法据此判断实际 GET 次数或保存成功。中途取消、应用事务回滚、独立脚本、外部同步、restic 和其他桶都会使估算与账户账单不同，最终以 Cloudflare 为准。

生产 `cron` 在 `mirror` 和 `r2` 模式下每 15 分钟检查 UTC 当日、昨日和相关月份，并定期清理过期限流记录。也可手动运行 `/nwuicu storage usage --notify` 检查用量。默认日阈值为 A 类 25,000、B 类 250,000，月阈值为 A 类 800,000、B 类 8,000,000。可在[环境模板](../.env.production.example)中调整 `R2_DAILY_ALERT_A/B` 和 `R2_MONTHLY_ALERT_A/B` 对应的四项配置。

未配置 Telegram 机器人或聊天 ID 时，每个周期每类达到阈值后只记录一次警告并保留标记。两项均已配置时，发送成功才提交对应的告警标记。发送失败会回滚该标记并向调度器报告失败，下一轮重试时跳过已提交的告警。如果 Telegram 已收到消息但数据库提交前进程中断，重试可能重复发送。告警不会停止网站服务或对账户费用设置硬上限。

## 6. 本地验证

按[测试说明](../../docs/testing.md)执行完整测试。在后端目录的 Linux Docker 主机运行 `python3 -B -m scripts.recovery_smoke`，使用两套独立测试项目验证角色、扩展和双库样本。主机装有 restic 时补跑 `python3 -B -m unittest deploy.tests.test_recovery`。这些测试不会验证生产域名、真实桶权限或跨境线路速度。
