# 生产发布手册

> systemd 管理的 Rust 和 PostgreSQL 站点使用[原生部署手册](native/README.md)。单站容器使用[单机 Compose 手册](single/README.md)。下文适用于独立 gateway 部署。

本手册适用于已安装的站点。首次安装见[安装与配置指南](first-install.md)，现有单仓站点的常规更新直接执行[日常更新速查](quick-update.md)。涉及停服、数据库恢复或入口切换时，先确定维护窗口和回滚条件。

## 1. 部署条件

- Docker Engine 和 Compose 运行在 Linux 服务器上。使用镜像覆盖模板时需要 Compose 2.24.4 或以上版本。宿主机发布脚本使用 Bash、Git 和 Python 标准库。Rust 服务镜像以 `/nwuicu` 为唯一入口，容器内没有 Shell。
- 外层 Nginx 或 OpenResty 终止 TLS，转发到 gateway 的单个回环端口，默认 `127.0.0.1:18080`。主站与同源 `/api/` 共用入口。Rust API 的 `web:8000` 仅在容器网络内使用。
- PostgreSQL 使用现有实例、镜像和持久卷。保留原项目名、网络和卷名。用 `docker inspect --type container --format '{{.Config.Image}}' "$DB_CONTAINER"` 核对镜像。使用旧镜像时在生产环境文件写明 `POSTGRES_IMAGE=abcfy2/zhparser:17`。官方 `postgres:17` 只作为新站默认值。业务发布禁止重建、重启或更换数据库。
- 生产配置保存在仓库外，权限设为 `0600`。通过 `ENV_FILE` 传入绝对路径。上传目录、静态文件、资料目录和索引由[环境模板](../.env.production.example)中的存储变量指定，备份独立存放。
- 使用 NWU.ICU 旧资料链接时，保留相应 DNS、证书和 ACME 验证入口。其他站点可跳过[旧资料链接](#旧资料链接)相关步骤。

## 2. 前端如何发布

前端不在服务器运行 `pnpm dev`。默认由 GitHub Actions 通过多阶段 Dockerfile 构建并发布到
GHCR，服务器主动拉取。配置及固定提交发布步骤见 [镜像发布说明](registry-images.md)：

1. Node 阶段运行 `pnpm install --frozen-lockfile` 和 `pnpm build`；
2. `dist/` 被复制到 gateway 镜像的 `/usr/share/nginx/html`；
3. gateway 内的 Nginx 提供 SPA，并把 `/api/` 转给 `web:8000`；
4. gateway 以只读方式挂载 `STATIC_STORAGE_HOST_PATH` 到 `/srv/site-static`，加载公开站点配置片段。
5. gateway 通过只读挂载 `/srv/resources` 发送 Rust API 已授权的普通资料，`/media/` 固定返回 404。

使用预构建镜像时，在 GitHub Actions 手动运行 [release.yml](../../.github/workflows/release.yml)，从同一提交构建后端和 gateway。工作流按摘要拉取最终 gateway，核对来源、提交号、配套后端摘要和前端产物版本。全部通过后才在 Summary 中列出两个镜像的固定引用。部署仍由服务器执行。
gateway 构建时将完整的 `RELEASE_COMMIT` 同时注入 `FRONTEND_COMMIT` 和 `BACKEND_COMMIT`。两个仓库 URL 也保持一致，页脚合并显示一个链接，指向该提交的 GitHub 页面。
下文服务器本地构建是备用流程，默认镜像拉取流程不创建构建用 Swap。

## 3. 发布前检查

按[测试说明](../../docs/testing.md)验证前后端。在单仓根目录检查 Git 状态。只发布已推送、工作区干净且通过检查的提交。将完整提交号与镜像发布记录逐字比对。

```sh
git status --short
git rev-parse HEAD
```

## 4. 创建不可变发布目录

使用[日常更新速查第 1 节](quick-update.md#1-创建发布目录)设置变量并将固定提交检出到 `$RELEASE`。前后端分别位于 `frontend/` 与 `backend/`，后续命令从 `$RELEASE/backend` 执行。选择服务器构建时无需设置 `BACKEND_REF` 和 `GATEWAY_REF`。每次都新建目录，不在运行中的发布目录执行 `git pull`。保留旧发布的配置和镜像摘要，供回滚使用。

首次从分仓版升级时，先保存旧配置并设置 `OLD_ENV_FILE`，再按[镜像与来源配置](registry-images.md#自定义仓库和运行配置)核对目标配置中的两个 URL 和包名。原有发布目录和数据库卷保持不变。

## 5. 服务器 Compose override

仓库的 `backend/docker-compose.production.yaml` 保存通用配置。每个发布目录根部另放
`docker-compose.server.yaml`，指定镜像和既有数据库卷。回环端口由基础配置提供。覆盖文件、`release-images.env` 与 `site-bootstrap.env` 均只在服务器上生成，禁止提交到 Git。

默认使用 `deploy/docker-compose.server.registry.example.yaml`，先拉取并验证镜像，导入
`release-images.env` 中的两个固定摘要。模板以 `!reset null` 去掉应用服务的 `build`，
保留既有数据库卷。逐项合并旧 override 中仍需的挂载与运行参数，排除旧端口和重复迁移。

详细步骤见 [镜像发布说明](registry-images.md)。以下固定本地标签示例只用于备用本地构建：

```yaml
services:
  web:
    image: nwuicu-web:<release-short-sha>
    command: ["/nwuicu", "web"]

  cron:
    image: nwuicu-web:<release-short-sha>

  resource-worker:
    image: nwuicu-web:<release-short-sha>

  gateway:
    image: nwuicu-gateway:<release-short-sha>

volumes:
  pgdata:
    external: true
    name: ${POSTGRES_VOLUME_NAME:?set POSTGRES_VOLUME_NAME}
```

## 6. 加载镜像和运行配置

先在私有终端导出 `RESOURCE_TEST_PATH`，指定课程网盘中已有的公开非空文件，路径以 `/` 开头。[空站或 R2 已接管且本地挂载为空的站点](README.md#资料目录预检与备份)留空。以 root 或与应用相同的 UID/GID 在 Docker 宿主机执行预检，核对实际目录、挂载来源和访问模式，以应用与 resource-reader 共同的 UID/GID 验证目录读写及遍历权限、读取样本字节。不遍历整盘、创建文件或修改权限。

使用预构建镜像时，按[镜像发布说明第 3 节](registry-images.md#3-服务器拉取并固定镜像)拉取配套摘要、创建覆盖文件并加载目标版本。首次运行一次性容器前执行[发布前检查](registry-images.md#加载目标版本和发布前检查)，确认四个服务的镜像与清单一致，且现有项目、数据库、持久卷、启动命令和端口正确。检查失败就停止发布。重新登录时从目标版本重新加载并复查。

### 本地构建的配置加载与预检

服务器本地构建使用第 5 节保留 `build` 的覆盖文件，无需 `release-images.env`。首次构建时沿用第 4 节的变量。重新登录时，在新 Bash 会话中恢复本次发布的 `RELEASE`、`RELEASE_COMMIT`、`ENV_FILE` 和 `DB_CONTAINER`。两种情况下都将 `BACKEND_IMAGE` 和 `GATEWAY_IMAGE` 设为该覆盖文件中的两个固定本地标签。

```bash
set -euo pipefail
cd "${RELEASE:?请指定本次发布目录}/backend"
export BACKEND_COMMIT="${RELEASE_COMMIT:?请指定完整发布提交号}" FRONTEND_COMMIT="$RELEASE_COMMIT"
export ENV_FILE="${ENV_FILE:?请指定生产配置文件}"
export DB_CONTAINER="${DB_CONTAINER:?请指定已核对的数据库容器}"
export BACKEND_IMAGE="${BACKEND_IMAGE:?请指定本地后端标签}"
export GATEWAY_IMAGE="${GATEWAY_IMAGE:?请指定本地网关标签}"
source deploy/release-compose.sh --local-build
test "$(docker inspect --type container --format '{{.Config.Image}}' "$DB_CONTAINER")" = "$POSTGRES_IMAGE"
python3 deploy/verify-release-compose.py --local-build
```

脚本会加载已有的 `site-bootstrap.env`，并定义 `dc` 和 `old_dc`。**已经构建过镜像的发布无需再运行下方构建命令**。重新登录后核对本地镜像 ID 与发布记录是否一致。已初始化发布状态时，按[断线恢复](quick-update.md#6-ssh-中断后恢复)加载本次记录和原始切换时间，或按[第 12 节](#12-回滚边界)回退。不要重跑已完成的迁移。

### 可选的服务器构建

仅在本次发布尚未构建镜像时，完成上述预检后在同一终端串行构建。内存紧张的服务器构建前检查 `/swapfile` 不存在且不是符号链接，按本机运维规范启用 4 GiB 临时 Swap。只在部署验收通过后关闭并移除本轮创建的临时文件，不写入 `/etc/fstab`。资源不足时可选用已验证的预构建镜像。

```bash
export COMPOSE_PARALLEL_LIMIT=1
dc build web
dc build --build-arg FRONTEND_COMMIT="$FRONTEND_COMMIT" \
  --build-arg BACKEND_COMMIT="$BACKEND_COMMIT" gateway
```

所有后端服务使用同一个后端镜像。用 `docker image inspect --format '{{.Id}}' "$BACKEND_IMAGE" "$GATEWAY_IMAGE"` 记录两个镜像的 ID，核对覆盖文件中的镜像标签、端口和存储后再继续。构建失败时保持旧服务运行。

### 保存发布现场

完成预检并备齐镜像后，在原服务仍正常运行、尚未停写时执行一次。变量按[速查第 1 节](quick-update.md#1-创建发布目录)设置。快照根目录使用已创建的私有物理路径，位于所有发布目录之外。按后续命令中的阶段名记录进度，不重复初始化。

```bash
umask 077
old_dc config --quiet
old_dc ps -a
release_init
python3 deploy/verify_release.py baseline
```

具备四服务与站点片段的单仓站点还要运行 `rollback_check`。脚本核对旧镜像、原启动命令、站点摘要、数据挂载与新队列探测镜像 ID。旧分仓、不同服务布局或不支持当前队列查询的版本，需在维护窗口中按原版本手册演练和核对回退，不能使用不匹配的自动回退基线。

保存 `$RELEASE_STATE_FILE` 和新目录位置。私有 JSON 记录版本、路径、配置校验值、旧容器与挂载、阶段和首次切换时间，不保存配置内容。备份目录为 `$BACKUP_DIR`，验收记录在 `$RELEASE_STATE_DIR`。SSH 中断后按[断线恢复](quick-update.md#6-ssh-中断后恢复)核对现场。未完成的阶段不会自动重试。

## 7. 更新前备份与维护

每次更新前都要备份业务库及已启用的统计库，包含完整结构和数据。仅更新前端或配置也需要新的快照。不要用日常备份代替本次快照。

**首次采用 Rust 时使用维护窗口。** 在隔离副本上演练 `/nwuicu migrate`，核对账号、直接授权与组授权、Passkey、匿名投稿、已发布资料及两类后台任务。保留原 `SECRET_KEY`、`THROTTLE_BROWSER_COOKIE_NAME` 和文件挂载，以便验证旧浏览器标识并延续匿名投稿归属。切换后用户需重新登录，未完成的账号激活、密码重置和校邮绑定需重新申请链接。确认原 WebAuthn 域名和来源没有变化。

完成第 6 节预检后，在备份前先执行以下只读命令。旧库预期显示 `adopt business tables`，已迁移的库显示 `[X] 001`。现网站点出现 `initialize database` 时停止发布，复核镜像、数据库名称、网络和卷。

```bash
dc run --rm --no-deps --pull never -T web /nwuicu site-config >/dev/null
dc run --rm --no-deps --pull never -T web /nwuicu migrate --plan
```

出现 `[ ] review search` 时，请按[评价搜索升级](rust-migration.md#评价搜索升级)安排停写窗口，避免旧版并发写入未更新检索数据的评价。

出现 `[ ] upload edit receipts` 时，按[投稿编辑回执升级](rust-migration.md#投稿编辑回执升级)核对业务库和投稿暂存恢复点。完成备份后按第 8 节迁移。新旧版本交替期间，旧 Web 不记录编辑回执，切换前核对尚未确认的修改。

出现 `[ ] resource index changes` 时，按[资料索引升级](rust-migration.md#资料索引升级)核对备份与回退条件。完成本节备份并校验后再执行第 8 节迁移。分阶段切换期间暂缓目录改名，记录旧 R2 写入进程与新版 Web 是否有重叠。

先记录待执行的迁移及第 12 节的回滚方案。只有已确认新结构、数据语义与旧版 web、全部
后台进程兼容的迁移，才可走日常在线更新；不能仅凭“没有删除字段”判断安全。未知兼容性、
长时间锁表或数据重写的迁移走维护窗口。普通在线备份不需要停止或重启 PostgreSQL。

维护窗口必须按以下顺序停写，不能只停 web/cron：

1. 备份入口配置，让主站和旧资料入口均返回 503；通过
   `openresty -t` 后平滑重载，确认包括 API、投稿和资料下载入口在内均被阻断。
2. 停止旧 web 和 cron。确认已开始的请求、上传和 cron 子任务退出；检查
   [发布验收说明](release-validation.md) 中的任务统计。现有 worker 没有暂停领取/优雅排空
   开关：必须让可执行队列和活动任务排空，或事先确定中止与重试方案，不能把 SIGTERM 当作排空。
3. 停止 `resource-worker`，若旧发布有 `archive-worker` 或 `archive-cleaner` 也停止它们，再次检查全部写入服务
   已停止且没有遗留写入进程。检查未完成任务和文件状态；存在中断任务时先处置，不继续迁移。
   不为了清空统计而删除任务或改状态。其他临时管理命令/外部写入者也必须结束。
4. 保持 PostgreSQL 运行，确认停写后再制作快照。若升级 Umami 并迁移其数据库，
   同时暂停 Umami 写入；否则不更换、不停止 Umami。

第 6 节的加载脚本提供 `old_dc`。在当前发布的 Shell 中将 `OLD` 指向已核对的旧发布根目录，使用绝对路径。
脚本识别单仓版 `$OLD/backend` 和旧分仓版 `$OLD/NWU.ICU`。旧分仓版须保留同级的 `new_nwu_icu_frontend/` 和原有两个提交号。
若配置有变化，必须把 `OLD_ENV_FILE` 指向旧版对应的私有配置副本，未变化时沿用 `ENV_FILE`。
`old_dc` 在独立环境中切换到旧发布目录，读取旧配置和覆盖文件，按需加载旧镜像清单和站点摘要。
不含这些清单的早期版本不会继承新摘要。先用 `old_dc ps -a` 与运行中的项目、容器 ID 核对。

```bash
old_dc ps -a
# 仅在维护已获确认、入口已阻断并已核对旧服务身份后执行。
old_dc stop web cron
# 排空请求和 cron，待队列检查通过后再停止投稿 worker。
python3 deploy/verify_release.py queues --idle --one-off
old_dc stop resource-worker
# 仅首次从有服务端 ZIP 的旧版升级时，按旧版清单确认任务与连接排空并停止对应的旧服务。
# 若旧发布仍在运行独立 cleaner，先执行第 10 节的“交接旧 cleaner”，再继续。
old_dc ps -a
```

### 创建和校验快照

在新发布的后端目录中，将 `DB_CONTAINER` 设为已核对的数据库容器名或 ID，`SNAPSHOT_ROOT` 设为私有备份目录的绝对路径。若数据库由同一 Compose 项目管理，可用 `dc ps -q db` 查询。确认容器内的 `POSTGRES_DB` 和 `POSTGRES_USER` 指向业务库及有备份权限的角色。

`UMAMI_DATABASE` 默认为 `umami`。使用其他统计库名时显式设置。仅在确认未使用统计库时设置 `export UMAMI_DATABASE=''`。不要因备份出错而跳过已启用的统计库。

```bash
release_begin backup
bash deploy/backup-release
release_done backup
```

[发布备份脚本](backup-release)在 `$BACKUP_DIR` 保存角色、变更前后配置、上传文件和静态文件。它调用[数据库备份脚本](nwuicu-db-backup)，为每个库生成 `pg_dump -Fc` 快照，经 `pg_restore --file=/dev/null` 完整读取并保存对象清单和 SHA-256。任一步失败立即停止，保留不完整目录，不复用已有备份目录。角色文件和环境配置含敏感信息，限制访问，传输后再次校验，禁止提交到仓库。

日常发布只检查课程网盘挂载、权限与实际样本，不复制已发布资料。本地和镜像模式定期备份整个资料目录，包含 `.nwuicu-management/` 中的回收站。R2 模式按[主桶清单和抽样](native/backup.md#r2-核验)演练恢复，无需保留完整的本地副本。迁移存储、批量改写或删除前先停写，制作资料专项快照，记录与业务库的对应时间点。

## 8. 迁移和核心启动

确认 PostgreSQL 在应用网络中可通过 `db` 访问。不要重启、重建或额外启动数据库容器。

核对第 7 节的备份清单及校验值。用 `/nwuicu site-config` 复查站点配置，`migrate --plan` 核对数据库和实际计划。仅在目标与备份前一致时，才用一次性容器执行迁移。迁移在事务内加锁并记录 `nwu_rust_schema` 版本，完成后执行 `migrate --check` 和 `check`，核对版本、结构和存储权威端。

```bash
release_begin migrate
dc run --rm --no-deps --pull never -T web /nwuicu migrate
dc run --rm --no-deps --pull never -T web /nwuicu migrate --check
dc run --rm --no-deps --pull never -T web /nwuicu check
release_done migrate
```

用同一镜像生成[站点配置片段](site-bootstrap.md)，把摘要传给 gateway。前端资源已经打入网关镜像。

```bash
release_begin static
bash deploy/prepare-site-bootstrap && source ../site-bootstrap.env || exit 1
release_done static
```

`/nwuicu init` 用于空库首次安装。已有业务库使用 `migrate`，保留原数据与主键，导入授权并建立独立会话、限流和任务辅助表。从 Django 首次接管时，切换前还须按[历史库切换和验证](rust-migration.md)核对原列、运行 `reindex` 和 `recount-reviews`。生产 web 不启用 `AUTO_INIT`。定时任务只补齐缺失学期，保留历史 ID 和名称。

首次启用资料下载网关，请按[首次切换步骤](#首次启用资料下载网关)准备入口并切换核心服务。入口已配置的日常发布使用以下命令。

```bash
python3 deploy/verify_release_logs.py start
release_begin core
switch_core
```

### 等待在途下载结束

第 6 节加载的 [`switch_core`](release-compose.sh) 在当前 gateway 容器内创建临时目录 `/run/nwuicu-drain-downloads`，让新增普通文件和续传请求暂时收到 503 和 `Retry-After: 15`。已开始的响应继续传输，页面和其他 API 仍可使用。旧版 gateway 没有这个开关时，在更新核心服务前检查空闲，仍可能出现新下载。首次升级选低流量时段，必须杜绝这个时间差时按第 7 节阻断入口再切换。

[连接检查](wait-gateway-idle.sh)只统计内层网关 80 端口的连接数，涵盖普通文件和其他请求。约每秒检查一次，连续两次空闲才继续。其他长连接也会延迟切换。排空后核对旧网关容器 ID、运行状态、启动时间、重启次数和本次暂停目录的身份。约 5 分钟仍未空闲、读取失败、原地重启或暂停标记丢失时停止下一步，核对已发生的迁移与容器替换后再决定是否重试。不要强行停掉传输服务。

检查通过后切换 web 和 gateway，内层 Nginx 使用 SIGQUIT 平滑退出，容器停止宽限期为 330 秒。复用 gateway 而 web 已重建时，脚本检查并平滑重载内层 Nginx，重新解析 web 地址。普通更新保持外层代理不变。

脚本只清理同一次启动、同一旧网关上自己创建的暂停目录。正常退出时把排空时间窗口写入 `$RELEASE_STATE_DIR/download-windows`，网关重启也会清理空目录。若 SSH 中断，先恢复状态，检查是否仍有切换进程，核对下列结果与 `verification.json` 中的 `before.gateway` 一致。

```bash
test "$(dc ps -q gateway)" = "${OLD_GATEWAY_ID:?}"
docker inspect --type container --format '{{.Id}} {{.RestartCount}} {{.State.StartedAt}} {{.State.Status}}' "$OLD_GATEWAY_ID"
docker exec "$OLD_GATEWAY_ID" test -d /run/nwuicu-drain-downloads
```

只有在确认没有切换进程、旧服务健康且标记属于本次操作后，才执行 `docker exec "$OLD_GATEWAY_ID" rmdir /run/nwuicu-drain-downloads` 并复查下载。缺少完整排空时间记录时，不能将 503 自动归类为计划内暂停。

按[发布验收说明](release-validation.md)检查回环入口、静态资源与同源 API。维护期间运行
`python3 deploy/verify_release.py core --loopback-only`，保持公网 503。在线更新运行
`python3 deploy/verify_release.py core`，同时验证公网，再执行 `python3 deploy/verify_release_logs.py check`。维护期间将计划内的公网 503 与实际故障分开核查并保留记录。两种情况下都要在验收通过后执行 `release_done core`，再切换后台进程。

## 9. OpenResty / Nginx 配置

外层代理使用容器时，将 `PROXY_CONTAINER` 设为实际的代理容器名或 ID。使用 `docker inspect` 和 `openresty -T` 核对挂载源和加载顺序，在宿主机修改持久化配置。原生安装使用对应的服务管理命令。日常更新保持端口不变时无需修改或重载代理。

### 首次切换单端口

1. 在旧版仍可用时，确认主站的页面、API、投稿、普通下载和批量取票 都已走 gateway。备份生产环境和涉及的站点配置，记录 DNS、证书及回退办法。按第 7 节完成更新前备份。
2. 仅退役原先直连后端 的独立 API 站点。移除其 DNS 解析并考虑 TTL 和泛解析，收敛期间可让该 Host 在外层明确返回 410，避免命中默认站点或指向已关闭的端口。确认没有其他站点、健康检查或本机任务依赖宿主机的 8000。不要动三个旧资料域名、共用证书或续期任务。
3. 核对生产环境的 `ALLOWED_HOSTS`，保留主站和在用主站别名，删除旧 API 域名。`FRONTEND_URL` 指向主站，`SITE_ORIGIN` 默认沿用该值。移除废弃的 `BACKEND_PORT`。只在新发布目录用新模板创建 override，不能沿用旧的 `web.ports`。
4. 先保留现有旧资料站的 rewrite，按第 8 节发布应用并验收。确认 `docker port "$(dc ps -q web)"` 无输出、`dc port gateway 80` 只显示配置的回环地址和端口。用本机检查验证新 gateway 后，再按[旧资料链接](#旧资料链接)决定是否简化旧站代理。每次入口变更均先执行配置检查，经批准后平滑重载并复验。
5. 如需回退至不支持旧资料 Host 的 gateway，先恢复旧站原有的 rewrite 和 `X-Legacy-URI` 转发并验证。按第 12 节回退匹配版本。检查旧 override 的端口，避免无意恢复退役的 API 站点。

### 公网 HSTS

由外层代理统一发送 HSTS。在 `http` 层根据 TLS 状态选择响应头的值。

```nginx
map $https $nwuicu_edge_hsts {
    default "";
    on      "max-age=31536000";
}
```

主站配置在 `server` 层使用以下两行：

```nginx
proxy_hide_header Strict-Transport-Security;
add_header Strict-Transport-Security $nwuicu_edge_hsts always;
```

`proxy_hide_header` 去掉上游 Rust 服务返回的同名头，`always` 使 HTTPS 错误页也带有策略。
明文 HTTP 对应空值，OpenResty 会省略该头。主站策略有效期一年。
在重建站点、恢复配置或为某个 `location` 单独添加 `add_header` 后，按
[公网 HSTS 验收](release-validation.md#公网-hsts) 检查实际响应。

### 公网管理入口

日常管理从主站 `/manage` 进入，Passkey 和业务请求使用 `/api/management/`。
在主站 `server` 中先阻断 `/admin` 应急后台，再执行 HTTP → HTTPS 跳转。
使用[主站代理模板](openresty-site.locations.conf)时确保此规则在跳转前生效，避免重复定义。

```nginx
if ($uri ~ ^/admin(/|$)) {
    return 404;
}
```

这样 HTTP 和 HTTPS 的 `/admin`、`/admin/` 及其子路径都由 OpenResty 直接返回 404。
重建站点或从旧配置恢复后，按[公网管理入口验收](release-validation.md#公网管理入口)检查主站。

### 站点代理

宿主机 Nginx 和使用 host 网络的 OpenResty 只需访问同一个上游。在 `http` 层加载本次发布的
[frontend/nginx/snippets/download-observation-http.conf](../../frontend/nginx/snippets/download-observation-http.conf) 和上面的 HSTS map。
在主站 HTTPS 的 `server` 内使用[主站代理模板](openresty-site.locations.conf)和[下载模板](openresty-downloads.locations.conf)。
示例路径指代理进程可读的挂载路径。不要和已有的同名 location 重复加载。

```nginx
include /etc/openresty/nwuicu/openresty-site.locations.conf;
include /etc/openresty/nwuicu/openresty-downloads.locations.conf;
```

更新已有代理时保留证书、验证文件、访问日志及轮转配置。主站通过 `Host` 和 `X-Forwarded-Proto` 传递域名与 HTTPS 状态。
若修改 `GATEWAY_PORT`，同步调整所有代理模板中的 `127.0.0.1:18080`。外层和 gateway 保留以下限制。

| 路径 | `client_max_body_size` | 额外要求 |
| --- | ---: | --- |
| 普通 `/api/` | `2m` | `proxy_request_buffering off` |
| `/api/upload/` | `26m` | 发送/读取超时 300 秒 |
| `/api/upload/request/` | `1025m` | 关闭请求缓冲，超时 300 秒 |
| `/api/management/resources/upload/` | `2g` | 关闭请求缓冲，超时 300 秒 |
| `/api/resources/file/` | 不放宽请求体 | 关闭代理缓存和响应缓冲，读取超时 300 秒 |

文件代理必须显式关闭继承的全局 `proxy_cache`，即使应用响应包含 `private, no-store`。
否则外层缓存逻辑可能不向上游发送 `Range`，导致后端和 gateway 返回 206，而公网入口变成整文件 200。
在主站用 GET + Range 比对字节，不能只测 HEAD 或首页状态。

### 旧资料链接

旧站与主站共用同一个回环端口。已有 OpenResty 把请求改写到 `/api/resources/legacy-redirect/` 并传入
`Host: nwu.icu`、`X-Legacy-URI: $request_uri` 的配置仍可用。新装或简化旧站时先验证新网关。

```bash
python3 deploy/verify-release-http.py --site http://127.0.0.1:18080 --host nwu.icu
```

此后可将[旧站模板](resour-redirect.locations.conf)装入 `resour.nwu.icu resource.nwu.icu r.nwu.icu`
的 HTTP 和 HTTPS 站点，保留原域名、原始编码路径与查询串。完整替换旧 rewrite，保留独立的 ACME 和站长验证规则。
旧站不要先把 HTTP 跳转到旧站 HTTPS，也不要加载主站的下载 location。gateway 对这些域名只提供跳转和搜索引擎入口。
Rust API 统一处理 `/local`、学院别名和旧签名，普通页面跳到 `/disk`，`/d/` 和 `/p/` 跳到主站
`/api/resources/file/legacy/`，预览附加 `inline=1`。最终文件沿用主站鉴权和 Range。详见[资料迁移](resource-seo-migration.md)。

### 入口配置检查和重载

修改前将涉及的宿主机配置备份到本次备份目录，记录新增文件路径。每次先检查配置，再平滑重载。

```bash
docker exec "$PROXY_CONTAINER" openresty -t && docker exec "$PROXY_CONTAINER" openresty -s reload
```

如果语法检查失败，不要重载。重载后复查首页、CSRF 接口和媒体访问限制。验收脚本检查默认旧资料域名的第一跳，实际字节按[资料下载验收](release-validation.md#资料下载验收)验证。

```bash
python3 deploy/verify-release-http.py --site "$FRONTEND_URL"
```

### 首次启用资料下载网关

完成第 7 节备份和第 8 节的一次性准备后，使用同一发布目录的前后端配置。生产 Compose 已为 web 启用 `RESOURCE_DOWNLOAD_X_ACCEL=true`。普通文件通过 gateway 的内部路径发送。批量下载同样逐个授权，由浏览器打包。

1. 用 `docker exec "$PROXY_CONTAINER" openresty -T` 核对宿主机挂载源、`http` 的 include 目录及主站 `server`。按[站点代理](#站点代理)加载同版限流和日志配置，每份只加载一次。
2. 在主站使用[下载路由配置](openresty-downloads.locations.conf)替换原下载 location。若已有 `location ^~ /api/`，改为 `location /api/`，避免跳过下载正则。确认普通文件和旧版文件下载路径都走 `127.0.0.1:18080`。配置检查并重载后，在线切换时先确认主站仍能提供已知文件的 206 响应。

旧 web 仍在线、已有测试文件时执行下面的命令。指定第 6 节核对过的 `RESOURCE_TEST_PATH`。空站或 R2 已接管且本地挂载为空时采用第 8 节联合启动，不传 `--first-download`。同样执行[排空检查](#等待在途下载结束)，随后更新 gateway，确认 `/srv/resources` 只读挂载、来源正确且 resource-reader 能读样本，再更新 web 并重新加载内层 Nginx。

```bash
python3 deploy/verify_release_logs.py start
release_begin core
switch_core --first-download
python3 deploy/verify_release.py core
python3 deploy/verify_release_logs.py check
release_done core
```

若已按第 7 节停止 web，保持主站与旧资料入口返回 503，改用第 8 节的联合启动方式恢复 web 和 gateway，验证回环入口后按第 10 节恢复后台服务和公网。两种流程均须按[资料下载验收](release-validation.md#资料下载验收)核对字节、权限和旧链接跳转。

回滚到旧应用前按第 12 节确认数据库兼容性。新 web 已接管时，先从旧发布恢复 web，再恢复旧 gateway。撤销外层规则时，一起还原主站的下载 location 和全局限额配置，执行 `openresty -t` 并平滑重载，重新验证主站下载与旧资料链接。

## 10. 分阶段启动后台服务

### 首次退役旧版打包进程

核对旧版的服务清单与任务状态。新版本没有服务端 ZIP 任务，旧任务不转入浏览器。进入维护窗口并排空旧请求、任务和传输后，按旧发布所含服务逐项停用旧 `archive-worker`、`archive-cleaner`、`zip-transfer`。旧表、卷与历史发布全部保留。新覆盖文件仅配置 web、gateway、resource-worker、cron 和外部数据库卷。回退到旧版时用该版本的手册和原挂载恢复对应服务。

### 启动新后台服务

生成站点配置片段后，后续创建 gateway 或回滚时须先加载目标发布的 `site-bootstrap.env`。不含该机制的旧版先 unset SITE_BOOTSTRAP_SHA256。修改公开站点配置后重新生成摘要，按核心切换流程更新 web 和 gateway，确认首页内嵌配置正确且没有逐页回源。

按 [发布验收说明](release-validation.md) 保存队列基线；确认核心接口通过后启动投稿 worker。
维护发布先保持公网 503，验证后台恢复和待处理任务，再恢复入口配置；验证失败继续维护。

```bash
python3 deploy/verify_release.py queues --idle
release_begin workers
dc up -d --no-deps --no-build --pull never --wait resource-worker
python3 deploy/verify_release.py workers
release_done workers
```

`/nwuicu cron` 在 Rust 进程内调度，生产时区为 `Asia/Shanghai`。切换前等旧调度器的活动任务退出，核对以下时刻、暂存保留范围和存储模式。清理会删除符合条件的投稿暂存文件。

| 时间 | 任务 |
| --- | --- |
| 00:00 | 补齐缺失学期 |
| 03:15 | 清理已批准、已过保留期的驳回投稿和无归属临时文件 |
| 每 5 分钟 | 镜像模式下处理待同步对象 |
| 每 10 分钟 | 清理过期的认证和授权记录 |
| 每 15 分钟 | R2 和镜像模式下检查用量告警 |

```bash
release_begin cron
dc up -d --no-deps --no-build --pull never --wait cron
```

### 定时备份

如需定时备份，按[备份配置](README.md#定时备份和异地副本)安装 systemd 任务和可选的异地下载任务。更新脚本时同步配置私有环境文件，并手动执行一次校验。

## 11. 验收与观察

确认旧进程全部退出。按[资料索引升级](rust-migration.md#资料索引升级)判断是否需执行一次 `dc exec -T web /nwuicu index` 补齐旧进程的写入，再用授权样本核对资料搜索、网站地图和投稿可选目录。

按[发布验收说明](release-validation.md)核对服务健康、镜像、重启次数、队列和日志。检查首页、登录、课程、资料、下载和管理功能。确认 gateway 产物包含本次完整提交号，前后端版本均指向该提交，已启用的旧资料链接仅跳转一次。

`release_begin core` 自动保存 `CUTOVER_STARTED_AT`。维护期间先运行 `python3 deploy/verify_release.py all --loopback-only` 并核对后台任务，再恢复入口。维护期间的 503 需按实际时间段单独复核，不能作为暂停下载豁免。维护发布遇到这些 503 时保留失败统计，核实每一条都符合维护安排且恢复后无异常，再人工确认阶段完成。日常发布依次执行以下命令，完整步骤及失败处理见[日常更新速查](quick-update.md#5-验收)。

```bash
python3 deploy/verify_release.py all
python3 deploy/verify_release_logs.py check
release_done cron
release_begin observe
python3 deploy/verify_release.py observe
python3 deploy/verify_release_logs.py check
release_done observe
```

持续观察至少 15 分钟。观察失败同样要检查日志。单实例替换可能短暂中断，`--wait` 只验证健康状态。

## 12. 回滚边界

发布前记录旧/新提交与镜像、快照目录、实际待执行迁移、旧代码兼容性、数据转换影响，
以及每个失败阶段的恢复方案。不能仅凭执行过 `migrate` 命令就决定恢复整库；该命令可能无事可做。

**首次切换后的口令格式会变化。** Rust 接受既有 PBKDF2-SHA256 口令记录，并在该账号成功登录后更新为 Argon2id。新注册和改密也会写入新格式。此前应用无法识别这些记录。即使数据库结构兼容，一旦出现这些写入，也不能仅凭原镜像仍在就直接回退。保持维护并优先向前修复，或根据已演练的恢复方案处理新增数据。切勿把口令记录或邮件令牌复制到发布日志。

### 首次从旧版回退

旧版含独立打包服务及额外的内部网络。新版本的自动回退仅支持同为 Rust 且包含 web、gateway、resource-worker、cron 的四服务布局。首次跨版本切换不运行新版的 `rollback_check` 和下方自动回退阶段。迁移前另行记录原项目全部服务、卷、网络、环境、镜像和入口配置，演练原发布的恢复流程，保留旧版脚本。

如需撤销首次切换，保持维护，停止新写入并保存故障现场。没有新增写入时按已演练的方案在独立目标上恢复停写时数据库及匹配的文件快照，核对序列、对象和待审文件。若已产生写入，先完成数据差异评估与处理，禁止直接用旧快照覆盖。按旧手册恢复原配置、网络和挂载，逐项启用旧版所需传输、核心、后台与定时服务，检查权限、旧域名、下载和任务状态，再恢复入口。数据库恢复需单独授权。

### 恢复同布局的 Rust 发布记录

在切换前用 `release_init` 保存现网基线，保留打印出的状态文件路径。中断后先确认原命令、旧会话和其他发布任务都已结束。检查在途下载和[暂停标记](#等待在途下载结束)，记录失败现场与已执行的迁移。若新版 web 缺失、异常，或新版配置无法加载，可从**本次新发布**的后端目录进入只供回滚的独立 Bash 会话。指定原有状态文件，不重新初始化。若资料试读路径仅在新版配置中设置，先在当前终端导出同一 `RESOURCE_TEST_PATH`。回滚专用会话只加载原版本的配置。

```bash
set -euo pipefail
cd "${RELEASE:?请指定本次新发布目录}/backend"
source deploy/release-compose.sh --resume-rollback "${RELEASE_STATE_FILE:?请指定原状态文件的绝对路径}"
release_status
old_dc config --quiet
old_dc ps -a
rollback_check
```

`rollback_check` 仅做只读核对。旧配置、镜像清单和站点片段在独立环境中加载，使用原网关的站点摘要、实际镜像 ID 和切换前 web 的挂载。再次核对项目、数据库容器、卷、网络别名、资料与核心启动命令。无需启动新版 web 或重新运行新版迁移。旧环境发生变化或检查失败时暂停，核对原配置和快照。两个版本共用静态目录时还要确认旧静态资源仍兼容，有变化时从旧静态快照或对应构建产物恢复。

下列分阶段命令适用于有站点片段和四个服务的单仓版本。分仓版、缺少基线或使用不同服务布局的发布，保持维护，按原版本手册和已演练方案逐项恢复。用 `old_dc` 查看旧项目和服务，使用旧镜像、旧包名和各自的提交号，按旧版验收命令复查。不要用新版 `dc`、新版提交号或当前发布的验收基线替代。

| 已发生的变化 | 恢复方式与前提 |
| --- | --- |
| 没有应用迁移，也没有其他不兼容数据/配置变更 | 可重新加载旧 manifest/override，按核心→后台顺序切回四个服务并验收；不触碰数据库 |
| 已应用迁移，但验证过旧代码兼容当前结构和数据 | 可保留当前数据库，仅回退应用；兼容性须包含所有旧 worker/cleaner |
| 旧代码不兼容，但有已演练且不会丢失所需数据的逆迁移 | 进入维护、排空并停止全部写入者，保留失败现场快照后，按指定迁移目标回退并验收；不自动猜测目标 |
| 不可逆、数据已损坏，或没有验证过的兼容回退路径 | 保持维护，评估向前修复或恢复快照；数据库恢复须单独确认 |

### 仅回退应用

确认数据库、任务格式和业务数据均兼容旧代码，且旧配置、静态资源、镜像检查通过后，才能执行以下命令。`--db-compatible` 表示已经完成人工核对。命令不会修改数据库结构或恢复备份。先保证入口、请求和队列满足第 7 节约束。若尚未替换服务，先核实是否确实需要回退。

```bash
rollback_begin --db-compatible
rollback_core
# 核心验收通过后，检查队列、上传和清理任务是否已排空。
rollback_workers
# 检查投稿 worker 的运行和任务进度。核对旧版 cron 的时区、命令及正在运行的子任务。
rollback_cron
# 完整验收、恢复公网后再运行，连续观察至少 15 分钟。
rollback_verify
```

每条命令单独执行，核对结果后继续。维护期间为前三条服务切换命令分别追加 `--loopback-only`。确认后台及回环均正常后恢复入口，再运行 `rollback_verify`。回滚使用 `$RELEASE_STATE_DIR/rollback/` 下的独立验收基线。在旧环境内依次排空下载、切换核心服务、切换 worker、最后切换 cron。网关完全缺失时才允许直接重建，若存在停止的网关，先核对故障原因与暂停标记。按第 11 节复核实际下载、队列、浏览器和日志。

重登后按上述方式恢复状态。若 `RELEASE_PENDING=0`，只执行 `RELEASE_PHASE` 指定的下一步。若为 `1`，先根据容器、镜像、日志和验收结果逐项判断是否已完成。确认该阶段和验收均完成时执行 `release_done "$RELEASE_PHASE"`。确认可安全重试时执行 `release_retry "$RELEASE_PHASE"`，再调用对应的回滚命令。切勿直接重跑 `rollback_begin`、已完成的迁移或未经检查的切换。

恢复快照会丢失快照时刻之后的写入。决定恢复前必须记录恢复点、损失窗口和需保留的新数据，
并核对数据库与 media、已发布资源、暂存投稿的一致性。数据库快照不包含这些文件。
仅业务库受影响时不要连带恢复健康的 Umami 库。只有已验证兼容的应用回退才适合自动化；
不得自动恢复数据库、覆盖生产配置或删除旧发布/镜像/备份。
普通代码回退不修改 OpenResty；只有本次改过入口时才按保存的配置恢复并先执行语法检查。
