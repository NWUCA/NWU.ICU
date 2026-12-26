# NWU.ICU 首次安装

> 已使用宿主 Caddy 与 Rust `serve` 的小内存单机站点，请从[单机发布手册](single/README.md)进入。以下步骤适用于独立 gateway 部署，两个流程的项目、卷和恢复点格式各自独立。

一个 Compose 项目管理前端网关、Rust API、后台服务和 PostgreSQL。宿主机 Nginx / OpenResty 只需反代 `127.0.0.1:18080`，网页和 `/api/` 共用主站。旧资料域名继续通过这个端口跳到对应的页面、下载或预览地址。

本指南适用于空白 Debian 服务器。已有站点请直接阅读[更新与备份](#更新与备份)，避免新建数据库或覆盖配置。

## 1. 准备服务器

- 按 [Docker 官方说明](https://docs.docker.com/engine/install/debian/)安装 Docker Engine、Buildx 和 Compose 插件。
- 安装 Git、OpenSSL 和用于宿主机运维脚本的 Python 3.9 或以上版本，确认服务器可以访问 GitHub 和镜像仓库。Rust 编译器随多阶段构建镜像提供。
- 将站点域名解析到服务器，准备 HTTPS 证书和负责续期的 Nginx 或 OpenResty。
- 开放 HTTP、HTTPS 和所需的 SSH 端口，数据库无需向公网开放。
- 为数据库、资料和备份预留磁盘空间。

下文命令均在服务器 Bash 中以 root 执行。将 `campus.example.com` 替换为自己的域名。

```bash
docker version
docker compose version
git --version
```

## 2. 获取前后端代码

选择已推送且通过检查的提交，将 40 位小写提交号设为 `RELEASE_COMMIT`。下例在空白主机上将整个仓库检出到 `/opt/nwuicu`。若已有站点，请先看[更新与备份](#更新与备份)。

```bash
set -euo pipefail
[[ "${RELEASE_COMMIT:?}" =~ ^[0-9a-f]{40}$ ]]
RELEASE=/opt/nwuicu
test ! -e "$RELEASE"
git clone --no-checkout https://github.com/NWUCA/NWU.ICU.git "$RELEASE"
cd "$RELEASE"
git checkout --detach "$RELEASE_COMMIT"
test "$(git rev-parse HEAD)" = "$RELEASE_COMMIT"
test -f frontend/Dockerfile
cd backend
cp .env.production.example .env.production
chmod 600 .env.production
openssl rand -base64 48
```

将最后一条命令生成的随机值写入 `.env.production` 的 `SECRET_KEY`。配置文件包含密码，不要提交到 Git 或公开分享。

## 3. 填写配置

编辑 `backend/.env.production`，替换全部 `CHANGE_ME` 占位值，将 `DEPLOY_ROOT` 改为包含 `backend/` 和 `frontend/` 的单仓根目录绝对路径，再逐项检查下表中的设置。

| 配置项 | 填写内容 |
| --- | --- |
| `SECRET_KEY` | 上一步生成的随机密钥 |
| `DB_NAME`、`DB_USER`、`DB_PASSWORD` | 数据库名称、账号和强密码 |
| `POSTGRES_IMAGE` | 空白主机使用 `postgres:17`。已有实例保持原镜像和卷，按[生产手册](production-runbook.md#1-部署条件)更新 |
| `DEFAULT_SUPER_USER_*` | 首次创建的管理员账号、密码及邮箱 |
| `EMAIL_HOST`、`EMAIL_PORT`、`EMAIL_HOST_USER`、`EMAIL_HOST_PASSWORD` | 支持隐式 TLS 的 SMTP 服务，默认端口 465。用户名使用发件邮箱地址 |
| `UNIVERSITY_*`、`WEBSITE_NAME` | 学校名称、邮箱后缀与站点名称 |
| `MEDIA_STORAGE_HOST_PATH` | 待审核投稿等上传文件的保存目录 |
| `RESOURCE_STORAGE_HOST_PATH` | 已发布资料的保存目录 |
| `STATIC_STORAGE_HOST_PATH`、`RESOURCE_INDEX_HOST_PATH` | 静态文件和资料索引目录 |

以 `campus.example.com` 为例，域名相关设置如下。

```dotenv
ALLOWED_HOSTS=campus.example.com
CSRF_TRUSTED_ORIGINS=https://campus.example.com
FRONTEND_URL=https://campus.example.com
ADMIN_PUBLIC_URL=https://campus.example.com
WEBAUTHN_RP_ID=campus.example.com
WEBAUTHN_EXPECTED_ORIGINS=https://campus.example.com
```

`WEBAUTHN_RP_ID` 只填一个域名，允许来源必须属于该域名或其子域名。`ALLOWED_HOSTS` 可用逗号分隔多个域名。`CSRF_TRUSTED_ORIGINS` 和 `WEBAUTHN_EXPECTED_ORIGINS` 可用逗号分隔多个完整地址。`FRONTEND_URL` 和 `ADMIN_PUBLIC_URL` 各填写一个完整地址。保留模板中的 `DEBUG=False`、HTTPS 和文件权限设置。

使用默认存储路径时，先创建目录并授予应用写入权限。

```bash
export ENV_FILE="$(pwd)/.env.production"
source deploy/load-config.sh
install -d -o "$UPLOAD_UID" -g "$UPLOAD_GID" -m 0750 \
  "$MEDIA_STORAGE_HOST_PATH" "$STATIC_STORAGE_HOST_PATH" \
  "$RESOURCE_INDEX_HOST_PATH" "$RESOURCE_STORAGE_HOST_PATH"
```

若使用已有资料目录，将 `RESOURCE_STORAGE_HOST_PATH` 改为实际绝对路径，并让配置中的 `UPLOAD_UID` / `UPLOAD_GID` 具备读取、遍历和写入权限。资料浏览不依赖 AList。与其他服务共享目录时，需同时设置那些服务的访问权限。

站点与部署配置统一保存在 `.env.production` 中。

| 配置项 | 用途 |
| --- | --- |
| `WEBSITE_NAME`、`UNIVERSITY_SHORT_NAME`、`SITE_START_YEAR` | 页面名称、校邮提示和页脚年份 |
| `FRONTEND_URL` | 账号邮件链接和默认收录地址。填写 HTTPS 来源，不含路径、查询串或片段。同源部署时将域名列入 `ALLOWED_HOSTS`，与 `SITE_ORIGIN` 不同源时将前端完整来源列入 `CSRF_TRUSTED_ORIGINS` |
| `SITE_ORIGIN` | 可选，单独指定搜索引擎收录使用的站点地址 |
| `UNIVERSITY_*_MAIL_SUFFIX` | 注册和校邮绑定规则，前后端共同使用 |
| `SITE_NAVIGATION_LINKS` | 首页导航，格式为单引号包裹的 JSON 数组，例如 `'[{"label":"校园门户","url":"https://portal.example.com"}]'` |
| `ANALYTICS_WEBSITE_ID`、`ANALYTICS_DOMAINS` | 统计站点 ID 与允许统计的域名列表。ID 留空则关闭统计 |
| `SENTRY_DSN` | 错误上报地址，留空则关闭 |
| `FRONTEND_GITHUB_URL`、`BACKEND_GITHUB_URL` | 两者均为 `https://github.com/NWUCA/NWU.ICU`，供版本链接和镜像来源校验使用 |
| `BACKEND_IMAGE_REPOSITORY`、`GATEWAY_IMAGE_REPOSITORY` | 两个不同的[镜像包名](registry-images.md#自定义仓库和运行配置) |
| `DEPLOY_ROOT` | 首次安装的单仓根目录绝对路径 |
| `COMPOSE_PROJECT_NAME` | Compose 项目名 |
| `UPLOAD_UID`、`UPLOAD_GID` | 应用镜像中的用户与资料目录权限 |
| `GATEWAY_PORT` | 应用唯一的宿主机回环端口，默认 `18080` |
| `POSTGRES_VOLUME_NAME` | 使用 registry 覆盖模板时的既有数据库卷 |

公开配置随页面返回。修改站点名称、导航或统计设置后，使用目标配置重新生成[公开配置片段](site-bootstrap.md)，加载其摘要并更新 web 和 gateway。配置中不包含数据库密码、邮件密码或服务端密钥。

更改 UID/GID 后需重建后端和 gateway 镜像并调整已有目录权限。使用 GitHub Actions 构建时，在 [backend/.env.production.example](../.env.production.example) 中同步这两个公开构建值，不应放入任何服务器密钥。

## 4. 构建并启动

容器健康检查使用 `/nwuicu healthcheck` 请求本机 CSRF 接口，Host 取自 `SITE_ORIGIN`，默认沿用 `FRONTEND_URL`。该域名须包含在 `ALLOWED_HOSTS`。

在后端目录定义后续使用的 Compose 命令。仅 gateway 发布宿主机回环端口。

```bash
export ENV_FILE="$(pwd)/.env.production"
source deploy/load-config.sh
cd "$DEPLOY_ROOT/backend"
export COMPOSE_PARALLEL_LIMIT=1

dc() {
  docker compose --env-file "$ENV_FILE" -f docker-compose.production.yaml "$@"
}

dc config --quiet
```

重新登录服务器后，进入后端目录，再次加载配置并定义 `dc` 函数。已有服务器覆盖文件时，在 `dc` 中追加对应的 `-f` 参数。

在同一终端中检查本次提交和工作区。重新登录后须先恢复已核对的 `RELEASE_COMMIT`，再构建镜像。两个版本参数使用同一个完整提交号。

```bash
test "$(git rev-parse HEAD)" = "${RELEASE_COMMIT:?}"
changes=$(git -C .. status --porcelain)
test -z "$changes"
export BACKEND_COMMIT="$RELEASE_COMMIT" FRONTEND_COMMIT="$RELEASE_COMMIT"

dc build web cron resource-worker
dc build \
  --build-arg FRONTEND_COMMIT="$FRONTEND_COMMIT" \
  --build-arg BACKEND_COMMIT="$BACKEND_COMMIT" \
  gateway

dc up -d --no-build --wait --wait-timeout 180 db
dc run --rm --no-deps -T web /nwuicu site-config >/dev/null
dc run --rm --no-deps -T web /nwuicu migrate --plan
dc run --rm --no-deps -T web /nwuicu init
dc run --rm --no-deps -T web /nwuicu migrate --check
dc run --rm --no-deps -T web /nwuicu check
SITE_BOOTSTRAP_SHA256=$(dc run --rm -T --no-deps web /nwuicu publish-site-bootstrap)
[[ "$SITE_BOOTSTRAP_SHA256" =~ ^[0-9a-f]{64}$ ]]
export SITE_BOOTSTRAP_SHA256
dc up -d --no-build --no-deps --wait --wait-timeout 180 web gateway
dc exec -T web /nwuicu healthcheck
dc up -d --no-build --no-deps --wait resource-worker
dc exec -T resource-worker /nwuicu check-resource-access
dc exec -T web /nwuicu queue-probe
dc up -d --no-build --no-deps --wait cron
dc ps
```

`init` 建表并初始化管理员、默认头像、学院和学期。`web` 只运行 HTTP 服务。`check-resource-access` 用投稿服务的运行身份在资料根目录创建并立即删除一个临时文件，`queue-probe` 只读查询待处理任务。若启动失败，可用以下命令检查日志。

```bash
dc logs --tail 100 web gateway resource-worker
```

服务器构建内存不足时，先解决构建资源问题并核对已创建的容器和卷。[预构建镜像的服务器更新流程](registry-images.md#3-服务器拉取并固定镜像)仅适用于已有站点。`verify-release-compose.py` 需要通过现有 `web` 容器核对项目身份，并检查正在运行的 PostgreSQL 及其数据卷。空白主机不能直接套用这套流程，也不要跳过预检。

## 5. 接入域名和 HTTPS

在宿主机 Nginx 或使用 host 网络的 OpenResty 上配置 HTTPS。站点反向代理目标为

```text
http://127.0.0.1:18080
```

按[反代配置](production-runbook.md#站点代理)加载主站和下载规则，保留原始 Host、HTTPS 标识、上传大小、超时与断点续传设置。如果更改 `GATEWAY_PORT`，同步调整外层配置中的端口。使用 NWU 的旧资料域名时，再按[旧资料链接](production-runbook.md#旧资料链接)配置独立的域名规则。自建站无需配置这些域名。

## 6. 导入资料与启用管理

将已有资料放入 `RESOURCE_STORAGE_HOST_PATH` 指向的目录，然后建立搜索索引。

```bash
dc exec -T web /nwuicu index
```

之后通过管理页面上传、移动或删除资料会自动更新索引。直接在服务器修改文件后，需要手动刷新索引。

使用配置中的管理员账号登录网站，在服务器为该账号生成 Passkey 绑定码，请将命令中的用户名替换为实际值。

```bash
dc exec -T web /nwuicu passkey enroll 'your_admin_username'
```

访问 `https://campus.example.com/manage`，使用五分钟内有效的绑定码绑定设备。建议绑定两个独立凭据。执行 `dc exec -T web /nwuicu passkey list 'your_admin_username'` 核对凭据编号。遗失设备时按编号撤销相应凭据，命令为 `dc exec -T web /nwuicu passkey revoke 'your_admin_username' --credential-id ID`。

## 7. 检查是否部署成功

```bash
curl -fsS "$FRONTEND_URL/" > /dev/null
curl -fsS "$FRONTEND_URL/api/user/csrf/" > /dev/null
dc ps
```

首页与 CSRF 接口应返回 HTTP 200。再用浏览器检查登录、课程评价、资料搜索和下载，提交一份测试资料并完成审核。同时确认批量下载和管理员 Passkey 可用。

## 更新与备份

部署使用配套版本的完整配置，保留密码、项目名、数据库卷和存储路径。已有站点首次启用资料下载网关时，先准备代理和只读挂载，再启用后端的文件转交功能。见[首次切换步骤](production-runbook.md#首次启用资料下载网关)。

首次安装完成后，保留部署目录、配置和提交号。更新使用独立发布目录及固定版本。先预检挂载和旧版回滚条件，检查迁移计划，再备份并完成校验，然后执行迁移和服务切换。

- 每次更新按[更新前备份](production-runbook.md#7-更新前备份与维护)使用 `pg_dump` 完整备份业务库和已启用的统计库，验证 `pg_restore` 能读取归档，保存对象清单及 SHA-256 校验值，同时备份角色、配置、上传文件和静态文件。
- [已发布资料](README.md#资料目录预检与备份)每次只核对目录、挂载和权限，并试读 `RESOURCE_TEST_PATH` 指定的已有文件。空站可以留空，脚本会核对实际目录。另行定期备份资料及隐藏回收站，存储迁移或批量变更前制作专项快照。
- 先更新并验证 `web`、`gateway`，再处理投稿和清理任务。替换后台服务前，检查活动任务是否完成。
- 保留旧版本与备份。回退代码前确认它兼容当前数据库，恢复数据库会丢失备份之后的写入。
- 不使用 `docker compose down` 更新，不删除持久卷，也不重复执行首次安装流程。

### 首次转入常规更新

第 4 节和首装脚本通过环境变量将站点摘要传给 gateway。它们不会创建发布根目录下的 `docker-compose.server.yaml` 和 `site-bootstrap.env`。使用 `old_dc` 回滚前需准备独立的回滚目录。恢复应用时不能重复运行 `init`。

首次更新前，先为**当前运行版本**准备可验证的回滚目录。

1. 记录当前提交、各服务实际使用的镜像 ID、项目名、网络、数据库卷、端口和挂载。保留旧镜像和静态文件，在仓库外保存旧环境文件，设为 `OLD_ENV_FILE`。
2. 在独立目录检出该旧提交，将 `OLD` 指向此目录。按[服务器覆盖文件](production-runbook.md#5-服务器-compose-override)准备 `$OLD/docker-compose.server.yaml`，逐项固定服务实际使用的镜像，核对 ID、原卷和挂载，保留原启动命令。Rust 版本的 web 命令为 `["/nwuicu", "web"]`。保持首装目录不变。
3. 核对旧 gateway 的 `SITE_BOOTSTRAP_SHA256` 和静态目录中[对应片段](site-bootstrap.md)的实际摘要，将匹配的 `SITE_BOOTSTRAP_SHA256=<摘要>` 保存至 `$OLD/site-bootstrap.env`。保留旧片段，不能代入新版本的摘要。
4. 按[回滚边界](production-runbook.md#12-回滚边界)确认数据库兼容性并在隔离环境演练回退。加载新发布后，按[日常更新速查第 2 节](quick-update.md#2-拉取并验证固定镜像)核对 `old_dc` 的目标，保存发布现场并运行 `rollback_check` 和基线检查，再按后续步骤检查迁移、备份并切换服务。

无法确认回滚路径时，停止在线更新，按[维护窗口流程](production-runbook.md#7-更新前备份与维护)安排停写、备份和恢复方案。未验证恢复方案前不要迁移或切换服务。

需要自动备份时，参照[定时备份和异地副本](README.md#定时备份和异地副本)配置。

资料权限、目录说明和管理操作见[资料浏览说明](resource-browser.md)。
