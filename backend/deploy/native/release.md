# 构建与安装原生制品

构建机从受信任的固定提交生成一份压缩包，服务器只需要 Python 3.11 以上版本的标准库、兼容的 Linux 运行库和站点运维工具。将 `native/` 与 `single/pack-frontend.py` 按仓库的相对位置保存在管理员控制的目录中。发布工具与制品分开分发。校验过程不会执行压缩包中的程序。

## 构建

从 monorepo 根目录开始。使用已推送提交的独立干净检出，确认没有本机配置、旧构建产物或影响 Vite 的额外环境变量。让 Rust 与静态资源来自同一提交。选择与服务器同架构、兼容 glibc 及 OpenSSL 的 Linux 构建机，安装 Rust Stable、Node.js 和 pnpm。示例使用 Bash。

```bash
set -euo pipefail
test -z "$(git status --porcelain)"
REV=$(git rev-parse HEAD)
BUILD=$(mktemp -d)
TOOLS="$PWD/backend/deploy"
(cd backend && cargo build --locked --release --bin nwuicu)
install -m 0755 backend/target/release/nwuicu "$BUILD/nwuicu"
(cd frontend && pnpm install --frozen-lockfile &&
  VITE_FRONTEND_COMMIT="$REV" VITE_BACKEND_COMMIT="$REV" pnpm build)
python3 -IB "$TOOLS/single/pack-frontend.py" \
  --dist "$PWD/frontend/dist" --output "$BUILD/dist" --commit "$REV"
python3 -IB "$TOOLS/native/release.py" pack \
  --binary "$BUILD/nwuicu" --dist "$BUILD/dist" --commit "$REV" \
  --output "$BUILD/$REV.tar.gz"
```

若已有受信任的固定后端镜像，可以在构建机用下面的命令替换上面的 Rust 编译与复制两步。先用独立的发布记录核对镜像来源及摘要，设置 `IMAGE` 为包含仓库和 `@sha256:…` 的本地镜像引用。此过程无需启动容器。

```bash
[[ "$IMAGE" =~ @sha256:[0-9a-f]{64}$ ]]
test "$(docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$IMAGE")" = "$REV"
(
  cid=$(docker create --pull=never --network=none "$IMAGE")
  trap 'docker rm "$cid" >/dev/null' EXIT
  docker cp "$cid:/nwuicu" "$BUILD/nwuicu"
)
```

打包前检查前端完整清单、入口提交号与 CSP。对 Cargo 产物执行独立复制可解除构建缓存中的硬链接。使用规范绝对路径和支持硬链接的构建文件系统。只接受普通文件，拒绝链接。压缩包使用固定结构的 USTAR 和 gzip，最多 4,096 项、128 MiB 展开内容和每个静态文件 16 MiB。保留原包、完整提交号和打包命令输出的 SHA-256，并在独立可信的发布记录中保存对应关系。工具只能核对二进制的格式、架构和摘要，二进制对应的源码提交由受信任的构建流程保证。

## 服务器安装与复验

通过受保护的传输将原包送至服务器暂存目录。管理员从独立发布记录读取 `REV` 与 `ARCHIVE_SHA256`，将 `ARCHIVE` 设为包的真实绝对路径。将 `TOOLS` 设置为受信任运维工具的父目录，`SITE` 为小写字母开头的 1 到 16 位小写字母与数字。目录和文件不得由应用或其他用户写入。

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

运行 `python3 -IB "$TOOLS/native/test_release.py"` 可在临时目录验证打包、复装、损坏检测、路径与链接限制。完整权限和符号链接测试需要 Linux。
