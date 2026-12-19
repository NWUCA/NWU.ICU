# GitHub 构建镜像，服务器主动拉取

GitHub Actions 构建 Linux 镜像。服务器按固定摘要拉取后单独执行迁移和服务切换，CI 无需服务器 SSH 密钥。

## 1. 首次配置 GitHub

两个仓库启用 Actions，并允许工作流通过 `GITHUB_TOKEN` 写入 Packages。构建 job 已声明
`contents: read` 与 `packages: write`，不需要另存镜像推送 token。

核对后端和 gateway 的仓库地址与 `BACKEND_IMAGE_REPOSITORY`、`GATEWAY_IMAGE_REPOSITORY` 一致。前端工作流需要后端包的读取权限。按项目需要选择包的可见性，私有包需另行授予工作流和服务器只读权限。服务器可通过 `docker login ghcr.io --password-stdin` 登录，凭据保存在仓库之外。

`.dockerignore` 排除真实 `.env`、本地 settings、数据库和上传文件；构建只接收公开提交号、
仓库 URL 与配套镜像摘要，不接收生产密钥。

## 2. 在 GitHub 发布一组固定版本

后端 `Backend CI`：

- push 到 `master` 后，Lint 与测试通过才构建并发布 `linux/amd64` 镜像。
- pre-commit 检查变更文件，Django 测试和迁移检查覆盖整个项目。
- `Run workflow` 可重建所选分支或 tag 的提交；仍先执行同一套检查。
- 所选分支或 tag 必须包含新版 workflow；旧 ref 没有手动发布入口时先使用包含新版配置的 ref。
- PR 只检查，不发布镜像。
- 标签：`sha-<完整后端提交号>`，摘要显示在运行 Summary。

前端 `Frontend CI`：

- 普通 push / PR 继续运行类型检查、Lint、测试和构建。
- 发布时选择 **Run workflow**，选定前端分支或 tag，并填写 `backend_commit`（完整的
  40 位小写后端 SHA）。该后端镜像必须已发布且前端工作流有读取权限。
- 检查通过后拉取该后端镜像，核对后端 revision，再构建 gateway。
- 标签：`sha-<完整前端提交号>-backend-<完整后端提交号>`。
- gateway 静态文件包含两个完整提交号；镜像标签记录前端 revision、后端 commit 及
  **配套后端镜像的固定摘要**。Summary 给出两个可部署的镜像摘要。

因此后端更新后也要重新发布 gateway，才能准确显示新的后端版本。保留两个工作流的
成功记录及 Summary；未发布成功的版本不能部署。目标平台为 `linux/amd64`，后端
Dockerfile 的 Supercronic 二进制也只支持该平台。

## 3. 服务器拉取并固定镜像

