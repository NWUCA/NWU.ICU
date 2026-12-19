# 日常更新速查

适用于使用预构建镜像、gateway 只发布回环端口、域名和端口保持不变的站点。更新前确认迁移与旧版应用和后台任务兼容。未知兼容性、长时间锁表、批量重写数据或入口调整，按[生产发布手册](production-runbook.md)安排维护窗口。

第一次从独立 API 入口迁移时先看[单端口切换](production-runbook.md#首次切换单端口)。首次启用资料下载网关时按[下载切换步骤](production-runbook.md#首次启用资料下载网关)发布。普通更新保持外层代理不变。

## 1. 创建发布目录

先在本地按[测试说明](../docs/testing.md)验证两个仓库，确认工作区干净、目标提交均已推送。按[镜像发布说明](registry-images.md#2-在-github-发布一组固定版本)核对两个工作流成功记录和配套镜像。在服务器的 Bash 中设置以下变量，同一终端按顺序执行。任何一步失败都先停止发布。

| 变量 | 值 |
| --- | --- |
| `OLD` | 根据正在运行的服务核对的旧发布目录，内含两个仓库 |
| `RELEASE_ROOT` | 存放各版本的私有目录，使用已创建的绝对路径，独立于两份源码 |
| `ENV_FILE` | 生产环境文件的绝对路径，保留原项目名、数据库卷和存储路径 |
| `BACKEND_COMMIT`、`FRONTEND_COMMIT` | 一对完整的 Git 提交号 |
| `GATEWAY_REF` | 前端构建摘要中的完整镜像引用，包含 `@sha256:` |
| `DB_CONTAINER`、`SNAPSHOT_ROOT` | 已核对的数据库容器及私有快照根目录 |
| `UMAMI_DATABASE` | 统计库名，默认为 `umami`。未使用统计库时显式设为空字符串 |

```bash
set -euo pipefail
: "${OLD:?}" "${RELEASE_ROOT:?}" "${ENV_FILE:?}"
: "${BACKEND_COMMIT:?}" "${FRONTEND_COMMIT:?}"
: "${DB_CONTAINER:?}" "${SNAPSHOT_ROOT:?}"
export ENV_FILE DB_CONTAINER
RELEASE_ID="$(date +%Y%m%d_%H%M%S)_${BACKEND_COMMIT:0:8}_${FRONTEND_COMMIT:0:8}"
RELEASE="$RELEASE_ROOT/$RELEASE_ID"
mkdir -m 0750 -- "$RELEASE"
git clone --no-checkout "$(git -C "$OLD/NWU.ICU" remote get-url origin)" "$RELEASE/NWU.ICU"
git -C "$RELEASE/NWU.ICU" checkout --detach "$BACKEND_COMMIT"
git clone --no-checkout "$(git -C "$OLD/new_nwu_icu_frontend" remote get-url origin)" \
  "$RELEASE/new_nwu_icu_frontend"
git -C "$RELEASE/new_nwu_icu_frontend" checkout --detach "$FRONTEND_COMMIT"
for repo in NWU.ICU new_nwu_icu_frontend; do
  changes=$(git -C "$RELEASE/$repo" status --porcelain)
  test -z "$changes"
done
cd "$RELEASE/NWU.ICU"
```

确认两个仓库检出的提交与计划一致，工作区干净。不要修改旧发布目录。

## 2. 拉取并验证固定镜像

按[镜像发布说明第 3 节](registry-images.md#3-服务器拉取并固定镜像)拉取镜像、合并覆盖文件、加载 `deploy/release-compose.sh` 并运行 `python3 deploy/verify-release-compose.py`。确认六个服务精确匹配目标镜像、web 只启动 Gunicorn、回环端口正确、目标数据库容器和卷与现网一致后才可继续。修正配置后重新加载并预检。

## 3. 检查迁移与备份

```bash
dc run --rm --no-deps web python manage.py showmigrations --plan
dc run --rm --no-deps web python manage.py check --deploy --fail-level ERROR
```

按[更新前备份与维护](production-runbook.md#7-更新前备份与维护)备份业务库和已启用的统计库，确认完整读取、对象清单和 SHA-256 校验通过。仅更新前端或配置也要备份。核对[回滚条件](production-runbook.md#12-回滚边界)，保存[服务基线](release-validation.md#六个服务固定镜像与重启基线)、[队列状态](release-validation.md#后台任务)和主机资源指标。

## 4. 迁移和切换

```bash
dc run --rm --no-deps web python manage.py migrate --noinput
dc run --rm --no-deps web python manage.py collectstatic --noinput
bash deploy/prepare-site-bootstrap
source ../site-bootstrap.env
previous_web=$(dc ps -q web)
previous_gateway=$(dc ps -q gateway)
CUTOVER_STARTED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)
export CUTOVER_STARTED_AT
dc up -d --no-deps --no-build --pull never --wait --wait-timeout 120 zip-transfer
dc up -d --no-deps --no-build --pull never --wait --wait-timeout 180 web gateway
if [[ "$previous_web" != "$(dc ps -q web)" && "$previous_gateway" == "$(dc ps -q gateway)" ]]; then
  # 仅刷新复用的内层网关对 web 的地址解析。
  dc exec -T gateway nginx -t
  dc exec -T gateway nginx -s reload
fi
python3 deploy/verify_release.py core
```

先确认核心服务健康、接口与静态资源正确。按[后台任务检查](release-validation.md#后台任务)确认没有仍在执行的发布、打包或清理任务。旧版有独立清理服务时先[交接旧 cleaner](production-runbook.md#交接旧-cleaner)，再切换后台服务。

```bash
dc up -d --no-deps --no-build --pull never resource-worker archive-worker
dc ps -a resource-worker archive-worker
```

确认两个 worker 稳定、队列正常，单独核对[定时任务的时区和清理范围](production-runbook.md#启动新后台服务)。确认无正在执行的旧 cron 子任务后切换。

```bash
dc up -d --no-deps --no-build --pull never cron
python3 deploy/verify_release.py all
```

普通更新不重复初始化管理员或业务数据，不执行 `docker compose down`，不重启数据库，不删除历史发布和卷。

## 5. 验收

按[发布验收说明](release-validation.md)完成浏览器、[真实资料下载和断点续传](release-validation.md#资料下载验收)、队列及近期日志检查。旧资料域名的自动检查只验证第一跳，仍需核对最终文件。即时检查通过后执行至少 15 分钟的[持续观察](release-validation.md#持续观察)。

```bash
python3 deploy/verify_release.py observe
```

无论观察是否通过，都要保留从 `CUTOVER_STARTED_AT` 起的错误统计，复查队列、数据库和主机资源，在仓库外记录结果与未测项。失败时按[回滚边界](production-runbook.md#12-回滚边界)处理。

重新登录后按[加载目标版本和发布前检查](registry-images.md#加载目标版本和发布前检查)重新加载目标发布，恢复记录的切换时间。站点配置变化时重新生成摘要并重建 gateway。
