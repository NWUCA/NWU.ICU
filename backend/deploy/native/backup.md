# systemd 单站备份与灾难恢复

适用于原生 PostgreSQL 17、一个 Rust 服务和宿主反向代理。由受信任的 root 会话执行。使用匹配发布版本的工具目录，保留上一级的 `recovery.py` 与 `single/backup.py` 公用文件。它们提供清单和暂存校验函数，原生流程无需 Docker。不要执行来自未经验证的恢复点的程序或 SQL。

## 备份边界

| 内容 | 处理方式 |
|---|---|
| 业务库 | 使用应用的专用非特权所有者通过回环 TCP 执行 PG17 自定义格式逻辑备份。完整解码归档，记录语言环境、扩展和 public 每表行数。含任务、序列、目录、预览和说明。目标库与角色由 [db.py](database.md) 单独新建。 |
| 应用 | 完整保存 `release/nwuicu`、`release/native.json`、`release/dist/` 和 `config/site.env`。环境文件含敏感信息，恢复点根目录仅允许 root 访问。 |
| R2 | 主桶按摘要核对引用和大小，保存 `objects.json` 及数据库引用的本地图片。普通备份不会下载主桶正文，不会写入桶。 |
| 本地文件 | 各模式完整保存 `guest-uploads`。local 和 mirror 还保存 `media` 与 `resources`，包含空目录和隐藏项。mirror 必须先完成同步。 |
| 私有暂存 | R2 和 mirror 下载仍引用的私有投稿到恢复点。核对匿名与私有暂存的长度和摘要。发布后的对象清理不会破坏已完成的恢复点。 |

**另行保护 R2 主桶。** 保留独立故障域和凭据的副本，覆盖所有保留恢复点引用的 `blobs/v1/<摘要>`。不可仅凭当前库没有引用就删除历史对象。主桶故障时先按 `objects.json` 补齐正文。仅有备份目录无法重建丢失的主桶。

**另存宿主配置和密钥。** 保存可信 Git 提交、发布摘要、系统包版本、服务单元、反代和域名配置、证书恢复方式、备份密码及访问凭据。数据库集群角色、其他站点、统计库和额外授权需要独立保护。R2 模式若存在未入目录的人工隔离副本，应单独封存核对。

## 创建恢复点

以下从可信的 `backend/deploy/native` 目录执行，示例站点名替换为实际实例。先预留数据库物理大小、本地文件、私有暂存、发布产物及额外空间。私有文件在 `native/data/tmp` 还需一份工作空间。容量预检有 64 MiB 余量，恢复时另计 WAL、索引重建和 restic 缓存。

```sh
set -eu
umask 077
SITE=example
POINTS=/var/backups/nwuicu/$SITE
install -d -m 0700 "$POINTS"
python3 -IB site.py --site "$SITE" --points "$POINTS" backup
```

站点工具持有维护锁并停止应用写入。禁止同时运行其他写入者、额外数据库会话或迁移；数据库保持运行。工具在私有临时目录中完成数据库、文件、版本和 SHA-256 检查，最后改名发布。失败时先确认站点状态及维护标记，再按 [发布手册](README.md) 处理。只使用命令返回的完整恢复点目录，不选择未完成目录。

```sh
python3 -IB backup.py verify "$POINT"
```

成功输出完整提交号。另在可信的异地记录中保存时间、提交号、`manifest.json` 摘要和远端 ID。本地校验能检测损坏，不能证明来源可信。至少定期在隔离空库执行一次完整恢复和业务抽查。

## 异地与计划任务

在独立故障域创建专属 restic 仓库。仅给备份服务提供 `RESTIC_REPOSITORY`、`RESTIC_PASSWORD_FILE` 和所需仓库凭据。密码文件应在恢复点之外并设为 root 0600，另存离线副本。确认新仓库为空后才执行一次 `restic init`。已有仓库先用 `restic snapshots` 验证访问。推荐通过 root 专用的 systemd 环境文件提供参数，避免出现在命令历史中。

```sh
python3 -IB site.py --site "$SITE" --points "$POINTS" backup --push
python3 -IB backup.py push "$POINT"
restic snapshots --tag nwuicu-native-v1
```

第一条创建新点并推送，第二条适合重试或补传已完成的点。只记录通过远端清单校验和仓库检查后返回的 64 位快照 ID。定期在低峰用 `backup.py push "$POINT" --full` 执行含全仓读取的检查。告警应覆盖任务失败、最后成功时间、磁盘和仓库容量。不要在唯一一份恢复点得到验证前自动清理。

按可接受的数据损失窗口和短暂停写时间安排 systemd 定时器，先手工验证一次完整备份和恢复，再启用。仓库读取失败时保留本地点，核对访问凭据和密码文件后单独重试推送。

提供的模板按主机时区每六小时触发，开机可补跑，默认不启用。先准备 `/etc/nwuicu/站点名.backup.env`，只读给 root，包含上述 restic 变量并指向独立仓库。`--push --ephemeral` 只在推送成功并验证后清除本次计划任务的临时明文点，保留历史备份和推送失败的本地点。希望在本机也保留时先去掉 `--ephemeral` 并规划容量。共享模板首次安装前确认没有同名文件。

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
2. 从指定远端快照取回到不存在的目录。已有可信本地点时跳过 fetch。检查备份来源及完整摘要，核对提交号，保留原点不变。

```sh
set -eu
umask 077
SITE=restorelab
WORK=/var/backups/nwuicu/restore-work
install -d -m 0700 "$WORK"
POINT="$WORK/point"
python3 -IB backup.py fetch "$SNAPSHOT_ID" "$POINT"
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
