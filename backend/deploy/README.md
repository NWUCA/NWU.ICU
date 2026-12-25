# NWU.ICU 部署说明

## 部署方式

- 单核小内存服务器优先选择 [systemd 原生部署](native/README.md)和[备份与空机恢复](native/backup.md)。已有单机 Compose 项目见[单机发布手册](single/README.md)。安装和更新使用固定 Rust 镜像与前端目录，复用宿主 Caddy。单独提供[存量导入](single/adopt.md)、[入口配置](single/edge.md)和[备份恢复](single/backup.md)。以下内容用于已有 gateway 部署。

- 主机迁移、双库与文件恢复、私有对象存储切换、主桶恢复及可选下载节点见[单机恢复与资料存储](recovery.md)。此处 gateway 模板默认使用本地文件。

- 首次安装按[安装与配置指南](first-install.md)准备域名、证书、Docker、数据库卷和持久目录。每个发布检出一个固定提交，`backend/` 与 `frontend/` 共用同一版本。除非另有说明，部署命令从 `backend/` 执行。
- 已有站点的日常更新从[日常更新速查](quick-update.md)开始。按其中的链接完成[配套镜像发布和迁移前检查](registry-images.md)，再分阶段[验收与观察](release-validation.md)。涉及维护、入口切换或回滚时使用[生产发布手册](production-runbook.md)。
- 宿主机 Nginx 或使用 host 网络的 OpenResty [代理到 gateway 的回环端口](production-runbook.md#站点代理)，默认 `127.0.0.1:18080`。前端与 `/api/` 共用域名。
- 将真实凭据、服务器路径和发布记录保存在仓库之外。部署前核对数据库、资料和备份目录，避免覆盖已有配置。

## 开发环境

首次启动前请看[本地开发指南](../../docs/development.md)。如果 Docker 引擎上已有开发容器或数据库卷，先[核对旧开发数据](../../docs/development.md#复用旧开发数据)。

后端按 [.env.sample](../.env.sample) 配置数据库和存储路径，启动方式见[资料目录配置](resource-browser.md#开发环境)。测试使用[隔离测试流程](../../docs/testing.md)。

Windows 绑定挂载的权限由宿主机文件系统决定。调试时可将 [.env.windows.example](../.env.windows.example) 复制为 `.env.windows`，前端使用相应的 `.env.windows.local`。若 PowerShell 可直接调用 Docker CLI，可从后端目录执行以下命令。

```powershell
pwsh -File ./scripts/start-windows.ps1
```

可加 `-SkipFrontend` 只启动后端。如果 Docker CLI 在 WSL 中，从对应发行版的 `backend/` 目录运行 Compose，前端在 Windows 的 `frontend/` 目录执行 `pnpm dev`。

## 可选的首次安装脚本

[scripts/deploy-production.sh](../scripts/deploy-production.sh) 仅适用于尚未创建应用容器、生产配置或持久卷的空白 Linux 主机。先按[首次安装指南](first-install.md#3-填写配置)填写 `.env.production`，确认资料目录已挂载并授予 `UPLOAD_UID` 和 `UPLOAD_GID` 所需权限。从后端目录以管理员权限运行。

```bash
sudo bash scripts/deploy-production.sh --fresh-install .env.production
```

脚本检查 `backend/` 和 `frontend/` 属于同一份干净的 Git 检出，按当前 HEAD 构建两个镜像。它会创建持久目录、启动服务、初始化数据库、生成站点配置并检查服务和目录权限。证书及[外层代理](production-runbook.md#站点代理)需单独配置。脚本拒绝在已部署的环境中运行。安装中断时先核对已完成的步骤，保留已有容器和卷。

## 管理员 Passkey

管理员先在主站登录，再访问 `/manage`，页面通过 `/api/management/` 调用管理接口。
主站的 OpenResty 对公网 `/admin` 和 `/admin/` 下的所有路径返回 404。
站点配置见 [生产 Runbook](production-runbook.md#公网管理入口)。

管理操作和 应急管理后台 均要求一次
Passkey 验证，提权有效期为 10 分钟，每次通过校验的管理请求都会重新计时；连续 10 分钟
没有管理请求后需重新验证。生产环境需将 `WEBAUTHN_RP_ID` 设为站点域名，
并在 `WEBAUTHN_EXPECTED_ORIGINS` 中逐项填写精确的 HTTPS origin。

沿用部署步骤中的 `dc` 函数。首次绑定或添加设备时，将 `ADMIN_USERNAME` 设为目标管理员账号，在服务器签发五分钟有效的许可码。

```bash
dc exec web /nwuicu passkey enroll "${ADMIN_USERNAME:?请指定管理员账号}"
```

用 `dc exec web /nwuicu passkey list "$ADMIN_USERNAME"` 查询凭据。仅在需要撤销时执行 `/nwuicu passkey revoke "$ADMIN_USERNAME"`，通过 `--credential-id` 指定凭据，或用 `--all` 撤销该账号的所有凭据。

许可码只显示一次且服务端仅保存摘要。设备全部丢失时，不提供在线降级恢复；通过服务器
撤销旧凭据后重新签发许可码。建议每位管理员至少绑定两个独立凭据。

## OpenResty、内部 gateway 与大文件上传

生产请求会经过两层代理：

- 宿主机 Nginx / OpenResty 负责域名、TLS，并代理到 `127.0.0.1:18080`；
- [frontend/nginx/default.conf](../../frontend/nginx/default.conf) 在内部提供前端并转发 API。

两层都必须保留相同的上传和超时策略，按[站点代理](production-runbook.md#站点代理)
分路径设置请求体上限，关闭请求缓冲并把上传代理超时设为 300 秒。

不要通过 Nginx 直接暴露 `/media/resource_uploads/`。投稿原件处于待审核状态，必须经过
Rust 服务的归属与状态检查。审核通过后的文件由资源 worker 发布到已配置的资料目录。

## 进程、数据库和资料索引

- 开发使用 `/nwuicu serve`，在一个进程内运行 HTTP、两个后台队列和调度器。生产的 `web`、`resource-worker` 和 `cron` 复用同一镜像，允许分阶段切换。每个进程按需建连，`DB_POOL_SIZE` 默认上限为 8。
- 新装默认使用官方 `postgres:17`。既有数据库继续指定其原镜像和卷。原文、全拼和多音词处理使用 Rust 内嵌词典与 PostgreSQL 自带的 `pg_trgm`。历史数据升级步骤和兼容边界见 [Rust 服务说明](../README.md)。
- 浏览和投稿选目录只读取当前层。搜索和 Sitemap 共用进程内索引，按资料专用修订号补齐变更，每次请求核对访问权限。首次导入或在站外修改本地资料后，执行 `dc exec web /nwuicu index` 或在管理后台重建。其他 web 进程下次使用索引时会重新加载。详见[资料目录与索引](resource-browser.md)。
- [批量下载](resource-archives.md)在浏览器完成，服务端按文件授权。

## 文件权限与数据保护

生产新文件模式为 `0640`，目录为 `0750`。对照 `UPLOAD_UID` 和 `UPLOAD_GID` 检查挂载权限。多个服务共享资料时，通过共享组或 ACL 授予所需权限。

定期备份 PostgreSQL、生产配置和 `MEDIA_STORAGE_HOST_PATH` 中的上传文件，在隔离环境演练恢复。每次更新还须执行[更新前备份](production-runbook.md#7-更新前备份与维护)，包括业务库、已启用的统计库、角色、配置、上传文件和静态文件。

### 资料目录预检与备份

每次发布在 Docker 所在的 Linux 宿主机执行[发布前检查](registry-images.md#加载目标版本和发布前检查)。仅在私有终端设置 `RESOURCE_TEST_PATH`，例如 `export RESOURCE_TEST_PATH='/示例/验收.pdf'`。改为从资料根开始的真实公开文件路径，保留开头的 `/`，不加宿主机目录前缀，不做 URL 编码。建议选用内容已知且超过 1024 字节的小型文件，便于后续[验证断点续传](release-validation.md#资料下载验收)。不要将真实路径提交到仓库或写进公开日志。

脚本核对 `RESOURCE_STORAGE_HOST_PATH` 指向的实际目录、旧 web 挂载和目标服务的读写模式，包括 gateway 的只读挂载。以 root 运行时，探测进程切换到应用和 gateway 的 `resource-reader` 共用的 `UPLOAD_UID` 和 `UPLOAD_GID`，检查根目录可读、可写、可遍历，沿指定路径试读一个字节。样本须是非空普通文件，路径不能经过符号链接、隐藏目录或 `README.md`。预检不创建文件、不修改权限、不复制资料。

空站或 R2 已接管且本地挂载为空时，留空 `RESOURCE_TEST_PATH`。R2 模式必须另外抽样已知的公开对象，用同源 HTTP 和配置的下载路线验证授权、Range 与内容摘要，不能用空目录探测替代传输验收。脚本确认根目录为空或仅有真实的 `.nwuicu-management/` 目录后，报告没有可试读的文件。以本地资料为准的站点遇到目录意外为空、样本丢失或权限异常时停止发布，核对底层存储是否已正确挂载，不要新建空目录替代原挂载。

仅在 local 和 mirror 模式下安排整个 `RESOURCE_STORAGE_HOST_PATH` 的定期备份，包含隐藏的 `.nwuicu-management/` 及其回收站，保留目录权限并定期演练恢复。迁移存储、批量移动、改写或删除前先停写，制作专项快照并记录对应的业务库备份时间点。R2 模式无需保留已发布原件的本地镜像，按[恢复说明](recovery.md)保留目录、对象清单、图片和投稿暂存。资料索引可以重建。下方数据库定时器只备份数据库。

## 定时备份和异地副本

### 数据库主机

[备份脚本](nwuicu-db-backup)需要 Bash、Docker CLI、GNU coreutils 和 `flock`。在主机上创建仅管理员可读写的 `/etc/nwuicu/db-backup.env`，替换示例值。为备份使用专用绝对路径，避免写入代码目录或公开目录。

```dotenv
DB_CONTAINER=example-postgres
BACKUP_ROOT=/var/backups/example/daily
UMAMI_DATABASE=umami
```

脚本从所选容器读取 `POSTGRES_USER` 和 `POSTGRES_DB`。统计库默认叫 `umami`，使用其他名称时设置为实际库名。只有在没有统计库的站点才明确填写 `UMAMI_DATABASE=`。两库中的任一备份或校验失败时，本次目录会保留为 `.incomplete_*`。目录名沿用源端本地时间，归档通过完整读取检查后，脚本将 UTC 时间写入 `metadata.txt` 的 `created_at`，并将该文件纳入校验清单。

从后端目录安装并验证 systemd 任务。已有任务升级时先准备上述私有配置，保留原来的备份目标和目录。

```bash
install -m 0755 deploy/nwuicu-db-backup /usr/local/sbin/nwuicu-db-backup
install -m 0644 deploy/systemd/nwuicu-db-backup.{service,timer} /etc/systemd/system/
systemctl daemon-reload
systemctl start nwuicu-db-backup.service
systemctl status --no-pager nwuicu-db-backup.service
systemctl enable --now nwuicu-db-backup.timer
systemctl list-timers --all nwuicu-db-backup.timer
```

定时器默认每天按主机时间 04:00 运行，错过的任务会补跑。确认新目录中每个库都有快照和对象清单，在该目录执行 `sha256sum -c SHA256SUMS`。脚本不自动删除历史备份，需监控磁盘余量。

源端备份和异地下载各有独立的排他锁。若同一任务已在运行，新调用会记录锁冲突并以 `75` 退出。此时没有执行本次备份或下载，应检查正在运行的任务，等它结束后重试。发布前遇到锁冲突应暂停发布，重新生成并校验本次快照后再继续。

[单独导出脚本](../backSql.sh)读取相同的 `DB_CONTAINER` 和 `BACKUP_ROOT` 环境变量，仅导出指定的用户、课程和评价表。导出文件包含用户数据，须私有保存。发布前仍需完整快照。

### 异地备份主机

可选的[下载脚本](nas-download-latest-db-backup)需要 OpenSSH、GNU find、coreutils、`cmp` 和 `flock`。为远端备份目录配置只读 SSH 访问，事先核对并保存主机指纹。在下载主机创建仅管理员可读写的 `/etc/nwuicu/backup-download.env`，使用可信的 Bash 赋值。

```dotenv
BACKUP_SSH_HOST=reader@backup.example.com
BACKUP_REMOTE_DIR=/var/backups/example/daily
BACKUP_LOCAL_DIR=/var/backups/example/replica
BACKUP_MAX_AGE_HOURS=36
```

`BACKUP_REMOTE_DIR` 应与源端 `BACKUP_ROOT` 一致。远端路径仅使用字母、数字、斜线、点、下划线和连字符。默认使用 SSH 客户端配置，必要时设置 `BACKUP_SSH_IDENTITY` 指定密钥文件路径。私钥和配置均保留在主机上。

下载脚本校验最新完整目录的单库或双库清单，再检查备份时间。即使本地已有同名副本，每次也会重新校验。`BACKUP_MAX_AGE_HOURS` 默认 36，接受 1 到 999999 的十进制整数。超过时限会在标准错误中报告备份目录、实际年龄和上限，以非零状态退出。时间无效、重复或晚于当前时间也会报错。失败时不会发布新副本，已有备份保留。

请保持两台主机时钟同步。脚本按 `created_at` 中的时区偏移量计算实际间隔。仅当旧备份缺少该字段时，脚本才通过 SSH 在源端用 GNU `date` 按源端本地时区解析目录名。受限 SSH 账号需允许这项只读操作。

```bash
install -m 0755 deploy/nas-download-latest-db-backup /usr/local/sbin/nas-download-latest-db-backup
(
  set -a
  source /etc/nwuicu/backup-download.env
  exec /usr/local/sbin/nas-download-latest-db-backup
)
```

验证 `BACKUP_LOCAL_DIR/backups/` 下的副本和清单后，按需安装[系统 cron 示例](nas-nwuicu-db-backup.cron)到 `/etc/cron.d/nwuicu-backup-download`，权限 `0644`。示例按下载主机时间 04:30 执行，按源端完成时间和两端时区调整。将脚本的非零退出状态和标准错误接入现有告警。新鲜度只在任务执行时检查，若需要在过期后尽快收到告警，可缩短下载检查间隔。
