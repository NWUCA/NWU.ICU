# systemd 单站备份与灾难恢复

适用于原生 PostgreSQL 17、一个 Rust 服务和宿主反向代理。由受信任的 root 会话执行。使用匹配发布版本的工具目录，保留上一级的 `recovery.py` 与 `single/backup.py` 公用文件。它们提供清单和暂存校验函数，原生流程无需 Docker。不要执行来自未经验证的恢复点的程序或 SQL。

## 备份边界

| 内容 | 处理方式 |
|---|---|
| 业务库 | 使用应用的专用非特权所有者通过回环 TCP 执行 PG17 自定义格式逻辑备份。完整解码归档，记录语言环境、扩展和 public 每表行数。含任务、序列、目录、预览和说明。目标库与角色由 [db.py](database.md) 单独新建。 |
| 应用 | 完整保存 `release/nwuicu`、`release/native.json`、`release/dist/` 和 `config/site.env`。环境文件含敏感信息，恢复点根目录仅允许 root 访问。 |
| R2 | 主桶按摘要核对引用和大小，保存 `objects.json` 及数据库引用的本地图片。普通备份不会下载主桶正文，不会写入桶。 |
| 本地文件 | 在线备份只复制快照引用的匿名暂存，跳过接收中的文件和未入库的残留。冻结备份保留整个 `guest-uploads`。local 和 mirror 还保存 `media` 与 `resources`，包含空目录和隐藏项。mirror 必须先完成同步。 |
| 私有暂存 | R2 和 mirror 下载仍引用的私有投稿到恢复点。核对匿名与私有暂存的长度和摘要。发布后的对象清理不会破坏已完成的恢复点。 |

**另行保护 R2 主桶。** 保留独立故障域和凭据的副本，覆盖所有保留恢复点引用的 `blobs/v1/<摘要>`。不可仅凭当前库没有引用就删除历史对象。主桶故障时先按 `objects.json` 补齐正文。仅有备份目录无法重建丢失的主桶。

**另存宿主配置和密钥。** 保存可信 Git 提交、发布摘要、系统包版本、服务单元、反代和域名配置、证书恢复方式、备份密码及访问凭据。数据库集群角色、其他站点、统计库和额外授权需要独立保护。R2 模式若存在未入目录的人工隔离副本，应单独封存核对。

## 创建恢复点

以下从可信的 `backend/deploy/native` 目录执行，示例站点名替换为实际实例。默认目录中的普通备份会使用该站的私有备份配置，成功推送后自动清理。尚未配置异地仓库时只在本地生成恢复点，并打印提示。配置存在但无效时命令失败，已完成的本地点保留。先预留数据库物理大小、本地文件、私有暂存、发布产物及额外空间。私有文件在 `native/data/tmp` 还需一份工作空间。容量预检有 64 MiB 余量，恢复时另计 WAL、索引重建和 restic 缓存。

```sh
set -eu
umask 077
SITE=example
POINTS=/var/backups/nwuicu/$SITE
install -d -m 0700 "$POINTS"
nice -n 10 ionice -c 2 -n 6 python3 -IB site.py --site "$SITE" --points "$POINTS" backup
```

**普通备份默认在线运行。** 运维锁只互斥同站管理操作。Rust 和 PostgreSQL 保持运行，浏览、下载和业务写入可以继续。备份期间不要绕过工具修改配置、发布目录、表结构或存储文件。仅在校验成功并复查服务、版本及配置后才将私有临时目录原子改名。以命令打印的 `Recovery point` 路径设置 `POINT`，忽略未完成目录。

