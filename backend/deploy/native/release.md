# 构建与安装原生制品

原生站点交付两份制品。应用包包含 Rust 程序、同一提交的 Vue 前端和清单。运维包包含安装、初始化、升级、备份、恢复工具和配置示例。构建机负责编译，部署机无需安装 Docker、Rust、Node.js 或 pnpm。新站、升级和回退均使用固定 Git 提交的制品，独立保存提交号和两个 SHA-256。

## 从 GitHub Actions 获取制品

Linux x86_64 站点优先使用 [Publish native release](../../../.github/workflows/release-native.yml)。工作流只需仓库读取权限，使用临时构建机。它不连接服务器，也不执行迁移、备份或服务切换。arm64 站点和离线演练请使用下方的[同架构构建机](#构建机要求)。

1. 在 Actions 选择 **Publish native release → Run workflow**，选定受信任的分支或标签。目标提交必须已推送且仍可从远端分支到达。核对本次运行的完整提交号。
2. 等待整次运行成功。工作流复用 [CI](../../../.github/workflows/ci.yml)，在其他检查通过后执行 `Native Linux release`，校验真实打包结果并运行包内程序的 `version --capabilities`。日常推送、PR 和 [Compose 镜像发布](../registry-images.md)也验证原生包，只有手动原生发布会上传它。
3. 从 **Summary** 记录运行链接、40 位提交号 `REV`、应用包摘要 `ARCHIVE_SHA256` 和运维包摘要 `TOOLS_SHA256`。点击该摘要内的下载链接，制品名为 `nwuicu-native-linux-amd64-<提交号>-<运行 ID>-<尝试次数>`。重跑后以对应成功尝试为准。独立留存原包和摘要，Actions 制品有保留期限。
4. 将下载的 ZIP 解到新的私有目录，将 `BUILD` 设为其中三个文件所在目录的绝对路径。在受信任的 Linux 工作站核对两份**原包**与独立记录，保留原包供[服务器复验](#服务器安装与复验)。

```bash
set -euo pipefail
[[ "$REV" =~ ^[0-9a-f]{40}$ && "$ARCHIVE_SHA256" =~ ^[0-9a-f]{64}$ && "$TOOLS_SHA256" =~ ^[0-9a-f]{64}$ ]]
ARCHIVE="$BUILD/$REV.tar.gz"
TOOLS_ARCHIVE="$BUILD/tools.tar"
(
  cd "$BUILD"
  printf '%s  %s\n' "$ARCHIVE_SHA256" "$REV.tar.gz" "$TOOLS_SHA256" tools.tar | cmp - SHA256SUMS
  sha256sum -c SHA256SUMS
  test "$(git get-tar-commit-id < tools.tar)" = "$REV"
)
```

## 构建

### 构建机要求

使用受信任的 Linux 工作站或 WSL 2 的 Linux 文件系统。工作站、构建器和目标机使用同一种 CPU 架构（x86_64 或 arm64）。准备 Bash、Git、GNU tar、coreutils 和 Python 3.11 以上版本。预留源码、构建缓存和前后端依赖的空间，临时目录需要支持可执行文件和硬链接。请在构建机完成测试和打包，避免在小内存目标机编译。

- 默认 `docker` 模式使用本地 Docker Engine 和 BuildKit（含 buildx 插件），复用仓库里两个 Dockerfile 的构建阶段和缓存。Rust 使用 1.91.1 Bookworm，前端采用 Node.js 22 和 pnpm 9.10.0。首次构建需要访问镜像仓库、crates.io 和 npm，脚本会获取锁文件指定的依赖。只导出应用文件，不发布镜像，不启动站点或数据库。
- `--builder host` 模式适用于已有原生工具链的构建机。准备 Rust Stable 1.91 或更新版本、Node.js 22、pnpm 9.10.0、`build-essential`、`pkg-config` 和 `libssl-dev`，并确认 glibc、OpenSSL 与目标机兼容。使用独立的 Cargo 编译输出目录，Cargo 和 pnpm 可使用用户目录中的依赖缓存。原生工具链安装完成后可用 `corepack enable && corepack prepare pnpm@9.10.0 --activate` 选择指定版本的 pnpm。

### 一键生成应用包和运维包

在 monorepo 根目录使用已通过验收的独立干净检出。下方 `REV` 为计划发布的 40 位小写提交号，`OUT` 为仓库之外的构建机目录。不要向构建过程传递数据库密码、站点配置、对象存储密钥或登录令牌。生产前端使用同源 API，域名、密钥和服务模式由目标机配置。

```bash
set -euo pipefail
git fetch origin
git switch --detach "$REV"
OUT=$(mktemp -d)
bash backend/deploy/native/build.sh --output "$OUT" --commit "$REV"
BUILD="$OUT/$REV"
python3 -IB backend/deploy/native/verify_ci.py --directory "$BUILD" --commit "$REV"
ARCHIVE="$BUILD/$REV.tar.gz"
TOOLS_ARCHIVE="$BUILD/tools.tar"
(cd "$BUILD" && sha256sum -c SHA256SUMS)
test "$(git get-tar-commit-id < "$TOOLS_ARCHIVE")" = "$REV"
```

构建脚本检查工作树和提交号，默认要求本地 `origin/*` 引用包含该提交。脚本本身不访问 Git 远端。`verify_ci.py` 会执行程序，只用于同一检出刚构建的可信制品。对尚未推送的本地验收提交，可在干净检出中使用下列命令。该参数只放宽远端可达性检查，正式发布前仍须核对已推送的提交和验收状态。

```bash
REV=$(git rev-parse HEAD)
OUT=$(mktemp -d)
bash backend/deploy/native/build.sh --output "$OUT" --commit "$REV" --allow-local
BUILD="$OUT/$REV"
python3 -IB backend/deploy/native/verify_ci.py --directory "$BUILD" --commit "$REV"
```

- 选用宿主工具链时在构建命令末尾加 `--builder host`。需要代理时，构建支持无用户名、密码或令牌的 `HTTP_PROXY`、`HTTPS_PROXY`、`NO_PROXY` 及其小写形式。Docker 通过预定义代理变量名传递，不将代理地址拼入 Dockerfile。镜像拉取使用 Docker 守护进程自身的网络和代理配置。若 WSL 中的代理只在该 Linux 实例的回环地址监听，且已确认构建输入可信，可在 Docker 构建命令末尾加 `--host-network`。请勿把令牌放入代理 URL、构建参数或日志。
- 源码来自选定提交的 `git archive`，构建上下文不读取本机忽略的环境文件、历史产物和依赖目录。前端两个提交号均注入 `REV`。工具在打包前核对前端清单、入口提交号和 CSP，应用包使用 USTAR 和 gzip，最多 4,096 项、128 MiB 展开内容和每个静态文件 16 MiB。运维包保留 `recovery.py`、`single/backup.py`、`single/pack-frontend.py`、`single/Caddyfile` 和 `native/` 的相对布局。
- 成功后仅在 `$OUT/$REV/` 发布 `$REV.tar.gz`、`tools.tar` 和 `SHA256SUMS`。同一输出目录下已有该版本时拒绝覆盖。独立保存两个摘要，不单独信任与制品放在一起的校验文件。工具能验证二进制格式、架构和摘要，其源码提交由受信任的构建流程保证。

## 服务器安装与复验

通过受保护的传输将两份原包送至服务器的私有暂存目录。管理员从独立发布记录读取 `REV`、应用包的 `ARCHIVE_SHA256` 和运维包的 `TOOLS_SHA256`，将 `ARCHIVE` 和 `TOOLS_ARCHIVE` 分别设为两份包在服务器上的真实绝对路径。先按[安装管理工具](README.md#安装管理工具)核验并安装运维包。以下命令使用已核验的 `TOOLS` 目录（例如 `/opt/nwuicu-native/$TOOLS_SHA256`）。`SITE` 为小写字母开头的 1 到 16 位小写字母与数字。目录和文件不得由应用或其他用户写入。

```bash
set -euo pipefail
ROOT="/srv/nwuicu-$SITE"
python3 -IB "$TOOLS/native/release.py" install --root "$ROOT" \
  --archive "$ARCHIVE" --sha256 "$ARCHIVE_SHA256" --commit "$REV"
python3 -IB "$TOOLS/native/release.py" verify \
  --release "$ROOT/native/releases/$REV" --commit "$REV"
```

安装先对私有副本核验包摘要，再逐项验证并写入同文件系统内的暂存目录。临时空间须容纳压缩包和展开文件。完整复验后原子发布到版本目录，保留 `nwuicu`、`dist/` 与 `native.json`。重装同版同内容安全，已存在版本若内容不同或损坏，工具拒绝覆盖。安装和复验输出的是 `native.json` 摘要，应与压缩包摘要分别保存。复验可发现意外损坏，若主机失陷应使用异地保存的原包与可信摘要在新机重建。

安装不会切换 `current`、操作数据库或重启服务。只有经过站点备份、数据库兼容性检查和应用健康检查后才可切换入口。Caddy 的公开静态根仅指向 `current/dist`，避免暴露程序、配置和备份。保留旧版本目录，回滚前核对其与现有数据库结构是否兼容。

在 Linux 构建机的仓库根目录运行 `python3 -IB backend/deploy/native/test_build.py`，使用临时 Git 仓库和模拟编译器，离线验证两条构建路径、同一提交打包、配置隔离及失败清理。运行 `python3 -IB backend/deploy/native/test_release.py` 可在临时目录验证打包、复装、损坏检测、路径与链接限制。完整验收还须实际构建和启动服务。
