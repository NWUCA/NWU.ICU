# 全新单域站点的 HTTPS 入口

适用于 Debian 13 独占主机上初次安装的 `caddy` 包，主站和同源 API 共用一个域名。需要保留其他站点、旧域名跳转或额外下载节点时，改用[已有宿主入口的接入说明](../single/edge.md)。下列替换命令只能用于已确认仍是发行版默认配置的机器。

## 上线前检查

- 按[全新安装](fresh.md)完成站点初始化。以 root 运行 Bash，沿用站点代号 `SITE`、运维包目录 `TOOLS` 和目标提交 `REV`。若已退出原会话，先恢复这些变量。运行 `ss -lntup` 核对没有其他服务占用 TCP 80、443、回环 18443 和 Caddy 管理接口。应急站点端口冲突时，生成配置时加 `--admin-port` 指定其他空闲高端口。
- 正式站的域名应在你控制下，解析到目标机。检查 IPv4、IPv6、防火墙和证书签发条件。只向公网开放所需入口，保留独立的受限运维通道。禁止公网访问 Rust、数据库、Caddy 管理端口和回环应急入口。本方案只信任直连客户端，若前面另有 CDN 或代理需另行核对可信来源、客户端地址和限流。
- 本地隔离演练用 `.test` 域名，保持网络隔离，在下文设 `TLS=(--internal-tls)`。Caddy 使用本地 CA 签发证书，跳过向系统安装信任根。只在演练客户端显式信任该 CA 的公开证书。禁止分发 CA 私钥。

## 生成并切换

`edge.py` 以 root 读取 `/etc/nwuicu/$SITE.env`，复用[通用入口](../single/Caddyfile)的维护门禁、路径规则、请求体限制、请求头处理和静态缓存。仅将已验证的主域、回环上游、站点目录与端口写入配置，省略旧域路由。Caddy 不需要读取站点环境文件，勿将其加载到 Caddy 进程或 shell。请保持请求日志关闭，并限制错误日志的访问，避免泄露签名链接和票据。

```bash
set -euo pipefail
umask 077
TLS=()                       # 公开 TLS
# TLS=(--internal-tls)       # 仅本地隔离演练，取消这一行的注释
ROOT=/srv/nwuicu-$SITE
CONF=/etc/caddy/Caddyfile
ORIGINAL=/etc/caddy/Caddyfile.before-nwuicu
test -f "$CONF" && test ! -L "$CONF"
test ! -e "$ORIGINAL"
test ! -L "$ORIGINAL"
runuser -u caddy -- test -r "$ROOT/current/dist/index.html"
NEXT=$(mktemp /etc/caddy/nwuicu.XXXXXXXX)
python3 -IB "$TOOLS/native/edge.py" --site "$SITE" "${TLS[@]}" > "$NEXT"
chmod 0644 "$NEXT"
runuser -u caddy -- caddy validate --config "$NEXT" --adapter caddyfile
cp -a "$CONF" "$ORIGINAL"
mv -T "$NEXT" "$CONF"
systemctl enable --now caddy
systemctl reload caddy
systemctl is-active caddy
ss -lntp
```

打印 `Valid configuration` 后再替换。部分 Caddy 版本会提示 `Unnecessary header_up X-Forwarded-For`，确认配置已覆盖外部传入的客户端地址。若启用失败，检查 `journalctl -u caddy -n 50`。需要回退时以 `cp -a "$ORIGINAL" "$CONF"` 还原默认文件，重新检查再启动或重载。普通应用更新通过 `current` 链接切换，无需再次生成或重载 Caddy。变更域名、端口和路由时另存已生效的配置并独立校验。

## 验收

以下在同一 Bash 会话中按域名校验证书及响应。内置 CA 初次生成或公开证书首次签发可能需要等待，若未就绪请查服务日志后重试。不要跳过证书校验。

```bash
HOST=$(sed -n 's/^SITE_HOST=//p' "/etc/nwuicu/$SITE.env")
CURL=(curl -sS --max-time 15 --noproxy '*' --resolve "$HOST:443:127.0.0.1")
if (( ${#TLS[@]} )); then
    CA=/var/lib/caddy/.local/share/caddy/pki/authorities/local/root.crt
    test -r "$CA"
    CURL+=(--cacert "$CA")
fi
probe() {
    local code
    code=$("${CURL[@]}" -o /dev/null -w '%{http_code}' "https://$HOST$1")
    printf '%s %s\n' "$code" "$1"
    test "$code" = "$2"
}
probe / 200
probe /manage 200
probe /api/user/csrf/ 200
probe /admin/ 404
probe /.env 404
"${CURL[@]}" -f "https://$HOST/release.json" |
  python3 -IB -c 'import json,sys; sys.exit(json.load(sys.stdin)["commit"] != sys.argv[1])' "$REV"
```

仅在隔离演练站测试维护窗口。用 `site_ctl pause` 暂停，确认 `probe / 503` 与 `probe /api/user/csrf/ 503`，再用 `site_ctl resume`、`site_ctl status`、`probe / 200` 核对恢复。探测未通过也需检查暂停状态并按[运维手册](README.md)恢复。日常管理登录使用 `/manage`。应急入口仅监听回环，可按[受限隧道说明](../single/edge.md#管理维护与切换)访问。公开站还需从外网验证 DNS、证书、下载、注册和登录等实际链路。
