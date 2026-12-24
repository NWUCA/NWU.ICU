# 单机站点备份和恢复

本流程用于 `site.py` 管理的 Rust 单站。宿主机需有 Python 3.11+、Docker Compose 和可运行的 PostgreSQL 17、Rust 固定镜像。异地备份还需要 restic。用受信任的 root 运维环境操作，避免把 Docker 权限和备份密钥交给应用。

## 恢复点里有什么

| 项目 | 捕获与恢复 |
| --- | --- |
| 业务库 | PostgreSQL 自定义格式逻辑备份，含业务表、序列、任务队列。检查归档目录并完整解码归档。恢复要求同一主版本、数据库名与专用所有者，按单事务导入，复核扩展、表清单和 public 各表行数。 |
| 站点配置 | `config/site.env`、版本记录、前端清单、Compose 和 Caddy 模板。核对提交号和输入摘要。另存准确的 Git 提交、镜像、前端原始构建产物、域名及 TLS 配置，详见 [入口和前端](edge.md)。 |
| local、mirror | 完整复制 `media`、`resources` 和 `guest-uploads`，保留隐藏文件和空目录。核对文件大小、SHA-256 和数据库引用。 |
| r2 | 保存本地图片、匿名投稿、数据库对象目录和 `objects.json`，不复制本地旧镜像。备份列出主桶对象，核对引用与大小。恢复逐一下载所引用的内容寻址对象，校验 SHA-256。 |
| 登录用户的私有投稿 | mirror 和 r2 模式复制仍有引用的 `pending/v1/` 原件，逐份校验长度和 SHA-256。发布后私有对象可能被清理，旧点仍能恢复待审原件。恢复只对不存在的键执行条件写入，已有对象保留并回读校验。 |
| 可重建数据 | 不复制索引、临时文件、下载缓存或数据库卷。恢复执行 `storage prepare --manifest-stdin --verify-staging`，检查本地目录、存储权限和暂存文件，再重建索引。 |

仅覆盖主站独立业务库。旧 Umami、额外数据库角色、ACL 依赖、宿主机 Caddy 实例和外部服务需单独保留。保留原系统及其全部备份，不能拿旧系统双库恢复点直接灌入本流程。

**R2 主桶需独立容灾。** restic 只保存当前引用的主桶对象清单和本地数据。使用独立权限和故障域保留主桶副本，至少覆盖所有保留恢复点引用的 `blobs/v1/<sha256>`。不要按当前目录的未引用列表直接清理历史内容。主桶丢失时先按清单补齐副本。恢复需要读完整对象，计划耗时、请求费用和配额时计入全部引用内容。

## 捕获和离线检查

以下命令在 Linux 主机运行。示例根目录可替换，所有存储和备份目录都用绝对物理路径。站点目录之间不共享数据库、卷和可写挂载。默认备份存放于 `$ROOT/private/points`，也可在 `backup` 前加 `--points /mnt/backup/points` 指定独立的 0700 目录，不可和发布或数据目录相互包含。

```sh
umask 077
ROOT=/srv/nwuicu
TOOLS="$ROOT/current/backend/deploy/single"
python3 -B "$TOOLS/site.py" --root "$ROOT" status
python3 -B "$TOOLS/site.py" --root "$ROOT" backup
python3 -B "$TOOLS/backup.py" verify "$POINT"
```

将 `POINT` 设为 `snapshot` 输出的完整路径。校验命令仅检查本地字节和版本一致性，不连接 Docker、R2 或数据库。清单不提供防篡改签名，只从可信物理介质或可信加密仓库取点。

- 先确认没有旁路写入、存储切换或其他定时管理任务。应用健康后，工具持有站点锁，开启维护页并停写，保留数据库运行。捕获成功后发布独立点。普通备份先重启应用并通过健康检查，再进行可选的异地上传。停写期间请求会收到 503，所需时间取决于在途请求、数据规模、文件校验和私有桶下载速度。
- 预留一份数据库估算大小、本地文件、匿名和私有待审原件、清单与额外文件系统空间。容量预检使用数据库物理大小和文件长度估算，并预留 64 MiB。私有桶导出需要 `data/tmp` 也有足够空间。新机器恢复还要预留目标挂载、重建索引、PostgreSQL 数据和 WAL、restic 缓存与工作空间，检查 Docker 数据盘及 inode。预检无法预测实际压缩比、并发磁盘写入或 Docker 卷空间。
- 本地点包含明文密钥和用户资料，保护挂载、日志和密钥文件。不要将其置于 Caddy 静态目录，避免 Git、应用容器或镜像构建上下文读取。若捕获失败，检查磁盘、目录权限、源库、桶和原服务健康状态。断电后可能留下 `.capture-*` 或 `.fetch-*`，不得把临时目录当作有效点。维护标记遗留时先核实当前版本、数据库与文件一致，再按站点流程执行 `resume`。

## 加密仓库和定时器

使用单独的异地 restic 仓库、凭据和随机高强度口令。仓库密码及访问凭据须另存于受控离线介质，不能只留在同一主机。仓库与密码文件均须在恢复点目录外。保护异地仓库的历史版本和删除权限。下例仅给变量名，值由密钥管理系统填充到 root 所有、0600 的 `/etc/nwuicu/single-backup.env`，口令文件也用 0600。不要复用站点配置或业务桶。

