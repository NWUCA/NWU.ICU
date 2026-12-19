# 使用 Docker OpenResty 接入 NWU.ICU

当 OpenResty 运行在单独的 Docker 桥接网络中时，可通过共享网络连接 gateway。宿主机或使用 host 网络的代理请直接使用[回环端口方案](production-runbook.md#站点代理)，无需创建共享网络。

生产部署脚本只负责 NWU.ICU 的目录、镜像、容器、迁移和健康检查，不会创建、修改或重载
OpenResty，也不会申请证书。HTTPS 与域名继续由现有 OpenResty 部署维护。

## 请求链路

```text
Internet
  -> OpenResty 容器（域名、TLS）
  -> nwuicu-gateway:80（Vue、静态文件、内部 API 代理）
  -> web:8000（Django）
```

OpenResty只需要访问 `nwuicu-gateway`，不需要加入 Django/PostgreSQL 的内部网络，也不要直接
代理到 Gunicorn。

## 1. 建立共享 Docker 网络

`.env.production` 默认使用：

```env
PROXY_NETWORK_NAME=web-proxy
```

仅在桥接网络模式下，首次启动前创建或复用外层代理的网络。加载配置后，在后端目录使用
Compose 2.24.4 或更新版本，在[首次安装步骤](first-install.md#4-构建并启动)的 `dc` 函数中追加网络覆盖文件。
它会取消回环端口映射，并仅将 gateway 加入代理网络。

```bash
docker network inspect "$PROXY_NETWORK_NAME" >/dev/null 2>&1 || docker network create "$PROXY_NETWORK_NAME"
dc() {
  docker compose --env-file "$ENV_FILE" -f docker-compose.production.yaml \
    -f deploy/docker-compose.proxy-network.yaml "$@"
}
dc config --quiet
```

`gateway` 以 `GATEWAY_NETWORK_ALIAS` 指定的别名加入网络，默认为 `nwuicu-gateway`。后文的 `web-proxy` 和 `nwuicu-gateway` 是示例，按实际配置替换。将 `PROXY_CONTAINER` 设为代理容器名或 ID。

## 2. 让 OpenResty 持久加入网络

在 OpenResty 自己的 Compose 中加入同一个外部网络：

```yaml
services:
  openresty:
    # 保留现有 image、ports、volumes 等配置
    networks:
      - web-proxy

networks:
  web-proxy:
    external: true
    name: web-proxy
```

然后重建 OpenResty 容器：

```bash
docker compose up -d
```

临时验证可以执行下面的命令，但它不会修改 OpenResty 的 Compose，容器重建后连接会消失：

```bash
docker network connect "$PROXY_NETWORK_NAME" "${PROXY_CONTAINER:?请指定代理容器}"
```

不要把 NWU.ICU gateway 发布为 `0.0.0.0:8080` 来绕过 Docker 网络；共享网络能避免额外的
公网入口。

## 3. OpenResty 站点配置

将下面内容合并到现有 OpenResty 配置，将示例域名替换为实际站点域名。证书路径按现有证书管理方案填写；如果 TLS 已在更外层
终止，只保留对应的监听方式即可。主站日常管理使用 `/manage` 和 `/api/management/`。

将本次发布的 [frontend/nginx/zip-download-limit.conf](../../frontend/nginx/zip-download-limit.conf) 和 [frontend/nginx/snippets/download-observation-http.conf](../../frontend/nginx/snippets/download-observation-http.conf) 挂载到 OpenResty 容器内可读的位置，在 `http` 上下文各加载一次。为每个提供资料下载的站点加载同一份[下载 location 模板](openresty-downloads.locations.conf)。模板使用[公网 HSTS 策略](production-runbook.md#公网-hsts)定义的 `$nwuicu_edge_hsts`。宿主机代理保留模板内的回环上游。下例使用共享 Docker 网络，需在挂载的模板中将 `proxy_pass http://127.0.0.1:18080;` 替换为以下两行。

```nginx
set $nwuicu_upstream http://nwuicu-gateway:80;
proxy_pass $nwuicu_upstream;
```

```nginx
server {
    listen 80;
    listen [::]:80;
    server_name campus.example.com;

    if ($uri ~ ^/admin(/|$)) {
        return 404;
    }

    # 如果 ACME 客户端使用 HTTP-01，请同时保留它已有的 challenge location；
    # 更具体的 /.well-known/acme-challenge/ location 会优先于这里。
    location / {
        return 301 https://$host$request_uri;
    }
}

server {
    listen 443 ssl;
    listen [::]:443 ssl;
    http2 on;
    server_name campus.example.com;

    if ($uri ~ ^/admin(/|$)) {
        return 404;
    }

    ssl_certificate     /path/in/openresty/fullchain.pem;
    ssl_certificate_key /path/in/openresty/privkey.pem;

    # 普通页面和 API 默认最多 2 MiB；上传路由在下方单独放宽。
    client_max_body_size 2m;

    # 使用 Docker 内置 DNS，gateway 重建并更换 IP 后无需重启 OpenResty。
    resolver 127.0.0.11 valid=30s ipv6=off;

    include /etc/openresty/nwuicu/downloads.locations.conf;

    location = /api/upload/ {
        client_max_body_size 26m;
        set $nwuicu_upstream http://nwuicu-gateway:80;
        proxy_pass $nwuicu_upstream;
        proxy_http_version 1.1;
        proxy_request_buffering off;
        proxy_connect_timeout 10s;
        proxy_send_timeout 300s;
        proxy_read_timeout 300s;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
    }

    # 同时覆盖新建投稿和 /api/upload/request/<id>/ 编辑投稿。
    location ^~ /api/upload/request/ {
        client_max_body_size 1025m;
        set $nwuicu_upstream http://nwuicu-gateway:80;
        proxy_pass $nwuicu_upstream;
        proxy_http_version 1.1;
        proxy_request_buffering off;
        proxy_connect_timeout 10s;
        proxy_send_timeout 300s;
        proxy_read_timeout 300s;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
    }

    location = /api/management/resources/upload/ {
        client_max_body_size 2g;
        set $nwuicu_upstream http://nwuicu-gateway:80;
        proxy_pass $nwuicu_upstream;
        proxy_http_version 1.1;
        proxy_request_buffering off;
        proxy_connect_timeout 10s;
        proxy_send_timeout 300s;
        proxy_read_timeout 300s;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
    }

    location / {
        set $nwuicu_upstream http://nwuicu-gateway:80;
        proxy_pass $nwuicu_upstream;
        proxy_http_version 1.1;

        # 大文件直接流向内部 gateway，避免 OpenResty 先在磁盘缓存完整请求。
        proxy_request_buffering off;
        proxy_connect_timeout 10s;
        proxy_send_timeout 300s;
        proxy_read_timeout 300s;

        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

OpenResty 在下载入口限制 ZIP 并发，在上传入口设置请求体大小。普通资料由 gateway 发送，目录权限由 Django 校验。其他请求继续转发到 gateway，`/media/` 中的待审核文件保持私有。

## 4. 检查与重载

先确认两个容器都在共享网络中：

```bash
docker network inspect "$PROXY_NETWORK_NAME"
```

从 OpenResty 容器验证内部域名可达（根据镜像内可用工具选择其一）：

```bash
docker exec "${PROXY_CONTAINER:?请指定代理容器}" wget -S -O /dev/null "http://$GATEWAY_NETWORK_ALIAS/"
docker exec "${PROXY_CONTAINER:?请指定代理容器}" curl -I "http://$GATEWAY_NETWORK_ALIAS/"
```

检查配置并平滑重载：

```bash
docker exec "${PROXY_CONTAINER:?请指定代理容器}" openresty -t &&
  docker exec "${PROXY_CONTAINER:?请指定代理容器}" openresty -s reload
```

如果镜像使用 `nginx` 作为命令名，则改为：

```bash
docker exec "${PROXY_CONTAINER:?请指定代理容器}" nginx -t &&
  docker exec "${PROXY_CONTAINER:?请指定代理容器}" nginx -s reload
```

最后验证：

```bash
curl -I "$FRONTEND_URL/"
curl -I "$FRONTEND_URL/api/user/csrf/"
```

## 5. 常见问题

- `host not found in upstream "nwuicu-gateway"`：OpenResty没有加入 `web-proxy`，或者网络名不一致。
- 返回 `502 Bad Gateway`：先从 OpenResty 容器访问 `http://nwuicu-gateway/`，再检查
  `docker compose logs gateway web`。
- 上传返回 `413`：外层 OpenResty 和内部 gateway 的 `client_max_body_size` 必须都足够大。
- 上传约 60 秒后失败：同时检查浏览器请求超时、两层代理超时和 Gunicorn 超时。
- HTTPS 重定向循环：确保 OpenResty传递 `X-Forwarded-Proto $scheme`，并保持生产环境
  `TRUST_X_FORWARDED_PROTO=True`。
- OpenResty重建后再次失联：必须在 OpenResty Compose 中声明外部网络，不能只执行一次
  `docker network connect`。
