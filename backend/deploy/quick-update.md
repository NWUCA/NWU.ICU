# 日常更新速查

> systemd 管理的 Rust 和 PostgreSQL 站点使用[原生部署手册](native/README.md)。单站容器使用[单机 Compose 手册](single/README.md)。下文适用于独立 gateway 部署。

这里按顺序列出从检出到观察结束的命令。适用于已有四个应用服务、站点配置片段和 PostgreSQL 的单仓站点。宿主机 Nginx 或使用 host 网络的 OpenResty 转发到 gateway 的 `127.0.0.1:18080`，端口可配置。日常发布不改动外层代理，不重启数据库，不执行 `docker compose down`，不删除旧镜像、发布、备份和卷。

[首次安装](first-install.md)、[首次转入更新](first-install.md#首次转入常规更新)、旧分仓、独立 cleaner 交接、首次启用下载网关或有非兼容迁移的发布，使用[生产手册](production-runbook.md)。旧代码与新数据库、任务格式的兼容性未知，或有大批量改写、长时间锁表时，停止在线更新并安排维护。

首次将既有业务库切到 Rust 时，按[维护窗口流程](production-runbook.md#7-更新前备份与维护)操作。先在隔离副本演练授权导入、登录与投稿认领，明确[口令升级后的回退边界](production-runbook.md#12-回滚边界)。

## 1. 创建发布目录

确认本地检查、目标提交的 CI 和镜像发布工作流已通过。使用全新 Bash 会话，在私有终端设置下表变量。不要打开命令跟踪。逐段执行，失败时停止并按第 6 节恢复。

| 变量 | 取值 |
| --- | --- |
| `RELEASE_COMMIT`、`BACKEND_REF`、`GATEWAY_REF` | 同一次成功发布 Summary 的完整提交号和两个带 `@sha256:` 的镜像引用 |
| `OLD`、`RELEASE_ROOT` | 从当前容器核对的旧发布目录、已创建的发布根目录，均为绝对路径 |
| `ENV_FILE`、`OLD_ENV_FILE` | 新配置的绝对路径，权限 0600。配置变更前先另存旧配置并指定旧文件路径，未变可省略后者 |
| `DB_CONTAINER`、`SNAPSHOT_ROOT` | 已核对的数据库容器名或 ID，私有快照根目录的真实绝对路径，在新旧发布之外，组和其他用户不可写 |
| `UMAMI_DATABASE` | 默认 `umami`，仅在确认未启用时显式设为空串 |
| `PROXY_CONTAINER`、`DOWNLOAD_EDGE_LOG_FILE`、`DOWNLOAD_ACCESS_LOG_FILE` | 两个文件分别为宿主机上的外层下载 JSONL、主站 Nginx combined 访问日志绝对路径。任一留空则读取对应代理容器的标准输出，需指定容器名或 ID |
| `RESOURCE_TEST_PATH` | 在私有终端指定从资料根开始、以 `/` 开头的已有公开非空文件路径。[空站和 R2 已接管且本地挂载为空的站点](README.md#资料目录预检与备份)留空 |

```bash
set -euo pipefail
umask 077
: "${OLD:?}" "${RELEASE_ROOT:?}" "${ENV_FILE:?}" "${DB_CONTAINER:?}" "${SNAPSHOT_ROOT:?}"
[[ "${RELEASE_COMMIT:?}" =~ ^[0-9a-f]{40}$ ]]
[[ "$OLD" == /* && "$RELEASE_ROOT" == /* && "$ENV_FILE" == /* && "$SNAPSHOT_ROOT" == /* ]]
export ENV_FILE DB_CONTAINER OLD_ENV_FILE RESOURCE_TEST_PATH
export UMAMI_DATABASE="${UMAMI_DATABASE-umami}"
export BACKEND_COMMIT="$RELEASE_COMMIT" FRONTEND_COMMIT="$RELEASE_COMMIT"
RELEASE_ID="$(date +%Y%m%d_%H%M%S)_${RELEASE_COMMIT:0:12}"
RELEASE="$RELEASE_ROOT/$RELEASE_ID"
mkdir -m 0750 -- "$RELEASE"
git clone --no-checkout https://github.com/NWUCA/NWU.ICU.git "$RELEASE"
git -C "$RELEASE" checkout --detach "$RELEASE_COMMIT"
test "$(git -C "$RELEASE" rev-parse HEAD)" = "$RELEASE_COMMIT"
test -f "$RELEASE/frontend/Dockerfile"
cd "$RELEASE/backend"
```

自建站改为自己的单仓地址。不要在正在运行的目录执行 `git pull`。记录 `RELEASE` 和 `RELEASE_ID`。

## 2. 拉取并验证固定镜像

使用已配置的镜像读取权限。私有包首次登录时通过标准输入传入只读凭据，指定 `docker login ghcr.io --username "$GHCR_USER" --password-stdin`。以下命令只在新发布目录运行一次。

```bash
: "${BACKEND_REF:?}" "${GATEWAY_REF:?}"
test ! -e ../release-images.env
bash deploy/pull-release-images --env-file "$ENV_FILE" \
  "$BACKEND_COMMIT" "$FRONTEND_COMMIT" "$GATEWAY_REF" > ../release-images.env.tmp
mv -- ../release-images.env.tmp ../release-images.env
test ! -e ../docker-compose.server.yaml
cp deploy/docker-compose.server.registry.example.yaml ../docker-compose.server.yaml
```

对照 `$OLD/docker-compose.server.yaml` 在新覆盖文件中保留必要的挂载、运行参数和健康检查。维持项目名、数据库卷、应用网络、资料路径和端口。`web` 只运行 `/nwuicu web`，四个应用服务禁止构建和自动拉取。Compose 需支持 `!reset`（2.24.4 及以上）。

沿用正在运行的数据库镜像和持久卷。原实例使用 `abcfy2/zhparser:17` 时在目标配置中显式设置 `POSTGRES_IMAGE=abcfy2/zhparser:17`。`postgres:17` 是新站默认值。升级应用不切换数据库镜像。

```bash
source deploy/release-compose.sh
test "$(docker inspect --type container --format '{{.Config.Image}}' "$DB_CONTAINER")" = "$POSTGRES_IMAGE"
test "$BACKEND_IMAGE" = "$BACKEND_REF"
test "$GATEWAY_IMAGE" = "$GATEWAY_REF"
python3 deploy/verify-release-compose.py
old_dc config --quiet
old_dc ps -a
dc ps -a
```

确认两边对应同一项目和现有容器。预检以 root 或与应用相同的 UID/GID 在 Docker 宿主机上执行。预检核对镜像、回环端口、数据库和挂载，按应用身份检查资料目录权限并试读真实文件。缺挂载、应有资料却为空或无权读取时先查明原因，不创建、搬移或修改资料目录来通过检查。

```bash
release_init
rollback_check
python3 deploy/verify_release.py baseline
free -h
df -h "$SNAPSHOT_ROOT" "$RELEASE"
```

保存输出的 `RELEASE_STATE_FILE` 路径。`release_init` 仅执行一次，自动保存旧网关 ID、镜像和挂载。回退预检会核对旧镜像仍在本机、旧配置、站点摘要及数据库。基线检查在旧 web 运行期间完成。另记录外层代理和已启用统计服务的容器 ID、启动时间及重启次数。

## 3. 检查迁移与备份

```bash
dc run --rm --no-deps --pull never -T web /nwuicu site-config >/dev/null
dc run --rm --no-deps --pull never -T web /nwuicu migrate --plan
```

`site-config` 验证站点配置。`migrate --plan` 只读检查数据库和版本，已有库预期显示 `adopt business tables` 或 `[X] 001`。现网站点若显示 `initialize database`，立即停止，复核实际数据库与卷。出现 `[ ] review search` 时转入[评价搜索升级](rust-migration.md#评价搜索升级)的停写流程。确认迁移可在线执行、旧版本兼容且备份空间充足后继续。即使只更新前端或配置也要执行本次备份。

```bash
release_begin backup
bash deploy/backup-release
release_done backup
```

检查 `$BACKUP_DIR` 的完整业务库和已启用统计库、自定义格式快照的完整读取结果、对象清单和 SHA-256。脚本还保存角色、配置、媒体上传和静态文件。本地和镜像模式另行备份资料目录及隐藏回收站。R2 模式按[恢复说明](recovery.md)保留目录、对象清单、图片和投稿暂存，无需回读全部资料正文。存储迁移、批量改写或删除前另做专项快照。

## 4. 迁移和切换

若计划中有 `[ ] upload edit receipts`，按[投稿编辑回执升级](rust-migration.md#投稿编辑回执升级)检查恢复点。下面的迁移会创建编辑回执表，检查通过后再切换 Web 和前端。

若计划中有 `[ ] resource index changes`，按[资料索引升级](rust-migration.md#资料索引升级)确认恢复点和迁移条件。切换期间暂缓目录改名，直到新版 Web、投稿 worker 和 cron 全部就绪且旧进程已退出。

逐步记录开始和成功。迁移失败时核对数据库实际状态，不自动恢复数据库，不重复执行首装初始化。

```bash
release_begin migrate
dc run --rm --no-deps --pull never -T web /nwuicu migrate
dc run --rm --no-deps --pull never -T web /nwuicu migrate --check
dc run --rm --no-deps --pull never -T web /nwuicu check
release_done migrate
release_begin static
bash deploy/prepare-site-bootstrap
source ../site-bootstrap.env
release_done static
```

站点配置变化时同样生成新摘要，同时更新 web 与 gateway。开始切换之前保存日志起点。`release_begin core` 自动记录 UTC 时间，`switch_core` 暂停新下载，等待在途响应完成，更新 web 和 gateway。旧网关无暂停能力时检查空闲，仍可能有新请求进入，无法接受该风险时走维护流程。

```bash
python3 deploy/verify_release_logs.py start
release_begin core
switch_core
python3 deploy/verify_release.py core
python3 deploy/verify_release_logs.py check
release_done core
```

确认回环和公网的页面、同源 API、静态资源、站点配置与版本都正确。检查正在执行的发布、通知和清理任务，待到期队列与活动任务排空后切换投稿 worker。

```bash
python3 deploy/verify_release.py queues --idle
release_begin workers
dc up -d --no-deps --no-build --pull never --wait resource-worker
python3 deploy/verify_release.py workers
release_done workers
dc top cron
```

核对旧 cron 的活动任务和日志，等任务退出。确认 `Asia/Shanghai` 时区下 00:00 补齐学期、03:15 清理已批准投稿暂存文件、03:30 清理过期投稿的范围，并检查存储同步和用量告警设置。确认后单独切换 `/nwuicu cron`。

```bash
release_begin cron
dc up -d --no-deps --no-build --pull never --wait cron
python3 deploy/verify_release.py all
python3 deploy/verify_release_logs.py check
release_done cron
```

## 5. 验收

若新版 Web 与只更新全局存储版本的旧 R2 写入进程曾同时运行，此时执行一次 `dc exec -T web /nwuicu index`，或在管理后台重建一次目录索引。用已知样本复核切换期间发布的资料能被搜到，再核对投稿可选目录和网站地图。详见[资料索引升级](rust-migration.md#资料索引升级)。

浏览器检查登录、课程、资料页、管理入口和页脚版本。在授权样本上检查普通文件、预览和浏览器本地打包，验证 `Range: bytes=0-1023` 返回 206、区间、长度和 SHA-256 与源文件一致。验证续传、权限拒绝与旧域名最终下载。自动检查只覆盖旧域名第一跳。缺少账号或样本应记录未测项，不能将无下载样本当作传输成功。

即时验收通过后，保持观察至少 15 分钟。发生异常时保留现场，先执行日志检查再决定如何恢复。

```bash
release_begin observe
if ! python3 deploy/verify_release.py observe; then
  python3 deploy/verify_release_logs.py check || true
  exit 1
fi
python3 deploy/verify_release_logs.py check
python3 deploy/verify_release.py queues
dc ps -a
free -h
df -h "$SNAPSHOT_ROOT" "$RELEASE"
```

对照代理、统计服务与主机资源基线，在私有终端运行 `dc logs --since "$CUTOVER_STARTED_AT" resource-worker cron`，复查后台错误和下载异常。日志文件轮转、读取失败、缺失时段或无法识别的状态须单独核查。确认后在仓库外记录结果。

```bash
release_done observe
release_status
```

## 6. SSH 中断后恢复

在新的 Bash 中指定本次的 `RELEASE` 和 `RELEASE_STATE_FILE`。后者为快照根目录内的 `<RELEASE_ID>.state.json`。只读取本次运维人员创建的私有记录。

```bash
set -euo pipefail
umask 077
cd "${RELEASE:?}/backend"
source deploy/release-compose.sh --resume "${RELEASE_STATE_FILE:?}"
release_status
dc ps -a
```

- 尚未执行 `release_init` 时，核对已有清单和覆盖文件，从第 2 节加载配置处继续。尚未保存验收基线时，须在旧服务仍完整运行时完成 `rollback_check` 和 `baseline`。已保留的基线及日志偏移不可覆盖。
- `RELEASE_PENDING=0` 表示 `RELEASE_PHASE` 是下一阶段。仍处于切换前时重新运行 `python3 deploy/verify-release-compose.py`，核对数据库、挂载与镜像，服务器本地构建时追加 `--local-build`。若已到 `complete`，无需重复执行。
- `RELEASE_PENDING=1` 时先确认原进程是否仍在运行。按阶段核对快照校验、迁移计划、静态片段、实际容器和验收结果。确认该阶段已成功且验收通过才执行 `release_done "$RELEASE_PHASE"`。确认尚未生效且可安全重试才执行 `release_retry "$RELEASE_PHASE"`，然后从对应的 `release_begin` 继续。已开始的观察要重新完整计时。
- 旧网关可能仍暂停下载，先按[暂停恢复步骤](production-runbook.md#等待在途下载结束)核实。新版加载失败、应用已部分切换或数据库不兼容时，按[回滚边界](production-runbook.md#12-回滚边界)处置。不要直接重跑迁移或切换。