- PostgreSQL 导出的只读快照供 [pg_dump](https://www.postgresql.org/docs/17/app-pgdump.html)、表计数、目录、媒体与投稿引用共同使用。恢复得到快照时已提交的业务数据。此后提交的记录留待下一次备份，序列可能提前分配并留下编号空洞。备份和恢复端均使用支持 Zstd 的 PG17 工具。在线归档采用单进程、Zstd 级别 1，导出完成便释放快照，再解码校验和推送。导出会话空闲事务超时为 30 分钟，长时间持有快照会推迟旧行清理。
- 主桶只校验目录和对象信息。已入库的私有投稿需要下载并验证，运行版本须支持 `storage save-staging --snapshot`。旧版二进制在没有私有暂存时可在线备份，有私有暂存时会拒绝该命令。先在隔离环境验证配套版本。在线备份按上传、匿名投稿和媒体空间下限中的最大值预留同盘空间，未设置的下限按 1 GiB 计。并发上传仍可能消耗余量。
- 检测到目录变更、本地发布冲突、文件缺失、哈希不符、快照失效或站点状态变化时，放弃本次采集，不自动停服重试。先检查 `site.py --site "$SITE" status`、磁盘和日志，待发布或清理结束后重试。确认需要冻结窗口时，显式执行 `python3 -IB site.py --site "$SITE" --points "$POINTS" backup --offline`。这会停止本站应用并在成功后重启，须先排除其他写入者与额外数据库会话。升级和回滚仍使用冻结备份。

```sh
python3 -IB backup.py verify "$POINT"
```

成功输出完整提交号。另在可信的异地记录中保存时间、提交号、`manifest.json` 摘要和远端 ID。本地校验能检测损坏，不能证明来源可信。至少定期在隔离空库执行一次完整恢复和业务抽查。

## 异地与计划任务

原生部署默认使用 R2 和 restic。为每站准备单独的私有仓库。从可信的运维包目录执行以下命令。已有站点保留原密码、环境文件与仓库，跳过新建步骤。保护密码的离线副本，密码文件不能位于恢复点内。

```bash
set -eu
umask 077
apt-get install --no-install-recommends restic
BACKUP_ENV="/etc/nwuicu/$SITE.backup.env"
KEY="/etc/nwuicu/$SITE.restic-key"
test ! -e "$BACKUP_ENV" && test ! -L "$BACKUP_ENV" || exit 1
test ! -e "$KEY" && test ! -L "$KEY" || exit 1
install -m 0600 backup.env.example "$BACKUP_ENV"
install -d -m 0700 "/var/cache/nwuicu-restic-$SITE"
python3 -IB -c 'import secrets; print(secrets.token_hex(32))' > "$KEY"
```

编辑 [backup.env.example](backup.env.example) 的私有副本。替换账户 ID、专用备份桶和所有 `<site>`，填写该桶的读写凭据。使用不带引号的单行 `KEY=value`，不做 shell 展开。模板限制 restic 并行度，并将 Go 运行时内存软目标设为 128 MiB。备份凭据与网站配置分开，仅在备份进程中加载。不要用 R2 对象年龄规则清理 restic 仓库，多份快照可能引用同一个数据包。

systemd 任务可能没有 `HOME`。手工命令和定时器都通过 `RESTIC_CACHE_DIR` 使用本站的 root 专用缓存。旧站如遇无法定位缓存目录的警告，在无备份运行时单独创建上述缓存目录，在现有备份配置中补上模板的缓存行并替换站点名，保留原密码和仓库。缓存可重建，无需纳入恢复点。

以下 Bash 函数通过 systemd 加载站点私有配置，供初始化、核验和手工恢复使用。

```bash
BACKUP_ENV="/etc/nwuicu/$SITE.backup.env"
with_backup() {
  systemd-run --quiet --wait --pipe --collect --working-directory="$PWD" \
    -p "EnvironmentFile=$BACKUP_ENV" -p UMask=0077 -p Nice=10 "$@"
}
```

新仓库仅在确认目标前缀为空后运行一次 `with_backup /usr/bin/restic init --repository-version 2`。已有仓库使用 `with_backup /usr/bin/restic snapshots` 验证访问。首次配置先创建不清理历史的测试点，再按下文取回到空实例演练。

```bash
with_backup /usr/bin/python3 -IB site.py --site "$SITE" --points "$POINTS" backup --push
with_backup /usr/bin/restic snapshots --tag nwuicu-native-v1
```

补传已完成的点时用 `with_backup /usr/bin/python3 -IB backup.py push "$POINT"`。只记录通过远端清单校验和仓库检查后返回的 64 位快照 ID。定期在低峰用 `with_backup /usr/bin/restic check --read-data` 全仓回读。告警应覆盖任务失败、最后成功时间、磁盘和仓库容量。

按可接受的数据损失窗口和低峰时段安排 systemd 定时器，先手工验证一次完整备份和恢复，再启用。定时服务也使用在线备份，降低 CPU 和磁盘调度优先级。监控请求尾延迟、备份耗时和磁盘余量。仓库读取失败时保留本地点，核对访问凭据和密码文件后单独重试推送。

默认按主机时区每天 06:00 备份一次，随机延迟 0～5 分钟。关机期间错过的任务可在开机后补跑一次。先用 `timedatectl` 核对时区，再用 `systemctl list-timers` 确认启用后的下次执行时间。

计划任务执行 `backup --push --rotate`。本地保留最近 **2 份**完整恢复点，包括同目录下的手工备份和升级前备份。需要长期保留的版本应提前另存。异地按主机时区、原始采集时间归类，每个有备份的自然日、周一开始的自然周和自然月各取最后一份，保留最近 **7 日、4 周、12 个月**的并集。周期重叠只占一份，补传不会改变采集日期。只处理该站目录下带原生发布标签和批次标签的快照。未发布或加有额外保护标签的快照需要人工核对。

工具在新快照发布成功后校验本地各点，按完整 ID 执行 `forget`，再用 `prune --max-repack-size 64M` 回收未引用数据，限制单次重新打包量。仓库检查、剩余快照核对均成功后才清理本地。中途失败时检查日志，先处理损坏、网络或容量问题，下一次成功任务会重新计算。

| 手工命令 | 行为 |
|---|---|
| `backup` | 默认目录已配置异地仓库时，与计划任务一样上传并轮换 |
| `backup --local-only` | 只创建本地点，不上传或清理。非默认目录、显式冻结备份也默认只在本地保存 |
| `backup --push` | 使用显式提供的 restic 环境，推送但不轮换。追加 `--rotate` 执行轮换，或用互斥的 `--ephemeral` 仅移除本次成功推送的临时点 |

使用相同的 root 备份环境可预演或重试。指定最新的已发布快照完整 ID，本地目录必须仍有对应的最新点。第一条命令只列出计划，复核后才运行第二条。工具仍会重新检查站点状态和清单。

```bash
with_backup /usr/bin/python3 -IB site.py --site "$SITE" --points "$POINTS" retention "$SNAPSHOT_ID"
with_backup /usr/bin/python3 -IB site.py --site "$SITE" --points "$POINTS" retention "$SNAPSHOT_ID" --apply
```

首次安装共享模板前确认没有同名文件。旧版已启用的定时器升级时，先切换配套运维工具，再核对并更新备份服务的 `ExecStart`，执行 `systemctl daemon-reload` 并检查服务与定时器。不必重启业务进程。多站主机上仅为已验证的实例切换清理策略。

```bash
for file in nwuicu-backup@.service nwuicu-backup@.timer; do
  test ! -e "/etc/systemd/system/$file"
  install -m 0644 "$file" "/etc/systemd/system/$file"
done
systemctl daemon-reload
systemd-analyze verify "nwuicu-backup@$SITE.service" "nwuicu-backup@$SITE.timer"
systemctl start "nwuicu-backup@$SITE.service"
systemctl show "nwuicu-backup@$SITE.service" -p Result
systemctl enable --now "nwuicu-backup@$SITE.timer"
systemctl list-timers "nwuicu-backup@$SITE.timer"
```

## 从空机恢复

1. 隔离外部流量、邮件、通知和任务。准备新的站点名、端口和独立文件目录。按 [主手册](README.md) 安装系统依赖及受信任的运维工具。确认没有旧进程写入此次恢复目标。
2. 从指定远端快照取回到不存在的目录。使用上文的 `with_backup` 函数，`BACKUP_ENV` 指向源仓库的私有访问配置，`SITE` 则是全新的演练实例名。已有可信本地点时跳过 fetch。检查备份来源及完整摘要，核对提交号，保留原点不变。

```sh
set -eu
umask 077
SITE=restorelab
WORK=/var/backups/nwuicu/restore-work
install -d -m 0700 "$WORK"
POINT="$WORK/point"
with_backup /usr/bin/python3 -IB backup.py fetch "$SNAPSHOT_ID" "$POINT"
REV=$(python3 -IB backup.py verify "$POINT")
```

3. 使用可信的对应版本发布包。若只有恢复点，可用备份的程序和静态文件重建发布包并核对发布描述。要求同架构和兼容的系统库。严禁将完整的恢复点直接置于 Web 根目录下。

```sh
ROOT=/srv/nwuicu-$SITE
PKG="$WORK/$REV.tar.gz"
HASH=$(python3 -IB release.py pack --commit "$REV" \
  --binary "$POINT/release/nwuicu" --dist "$POINT/release/dist" --output "$PKG")
python3 -IB release.py install --root "$ROOT" --commit "$REV" --archive "$PKG" --sha256 "$HASH"
cmp "$POINT/release/native.json" "$ROOT/native/releases/$REV/native.json"
```

4. 从 `$POINT/config/site.env` 复制到新的 root 专用站点配置，保留业务密钥。重新核对回环地址、站点域名、认证域、存储模式及 R2 命名空间，数据库端口、所有者、口令和四个本地数据路径须对应新实例。若为演练，不要复用生产投递配置。按发布手册准备站点及 [全新集群](database.md)。

```sh
python3 -IB site.py --site "$SITE" prepare
python3 -IB db.py create --site "$SITE" --env "/etc/nwuicu/$SITE.env"
python3 -IB site.py --site "$SITE" restore "$POINT"
```

5. 常规恢复要求存储模式和数据库语言环境匹配。只允许恢复到空库和空挂载。以单事务重建业务对象，所有者切换为新实例专用角色。核对扩展、行数、文件目录和对象摘要。若有私有暂存，按需向目标私有桶条件创建缺失对象；已有对象不得覆盖。Rust 复核暂存、逐一回读主桶引用对象的 SHA-256 并重建索引，耗时和流量取决于真实数据规模。失败可能留下已导入数据和暂存，应隔离失败现场，用另一个空目标重试。
6. 恢复命令不自动启动服务。先核查本地媒体、匿名及私有暂存、待发布任务与待发通知。确认旧写入者已停、没有重复投递风险后，保持外部流量隔离，启动服务并验收登录和权限、课程搜索、目录说明、预览和 Range 下载。开放新写入之后不能直接用旧点覆盖新数据。

```sh
python3 -IB site.py --site "$SITE" resume
python3 -IB site.py --site "$SITE" status
```

**受限只读演练** 在第 4 步设置 `NWU_MODE=web`，以 `restore "$POINT" --rehearsal` 替代常规恢复，仅用于 R2 模式且没有私有暂存的快照。保留数据库、目录、匿名暂存、本地图片和主桶清单校验，无远端写入，不执行主桶全量正文回读。演练成功仍需独立安排完整灾备恢复验证。不能把该库直接当作已完成灾备验收的生产库。
