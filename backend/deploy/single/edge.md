# 单机 Caddy 入口与前端制品

宿主现有 Caddy 负责 TLS、Vue 静态文件和反向代理。Rust 提供同源 API、资料页面、站点地图和下载，文件夹 ZIP 由浏览器打包。线上无需启动 Nginx、Node.js 或额外的 ZIP 服务。以下命令以 Linux 上的仓库根目录为起点，示例域名仅用于说明。

## 在构建机准备制品

使用与 Rust 镜像相同且已验证的完整 Git 提交、干净的独立检出、仓库规定的 Node 和 pnpm。排除本地开发环境文件与自定义构建变量。打包校验工具需要 Python 3.11 及以上版本，只依赖标准库。

```sh
set -eu
REV=$(git rev-parse HEAD)
test -z "$(git status --porcelain)"
(
  cd frontend
  pnpm install --frozen-lockfile
  VITE_FRONTEND_COMMIT="$REV" VITE_BACKEND_COMMIT="$REV" pnpm build
)
STAGE=$(mktemp -d)
PACK=backend/deploy/single/pack-frontend.py
DIGEST=$(python3 -B "$PACK" --commit "$REV" --dist frontend/dist --output "$STAGE/dist")
python3 -B "$PACK" --commit "$REV" --verify "$STAGE/dist" --sha256 "$DIGEST"
```

在受信任的发布记录中独立保存提交、后端镜像摘要和输出的 64 位十六进制摘要。异地保留此版本原始 `frontend/dist`。将原始目录通过受控通道交给 `site.py prepare --dist`，它会调用同一个工具。不要重复打包已经生成 `manage.html` 和 `release.json` 的目录。比对 `prepare` 输出与构建记录，切换前可再次执行以下检查。

```sh
python3 -B "$PACK" --commit "$REV" --verify "$ROOT/releases/$REV/dist" --sha256 "$DIGEST"
```

若已有配套 gateway，可改用 `site.py prepare --gateway "$GATEWAY"`，或单独运行下列命令。两个镜像引用均使用仓库名和 `@sha256:…` 固定摘要，事先将受信任镜像拉到本机。工具比对 gateway 的提交和后端配对标签，创建无网络容器、复制静态文件后移除该临时容器，全程不启动 gateway。使用这种来源恢复时，保留完整镜像引用、镜像和配对信息。

```sh
python3 -B "$PACK" --commit "$REV" --gateway "$GATEWAY" --backend "$IMAGE" --output "$STAGE/gateway-dist"
```

打包只接受预期的公开文件，拒绝链接，检查入口引用与前后端提交，比较资料页与 SPA 入口，生成管理页专用 CSP，移除 SSI 占位。浏览器通过 `/api/site-config/` 读取配置。公开的 `dist/release.json` 只含提交和各文件 SHA-256，与含私有配置校验信息的上级发布清单分开。文件摘要用于发现损坏，制品来源仍须经受信任的发布渠道确认。

## 首次接入宿主 Caddy

1. 备份现有配置及服务环境，盘点同名站点、证书、HTTP 重定向和监听端口，避免重复接管域名。保留同机其他站点。将此版本的 [Caddyfile](Caddyfile) 作为固定文件安装到 `/etc/caddy/nwuicu/Caddyfile`，由运维用户持有，仅允许 Caddy 读取。仅在启用下载节点时同时安装 [node.caddy](node.caddy)。
2. 为 Caddy 单独配置以下进程环境，可通过受控的 systemd `EnvironmentFile` 加载。只用受信任的站点值，变量在 Caddy 解析前按文本展开。不要加载后端凭据或整个业务环境文件。
3. 在宿主 Caddyfile 顶层显式导入片段。在具备同样环境、证书权限和文件访问权限的上下文运行 `caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile`。同时检查 `caddy adapt` 的站点范围、监听地址和上游。验证通过后，按宿主既有流程使配置生效，确保服务启动与重载使用相同变量。仅更新 systemd 环境后，已运行的进程不会自动获得新值。
4. 检查域名 DNS、证书签发和续期条件。线上使用正常受信任的 TLS，默认由 Caddy 管理。避免记录原始请求 URL、凭据、签名、登录链接和下载票据。限制宿主错误日志访问，检查全局日志配置及保留期限。

```dotenv
SITE_HOST=site.example.org
LEGACY_HOST="https://old.example.org, https://alias.example.org, http://old.example.org, http://alias.example.org"
SITE_ROOT=/srv/nwuicu/current/dist
MAINTENANCE_ROOT=/srv/nwuicu
WEB_UPSTREAM=127.0.0.1:18000
ADMIN_PORT=18443
# 仅在节点启用时设置
# NODE_HOST=files.example.org
# NODE_UPSTREAM=127.0.0.1:18081
```

