# Debian 单机原生部署

推荐在内存和磁盘有限的 Debian 13 主机使用。每站只常驻一个 Rust 进程和一个原生 PostgreSQL 17 集群，复用宿主 Caddy。Rust `serve` 共用连接池处理 HTTP、投稿、通知和定时任务。数据库保存任务队列。Python 3.11+ 标准库用于离线运维。构建、前端依赖和镜像工具留在构建机。

| 操作 | 入口 |
| --- | --- |
| 创建全新空站 | [全新 Debian、空数据库和三个空桶](fresh.md)，含构建、初始化、HTTPS 和恢复验收 |
| 迁入已有 Rust 单机 | [迁入和一致性核对](migration.md)，先装同一提交 |
| 恢复原生站点 | [备份、异地和空机恢复](backup.md)，还原到隔离的空实例 |
| 仍使用容器 | [单站 Compose](../single/README.md) 或 [独立 gateway](../production-runbook.md)，只按对应流程管理 |

## 目录和资源

以 `example` 为示例。站点代号由小写字母开头，限 1 到 16 位小写字母或数字。每个站点独立配置、服务账户、端口和存储。命令在 root 的 Bash 会话执行。先确认目标主机、站点、密钥来源、回滚点和维护授权。不要同时更新系统包、换存储或切流量。

| 位置 | 用途 |
| --- | --- |
| `/etc/nwuicu/example.env` | root 0600，systemd 和站点工具共同读取 |
| `/etc/nwuicu/example.backup.env` | root 0600，独立的备份仓库和访问凭据，见[备份模板](backup.env.example) |
| `/etc/nwuicu/example.restic-key` | root 0600，仓库恢复密码，另存离线副本 |
| `/srv/nwuicu-example/native/releases/<提交>` | 不可变程序、静态资源和校验清单 |
| `/srv/nwuicu-example/current` | 相对链接，指向通过校验的版本。反代只开放其 `dist/` |
| `/srv/nwuicu-example/native/data` | `media`、`resources`、`guest-uploads`、`tmp`。各子目录由专用非登录账户持有，0700 |
| `/var/lib/postgresql/17/nwuexample` | 仅对应本站。独立回环端口，应用角色无超级权限 |
| `/var/backups/nwuicu/example` | 本地恢复点，含签名密钥和数据库口令，禁止放在 Web 根目录 |

Rust 限 236 MiB、128 个线程或任务、4,096 个文件描述符。数据库限 210 MiB，连接池建议 8，两个服务都禁用额外交换。还要给内核、Caddy、备份、迁移、页缓存及其他站点留余量。按磁盘实测调整投稿和并行度，预留 WAL、解包、暂存副本和完整备份的空间。日常备份无需停写。升级和回滚仍有停写窗口，主机故障期间需要恢复到另一台机器。