在新的 Bash 会话中按[日常更新速查](quick-update.md#1-创建发布目录)准备新版本并设置变量，沿用该会话执行下列步骤。
只加载运维人员控制的私有配置和发布清单。不要开启命令跟踪或打印解析后的环境。

```bash
set -euo pipefail
cd "$RELEASE/NWU.ICU"
export ENV_FILE="${ENV_FILE:?请指定生产配置文件的绝对路径}"
bash deploy/pull-release-images --env-file "$ENV_FILE" \
  "$BACKEND_COMMIT" "$FRONTEND_COMMIT" "${GATEWAY_REF:?请指定配套镜像摘要}" \
  > ../release-images.env.tmp
mv ../release-images.env.tmp ../release-images.env
```

不传第三个参数时，脚本按前后端提交对解析 gateway 标签。已记录摘要的正式发布应传第三个参数。
脚本核对来源、平台、前后端提交与配套后端摘要，全部通过才输出 manifest。它不会构建、
启动或停止任何容器，也不修改生产配置。即使后端同一提交的标签被重新构建，服务器仍拉取
gateway 绑定的那个后端摘要。拉取失败就停止，旧容器继续运行。

在新发布目录创建覆盖文件。比对上一发布 override，保留仍需的健康检查、挂载和运行参数，
排除旧的 `web.ports` 和共享代理网络。模板移除六个应用服务的 `build`，所有后端服务共用 `$BACKEND_IMAGE`，
gateway 使用 `$GATEWAY_IMAGE`。基础文件只发布 gateway 回环端口，覆盖文件复用外部数据库卷。

```bash
test ! -e ../docker-compose.server.yaml
cp deploy/docker-compose.server.registry.example.yaml ../docker-compose.server.yaml
```

模板设置 `pull_policy: never`，因此一次性容器和正常服务都只使用事先校验的本地镜像。
模板要求 Docker Compose >= 2.24.4（`!reset`）。
`web` 直接启动 Gunicorn，初始化和迁移由发布前的一次性容器执行，避免每次重启重复执行。

### 加载目标版本和发布前检查

核对现有项目、正在使用的 PostgreSQL 容器和挂载。设置 `DB_CONTAINER` 为该容器的名称或 ID。
完成覆盖文件合并后，在首次执行 `dc run` 前运行以下命令。重新登录时在新 Bash 中设置目标
`RELEASE`、`ENV_FILE` 和 `DB_CONTAINER`，直接从这里继续，保留已有清单和覆盖文件。

```bash
set -euo pipefail
cd "$RELEASE/NWU.ICU"
export ENV_FILE="${ENV_FILE:?请指定生产配置文件的绝对路径}"
export DB_CONTAINER="${DB_CONTAINER:?请指定已核对的数据库容器}"
source deploy/release-compose.sh
python3 deploy/verify-release-compose.py
```

[加载脚本](release-compose.sh)使用目标版本的配置、`release-images.env` 和已有的
`site-bootstrap.env`，导出提交号与摘要，并定义 `dc` 和 [`old_dc`](production-runbook.md#7-更新前备份与维护)。
它核对两份仓库 HEAD 和已指定的预期提交。首次生成或更新站点片段后须再加载 `source ../site-bootstrap.env`。

[发布前检查](verify-release-compose.py)只读取 Compose 配置和 Docker 状态。逐项比对六个服务的
镜像摘要、拉取策略、web 启动命令、回环端口和项目身份，核对外部卷与正在运行的 PostgreSQL
挂载、业务库名，以及应用网络上唯一的 `db` 地址。独立管理的数据库也须符合这些条件。
检测到错误就停止发布。配置或覆盖文件变化后重新加载并复查，避免带着错误的镜像或库执行迁移。

## 4. 备份、迁移和切换

返回[日常更新速查第 3 节](quick-update.md#3-检查迁移与备份)继续。维护发布遵循[生产发布手册](production-runbook.md#7-更新前备份与维护)。一次性容器使用 `dc run --rm --no-deps web`，服务切换使用 `dc up -d --no-deps --no-build --pull never`。

## 自定义仓库和运行配置

拉取脚本通过 `--env-file` 选择服务器配置文件，读取 `BACKEND_IMAGE_REPOSITORY`、
`GATEWAY_IMAGE_REPOSITORY`、`BACKEND_GITHUB_URL` 和 `FRONTEND_GITHUB_URL`。
自定义仓库仍需通过提交号、来源标签和前后端配套摘要校验。

服务器覆盖模板读取 `POSTGRES_VOLUME_NAME`，基础配置使用 `GATEWAY_PORT`，默认绑定 `127.0.0.1:18080`。
将项目名、卷名和端口与现有容器及宿主机反代逐项比对。升级已有站点时沿用原数据库卷名。

构建自己的镜像时，后端 CI 从 `.env.production.example` 读取 `UPLOAD_UID` 和
`UPLOAD_GID`；前端 CI 从其仓库的同名文件读取 `BACKEND_IMAGE_REPOSITORY` 和
`BACKEND_GITHUB_URL`。前端 CI 从配套后端镜像读取实际 UID/GID，用于 gateway 的
`resource-reader` 用户，确保已发布的受限模式文件可以通过只读挂载发送。这些模板仅保存公开构建配置，不填入真实密码。
