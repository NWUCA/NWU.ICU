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

按[日常更新速查](quick-update.md#1-创建发布目录)准备新版本并设置变量。使用可信的私有环境文件，`deploy/load-config.sh` 会将其作为 Shell 配置加载。不要开启命令跟踪或打印解析后的环境。

```bash
set -euo pipefail
cd "$RELEASE/NWU.ICU"
export ENV_FILE="${ENV_FILE:?请指定生产配置文件的绝对路径}"
source deploy/load-config.sh
bash deploy/pull-release-images --env-file "$ENV_FILE" \
  "$BACKEND_COMMIT" "$FRONTEND_COMMIT" "${GATEWAY_REF:?请指定配套镜像摘要}" \
  > ../release-images.env.tmp
mv ../release-images.env.tmp ../release-images.env
set -a
source ../release-images.env
set +a
```

不传第三个参数时，脚本按前后端提交对解析 gateway 标签。已记录摘要的正式发布应传第三个参数。
脚本核对来源、平台、前后端提交与配套后端摘要，全部通过才输出 manifest。它不会构建、
启动或停止任何容器，也不修改生产配置。即使后端同一提交的标签被重新构建，服务器仍拉取
gateway 绑定的那个后端摘要。拉取失败就停止，旧容器继续运行。

将 `deploy/docker-compose.server.registry.example.yaml` 复制到新发布目录根部，命名为
`docker-compose.server.yaml`。比对上一发布的覆盖文件，保留仍需的健康检查、挂载和运行参数。
模板移除六个应用服务的 `build`，所有后端服务共用 `$BACKEND_IMAGE`，gateway 使用 `$GATEWAY_IMAGE`。
覆盖文件将 web 和 gateway 绑定到回环地址，并复用外部数据库卷。

模板设置 `pull_policy: never`，因此一次性容器和正常服务都只使用事先校验的本地镜像。
模板要求 Docker Compose >= 2.24.4（`!reset`）。
`web` 直接启动 Gunicorn，初始化和迁移由发布前的一次性容器执行，避免每次重启重复执行。

```bash
dc() {
  docker compose --env-file "$ENV_FILE" \
    -f docker-compose.production.yaml -f ../docker-compose.server.yaml "$@"
}
dc config --quiet
docker volume inspect "$POSTGRES_VOLUME_NAME" >/dev/null
# 验证所有应用服务只有固定摘要镜像、没有 build；不输出环境密钥。
dc config --format json | python3 -c '
import json, os, sys
c = json.load(sys.stdin)
assert c["name"] == os.environ["COMPOSE_PROJECT_NAME"]
db_volume = c["volumes"]["pgdata"]
assert db_volume["external"] and db_volume["name"] == os.environ["POSTGRES_VOLUME_NAME"]
bindings = [(name, p["host_ip"], p["published"], p["target"], p["protocol"])
            for name, service in c["services"].items() for p in service.get("ports", [])]
assert sorted(bindings) == [
    ("gateway", "127.0.0.1", os.environ["GATEWAY_PORT"], 80, "tcp"),
    ("web", "127.0.0.1", os.environ["BACKEND_PORT"], 8000, "tcp"),
], "Unexpected port mapping"
for name in ("web", "gateway", "resource-worker", "cron", "archive-worker", "zip-transfer"):
    service = c["services"][name]
    assert "build" not in service, name
    assert service["pull_policy"] == "never", name
    assert "@sha256:" in service["image"], name
print("Loopback ports, fixed images and existing database volume verified.")
'
```

该 manifest 不含密钥，记录完整 commit 与镜像摘要；保留在发布目录中。重新登录服务器操作
该发布时，必须重新 `source release-images.env` 并设置 `ENV_FILE`，缺失变量时 Compose 会报错。

## 4. 备份、迁移和切换

返回[日常更新速查第 3 节](quick-update.md#3-检查迁移与备份)继续。维护发布遵循[生产发布手册](production-runbook.md#7-更新前备份与维护)。一次性容器使用 `dc run --rm --no-deps web`，服务切换使用 `dc up -d --no-deps --no-build --pull never`。

## 自定义仓库和运行配置

拉取脚本通过 `--env-file` 选择服务器配置文件，读取 `BACKEND_IMAGE_REPOSITORY`、
`GATEWAY_IMAGE_REPOSITORY`、`BACKEND_GITHUB_URL` 和 `FRONTEND_GITHUB_URL`。
自定义仓库仍需通过提交号、来源标签和前后端配套摘要校验。

服务器覆盖模板读取 `POSTGRES_VOLUME_NAME`、`BACKEND_PORT` 和 `GATEWAY_PORT`。默认端口分别为 `127.0.0.1:8000` 和 `127.0.0.1:18080`。
将项目名、卷名和端口与现有容器及宿主机反代逐项比对。升级已有站点时沿用原数据库卷名。

构建自己的镜像时，后端 CI 从 `.env.production.example` 读取 `UPLOAD_UID` 和
`UPLOAD_GID`；前端 CI 从其仓库的同名文件读取 `BACKEND_IMAGE_REPOSITORY` 和
`BACKEND_GITHUB_URL`。前端 CI 从配套后端镜像读取实际 UID/GID，用于 gateway 的
`resource-reader` 用户，确保已发布的受限模式文件可以通过只读挂载发送。这些模板仅保存公开构建配置，不填入真实密码。