R2 模式下已发布资料以主桶为唯一在线权威存储。PostgreSQL 保存目录、权限、摘要、预览和说明。本地保留用户图片、匿名暂存及短期工作文件。登录投稿使用独立的私有暂存桶。`resources` 是约定的工作目录，无需同步整套课件。恢复时[核对主桶清单并随机抽样](backup.md#r2-核验)。按[对象存储说明](../recovery.md)配置只读浏览器 CORS。`R2_BROWSER_DIRECT_ENABLED=true` 与 `DOWNLOAD_ACCELERATOR=local` 让预览和下载优先直连，符合接管条件时通过同源 Rust 续传。ZIP 由浏览器组装。详见[传输策略](../recovery.md#浏览器下载和批量打包)。

已识别的爬虫默认只能直连 R2。站点配置中的 `R2_CRAWLER_DIRECT_ONLY=true` 控制这项策略，`R2_CRAWLER_UPDATE_INTERVAL_SECONDS=86400` 控制两个识别库的刷新周期。详见[爬虫直连与规则更新](../recovery.md#爬虫直连与规则更新)。

默认[按网络出口限制中转](../recovery.md#按网络出口限制中转)。正常和降速两档下，境外用户主动下载单个文件且直连失败时也可申请接管。出口未知时仅直连。

真实 R2 主站默认启用[每月流量保护](../recovery.md#每月流量保护)。首次启动前按 VPS 面板核对月额度、重置日、时区和本期已用量。默认按 500 GB 双向流量分档，使用 `traffic-status` 只读核对网卡和用量。

## 安装管理工具

按[制品手册](release.md)从 GitHub Actions 下载已验证的应用包和运维包，或在受信任的同架构构建机生成这两个包。独立保存两个包的 SHA-256 和提交号。全新主机按[首次安装](fresh.md)完成依赖检查和安装。已有主机只执行对应的升级或迁入步骤。

以下在目标机运行。预先设置绝对路径 `TOOLS_ARCHIVE` 和独立记录中的 `TOOLS_SHA256`。一次安装一份，已存在的路径先复核。更新共享模板会影响所有同类站点的后续启动，逐项审阅差异并另存旧版后再换。运维工具的 `current` 与业务站点的 `current` 各自独立。

```bash
set -euo pipefail
umask 077
SITE=${SITE:-example}
[[ "$SITE" =~ ^[a-z][a-z0-9]{0,15}$ ]]
ROOT=/srv/nwuicu-$SITE
ENV=/etc/nwuicu/$SITE.env
BASE=/opt/nwuicu-native
[[ "$TOOLS_SHA256" =~ ^[a-f0-9]{64}$ ]]
printf '%s  %s\n' "$TOOLS_SHA256" "$TOOLS_ARCHIVE" | sha256sum -c -
install -d -m 0700 "$BASE"
TOOLS="$BASE/$TOOLS_SHA256"
mkdir -m 0700 "$TOOLS"
tar --no-same-owner --no-same-permissions -xf "$TOOLS_ARCHIVE" -C "$TOOLS"
python3 -IB "$TOOLS/native/site.py" --help
UNIT=/etc/systemd/system/nwuicu@.service
if test -e "$UNIT"; then cmp "$TOOLS/native/nwuicu@.service" "$UNIT"
else install -m 0644 "$TOOLS/native/nwuicu@.service" "$UNIT"; fi
systemctl daemon-reload
ln -sT "$TOOLS" "$BASE/current"
install -d -m 0700 /etc/nwuicu
test ! -e "$ENV"
test ! -L "$ENV"
install -m 0600 "$TOOLS/native/site.env.example" "$ENV"
```

工具升级在新目录校验后，用同目录临时软链接和 `mv -T` 原子切换 `$BASE/current`。在无任务运行时操作。站点工具、数据库和发布命令须使用同一套运维包。通过受信任渠道保存回退版本和命令输出，避免将私有配置写入 Git、命令行或日志。

## 准备配置和入口

1. 编辑 [site.env.example](site.env.example) 的私有副本。每行 `KEY=value`，不要用 shell 加载。无外层引号、反斜杠、多行值或首尾空白。只允许字面值，替换示例域名、四个本地路径和两个回环端口。新站分别随机生成至少 32 字节的签名密钥和数据库口令，编码成十六进制。已有站点保留业务密钥，重新生成数据库口令。
2. 同步核对允许的 Host、HTTPS 来源、Passkey、站点链接、邮箱、管理地址、通知、限流和统计。可参考 [配置项](../../.env.production.example)，避免照搬容器主机名或带引号的值。`NWU_MODE=web` 用于隔离演练，不启动内置队列消费者，真实 R2 配置仍会采样并可能写入告警队列。演练可设 `TRAFFIC_GUARD_ENABLED=false`。只读站还要在反代拒绝写操作、管理入口和外部投递。启用下载 IP 统计前确认访问与保留策略，需完成对应迁移。
3. 新单域名站用[原生入口](edge.md)。已有别名参考 [Caddy 片段](../single/Caddyfile) 和[入口说明](../single/edge.md)，按实际域名和旧域跳转选择路由。给 Caddy 单独配置公开参数 `SITE_ROOT=/srv/nwuicu-example/current/dist`、`MAINTENANCE_ROOT=/srv/nwuicu-example`、`WEB_UPSTREAM=127.0.0.1:18000` 和域名，不给它应用密钥。覆盖外来转发头，应用只信任实际代理地址。确保管理入口只监听回环。先验证配置和维护时的 503，再安排首次启用。日常升级不需要重载反代。未接维护标记的入口可能短时返回 502。
4. 先按 [数据库手册](database.md)准备软件包和 locale。再准备账户、空集群及[安装制品](release.md#服务器安装与复验)。替换 `REV` 为受信任的完整提交号。

```bash
TOOLS=$(readlink -f /opt/nwuicu-native/current)
site_ctl() { python3 -IB "$TOOLS/native/site.py" --site "$SITE" "$@"; }
site_ctl prepare
python3 -IB "$TOOLS/native/db.py" create --site "$SITE" --env "$ENV"
python3 -IB "$TOOLS/native/release.py" install --root "$ROOT" \
  --archive "$ARCHIVE" --sha256 "$ARCHIVE_SHA256" --commit "$REV"
```

### 全新空站

按[首次安装](fresh.md)使用 `site_ctl init "$REV" --admin-file "$ADMIN"`。支持 `r2` 和 `local`。`r2` 必须使用全新且互不相同的资料、私有投稿桶。只有显式 `init` 可直接初始化空 R2 站，`migrate`、`AUTO_INIT` 不会替旧站更换存储。管理员引导文件不交给常驻服务。导入或恢复历史业务时禁止执行 `init`。

## 启用默认备份

全新安装和迁入完成后，按[异地与计划任务](backup.md#异地与计划任务)填写该站的私有备份配置、核验首次加密推送、在空实例取回恢复，再启用定时器。演练副本不要接入源站的备份仓库或定时任务。

默认每天按主机时区 06:00 在线备份，随机延迟 0～5 分钟，错过可补跑。本地留 2 份，R2 按日、周、月分别保留 7、4、12 份，重叠只计一次。已配置站点的 `site_ctl backup` 使用同样的推送与清理策略。临时只做本地快照时执行 `site_ctl backup --local-only`。

## 升级和回滚

安装候选包不切换服务。先检查备份可读性、容量、队列、候选制品和数据库兼容性。在隔离恢复点演练变更。每次只操作一站，工具持有站点互斥锁。不要先改运行中服务的配置文件。配置单独轮换时，先备份，执行 `site_ctl pause`，保存原件，改好后 `site_ctl resume` 和 `site_ctl status`。配置检查失败应先恢复原件。

```bash
PREVIOUS=$(basename "$(readlink "$ROOT/current")")
site_ctl status
site_ctl preflight "$REV"
site_ctl upgrade "$REV"
site_ctl status
```

- `preflight` 显示迁移计划并运行严格校验。遇到待执行迁移时检查会失败。单独审核 `[ ]` 项、回退方案及演练结果后，使用 `site_ctl upgrade "$REV" --migrate`。需要迁移时，工具在进入维护前先通过候选版本的 `site-config` 检查站点来源及限流配置。不要忽略其他失败。
- 出现 `[ ] resource index changes` 时按[资料索引升级](../rust-migration.md#资料索引升级)带 `--migrate` 升级。本站停服切换且无其他写入者时，无需额外重建。启动后检查投稿选目录和资料搜索。
- 出现 `[ ] frontend monitoring` 或 `[ ] frontend diagnostics` 时按[前端监控升级](../rust-migration.md#前端监控升级)核验回退版本能识别 v10 账本，再带 `--migrate` 升级。
- 出现 `[ ] review search`、`[ ] submission receipts`、`[ ] upload edit receipts`、`[ ] course classification` 或 `[ ] course indexes` 时，先按[业务库升级说明](../rust-migration.md#评价搜索升级)评估停写时间和磁盘空间，再带 `--migrate` 升级。课程索引可单独出现，需为五个索引、WAL 和临时文件预留空间。仅升级课程分类或索引时无需重建评价搜索数据。全新安装自动建立索引，回滚兼容的旧版时保留函数和索引。
- 升级、回滚、暂停或离线备份前，确认反向代理已接入维护标记，并停止通过管理隧道发起传输。工具关闭外部入口后，直接通过回环 `GET /readyz/uploads` 等待在途上传和下载。新版从资料、附件和投稿原件的 GET 请求进入下载路由起计数，包括等待并发许可、会话查询和 Range 续传，直到响应流结束、出错或断开。直连 R2 或独立下载节点的流量不经过本站进程。
- 仍有传输时探针返回 503，工具每两秒复查，最多复查 30 次。首次返回 204 后间隔半秒再确认一次。超时后若仍是原进程、原标记且健康检查正常，工具撤销本次维护标记并退出，长下载可以继续，完成后再安排维护。若进程或标记已变、探测异常，保留现场，核实后按下文恢复。
- 新版收到停机信号后停止领取任务。尚在准备文件的发布任务会交还队列，保留投稿和重试次数。已进入安装事务的任务完成提交或回滚。提交后仍清理本地发布硬链接，远端暂存删除可由定时任务接续。若存储核验报告残留的 `.nwu-publish-*`，先检查 `queue-probe` 的 `publish.cleanup.requests_due` 和 `receipts_due`，核对发布记录和清理日志，勿手动删除未知文件。定时任务有 120 秒完成本轮工作，未完成的时间段由下次启动补跑。
- 首次升级前以运行中版本的 `version --capabilities` 为准。没有 `download-drain` 时要先确认没有长下载，早期提供该能力的版本尚未计入会话查询阶段。缺少 `upload-drain` 时还要确认没有上传。旧版 `serve` 缺少 `publication-drain`，或本地及镜像站点缺少 `publication-receipts` 时，工具关闭入口并等待传输结束后，每两秒检查一次发布队列，连续两次没有处理中和已到期的任务才停机。最多检查 16 次，仍繁忙时按上述超时方式恢复入口。
- 升级、兼容回滚都先停止本站应用，制作本地恢复点。若制作恢复点前的硬链接清理或冻结备份失败，工具会尝试恢复原版服务并报告失败。校验成功后切换软链接，核对实际二进制、用户、端口、运行配置及 CSRF 响应。兼容升级启动失败会尝试回切。迁移开始后失败会保留维护状态，避免旧程序误用变更后的库。
- 仅在旧版本兼容当前数据结构和已有写入时使用 `site_ctl rollback "$PREVIOUS"`。不回退库和文件。结构不兼容时，在新空实例恢复变更前的点，核对迁移后新增数据再决定流量切换。
- `pause` 落下 `maintenance` 和 `native/paused`，停止服务并阻止重启。`resume` 默认使用当前版本，也可显式指定已核实的提交。若启动中断且仅残留维护标志，先核对版本与服务，再用 `resume` 复验。`native/restoring` 表示恢复中断，保留现场，在新空实例重试。切勿靠手工删除标记强行启动。
- 本地和镜像模式的 `serve` 在停机后、冻结备份之前及停机恢复核验之前，可使用声明 `publication-receipts` 的程序清理已批准投稿的发布硬链接。工具核对清理日志或旧版投稿记录，并验证硬链接和目标指向同一文件。失败时检查存储权限、锁和剩余标记，处理后可重试。若原版缺少该能力且停机后残留硬链接，可用 `site_ctl resume --receipt-helper "$REV"` 指定与当前库兼容、已核验的新版制品协助清理。此操作不执行迁移，仍由原版核验存储并启动。遇到无法确认来源的文件应保留现场人工核查。
- `site_ctl backup` 和定时异地备份默认在线运行。采集失败不会自动停止应用。只有显式的 `site_ctl backup --offline`、升级和回滚使用冻结备份。启用前按[备份手册](backup.md)核对私有投稿命令、空间预留、保留策略和恢复演练。升级产生的本地点会计入定时清理的最近两份，需要留档时另行保存。

## 验收与监控

`site_ctl status` 和启动验收会根据已核验二进制的 `version --capabilities` 输出识别旧版。新版除原有 CSRF 检查外，还必须通过回环 `GET /readyz`。应用用自己的连接池在两秒内执行 `SELECT 1`，失败或超时返回 503。旧版沿用 CSRF 检查。对象存储和队列积压仍需独立核对。应用子命令失败时，工具只显示操作阶段、退出码和可识别的错误类别，避免输出原始命令参数或含私有信息的错误正文。

```bash
site_ctl status
systemctl is-enabled "nwuicu-backup@$SITE.timer"
systemctl is-active "nwuicu-backup@$SITE.timer"
systemctl list-timers --all "nwuicu-backup@$SITE.timer"
systemctl show "nwuicu@$SITE.service" "postgresql@17-nwu$SITE.service" \
  -p Id -p ActiveState -p NRestarts -p MemoryCurrent -p MemoryPeak -p MemoryMax
for service in "nwuicu@$SITE.service" "postgresql@17-nwu$SITE.service"; do
  cg=$(systemctl show -p ControlGroup --value "$service")
  test -n "$cg"
  cat "/sys/fs/cgroup$cg/memory.events" "/sys/fs/cgroup$cg/memory.pressure"
done
df -h /srv /var/lib /var/backups
journalctl -u "nwuicu@$SITE.service" --since=-15min --no-pager
```

确认回环和公网 TLS、前后端版本、登录与授权、课程和拼音搜索、目录与说明、预览、小型公开样本的 R2 直连、断流后的 206、文件摘要、ZIP、旧域跳转及管理入口限制。单独检查投稿发布、重试和通知，避免演练误发。对比切换前后至少 15 分钟的重启、错误、磁盘、队列和内存压力。`memory.events` 的 `max` 含触及上限后的回收，需结合 `oom_kill`、匿名内存、页缓存、延迟和压力判断。每次保存脱敏结果到 Git 之外。
