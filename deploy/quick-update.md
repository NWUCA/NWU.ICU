# 日常更新速查

适用于使用预构建镜像、域名和端口保持不变的站点。更新前确认迁移与旧版应用和后台任务兼容。未知兼容性、长时间锁表、批量重写数据或入口调整，按[生产发布手册](production-runbook.md)安排维护窗口。

首次启用资料下载网关时按[下载切换步骤](production-runbook.md#首次启用资料下载网关)发布。普通更新保持外层代理不变。

## 1. 创建发布目录

确认两个仓库的目标提交都已推送、测试通过，且已发布配套镜像。在服务器的 Bash 中设置以下变量。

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
export ENV_FILE
RELEASE_ID="$(date +%Y%m%d_%H%M%S)_${BACKEND_COMMIT:0:8}_${FRONTEND_COMMIT:0:8}"
RELEASE="$RELEASE_ROOT/$RELEASE_ID"
mkdir -m 0750 -- "$RELEASE"
git clone --no-checkout "$(git -C "$OLD/NWU.ICU" remote get-url origin)" "$RELEASE/NWU.ICU"
git -C "$RELEASE/NWU.ICU" checkout --detach "$BACKEND_COMMIT"
git clone --no-checkout "$(git -C "$OLD/new_nwu_icu_frontend" remote get-url origin)" \
  "$RELEASE/new_nwu_icu_frontend"
git -C "$RELEASE/new_nwu_icu_frontend" checkout --detach "$FRONTEND_COMMIT"
cd "$RELEASE/NWU.ICU"
```

确认两个仓库检出的提交与计划一致，工作区干净。不要修改旧发布目录。

## 2. 拉取并验证固定镜像

按[镜像发布说明第 3 节](registry-images.md#3-服务器拉取并固定镜像)执行拉取、加载摘要、创建覆盖文件、定义 `dc` 并验证配置。下文沿用同一个 Shell。拉取或断言失败时停止发布，保留旧容器。

## 3. 检查迁移与备份

```bash
dc run --rm --no-deps web python manage.py showmigrations --plan
dc run --rm --no-deps web python manage.py check --deploy --fail-level ERROR
```

按[更新前备份与维护](production-runbook.md#7-更新前备份与维护)备份业务库和已启用的统计库，确认完整读取、对象清单和 SHA-256 校验通过。仅更新前端或配置也要备份。核对[回滚条件](production-runbook.md#12-回滚边界)，保存[服务和队列基线](release-validation.md#后台任务)。

## 4. 迁移和切换

如有独立 API 入口，先将 `API_URL` 设为该入口的完整源地址。

```bash
dc run --rm --no-deps web python manage.py migrate --noinput
dc run --rm --no-deps web python manage.py collectstatic --noinput
bash deploy/prepare-site-bootstrap
source ../site-bootstrap.env
CUTOVER_STARTED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)
export CUTOVER_STARTED_AT
dc up -d --no-deps --no-build --pull never --wait --wait-timeout 120 zip-transfer
dc up -d --no-deps --no-build --pull never --wait --wait-timeout 180 web gateway
dc ps
python3 deploy/verify-release-http.py --site "$FRONTEND_URL" --api "${API_URL:-$FRONTEND_URL}"
```

先确认核心服务健康、接口与静态资源正确。按[后台任务检查](release-validation.md#后台任务)确认没有仍在执行的发布、打包或清理任务。旧版有独立清理服务时先[交接旧 cleaner](production-runbook.md#交接旧-cleaner)，再切换后台服务。

```bash
dc up -d --no-deps --no-build --pull never resource-worker cron archive-worker
dc ps
```

普通更新不重复初始化管理员或业务数据，不执行 `docker compose down`，不重启数据库，不删除历史发布和卷。

## 5. 验收

按[发布验收说明](release-validation.md)复查前后端版本、容器健康、错误日志、队列和下载。使用旧资料域名时核对单次跳转和最终文件。后台切换并通过即时检查后持续观察至少 15 分钟。

重新登录或回滚时加载目标发布的环境配置、`release-images.env` 和 `site-bootstrap.env`。旧版缺少站点配置摘要时先 `unset SITE_BOOTSTRAP_SHA256`。站点配置变化时重新生成摘要并重建 gateway。
