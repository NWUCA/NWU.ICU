# Debian 单机原生部署

推荐在内存和磁盘有限的 Debian 13 主机使用。每站只常驻一个 Rust 进程和一个原生 PostgreSQL 17 集群，复用宿主 Caddy。Rust `serve` 共用连接池处理 HTTP、投稿、通知和定时任务。数据库保存任务队列。Python 3.11+ 标准库用于离线运维。构建、前端依赖和镜像工具留在构建机。

| 操作 | 入口 |
| --- | --- |
| 创建全新空站 | [构建制品](release.md)、[数据库](database.md)、下文的 `init` |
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

R2 模式下课程原件由私有桶持有，目录、预览和说明存在 PostgreSQL。本地保留用户图片、匿名暂存及短期工作文件。登录投稿使用独立的私有暂存桶。`resources` 是约定的工作目录，无需同步整套课件。按[对象存储说明](../recovery.md)配置只读浏览器 CORS。`R2_BROWSER_DIRECT_ENABLED=true` 与 `DOWNLOAD_ACCELERATOR=local` 让浏览器优先分片直连，连接失败或过慢时通过同源 Rust 续传。ZIP 由浏览器组装。详见[传输策略](../single/README.md#浏览器直连与单机续传)。

## 安装管理工具

构建机用受信任且干净的固定提交生成运维包。应用包另按 [release.md](release.md) 构建。独立保存两个包的 SHA-256 和提交号，目标机先核对来源和摘要。原生工具复用既有的文件清单与前端校验函数，保留相对布局。

```bash
set -euo pipefail
test -z "$(git status --porcelain)"
git archive --format=tar HEAD:backend/deploy recovery.py single/backup.py \
  single/pack-frontend.py single/Caddyfile native > "$TOOLS_ARCHIVE"
sha256sum "$TOOLS_ARCHIVE"
```

以下在目标机运行。预先设置绝对路径 `TOOLS_ARCHIVE` 和独立记录中的 `TOOLS_SHA256`。一次安装一份，已存在的路径先复核。更新共享模板会影响所有同类站点的后续启动，逐项审阅差异并另存旧版后再换。运维工具的 `current` 与业务站点的 `current` 各自独立。

```bash
set -euo pipefail
umask 077
SITE=example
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
ln -s "$TOOLS" "$BASE/current"
install -d -m 0700 /etc/nwuicu
test ! -e "$ENV"
install -m 0600 "$TOOLS/native/site.env.example" "$ENV"
```

工具升级在新目录校验后，用同目录临时软链接和 `mv -T` 原子切换 `$BASE/current`。在无任务运行时操作。站点工具、数据库和发布命令须使用同一套运维包。通过受信任渠道保存回退版本和命令输出，避免将私有配置写入 Git、命令行或日志。

## 准备配置和入口

1. 编辑 [site.env.example](site.env.example) 的私有副本。每行 `KEY=value`，不要用 shell 加载。无外层引号、反斜杠、多行值或首尾空白。只允许字面值，替换示例域名、四个本地路径和两个回环端口。新站分别随机生成至少 32 字节的签名密钥和数据库口令，编码成十六进制。已有站点保留业务密钥，重新生成数据库口令。
2. 同步核对允许的 Host、HTTPS 来源、Passkey、站点链接、邮箱、管理地址、通知、限流和统计。可参考 [配置项](../../.env.production.example)，避免照搬容器主机名或带引号的值。`NWU_MODE=web` 用于隔离演练，仅关闭后台任务。只读站还要在反代拒绝写操作、管理入口和外部投递。启用下载 IP 统计前确认访问与保留策略，需完成对应迁移。
3. 参考 [Caddy 片段](../single/Caddyfile) 和[入口说明](../single/edge.md)，按实际域名和旧域跳转选择路由。给 Caddy 单独配置公开参数 `SITE_ROOT=/srv/nwuicu-example/current/dist`、`MAINTENANCE_ROOT=/srv/nwuicu-example`、`WEB_UPSTREAM=127.0.0.1:18000` 和域名，不给它应用密钥。覆盖外来转发头，应用只信任实际代理地址。确保管理入口只监听回环。先验证配置和维护时的 503，再安排首次启用。日常升级不需要重载反代。未接维护标记的入口可能短时返回 502。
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

仅用于全新空库、空目录、`FILE_STORAGE_MODE=local`。按需在私有配置中临时设置 `DEFAULT_SUPER_USER_USERNAME`、`DEFAULT_SUPER_USER_EMAIL` 和强随机的 `DEFAULT_SUPER_USER_PASSWORD`。验收后按下文暂停、移除引导参数并恢复，再留存备份。`init` 运行迁移并写入种子数据，生成默认头像。导入或恢复历史业务时跳过本节。

```bash
site_ctl init "$REV"
site_ctl status
systemd-analyze verify "nwuicu@$SITE.service"
systemctl enable "nwuicu@$SITE.service"
```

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

- `preflight` 显示迁移计划并运行严格校验。遇到待执行迁移时检查会失败。单独审核 `[ ]` 项、回退方案及演练结果后，使用 `site_ctl upgrade "$REV" --migrate`。不要忽略其他失败。
- 升级、兼容回滚都先停止本站应用，制作本地恢复点。校验成功后切换软链接，核对实际二进制、用户、端口、运行配置及 CSRF 响应。兼容升级启动失败会尝试回切。迁移开始后失败会保留维护状态，避免旧程序误用变更后的库。
- 仅在旧版本兼容当前数据结构和已有写入时使用 `site_ctl rollback "$PREVIOUS"`。不回退库和文件。结构不兼容时，在新空实例恢复变更前的点，核对迁移后新增数据再决定流量切换。
- `pause` 落下 `maintenance` 和 `native/paused`，停止服务并阻止重启。`resume` 默认使用当前版本，也可显式指定已核实的提交。若启动中断且仅残留维护标志，先核对版本与服务，再用 `resume` 复验。`native/restoring` 表示恢复中断，保留现场，在新空实例重试。切勿靠手工删除标记强行启动。
- `site_ctl backup` 和定时异地备份默认在线运行。采集失败不会自动停止应用。只有显式的 `site_ctl backup --offline`、升级和回滚使用冻结备份。启用前按[备份手册](backup.md)核对私有投稿命令、空间预留、保留策略和恢复演练。升级产生的本地点会计入定时清理的最近两份，需要留档时另行保存。

## 验收与监控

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

确认回环和公网 TLS、前后端版本、登录与授权、课程和拼音搜索、目录与说明、预览、R2 直连、断流后的 206、文件摘要、ZIP、旧域跳转及管理入口限制。单独检查投稿发布、重试和通知，避免演练误发。对比切换前后至少 15 分钟的重启、错误、磁盘、队列和内存压力。`memory.events` 的 `max` 含触及上限后的回收，需结合 `oom_kill`、匿名内存、页缓存、延迟和压力判断。每次保存脱敏结果到 Git 之外。
