# 单机 Compose 发布手册

systemd 与原生 PostgreSQL 站点使用[原生部署手册](../native/README.md)。已有单站恢复点可按[迁入说明](../native/migration.md)在独立新实例中恢复。

面向已运行 Caddy、单核、内存和磁盘紧张的 Linux 主机。下文所有命令假定操作员已获授权。首装、从旧站接管、恢复历史点是三个入口，各自要求独立的新根目录和空卷。已有站点使用升级流程。

## 运行边界

| 组件 | 工作 | 单机默认值 |
| --- | --- | --- |
| 宿主 Caddy | TLS、静态目录、旧域跳转、同源 API 和维护页 | 本地压力演练单独预留 48 MiB，复用宿主时按整机实测调整 |
| web | 一个 Rust `serve` 进程同时处理 HTTP、投稿、通知和定时任务 | 236 MiB，连接池 8，最多 128 个并发请求处理器、8 路收件和 3 路入库 |
| db | 官方 PostgreSQL 17，同时持有任务队列 | 210 MiB，共享缓冲 48 MB，工作内存 2 MB，最多 40 个连接 |
| node（按需） | 直连失败时的下载中转，复用 Rust 镜像，只持节点密钥 | 40 MiB，最多 4 条正文流，合计目标 80 Mbit/s |

容器禁用额外 Swap，数据库使用独立命名卷，应用只读根文件系统。宿主仅发布回环地址。日志轮转每份 8 MiB，每服务最多 3 份。宿主 Caddy 由原有服务管理，工具不会改变同机其它站点或其资源限制。站点容器上限合计 446 MiB，启用节点后 486 MiB。还要给内核、Docker、Caddy、同机其它应用、临时维护容器、restic 和磁盘缓存留余量。不要在该主机并行构建或将大型上传放在 tmpfs。

- 主机无需额外运行 Nginx、Redis、Umami、独立 worker、cron 容器或 ZIP 服务。旧站的统计库仍须按旧站手册独立备份。切换前核对统计功能的需求，精简站点默认关闭统计。
- 资料选择与 ZIP 拼装在浏览器完成。普通浏览使用目录、摘要和本地图片，下载优先由浏览器直连 R2。节点上限只约束代理正文，无法限制直连、其它应用、协议开销或总月流量。按机房统计口径对进出流量设月度告警，另监控 R2 操作数。限速不是费用封顶机制。
- 单进程减少了连接和进程数量。进程重启会同时暂停 HTTP、调度与发布。数据库保留未完成工作，外部通知仍可能重复。按下面的验收项观察积压和失败重试。此配置不提供双机高可用或无停机升级。

## 浏览器直连与单机续传

确认资料已切换到 R2 且资料桶允许[站点来源的只读 CORS 请求](../recovery.md)后，在私有配置中启用以下设置。只使用本机接管时，留空各组下载节点的主机和令牌。无需开启 node、增加子域名或暴露新端口。

```dotenv
FILE_STORAGE_MODE=r2
R2_BROWSER_DIRECT_ENABLED=true
R2_CRAWLER_DIRECT_ONLY=true
R2_CRAWLER_UPDATE_INTERVAL_SECONDS=86400
R2_MAINLAND_RELAY_ONLY=true
R2_MAINLAND_UPDATE_INTERVAL_SECONDS=86400
DOWNLOAD_ACCELERATOR=local
```

