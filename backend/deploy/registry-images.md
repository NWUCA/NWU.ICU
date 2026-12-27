# GitHub 构建镜像，服务器主动拉取

本手册适用于 Compose + 独立 gateway 站点。systemd 站点使用[原生制品](native/release.md)。GitHub Actions 从同一提交构建、推送并核验后端和 gateway 两个 Linux 镜像。服务器按固定摘要拉取后单独执行迁移和服务切换，CI 无需服务器 SSH 密钥。

## 1. 首次配置 GitHub

在 [NWU.ICU](https://github.com/NWUCA/NWU.ICU) 启用 Actions，并允许发布任务通过 `GITHUB_TOKEN` 写入 Packages。检查任务使用只读权限，镜像发布任务声明 `contents: read` 与 `packages: write`，无需另存镜像推送 token。

核对两个包名和[生产环境配置](#自定义仓库和运行配置)。已有包须允许本仓库的发布工作流读写。按项目需要选择包的可见性，私有包需另行授予服务器只读权限。在服务器使用执行镜像拉取的同一账号登录。将有权读取两个包的 GitHub 用户名设为 `GHCR_USER`，只读令牌保存到仓库外权限为 `0600` 的私有文件，将其路径设为 `GHCR_TOKEN_FILE`。

```bash
docker login ghcr.io --username "${GHCR_USER:?}" --password-stdin < "${GHCR_TOKEN_FILE:?}"
```

`.dockerignore` 排除真实 `.env`、本地 settings、数据库和上传文件；构建只接收公开提交号、
仓库 URL 与配套镜像摘要，不接收生产密钥。

## 2. 在 GitHub 发布一组固定版本

普通 push 和 PR 由 [ci.yml](../../.github/workflows/ci.yml) 执行隐私检查、Rust 测试、数据库集成测试、前端 `pnpm check` 以及网关与下载测试。日常检查不推送镜像。

1. 在 Actions 打开 [Publish release images](../../.github/workflows/release.yml)，选择 **Run workflow**，选定包含单仓工作流的分支或标签。无需另填后端提交号。
2. 工作流对选定提交复用上述检查。通过后发布后端镜像，按摘要拉取并核对来源、提交号和 UID/GID，再执行 gateway 联调并发布 gateway 镜像。
3. 工作流按推送返回的摘要拉取最终 gateway 镜像。[核验脚本](../../scripts/verify_gateway.py)检查来源仓库、前后端完整提交号、配套后端镜像摘要和 Nginx 读取文件所用的 UID/GID。它还会读取镜像内首页引用的 JavaScript，确认其中包含本次完整提交号。全部通过后才在 Summary 中输出一对固定镜像引用。
4. 确认整次运行成功，保存 Summary 中的提交号和两个完整镜像引用。将该提交号设为 `RELEASE_COMMIT`，带 `@sha256:` 的后端和 gateway 引用分别设为 `BACKEND_REF` 和 `GATEWAY_REF`。即使镜像已推送，核验失败也不得部署。

下表中的 `<sha>` 均为同一个 40 位小写提交号。保留原有标签格式，两个包各有独立摘要。

| 镜像 | 发布标签 |
| --- | --- |
| 后端 | `ghcr.io/nwuca/nwu.icu:sha-<sha>` |
| gateway | `ghcr.io/nwuca/nwu.icu-gateway:sha-<sha>-backend-<sha>` |

gateway 的 `FRONTEND_COMMIT` 与 `BACKEND_COMMIT` 构建参数使用同一提交。镜像元数据还记录配套后端镜像的固定摘要。即使只改了一端，也要整组发布。目标平台为 `linux/amd64`，后端镜像以 `/nwuicu` 为唯一可执行入口。

## 3. 服务器拉取并固定镜像

在新的 Bash 会话中按[日常更新速查](quick-update.md#1-创建发布目录)准备新版本并设置变量，沿用该会话执行下列步骤。
只加载运维人员控制的私有配置和发布清单。不要开启命令跟踪或打印解析后的环境。

```bash
set -euo pipefail
cd "$RELEASE/backend"
export ENV_FILE="${ENV_FILE:?请指定生产配置文件的绝对路径}"
test ! -e ../release-images.env
bash deploy/pull-release-images --env-file "$ENV_FILE" \
  "$BACKEND_COMMIT" "$FRONTEND_COMMIT" "${GATEWAY_REF:?请指定配套镜像摘要}" \
  > ../release-images.env.tmp
mv ../release-images.env.tmp ../release-images.env
```

脚本保留两个提交号参数，值必须相同。省略第三个参数时按上述标签解析 gateway，正式发布应传入已记录的摘要。
脚本核对来源、平台、提交号与配套后端摘要，全部通过才输出 manifest。它不会构建、
启动或停止任何容器，也不修改生产配置。即使后端同一提交的标签被重新构建，服务器仍拉取
gateway 绑定的那个后端摘要。拉取失败就停止，旧容器继续运行。

在新发布目录创建覆盖文件。比对上一发布 override，保留仍需的健康检查、挂载和运行参数，
去掉旧的 `web.ports`。gateway 只接入 `app-network`。模板移除四个应用服务的 `build`，所有后端服务共用 `$BACKEND_IMAGE`，
gateway 使用 `$GATEWAY_IMAGE`。基础文件只发布 gateway 回环端口，覆盖文件复用外部数据库卷。

```bash
test ! -e ../docker-compose.server.yaml
cp deploy/docker-compose.server.registry.example.yaml ../docker-compose.server.yaml
```

模板设置 `pull_policy: never`，因此一次性容器和正常服务都只使用事先校验的本地镜像。
模板要求 Docker Compose >= 2.24.4（`!reset`）。
`web` 直接执行 `/nwuicu web`。`cron` 和 `resource-worker` 运行 `/nwuicu` 的同名子命令。数据库迁移使用一次性容器，应用重启不会触发迁移。

### 加载目标版本和发布前检查

本节适用于已拉取镜像并保存 `release-images.env` 的发布。服务器本地构建后重新登录时，按[本地构建的配置加载与预检](production-runbook.md#本地构建的配置加载与预检)恢复本地标签和提交号，无需重新构建。准备回滚时按[恢复原发布记录](production-runbook.md#恢复原发布记录)操作。

核对现有项目、正在使用的 PostgreSQL 容器和挂载。设置 `DB_CONTAINER` 为该容器的名称或 ID。
完成覆盖文件合并后，在首次执行 `dc run` 前运行以下命令。按[资料目录预检与备份](README.md#资料目录预检与备份)在私有终端设置 `RESOURCE_TEST_PATH`，空站和 R2 已接管且本地挂载为空的站点留空。重新登录时恢复[速查第 1 节](quick-update.md#1-创建发布目录)中的变量和本次 `RELEASE`、`RELEASE_ID`，保留已有清单和覆盖文件。已保存发布现场时按[断线恢复](quick-update.md#6-ssh-中断后恢复)继续。

```bash
set -euo pipefail
cd "$RELEASE/backend"
export ENV_FILE="${ENV_FILE:?请指定生产配置文件的绝对路径}"
export DB_CONTAINER="${DB_CONTAINER:?请指定已核对的数据库容器}"
export RESOURCE_TEST_PATH
source deploy/release-compose.sh
test "$BACKEND_IMAGE" = "${BACKEND_REF:?请指定配套后端镜像摘要}"
test "$GATEWAY_IMAGE" = "${GATEWAY_REF:?请指定配套网关镜像摘要}"
python3 deploy/verify-release-compose.py
```

[加载脚本](release-compose.sh)使用目标版本的配置、`release-images.env` 和已有的
`site-bootstrap.env`，导出提交号与摘要，并定义 `dc` 和 [`old_dc`](production-runbook.md#保存发布现场)。
它核对单仓 HEAD、清单中的两个提交字段和已指定的预期提交。首次生成或更新站点片段后须再加载 `source ../site-bootstrap.env`。

[发布前检查](verify-release-compose.py)读取 Compose 配置、Docker 状态和宿主机资料目录。逐项比对四个服务的
镜像摘要、拉取策略、Rust 启动命令、回环端口和项目身份，核对外部卷与正在运行的 PostgreSQL
挂载、业务库名，以及应用网络上唯一的 `db` 地址。独立管理的数据库也须符合这些条件。
以既有 web 为基准逐项核对媒体、静态文件、索引、资料目录的宿主机源路径和归档缓存的实际卷名，同时检查六个目标服务的挂载类型及读写模式。仅当旧版 web 没有归档卷且项目中无归档 worker 和传输服务时，允许首次增加归档卷。
脚本以应用和 gateway 读取账号共用的 UID/GID 检查资料目录权限并试读指定文件。检测到错误就停止发布。修正环境变量或覆盖文件后重新加载并复查。日常更新沿用既有数据路径，确需迁移存储时单独安排维护。

## 4. 备份、迁移和切换

返回[日常更新速查第 2 节](quick-update.md#2-拉取并验证固定镜像)，从 `old_dc config --quiet` 继续。核对新旧项目和容器，保存发布现场，完成回滚预检及基线检查，再进入迁移计划和备份步骤。维护发布从生产手册的[保存发布现场](production-runbook.md#保存发布现场)继续。一次性容器使用 `dc run --rm --no-deps --pull never -T web /nwuicu <命令>`，服务切换使用 `dc up -d --no-deps --no-build --pull never`。

## 自定义仓库和运行配置

拉取脚本通过 `--env-file` 读取生产配置。首次从分仓版升级时，先将原配置保存到私有位置并将 `OLD_ENV_FILE` 指向该副本。按下列值更新目标配置，确保旧的显式配置不会覆盖新模板的默认值。

```dotenv
BACKEND_GITHUB_URL=https://github.com/NWUCA/NWU.ICU
FRONTEND_GITHUB_URL=https://github.com/NWUCA/NWU.ICU
BACKEND_IMAGE_REPOSITORY=ghcr.io/nwuca/nwu.icu
GATEWAY_IMAGE_REPOSITORY=ghcr.io/nwuca/nwu.icu-gateway
```

自建站将两个来源 URL 指向同一个 GitHub 仓库，使用发布工作流生成的两个不同包名。仍需通过提交号、来源标签和配套摘要校验。回滚分仓版本时沿用其原配置、镜像与提交记录，见[回滚边界](production-runbook.md#12-回滚边界)。

服务器覆盖模板读取 `POSTGRES_VOLUME_NAME`，基础配置使用 `GATEWAY_PORT`，默认绑定 `127.0.0.1:18080`。`POSTGRES_IMAGE` 必须与现有数据库镜像一致。原实例使用 `abcfy2/zhparser:17` 时在目标环境中明确指定该值。仅空库首装默认使用 `postgres:17`。
将项目名、卷名和端口与现有容器及宿主机反代逐项比对。升级已有站点时沿用原数据库卷名。

构建自己的镜像时，发布工作流从 [backend/.env.production.example](../.env.production.example) 读取 `UPLOAD_UID` 和
`UPLOAD_GID`，再从配套后端镜像核对实际 UID/GID，用于 gateway 的
`resource-reader` 用户，确保已发布的受限模式文件可以通过只读挂载发送。模板仅保存公开构建配置，不填入真实密码。