```caddyfile
import /etc/caddy/nwuicu/Caddyfile
# 仅在启用节点时取消下一行注释，必须放在主片段之后
# import /etc/caddy/nwuicu/node.caddy
```

- `SITE_HOST` 和 `NODE_HOST` 填裸域名。`LEGACY_HOST` 必填，旧域与每个别名按示例用逗号加空格分隔，同时列出 HTTP 和 HTTPS 可直接处理旧链接。旧站只接受 GET、HEAD，丢弃客户端登录凭据，向后端传递原始 URI。主站禁止访问内部跳转接口。
- 将 `MAINTENANCE_ROOT` 设为 `site.py --root` 的绝对路径，`SITE_ROOT` 只允许指向 `$ROOT/current/dist`。Caddy 用户对根目录、`releases`、实际版本目录和所有上级目录需有穿越权限，对 `maintenance` 需能执行文件状态检查。打包器设置公开目录 0755、文件 0644。以服务用户验证 `test -r "$ROOT/current/dist/index.html"` 以及维护门禁，检查 systemd 路径隔离。不要开放发布私有目录、数据库、用户文件和备份。
- 后端保持同一 `SITE_HOST`，`ALLOWED_HOSTS` 包含主域，`FRONTEND_URL` 和 CSRF、WebAuthn 允许来源使用主站 HTTPS 源，`WEBAUTHN_RP_ID` 对应主域。此入口直接接收用户连接，固定覆盖客户端转发地址，单机 Compose 配置一层可信代理并关闭 X-Accel。仅向回环端口转发，端口分别匹配 `SINGLE_WEB_PORT` 和 `SINGLE_NODE_PORT`。若另有 CDN 或代理，需重新核验来源地址和限流边界。入口未内置统计服务，未单独提供统计路由时保持 `ANALYTICS_WEBSITE_ID` 为空。
- `FILE_STORAGE_MODE=r2` 且设置 `DOWNLOAD_HK_HOST` 时启用节点，域名与 `NODE_HOST` 一致。配置独立强随机 `DOWNLOAD_HK_TOKEN`。节点只公开 `/fetch` 的 GET、HEAD 和 OPTIONS，浏览器跨源读取仅允许主站。确保节点能通过主域名正常解析并验证 HTTPS 证书，回调主站授权。关闭节点时移除对应 import，避免空主机名匹配额外请求。

## 管理、维护与切换

日常管理从 `https://site.example.org/manage` 登录，权限由 Rust 检查。只有管理页面允许 KeePassXC 浏览器扩展脚本。主站公网 HTTP 和 HTTPS 对 `/admin` 及子路径返回 404。应急控制台额外监听宿主回环 TLS 端口。仅允许受信任的本机用户、进程和隧道访问，不对外转发该端口。

在隔离的管理工作站临时将主域解析至 `127.0.0.1`，用已授权的 SSH 账户建立只绑定本机的隧道。工作站需能使用本地 443 端口。使用独立的浏览器配置，检查主域解析和证书后访问原始 HTTPS 源的 `/manage` 或 `/admin/`，保留原有 Cookie、CSRF 和 Passkey 来源约束。完成后关闭隧道并撤销解析覆盖。

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:443:127.0.0.1:18443 ops@host.example.org
```

维护期间 `$ROOT/maintenance` 普通文件存在，主站、旧站与节点的公开业务请求返回 503、`Retry-After: 60` 和 `Cache-Control: private, no-store`。回环管理通道仍可验收，期间禁止人工写入。门禁不能中断在途请求或后台写入，使用 `site.py` 协调停写、备份、升级和恢复。首次切换前用隔离实例实际验证标记文件生效及撤销。异常中断后核对运行版本、数据库和文件一致性，再按运维流程恢复服务。

普通发布通过 `current` 切换不可变版本，静态目录无需重新加载。若入口规则也有变化，升级前核对已安装片段与新版本的差异，备份后独立验证、切换并保留对应回退副本。灾难恢复时还要恢复域名、宿主 Caddy 配置、站点环境及证书获取能力。验收 `/release.json` 的提交与可信摘要、首页与深链接、`/disk`、同源 CSRF、管理登录、旧域与别名跳转、SEO、下载 Range 和浏览器 ZIP。确认公网无法直达受保护路径、管理端口和数据库。缓存旧页面的用户如遇过期分块需刷新页面。

## 离线回归

```sh
SINGLE_CADDY=$(command -v caddy) python3 -B backend/deploy/tests/test_single_edge.py -v
```

需要本地 Caddy 和 OpenSSL。测试用独立临时文件、随机回环端口和模拟上游。仅在测试副本中将 `# SINGLE_TLS` 替换为 `tls /path/to/test.crt /path/to/test.key`，证书 SAN 覆盖测试主站、旧域、别名与节点。客户端显式信任临时证书并验证域名。测试结束后清理临时配置。未设置 `SINGLE_CADDY` 或无 OpenSSL 时只运行制品测试。