```ini
RESTIC_REPOSITORY=s3:https://<独立对象存储端点>/<备份桶>/<站点前缀>
RESTIC_PASSWORD_FILE=/etc/nwuicu/restic.password
AWS_ACCESS_KEY_ID=<备份专用访问键>
AWS_SECRET_ACCESS_KEY=<备份专用密钥>
```

也支持绝对本地路径、SFTP 和 REST 仓库。演练可用独立临时路径，单机本地仓库无法防止整机损失。以下手工命令假定当前受信任的维护会话已安全导出相同环境变量。首次建空仓库只执行一次 `restic init`，之后先检查 `restic snapshots` 能否读取既有仓库。

```sh
python3 -B "$TOOLS/site.py" --root "$ROOT" backup --push
python3 -B "$TOOLS/backup.py" push "$POINT" --full
restic snapshots --tag nwuicu-single-v1 --json
```

第一条创建并推送新点。第二条可用于单独推送已完成的点或失败重试，无须再次停写。验证远端清单并通过仓库检查后才添加 `nwuicu-single-v1` 标签。记录最终输出的完整 64 位快照 ID，避免自动选择最新点。`--full` 读取整个 restic 仓库内容，可能产生较大流量，另行安排低峰窗口。默认每次检查仓库结构，主机当地零点时段发起的检查在每月 1 日读取全部，其余日期轮流抽查 1/30。若主机离线、检查跨小时或错过计划，另行补做全读检查。

审阅 [service](nwuicu-single-backup.service) 和 [timer](nwuicu-single-backup.timer) 的根路径、环境文件、时间与业务停写窗口。示例每六小时运行一次，开机补跑可能在高峰期触发。确认维护窗口和告警后才安装启用。

```sh
install -m 0644 "$TOOLS/nwuicu-single-backup.service" "$TOOLS/nwuicu-single-backup.timer" /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now nwuicu-single-backup.timer
systemctl list-timers nwuicu-single-backup.timer
journalctl -u nwuicu-single-backup.service
```

定时任务加 `--ephemeral`，只有本次上传和检查均成功才移除本次明文临时点。失败保留该点，升级前快照和其他历史点不会清理。监控任务退出码、最后一个已验证远端点的时间、磁盘及告警投递。调度周期不保证实际数据丢失窗口。定期在另一台空机恢复并计时。按实测成本制定保留策略，核查全部历史引用及异地副本后再单独授权过期处理，本工具不自动裁剪仓库。

## 从空机恢复

1. 隔离原站，禁止两个站点共用可写桶、邮件、消息或对外入口。演练用隔离网络、独立的桶副本及仅在内网生效的域名解析。恢复成功会启动后台任务，提前隔离外发通道。源站仍可用时保留旧主机、原卷和旧点，必要时先冻结写入并捕获最后一个点。
2. 在可信对应版本的 Git 检出目录中准备工具、固定镜像、原始前端构建、restic 和密钥。用完整快照 ID 恢复到不存在的新目录。已有可信本地点可直接从 `verify` 开始。

```sh
umask 077
TOOLS="$PWD/backend/deploy/single"
install -d -m 0700 /srv/recovery
POINT=/srv/recovery/selected
python3 -B "$TOOLS/backup.py" fetch "$SNAPSHOT_ID" "$POINT"
REV=$(python3 -B "$TOOLS/backup.py" verify "$POINT")
```

3. 对照受信任发布记录与 `$POINT/config/release.json` 核对 `REV`、镜像摘要和前端摘要。以下 `IMAGE`、`POSTGRES` 和 `DIST` 指已拉取的固定镜像引用、对应数据库镜像引用与原始前端目录。若需更换端口、外部服务凭据或桶地址，将 `config/site.env` 复制到新的 0600 文件并审阅修改，原快照保持不变。保留原业务数据库名、所有者、存储模式和 `SITE_HOST`、`SECRET_KEY`、`THROTTLE_BROWSER_COOKIE_NAME`、`WEBAUTHN_RP_ID`。

```sh
NEW=/srv/nwuicu-recovered
install -m 0600 "$POINT/config/site.env" /srv/recovery/restore.env
# 在继续前审阅这份新配置，特别是回环端口、存储账户和外发通道
python3 -B "$TOOLS/site.py" --root "$NEW" prepare --commit "$REV" \
  --env /srv/recovery/restore.env --image "$IMAGE" --postgres "$POSTGRES" --dist "$DIST"
python3 -B "$TOOLS/site.py" --root "$NEW" restore "$REV" "$POINT"
python3 -B "$TOOLS/site.py" --root "$NEW" status
python3 -B "$TOOLS/site.py" --root "$NEW" run storage verify --verify-staging
```

4. 新项目和数据卷必须为空。先离线验点再启动新库。恢复失败时禁止切换入口，保留失败现场，查明原因后换新根目录和新卷重试，不清空复用旧卷。成功后核对任务队列、课程搜索、登录、待审投稿、预览及下载，检查日志、内存、自动任务和回环端口。确认旧站不能再写后，按入口文档切换 Caddy 和 DNS，更新定时任务路径，立即制作并复验新点。
5. 若需升级，在原版本完整验收后单独执行升级。已有新写入时不能直接切回过时快照，需先停写并评估差异，避免数据回退。