以下续传策略适用于普通客户端。已识别的爬虫默认只获 R2 直连，主站和可选节点都不会为其转发文件。详见[爬虫直连与规则更新](../recovery.md#爬虫直连与规则更新)。

默认按[每月流量保护](../recovery.md#每月流量保护)分档。大陆出口可按当前档位申请接管，境外出口仅在前两档主动下载单个文件且直连失败时可申请。未知出口只走直连。应核对主站和节点均能识别可信代理链，区域判定和关闭方式见[区域配置](../recovery.md#按网络出口限制中转)。Compose 默认只能统计 web 容器的网卡，其他服务的流量需单独预留。

启用浏览器直连后，单文件下载、ZIP 打包和资料页的「打开预览」共用传输 Worker，先用短期授权链接读取 R2。失败包括连接错误、传输中断或连续 3 秒没有数据。慢速按 5 秒窗口内所有直连分片合计的平均速度判断，正常档低于 500 KB/s、降速档低于 200 KB/s 可申请续传。已读 N 字节时，验证返回的 206、Content-Range、版本和实际字节，确认没有从头重下。每个文件最多申请两次接管，包括[断流后重新授权](../recovery.md#浏览器下载和批量打包)。切换限于当前任务，关闭页面后不会恢复临时文件。原生下载仍使用同源入口。仅独立节点受 NODE_MAX_TRANSFERS 和 NODE_MAX_MBPS 控制，同源接管消耗主站带宽。

下载 Worker 对小于 8 MiB 的资料发起一次 GET。8 MiB 起使用 4 MiB 的闭区间 Range，尾片按实际剩余长度读取，最多并行 3 片。分片大小由服务端授权响应中的 `range_bytes` 指定，缺失或为 0 时走单路。分片复用同一个 R2 签名链接，校验区间、长度和对象 ETag 后按顺序写入。ZIP 的文件之间仍然串行。长下载在申请下一片前检查有效期，剩余不超过 60 秒时通过原有续传凭证刷新 R2 链接。刷新不延长凭证寿命，不创建第二次下载事件。如果需要香港接管，先保留预读窗口内已经收全、ETag 与首片相同且连续到文件末尾的分片。香港只发一路 Range，从当前写入位置补到这些尾片之前。没有可复用的尾片时读取到文件末尾。未收全的预读片在接管后会被丢弃。浏览器原生保存不走该逻辑。

文件详情和服务端渲染的预览按钮均指向 `/disk/…?preview=1`。预览页为 PDF、文本和受支持的图片在授权、续签和接管时传入 `inline: true`，由同源服务接管。浏览器收齐文件后再展示。大文件使用浏览器私有文件系统，无法使用 Worker 或临时空间不足且文件超过 32 MiB 时，退回原有同源预览。原生预览、旧链接和缩略图保留原行为。预览不增加资料下载次数。

升级前先检查是否有长下载。对只读且数据库兼容的测试站，可以用另一个回环端口验证新版 web，先平滑切换入口，再等待旧连接结束。生产站按下文维护窗口停写与备份，避免同时运行两套后台任务。

### 可选的下载线路统计

`DOWNLOAD_STATS_ENABLED=true` 会在 R2 模式下记录下载来源的完整 IPv4 或 IPv6 地址，用于按运营商网段分析。默认关闭。启用前检查 HTTPS 入口以实际客户端地址覆盖转发头，Rust 仅信任直接相连的代理。若站点前面另有 CDN 或用户使用代理，记录的可能是出口地址。若有路径白名单，仅额外放行同源 `POST /api/resources/file/report/`，保留 CSRF 校验。首次启用在已备份后按升级流程运行 `migrate`（单机工具加 `--migrate`），在旧版业务库上只新增 `nwu_download_metrics` 表及索引。关闭开关或回滚旧镜像都不必删除表。

`DOWNLOAD_STATS_RETENTION_DAYS` 统一控制测速记录的保留天数、管理页面和命令行的最长查询范围。未设置时默认 **30 天**（720 小时），允许 1 至 65535 的整数。空值或非法值会导致后端启动检查失败。升级后若要维持原来 7 天的保留期，请显式设置 `DOWNLOAD_STATS_RETENTION_DAYS=7`。调整后让所有后端实例使用同一份新配置重新启动，刷新管理页面即可，无需重建前端。缩短期限会在下次清理时删除超期记录，延长无法恢复已删除的数据。

通过 Passkey 验证且拥有「管理资料文件」权限的管理员，可在「资料管理 → 资料维护 → 下载测速」查看结果，也可从 `/admin/` 的「资源」进入。启用前请核对该权限的分配范围。管理接口 `GET /api/management/resources/download-metrics/` 返回首次授权时记录的完整来源 IP 和当前保留天数 `retention_days`。页面默认查询近 24 小时，每页 20 条，时间选项随保留天数调整。可按单个 IPv4 或 IPv6 地址、CIDR 网段和完整文件路径筛选，也可点击明细里的 IP 或路径筛选。筛选参数会出现在接口请求中，注意限制代理日志的访问范围。

「传输类型」默认选中「全部」，可切换到「普通下载」或「预览」。接口参数 `kind` 支持 `all`（默认）、`download` 和 `preview`。每行的 `kind` 标明传输类型。汇总、明细和分页共用筛选条件，切换类型会保留时间、IP 和文件路径筛选并回到第一页。

页面按浏览器的文件授权逐条显示，包括「打开预览」发起的直连和转中继传输。原生下载、只有服务器计数的原生预览分段请求和未关联的接管请求不列入测速。文件路径根据当前目录匹配，找不到时显示路径摘要。原「下载统计」继续使用去重后的下载事件，不计预览。

直连和中继分别以 **P50（中位数）** 为主指标，同时显示 P10、P90、均速和样本数。每次文件授权在每条有正耗时的线路上各贡献一个样本，采用该线路的累计有效字节数除以累计耗时。计时期间收到零字节算 0 B/s，未上报或耗时为零显示「—」且不计样本。按筛选范围内全部样本的未取整速度线性插值计算分位数，最后取整到 B/s。均速仍为该线路总有效字节数除以总耗时。进度、失败和取消的有效测量都参与统计，翻页不影响汇总。

启用测速时，浏览器为每个文件每 15 秒提交一次累计进度，完成、失败或取消时另交最终结果。进度沿用原授权和上报接口，重复或过期的进度不会回退计数。服务器只保存最近一次有效测量，最终上报会替换进度并锁定浏览器测量数据。切换中继、续传或刷新签名不会增加样本。关页、断网或浏览器暂停可能使上报丢失或延迟。页面刷新后显示的「仅有进度」表示尚未收到最终结果，不能据此判断传输仍在进行。首次上报前中断可能只留下授权。

也可在应用容器中运行以下只读命令。`--hours` 默认为 24，最小为 1，最大为保留天数乘以 24，明细最多 100 行。命令行默认不展示 IP。只有可信运维人员在受控终端需要明细时才使用 `--with-ip`。可按 IPv4 或 IPv6 网段、完整逻辑路径过滤。示例使用文档保留网段。根据有日期的本地运营商网段表查询，避免向第三方提交用户 IP。网络归属不一定等于实际接入运营商。

```sh
/nwuicu download-stats --hours 24 --limit 0
/nwuicu download-stats --hours 6 --network 192.0.2.0/24 --limit 20
/nwuicu download-stats --hours 1 --path '/示例/讲义.pdf' --with-ip
```

- 一次下载中每个文件单独计数。ZIP 在浏览器生成。`grants` 是授权总数，`reports` 只计最终上报，`partial` 只计有进度但无最终上报的授权（明细 `status=progress`）。未上报数为 `grants - reports - partial`。只有 `status=complete` 表示完成。
- `attempted` 记录尝试，`switched` 只计算从 R2 实际接管新字节的上报。原因有连接失败 `connect_error`、中断 `interrupted`、停滞 `stall`、低速 `slow`。进度说明在真正接管后才把句号改为 `~`，同一个 ZIP 保持该标记。
- 重新授权会沿用该文件首次获准接管的触发原因和同一条计量记录。触发原因不能说明最终失败原因。主站日志中的 `upstream_timeout`、`upstream_read`、`upstream_eof` 分别表示等待 R2 正文超时、读取出错、提前结束。根据日志事件区分已续读与最终失败。`consumer_dropped` 表示下游在读完前释放了响应，无法区分网络断开与主动取消。持续不足 60 秒的此类记录仅在调试级别输出。
- 在主站服务日志中查找 `download client diagnostics`，可对照 `status` 与[浏览器下载故障标签](../recovery.md#浏览器下载和批量打包)区分换签、分片、接管、中转及本地写入问题。相同标签每份有效报告只记录一次，重试成功的报告也会保留标签。标签仅用于排查，不在统计表中持久化。
- `trigger_at` 是发起切换时的字节数，`range_start` 是浏览器请求的起点，`resume_at` 是中继真正接手的位置，均从 0 起算。直连在等待中继时可能继续前进。速度单位为 B/s。`reused_tail_bytes` 记录成功复用的直连尾片字节，已计入 `direct_bytes`。直连用有效字节（包含复用尾片）和接管前的耗时（含等待），中继用接管的有效字节和从发出中继请求到结束的耗时，两个时段可以重叠。客户端观测只能用于诊断。
- `server_bytes` 在本机 Rust 输出响应正文时独立累计，包含重试、接管时的重叠以及预读，含分列的预览 `preview_bytes`。中止只计已输出的部分。它与浏览器实际采用的 `client_relay_bytes` 分列，无法推算 TCP 确认字节、协议开销或机房账单。R2 直连正文和独立下载节点流量不会经过这里。后台计量最多 32 个并发写入，单次超时 250 毫秒，过载或宕机可能漏记。
- `preview_direct_bytes` 和 `preview_client_relay_bytes` 分别记录预览页上报的直连、中转有效字节。`preview_bytes` 只累计主站输出的预览正文，与 `server_bytes` 有包含关系。命令行的下载汇总只统计普通下载。预览传输的耗时和速度也可在命令行 `recent` 的 `initial=preview` 明细中查看。原生预览没有浏览器上报。
- 表中保留首次授权 IP、随机传输编号、路径摘要、大小、时间和传输指标，不写账号、Cookie、浏览器标识或链接。原生直取和原生预览按服务器请求计量。含完整 IP 的明细应限制访问。web 启动时及之后每 15 分钟按下载开始时间分批清理超过保留期的记录，关闭采集后仍清理。原有下载事件、反向代理日志与包含该表的数据库备份各自按其独立保留策略处理。

## 构建并保留可恢复制品

在受信任的构建机，从已推送、通过测试的完整 Git 提交干净检出。工作目录为仓库根。准备与服务器匹配的 Linux 架构。前端步骤和摘要见[入口与前端](edge.md)。生产镜像从可信仓库按发布记录的完整摘要获取，或线下传输经校验的镜像归档。下例只在构建机执行。

```sh
set -eu
REV=$(git rev-parse HEAD)
test -z "$(git status --porcelain)"
docker build --target runtime --build-arg BACKEND_COMMIT="$REV" \
  -t "nwuicu-rust:$REV" backend
docker image inspect "nwuicu-rust:$REV" --format '{{.Id}}'
```

独立保存 Git 提交与来源、镜像摘要和可恢复副本、PostgreSQL 固定镜像、原始前端 dist、打包后清单摘要、操作系统架构及入口配置。优先用仓库摘要。离线使用完整本地镜像 ID 时，先在空机演练导入并核对 ID。主机仅需 Docker Engine、支持 `!override` 的 Compose 2.24.4+、Git、Python 3.11+ 标准库、已配置的 Caddy，以及异地备份用的 restic。Python 只编排主机操作，应用镜像没有解释器或 Shell。

## 准备固定版本

在服务器受信任的 root 会话中切到该提交的独立干净检出。以下变量指当天经过校验的制品。`IMAGE` 与 `POSTGRES` 必须已存在于本机，使用 `仓库@sha256:…` 或 `sha256:…` 完整值。不得使用浮动标签。`DIST` 指原始前端目录，或按[入口说明](edge.md)使用 `--gateway` 从配套网关镜像离线提取。每个站点选定一个不改变的绝对物理根目录。使用新路径前先检查磁盘、同名卷、监听和现有数据。

```sh
set -eu
umask 077
ROOT=/srv/nwuicu
TOOLS="$PWD/backend/deploy/single"
REV=$(git rev-parse HEAD)
ENV_FILE=/etc/nwuicu/single.env
: "${IMAGE:?}" "${POSTGRES:?}" "${DIST:?}"
docker version
docker compose version
docker image inspect "$IMAGE" "$POSTGRES" --format '{{.Id}} {{.Architecture}}'
df -h /srv /var/lib/docker
df -i /srv /var/lib/docker
ss -ltn
```

首次从 [环境模板](../../.env.production.example) 在 Git 外创建 root 所有的 0600 文件，保持上级目录私有。替换全部 `CHANGE_ME` 占位值。已有站点从上一版本私有配置副本修改，保留密钥、WebAuthn RP ID、业务库身份及浏览器标识。只使用审阅过的字面值，敏感值按 Compose env 文件规则单引号引用。不要在 Shell 中 source、打印或提交该文件。配置生产邮件、管理员及站点信息，并逐项确认以下配置。

```dotenv
SITE_HOST=site.example.org
FRONTEND_URL=https://site.example.org
SITE_ORIGIN=https://site.example.org
ALLOWED_HOSTS=site.example.org
CSRF_TRUSTED_ORIGINS=https://site.example.org
ADMIN_PUBLIC_URL=https://site.example.org
WEBAUTHN_RP_ID=site.example.org
WEBAUTHN_EXPECTED_ORIGINS=https://site.example.org
RESOURCES_WEBSITE_URL=https://old.example.org
DEBUG=False
CAPTCHA_TEST_MODE=False
SINGLE_WEB_PORT=18000
SINGLE_NODE_PORT=18081
FILE_STORAGE_MODE=local
GUEST_UPLOAD_MAX_BYTES=1073741824
GUEST_UPLOAD_MIN_FREE_BYTES=1073741824
SPOOL_MIN_FREE_BYTES=1073741824
MEDIA_MIN_FREE_BYTES=1073741824
NODE_MAX_TRANSFERS=4
NODE_MAX_MBPS=80
```

示例将匿名投稿总量降至 1 GiB，按磁盘余量调整。收件每写入最多约 2 MiB 重新检查文件系统可用空间，登录用户低盘时可收到 507，匿名配额不足时返回 413。并发写入、入库复制、WAL 和备份仍可能消耗余量。按最大单件、中转临时副本、待审总量和至少一份完整恢复点核算空间。资料全集超过本盘容量时，在空间充足的离线迁移机完成迁移和 R2 切换，再以 R2 恢复点迁入目标机。不能把历史大目录直接同步到小盘。

```sh
python3 -B "$TOOLS/site.py" --root "$ROOT" prepare --commit "$REV" \
  --env "$ENV_FILE" --image "$IMAGE" --postgres "$POSTGRES" --dist "$DIST"
```

比对输出的前端 SHA-256 与可信构建记录。发布目录在 `$ROOT/releases/$REV`，私有环境副本在 `$ROOT/private/$REV.env`，根目录派生独立项目名。运行数据在 `$ROOT/data` 的 media、resources、guest-uploads、tmp，子目录属 UID/GID 10001。不得手工覆盖已准备的版本、配置、挂载或 `current` 链接。配置也随版本固定，变更配置时准备新提交。服务起停和快照共用文件锁，禁止其它任务绕开锁写入。

## 首次启用

- 新空站、本地存储才执行下面的 `install`。工具创建新 PostgreSQL 卷并执行一次 `init`，后续 `AUTO_INIT=false`。已有业务资料使用[旧站接管](adopt.md)，已有单机快照使用[空机恢复](backup.md#从空机恢复)。不要用空站步骤覆盖历史数据。
- 用[入口说明](edge.md)配置独立的 Caddy 环境与对应端口。生产入口切换前保持外部流量隔离，通过回环检查站点。检查宿主机文件读取权限及防火墙，确认只有 Caddy 对外监听。变更前备份已有入口并单独验证其它站点。
- 安装后用 `status` 查看版本、服务、存储模式及队列，再检查文件和权限。全流程保留 PostgreSQL 实例，禁止用 `docker compose down` 或删卷解决故障。

```sh
python3 -B "$TOOLS/site.py" --root "$ROOT" install "$REV"
python3 -B "$TOOLS/site.py" --root "$ROOT" status
python3 -B "$TOOLS/site.py" --root "$ROOT" run storage verify --verify-staging
```

## 启用对象存储和备用节点

准备私有的主桶、独立投稿桶并按[存储说明](../recovery.md)配置 CORS、最小权限凭据、浏览器直连和告警。填写 `R2_ACCOUNT_ID`、`R2_BUCKET`、`R2_ACCESS_KEY_ID`、`R2_SECRET_ACCESS_KEY`、`R2_UPLOAD_BUCKET`。建议配置单独的 `R2_UPLOAD_ACCESS_KEY_ID` 和 `R2_UPLOAD_SECRET_ACCESS_KEY`。清空 `R2_TRIAL_PATH`。只有 `FILE_STORAGE_MODE=r2` 且设置 `DOWNLOAD_HK_HOST` 才启动节点。该值是独立小写裸域名，配置至少 32 字节的独立高熵 `DOWNLOAD_HK_TOKEN` 及[节点入口](node.caddy)。节点要能经 HTTPS 到达主站授权接口及对象服务。节点无数据库和对象密钥。节点并发受 40 MiB 内存预算约束，只允许设置为 1 至 4。

- 全新空站直接使用 R2 时，按上面准备 r2 配置，在 `install "$REV"` 后加 `--promote`。它先初始化本地库，在停写状态下建立目录、同步、全量核验再切换。首次正式使用前测试主桶读写、私有投稿、审核和旧点恢复。
- 现有 local 站点先在独立环境验证全量同步、费用和停写时长，并完成可取回的异地备份。用新提交准备 r2 配置，数据库结构保持不变。运行 `python3 -B "$TOOLS/site.py" --root "$ROOT" promote "$REV"`。工具采集停写快照，扫描本地目录作为基线，以 mirror 模式同步，校验全量内容后才登记 R2 权威端。出现未确认的批量删除会停止，禁止略过。保留原盘，完成全部验收并再做一次 r2 快照。
- `mirror` 供既有镜像站迁入或恢复使用。需要长时间在线预同步或反向导出时，在独立迁移环境执行[分阶段存储迁移](../recovery.md)，保留全部清单与停写校验。不可直接改 `FILE_STORAGE_MODE`、改桶或用旧版本强行回退权威端。

## 日常升级与回滚

若预检显示 `[ ] frontend monitoring` 或 `[ ] frontend diagnostics`，按[前端监控升级](../rust-migration.md#前端监控升级)确认回退版本能识别 v10 账本，再用 `upgrade "$REV" --migrate` 升级。

若预检显示 `[ ] upload edit receipts`，按[投稿编辑回执升级](../rust-migration.md#投稿编辑回执升级)检查恢复点，使用 `python3 -B "$TOOLS/site.py" --root "$ROOT" upgrade "$REV" --migrate` 停服升级。启动后核对投稿编辑记录，兼容回退时保留回执表。

若预检显示 `[ ] resource index changes`，按[资料索引升级](../rust-migration.md#资料索引升级)核对恢复点，将下方升级命令改为 `python3 -B "$TOOLS/site.py" --root "$ROOT" upgrade "$REV" --migrate`。停服切换且无其他写入者时，无需额外重建。启动后检查投稿选目录和资料搜索。

若预检显示 `[ ] review search`、`[ ] submission receipts`、`[ ] course classification` 或 `[ ] course indexes`，先按[业务库升级说明](../rust-migration.md#评价搜索升级)核对停写时间和磁盘空间，再用 `upgrade "$REV" --migrate` 升级。即使只有课程索引待迁移，也要为五个索引、WAL 和临时文件预留空间。全新安装自动建立索引，回滚兼容的旧版时保留函数和索引。

在候选提交的干净检出中，按上节准备 `REV`、配套制品、配置和 `TOOLS`。核对制品来源、主机空闲内存、可用磁盘与 inode、Caddy 片段差异、运行队列和业务兼容性。不要同时切换域名、回环端口、密钥身份、数据库卷、桶或权威端。新版本沿用原数据库镜像。先确认异地可用恢复点，并在隔离环境演练候选迁移。确认维护窗口，暂停外部写入和手动操作。

```sh
PREVIOUS=$(basename "$(readlink -f "$ROOT/current")")
python3 -B "$TOOLS/site.py" --root "$ROOT" status
python3 -B "$TOOLS/site.py" --root "$ROOT" backup --push
python3 -B "$TOOLS/site.py" --root "$ROOT" upgrade "$REV"
python3 -B "$TOOLS/site.py" --root "$ROOT" status
```

`backup --push` 会有一次独立停写。常规升级也会自动生成本地停写点，可在服务恢复后用 `backup.py push "$POINT"` 推送这个点。磁盘有限时，将 `--points /mnt/backup/points` 放在动作前，使用独立私有挂载。备份、停机、健康检查和排空耗时计入维护窗口。生产主机上不要自建 Swap 编译。

1. 工具验证已有服务与目标的镜像、前端、配置、数据卷与数据库，预检迁移计划。默认只接受兼容现有结构的代码。经审查确实有待执行迁移时，在升级命令末尾显式加 `--migrate`。该模式会在关闭入口前调用候选版本的 `site-config` 校验邮件链接来源和限流配置。配置错误时保留原服务，迁移后的完整检查仍须通过。不得以该参数绕过未知模式或版本异常。
2. 创建 `maintenance` 触发 Caddy 503，停止应用和已启用的节点，检查正常退出，再校验快照。数据库容器始终保留。若备份失败，尝试恢复原服务。收到退出异常时保留维护标记，先查明是否有未完成的工作。
3. 验证新版本结构和存储，启动并检查容器与同源 JSON 接口，再原子切换 `current`、开放流量。普通升级启动失败会尝试重新启动旧版本。迁移或权威端切换失败保留维护标记，禁止自动逆向修改数据。
4. 确认代码与现存数据兼容时，可执行 `python3 -B "$TOOLS/site.py" --root "$ROOT" rollback "$PREVIOUS"`。回滚也会先备份。命令不会倒退数据库、已发通知或已发布的文件。发现非兼容迁移时保持外部隔离，选择向前修复或在独立空站恢复旧点，逐笔处理切换后的新写入。

## 中断与灾难恢复

先隔离外部访问和其它写入者，查看 `current`、`maintenance` 中的提交号、准确项目对应的容器状态、退出码、日志、卷、文件和数据库。不要删除标记绕过检查。数据库停止时先按项目标签、镜像和卷确认原容器，再用 `docker start` 启动该容器并等待健康，禁止创建替代库覆盖现场。

- 原版本仍与数据库、权威端相容时，运行 `python3 -B "$TOOLS/site.py" --root "$ROOT" resume`。已执行迁移、首装或恢复已验完数据但启动中断时，明确选用维护记录中的提交，运行 `python3 -B "$TOOLS/site.py" --root "$ROOT" resume --commit "$REV"`。工具先停留存的应用进程，再复核已选版本并切换。服务未通过检查时保留门禁。
- 空站导入或恢复未完成时，不使用 `resume` 跳过数据检查。保留失败现场，修正原因，在另一空根目录和独立卷重试。恢复中损坏的源文件需先从可信备份补齐。
- 按[备份与恢复手册](backup.md)配置加密异地仓库、独立凭据、六小时间隔的示例定时器和离线恢复演练。保留 R2 历史对象。另存原始制品、Caddy 配置及解密密钥。定时器不随安装自动启用。备份、校验与恢复时间须按真实数据量和网络复测。开发机的短测不能用作生产恢复承诺。

## 每次上线前后验收

```sh
python3 -B "$TOOLS/site.py" --root "$ROOT" status
python3 -B "$TOOLS/site.py" --root "$ROOT" run check
curl -fsS "https://$SITE_HOST/release.json" | sha256sum
curl -fsS -o /dev/null "https://$SITE_HOST/api/user/csrf/"
curl -fsS -o /dev/null "https://$SITE_HOST/api/site-config/"
```

`SITE_HOST` 在操作员会话中单独设置为公开主域。摘要必须与准备阶段记录一致。R2 模式下，激活前工具已核对主桶清单及暂存，恢复还会[随机抽样](../native/backup.md#r2-核验)，无需重复读取。另测真实登录、Passkey、中文和拼音搜索、私信、审核发布、图片、匿名与登录投稿、旧域别名、Range 与浏览器 ZIP。确认普通浏览不产生 R2 读取。核对配置没有外发到测试通道、网上无法访问管理回环端口和内部服务。至少连续观察 15 分钟，检查请求失败、DB 连接、队列积压及重试、容器重启、OOM、磁盘、月流量、R2 操作数与备份状态。具体隔离演练见[测试说明](../../../docs/testing.md#单机精简部署演练)。
