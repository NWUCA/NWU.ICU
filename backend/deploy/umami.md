# Umami 访问统计

Umami 是可选服务。[Compose 配置](docker-compose.umami.yaml)只创建统计服务，通过已有 Docker 网络连接 PostgreSQL。为它分配独立数据库、角色和密钥，确保 gateway 能在同一网络上解析 `umami`。

## 准备数据库

将 `DB_CONTAINER` 设为已核对的 PostgreSQL 容器名或 ID。检查实际网络、数据库别名及可用资源，将网络名写入 `UMAMI_DB_NETWORK`。

```bash
docker inspect "${DB_CONTAINER:?请指定数据库容器}" --format '{{json .NetworkSettings.Networks}}'
docker exec -it "$DB_CONTAINER" sh -c 'exec psql -U "$POSTGRES_USER" -d postgres'
```

在已有站点先完成[更新前备份](production-runbook.md#7-更新前备份与维护)。在 psql 中为新安装创建专用角色和数据库。若同名对象已存在，先核对用途和权限，避免覆盖。

```sql
CREATE ROLE umami LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE;
\password umami
CREATE DATABASE umami OWNER umami;
ALTER DATABASE umami SET timezone TO 'UTC';
\q
```

## 配置与启动

按照 [环境模板](.env.umami.example)创建私有配置，将绝对路径存入 `UMAMI_ENV_FILE`。只填写 `UMAMI_` 变量，限制为所有者可读写。镜像使用固定版本或摘要，数据库 URL 中的密码需进行 URI 编码。两个密钥分别用 `openssl rand -hex 32` 生成。

从后端仓库根目录运行。独立部署需要先确认主应用的网络已存在。

```bash
umami_dc() {
  docker compose -p nwuicu-umami --env-file "${UMAMI_ENV_FILE:?请指定统计配置文件}" \
    -f deploy/docker-compose.umami.yaml "$@"
}
umami_dc config --quiet
umami_dc up -d --no-deps umami
umami_dc ps umami
```

如果已有主项目管理 Umami，沿用原 Compose 项目和环境，在发布目录中追加统计配置。先按[镜像发布说明](registry-images.md)加载主项目配置与镜像摘要。两种方式只选一种。

```bash
umami_dc() {
  docker compose --env-file "${ENV_FILE:?请指定生产配置文件}" \
    --env-file "${UMAMI_ENV_FILE:?请指定统计配置文件}" \
    -f docker-compose.production.yaml -f ../docker-compose.server.yaml \
    -f deploy/docker-compose.umami.yaml "$@"
}
umami_dc config --quiet
umami_dc pull umami
umami_dc up -d --no-deps --no-build umami
umami_dc ps umami
```

只更新 `umami`，保持现有数据库容器和卷不变。首次登录后立即修改默认管理员密码。面板默认仅在回环地址的 `13000` 端口监听。远程访问可通过 SSH 隧道，按实际的 `UMAMI_HOST_PORT` 调整端口。

```bash
ssh -N -L 13000:127.0.0.1:13000 "${SSH_DESTINATION:?请指定 SSH 目标}"
```

## 接入与验证

1. 在主站配置中设置 `ANALYTICS_WEBSITE_ID` 和 `ANALYTICS_DOMAINS`，按[首屏配置说明](site-bootstrap.md)发布。
2. 通过 gateway 的 `/_site/client.js` 与 `/_site/api/send` 验证脚本加载、页面切换上报和管理页排除规则。详见[前端统计说明](https://github.com/MooWantFree/new_nwu_icu_frontend/blob/master/docs/analytics.md)。
3. 观察启动迁移、事件写入和查询期间的内存占用，按实际负载调整容器上限。升级前将统计库纳入[完整备份](production-runbook.md#7-更新前备份与维护)，升级涉及数据库迁移时先暂停统计写入。
