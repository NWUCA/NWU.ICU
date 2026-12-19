# 生产发布手册

本手册适用于已安装的站点。首次安装见[安装与配置指南](first-install.md)，兼容旧结构的常规更新见[日常更新速查](quick-update.md)。涉及停服、数据库恢复或入口切换时，先确定维护窗口和回滚条件。

## 1. 部署条件

- Docker Engine 和 Compose 运行在 Linux 服务器上。使用镜像覆盖模板时需要 Compose 2.24.4 或以上版本。发布脚本使用 Bash、Git 和 Python 3.9 以上版本的标准库。
- 外层 Nginx 或 OpenResty 终止 TLS，转发到 gateway 的单个回环端口，默认 `127.0.0.1:18080`。主站与同源 `/api/` 共用入口。Django 的 `web:8000` 仅在容器网络内使用。
- PostgreSQL 使用现有实例和持久卷。保留原项目名、网络和卷名。用 `docker compose ps` 和 `docker inspect` 核对运行中的服务与存储，避免连接到新建的空库。
- 生产配置保存在仓库外，权限设为 `0600`。通过 `ENV_FILE` 传入绝对路径。上传目录、静态文件、资料目录和索引由[环境模板](../.env.production.example)中的存储变量指定，备份独立存放。
- 使用 NWU.ICU 旧资料链接时，保留相应 DNS、证书和 ACME 验证入口。其他站点可跳过[旧资料链接](#旧资料链接)相关步骤。

## 2. 前端如何发布

前端不在服务器运行 `pnpm dev`。默认由 GitHub Actions 通过多阶段 Dockerfile 构建并发布到
GHCR，服务器主动拉取。配置及固定提交发布步骤见 [镜像发布说明](registry-images.md)：

1. Node 阶段运行 `pnpm install --frozen-lockfile` 和 `pnpm build`；
2. `dist/` 被复制到 gateway 镜像的 `/usr/share/nginx/html`；
3. gateway 内的 Nginx 提供 SPA，并把 `/api/` 转给 `web:8000`；
4. `STATIC_STORAGE_HOST_PATH` 只读挂载到 `/srv/django-static`；
5. gateway 通过只读挂载 `/srv/resources` 发送 Django 已授权的普通资料，`/media/` 固定返回 404。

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

使用[日常更新速查第 1 节](quick-update.md#1-创建发布目录)设置变量并将固定提交检出到 `$RELEASE`。前后端分别位于 `frontend/` 与 `backend/`，后续命令从 `$RELEASE/backend` 执行。选择服务器构建时无需设置 `GATEWAY_REF`。每次都新建目录，不在运行中的发布目录执行 `git pull`。保留旧发布的配置和镜像摘要，供回滚使用。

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
    # 即使备用构建也不在 web 重启时执行迁移或业务初始化。
    command: >-
      bash -c "exec gunicorn settings.wsgi:application --bind 0.0.0.0:8000
      --workers $${GUNICORN_WORKERS:-3} --timeout $${GUNICORN_TIMEOUT:-300}
      --access-logfile - --error-logfile -"

  cron:
    image: nwuicu-web:<release-short-sha>

  resource-worker:
    image: nwuicu-web:<release-short-sha>

  archive-worker:
    image: nwuicu-web:<release-short-sha>

  zip-transfer:
    image: nwuicu-web:<release-short-sha>

  gateway:
    image: nwuicu-gateway:<release-short-sha>

volumes:
  pgdata:
    external: true
    name: ${POSTGRES_VOLUME_NAME:?set POSTGRES_VOLUME_NAME}
```

## 6. 加载镜像和运行配置

使用预构建镜像时，按[镜像发布说明第 3 节](registry-images.md#3-服务器拉取并固定镜像)拉取配套摘要、创建覆盖文件并加载目标版本。首次运行一次性容器前执行[发布前检查](registry-images.md#加载目标版本和发布前检查)，确认六个服务的镜像与清单一致，且现有项目、数据库、持久卷、启动命令和端口正确。检查失败就停止发布。重新登录时从目标版本重新加载并复查。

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
python3 deploy/verify-release-compose.py --local-build
```

脚本会加载已有的 `site-bootstrap.env`，并定义 `dc` 和 `old_dc`。**已经构建过镜像的发布无需再运行下方构建命令**。重新登录后核对本地镜像 ID 与发布记录是否一致。若已开始切换，恢复原来的 `CUTOVER_STARTED_AT`，再从中断步骤继续或按[第 12 节](#12-回滚边界)回退。不要重跑已完成的迁移。

### 可选的服务器构建

仅在本次发布尚未构建镜像时，完成上述预检后在同一终端串行构建。资源不足时改用预构建镜像。

```bash
export COMPOSE_PARALLEL_LIMIT=1
dc build web
dc build --build-arg FRONTEND_COMMIT="$FRONTEND_COMMIT" \
  --build-arg BACKEND_COMMIT="$BACKEND_COMMIT" gateway
```

所有后端服务使用同一个后端镜像。用 `docker image inspect --format '{{.Id}}' "$BACKEND_IMAGE" "$GATEWAY_IMAGE"` 记录两个镜像的 ID，核对覆盖文件中的镜像标签、端口和存储后再继续。构建失败时保持旧服务运行。

## 7. 更新前备份与维护

每次更新前都要备份业务库及已启用的统计库，包含完整结构和数据。仅更新前端或配置也需要新的快照。不要用日常备份代替本次快照。

先记录待执行的迁移及第 12 节的回滚方案。只有已确认新结构、数据语义与旧版 web、全部
后台进程兼容的迁移，才可走日常在线更新；不能仅凭“没有删除字段”判断安全。未知兼容性、
长时间锁表或数据重写的迁移走维护窗口。普通在线备份不需要停止或重启 PostgreSQL。

维护窗口必须按以下顺序停写，不能只停 web/cron：

1. 备份入口配置，让主站和旧资料入口均返回 503；通过
   `openresty -t` 后平滑重载，确认包括 API、投稿和归档入口在内均被阻断。
2. 停止旧 web 和 cron。确认已开始的请求、上传和 cron 子任务退出；检查
   [发布验收说明](release-validation.md) 中的任务统计。现有 worker 没有暂停领取/优雅排空
   开关：必须让可执行队列和活动任务排空，或事先确定中止与重试方案，不能把 SIGTERM 当作排空。
3. 停止 `resource-worker` 和 `archive-worker`，若旧发布包含独立 `archive-cleaner` 也停止它，再次检查全部写入服务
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
# 按上述第 2 步确认队列、请求和子任务已排空后再执行：
old_dc stop resource-worker archive-worker
# 若旧发布仍在运行独立 cleaner，先执行第 10 节的“交接旧 cleaner”，再继续。
old_dc ps -a
```

### 创建和校验快照

在新发布的后端目录中，将 `DB_CONTAINER` 设为已核对的数据库容器名或 ID，`SNAPSHOT_ROOT` 设为私有备份目录的绝对路径。若数据库由同一 Compose 项目管理，可用 `dc ps -q db` 查询。确认容器内的 `POSTGRES_DB` 和 `POSTGRES_USER` 指向业务库及有备份权限的角色。

`UMAMI_DATABASE` 默认为 `umami`。使用其他统计库名时显式设置。仅在确认未使用统计库时设置 `export UMAMI_DATABASE=''`。不要因备份出错而跳过已启用的统计库。

```bash
set -euo pipefail
umask 077
export DB_CONTAINER="${DB_CONTAINER:?请指定已核对的数据库容器}"
export UMAMI_DATABASE="${UMAMI_DATABASE-umami}"
BACKUP_DIR="${SNAPSHOT_ROOT:?请指定私有备份根目录}/${RELEASE_ID:?}"
mkdir -m 700 -- "$BACKUP_DIR"
BACKUP_ROOT="$BACKUP_DIR" bash deploy/nwuicu-db-backup
snapshots=("$BACKUP_DIR"/*/SHA256SUMS)
test "${#snapshots[@]}" -eq 1
test -s "${snapshots[0]}"
(cd "$(dirname "${snapshots[0]}")" && sha256sum -c SHA256SUMS)
```

[备份脚本](nwuicu-db-backup)为每个库生成 `pg_dump -Fc` 快照，通过 `pg_restore --file=/dev/null` 完整读取，生成 `pg_restore --list` 对象清单和 SHA-256。任一步失败都应停止发布，保留失败现场。备份目录不可复用。

另外备份生产配置、数据库角色、上传文件和已发布资料。快照不包含角色和权限，恢复时需指定目标所有者。快照和对象清单仅保存在受控位置，传输后再次校验。切勿将访问数据、密钥或备份提交到仓库。

## 8. 迁移和核心启动

确认 PostgreSQL 在应用网络中可通过 `db` 访问。不要重启、重建或额外启动数据库容器。

先查看迁移计划和部署检查：

```bash
dc run --rm --no-deps web python manage.py showmigrations --plan

dc run --rm --no-deps web python manage.py check --deploy --fail-level ERROR
```

通过一次性容器迁移，避免失败时因 restart policy 循环执行：

```bash
dc run --rm --no-deps web python manage.py migrate --noinput
```

日常更新只收集静态文件，不重复创建管理员、初始化学院或改写学期：

```bash
dc run --rm --no-deps web python manage.py collectstatic --noinput
bash deploy/prepare-site-bootstrap && source ../site-bootstrap.env || exit 1
```

`create_super_user`、`create_init_avatar`、`createcachetable`、`init_school` 和
`update_semester` 属于空数据库首次初始化或独立维护任务，已有生产库不要每次运行。
`update_semester` 仅补齐缺失学期，保留历史 ID 和名称。需要修正既有名称时，单独核对已关联的课程和评价。
首次初始化前检查管理员参数、默认头像文件、数据库缓存配置和预期学院/学期列表，
逐项执行并验收，不把初始化串放回 web 启动命令。

首次启用资料下载网关，请按[首次切换步骤](#首次启用资料下载网关)准备入口并切换核心服务。入口已配置的日常发布使用以下命令。

```bash
CUTOVER_STARTED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)
export CUTOVER_STARTED_AT
switch_core
```

### 等待在途下载结束

第 6 节加载的 [`switch_core`](release-compose.sh) 在当前 gateway 容器内创建临时目录 `/run/nwuicu-drain-downloads`，让新增普通文件、ZIP 和续传请求暂时收到 503 和 `Retry-After: 15`。已开始的响应继续传输，页面和其他 API 仍可使用。旧版 gateway 没有这个开关时只检测连接，检查后仍可能出现新下载。首次升级选低流量时段，必须杜绝这个时间差时按第 7 节阻断入口再切换。

[连接检查](wait-gateway-idle.sh)只统计内层网关 80 端口的连接数，涵盖普通文件、ZIP 和其他请求。约每秒检查一次，连续两次空闲才继续。其他长连接也会延迟切换。约 5 分钟仍未空闲、读取失败或网关身份变化时停止，保留旧服务，复核已执行的迁移和流量后重试。不要强行停掉传输服务。

检查通过后依次启动 zip-transfer 和 web、gateway。新版本的 Go 服务收到终止信号后最多等待 5 分钟，内层 Nginx 使用 SIGQUIT 平滑退出，容器停止宽限期为 330 秒。复用 gateway 而 web 已重建时，脚本检查并平滑重载内层 Nginx，重新解析 web 地址。普通更新保持外层代理不变。

脚本退出时会解除复用的旧网关上的暂停。发布终端异常中断时，先核对容器 ID、服务健康和是否仍有切换任务，确认需要恢复的就是该旧网关后，执行 `docker exec "$OLD_GATEWAY_ID" rmdir /run/nwuicu-drain-downloads` 并复查下载。网关重启也会清理该空目录。

按[发布验收说明](release-validation.md)检查回环入口、静态资源与同源 API。维护期间运行
`python3 deploy/verify_release.py core --loopback-only`，保持公网 503。在线更新运行
`python3 deploy/verify_release.py core`，同时验证公网。通过后再切换后台进程。

## 9. OpenResty / Nginx 配置

外层代理使用容器时，将 `PROXY_CONTAINER` 设为实际的代理容器名或 ID。使用 `docker inspect` 和 `openresty -T` 核对挂载源和加载顺序，在宿主机修改持久化配置。原生安装使用对应的服务管理命令。日常更新保持端口不变时无需修改或重载代理。

### 首次切换单端口

1. 在旧版仍可用时，确认主站的页面、API、投稿、普通下载和 ZIP 都已走 gateway。备份生产环境和涉及的站点配置，记录 DNS、证书及回退办法。按第 7 节完成更新前备份。
2. 仅退役原先直连 Django 的独立 API 站点。移除其 DNS 解析并考虑 TTL 和泛解析，收敛期间可让该 Host 在外层明确返回 410，避免命中默认站点或指向已关闭的端口。确认没有其他站点、健康检查或本机任务依赖宿主机的 8000。不要动三个旧资料域名、共用证书或续期任务。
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

`proxy_hide_header` 去掉上游 Django 返回的同名头，`always` 使 HTTPS 错误页也带有策略。
明文 HTTP 对应空值，OpenResty 会省略该头。主站策略有效期一年。
在重建站点、恢复配置或为某个 `location` 单独添加 `add_header` 后，按
[公网 HSTS 验收](release-validation.md#公网-hsts) 检查实际响应。

### 公网管理入口

日常管理从主站 `/manage` 进入，Passkey 和业务请求使用 `/api/management/`。
在主站 `server` 中先处理 Django Admin，再执行 HTTP → HTTPS 跳转。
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
[frontend/nginx/zip-download-limit.conf](../../frontend/nginx/zip-download-limit.conf)、[frontend/nginx/snippets/download-observation-http.conf](../../frontend/nginx/snippets/download-observation-http.conf) 和上面的 HSTS map。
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
| `/api/resources/file/` 及 `/api/resources/archives/<uuid>/download/` | 不放宽请求体 | 关闭代理缓存和响应缓冲，读取超时 300 秒 |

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
Django 统一处理 `/local`、学院别名和旧签名，普通页面跳到 `/disk`，`/d/` 和 `/p/` 跳到主站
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

完成第 7 节备份和第 8 节的一次性准备后，使用同一发布目录的前后端配置。生产 Compose 已为 web 启用 `RESOURCE_DOWNLOAD_X_ACCEL=true`。普通文件通过 gateway 的内部路径发送，归档 ZIP 由 Django 验证领取记录和权限，内部 Go 服务持锁传输。

1. 用 `docker exec "$PROXY_CONTAINER" openresty -T` 核对宿主机挂载源、`http` 的 include 目录及主站 `server`。按[站点代理](#站点代理)加载同版限流和日志配置，每份只加载一次。
2. 在主站使用[下载路由配置](openresty-downloads.locations.conf)替换原下载 location。若已有 `location ^~ /api/`，改为 `location /api/`，避免跳过下载正则。确认普通文件、旧版文件和两种 ZIP 下载路径都走 `127.0.0.1:18080`。配置检查并重载后，在线切换时先确认主站仍能提供已知文件的 206 响应。

旧 web 仍在线时，执行下面的分步切换。先把 `RESOURCE_TEST_PATH` 设为已有测试资料的逻辑路径，以 `/` 开头。使用第 6 节的 `dc` 和已加载的镜像摘要。

```bash
export CUTOVER_STARTED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)
dc up -d --no-deps --no-build --pull never --wait --wait-timeout 120 zip-transfer
dc up -d --no-deps --no-build --pull never --wait --wait-timeout 180 gateway
docker inspect "$(dc ps -q gateway)" --format '{{range .Mounts}}{{if eq .Destination "/srv/resources"}}{{.Source}} rw={{.RW}}{{end}}{{end}}'
dc exec -T --user resource-reader gateway test -r "/srv/resources${RESOURCE_TEST_PATH:?请设置测试资料路径}"
```

确认上面的挂载来源等于 web 使用的 `RESOURCE_STORAGE_HOST_PATH`、输出含 `rw=false` 且读取检查成功，再切换 web。gateway 使用固定名称 `web:8000`。替换 web 后平滑重载内层 Nginx，让它重新解析容器地址。

```bash
dc up -d --no-deps --no-build --pull never --wait --wait-timeout 180 web
dc exec -T gateway nginx -t && dc exec -T gateway nginx -s reload
```

若处于第 7 节的停写维护窗口，保持主站与旧资料入口返回 503，按第 8 节的联合启动命令恢复 web 和 gateway，再检查同一挂载与本机 gateway 下载。按第 10 节恢复后台服务和公网入口。两种流程都按[资料下载验收](release-validation.md#资料下载验收)检查字节、权限和旧链接跳转。

回滚到旧应用前按第 12 节确认数据库兼容性。新 web 已接管时，先从旧发布恢复 web，再恢复旧 gateway。撤销外层规则时，一起还原主站的下载 location 和全局限额配置，执行 `openresty -t` 并平滑重载，重新验证主站下载与旧资料链接。

## 10. 分阶段启动后台服务

### 交接旧 cleaner

首次升级不要复制旧 override 的 `archive-cleaner` 段。**先停止旧 cleaner，再启动负责维护的新 archive-worker。** 两版的通知发送锁不同，同时运行可能重复投递。使用第 7 节的 `old_dc` 函数，在旧发布确认项目和容器身份。若旧发布没有该服务，或已在本次维护中确认停止，可跳过此交接。

旧 cleaner 休眠时不持有 `.maintenance.lock`。下例立即尝试独占锁，以确认没有正在执行的清理或投递；在同一把锁下只读检查到期通知，并持锁至定向停止容器。无需等待完整的 60 秒休眠周期。若锁忙、数据库检查失败或存在到期通知，命令失败，保留旧服务，查明状态后再试。未来才到期的通知留在数据库中。

```bash
set -o pipefail
{ old_dc exec -T archive-cleaner python -u -c '
import fcntl, os, pathlib, sys, time
import psycopg2
root = pathlib.Path(os.environ.get("RESOURCE_ARCHIVE_CACHE_ROOT", "/app/archive-cache"))
with (root / ".maintenance.lock").open("a+b") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    env = os.environ
    with psycopg2.connect(dbname=env["DB_NAME"], user=env["DB_USER"], password=env["DB_PASSWORD"],
            host=env["DB_HOST"], port=env["DB_PORT"], connect_timeout=5,
            options="-c statement_timeout=5000") as db, db.cursor() as cur:
        cur.execute("SELECT EXISTS (SELECT FROM common_resourcearchivenotice WHERE available_at <= CURRENT_TIMESTAMP)")
        if cur.fetchone()[0]:
            sys.exit("Archive notices are due")
    print("cleaner-idle")
    time.sleep(90)  # The targeted stop also terminates this lock holder.
' || :; } | (
  IFS= read -r state && [ "$state" = cleaner-idle ] || exit 1
  old_dc stop archive-cleaner
) || exit 1
```

确认旧 cleaner 已停止后再切换新 worker。若新 worker 启动或维护验证失败，先确认它已停止，再用 `old_dc start archive-cleaner` 恢复旧清理进程；回滚旧版 archive-worker 时也采用这个顺序。保留旧容器和卷，不使用 `--remove-orphans`。

### 启动新后台服务

新版本的传输服务只接入与 gateway 共享的独立内部网络，只读挂载归档卷，不加载生产环境文件。临时退回 Django 传输时将 `RESOURCE_ARCHIVE_X_ACCEL=false` 传给新发布的 Compose，重建 web 后让 gateway 重新解析 web 地址。

生成站点配置片段后，后续创建 gateway 或回滚时须先加载目标发布的 `site-bootstrap.env`。不含该机制的旧版先 unset SITE_BOOTSTRAP_SHA256。修改公开站点配置后重新生成并重建 gateway，确认首页内嵌配置正确且没有逐页回源。

按 [发布验收说明](release-validation.md) 保存队列基线；确认核心接口通过后启动投稿和归档 worker。
维护发布先保持公网 503，验证后台恢复和待处理任务，再恢复入口配置；验证失败继续维护。

```bash
dc up -d --no-deps --no-build --pull never resource-worker archive-worker
```

cron 使用镜像内版本化的 `/app/deploy/nwuicu.crontab`，生产时区为 `Asia/Shanghai`：

```text
00:00  更新学期
03:15  清理已批准投稿的临时文件
03:30  清理过期投稿文件
```

后两项可能删除符合条件的临时文件，应单独确认后再启动：

```bash
dc up -d --no-deps --no-build --pull never cron
```

### 定时备份

如需定时备份，按[备份配置](README.md#定时备份和异地副本)安装 systemd 任务和可选的异地下载任务。更新脚本时同步配置私有环境文件，并手动执行一次校验。

## 11. 验收与观察

按[发布验收说明](release-validation.md)核对服务健康、镜像、重启次数、队列和日志。检查首页、登录、课程、资料、下载和管理功能。确认 gateway 产物包含本次完整提交号，前后端版本均指向该提交，已启用的旧资料链接仅跳转一次。

从 `CUTOVER_STARTED_AT` 开始记录。维护中先运行 `python3 deploy/verify_release.py all --loopback-only` 并核对后台任务，再恢复入口。后台及公网恢复后运行 `python3 deploy/verify_release.py all`，即时验收通过后运行 `python3 deploy/verify_release.py observe` 连续观察至少 15 分钟。同时检查任务进度和错误日志，确认未出现异常重启或持续 5xx。单实例替换可能短暂中断，`--wait` 只验证健康状态。

## 12. 回滚边界

发布前记录旧/新提交与镜像、快照目录、实际待执行迁移、旧代码兼容性、数据转换影响，
以及每个失败阶段的恢复方案。不能仅凭执行过 `migrate` 命令就决定恢复整库；该命令可能无事可做。

重新登录后，先在新 Bash 会话中按**本次发布**的镜像来源恢复新版环境。

- 从镜像仓库拉取的版本按[清单加载与预检](registry-images.md#加载目标版本和发布前检查)操作，复用已有的 `release-images.env`。
- 服务器本地构建的版本仅执行[本地构建的配置加载与预检](#本地构建的配置加载与预检)。加载脚本和预检命令都要指定 `--local-build`，无需重新构建。

然后将 `OLD` 设为已核对的旧发布根目录。配置有变化时，将 `OLD_ENV_FILE` 指向变更前的私有配置副本。按第 7 节核对旧项目、容器、挂载、站点摘要及镜像，确认数据库兼容后再决定是否切换。

```bash
old_dc config --quiet
old_dc ps -a
```

在新版已加载的 Shell 中通过 `old_dc` 操作，按旧版实际服务清单检查。分仓版继续使用原镜像、原包名和各自的提交号，不使用单仓拉取脚本重配旧清单。若两个版本共用 Django
静态目录，确认旧应用所需的静态文件仍兼容；有变化时按旧版的静态快照或构建产物同步恢复。

| 已发生的变化 | 恢复方式与前提 |
| --- | --- |
| 没有应用迁移，也没有其他不兼容数据/配置变更 | 可重新加载旧 manifest/override，按核心→后台顺序切回六个服务并验收；不触碰数据库 |
| 已应用迁移，但验证过旧代码兼容当前结构和数据 | 可保留当前数据库，仅回退应用；兼容性须包含所有旧 worker/cleaner |
| 旧代码不兼容，但有已演练且不会丢失所需数据的逆迁移 | 进入维护、排空并停止全部写入者，保留失败现场快照后，按指定迁移目标回退并验收；不自动猜测目标 |
| 不可逆、数据已损坏，或没有验证过的兼容回退路径 | 保持维护，评估向前修复或恢复快照；数据库恢复须单独确认 |

恢复快照会丢失快照时刻之后的写入。决定恢复前必须记录恢复点、损失窗口和需保留的新数据，
并核对数据库与 media、已发布资源、归档缓存的一致性；数据库快照不包含这些文件。
仅业务库受影响时不要连带恢复健康的 Umami 库。只有已验证兼容的应用回退才适合自动化；
不得自动恢复数据库、覆盖生产配置或删除旧发布/镜像/备份。
普通代码回退不修改 OpenResty；只有本次改过入口时才按保存的配置恢复并先执行语法检查。
