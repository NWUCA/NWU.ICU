# NWU.ICU

NWU.ICU 是面向西北大学师生的课程评价与资料分享平台。你可以按课程或教师查找往届评价，在线预览课件，批量下载资料，也可以匿名投稿分享自己的笔记。

[访问网站](https://nwu.icu/) · [使用说明](frontend/README.md#使用) · [本地运行](#本地运行) · [服务器部署](#服务器部署) · [参与开发](#参与开发)

![NWU.ICU 首页，展示最近评价、留言板、公告栏和常用校内入口](docs/images/homepage.png)

## 本地运行

本地开发需要 Docker（含 Compose 插件）、Node.js 22 和 pnpm 9。Docker Compose 负责启动 [Rust 后端](backend/) 和 PostgreSQL 17，Vite 负责启动 [Vue 3 前端](frontend/)。资料默认保存在本地目录，无需配置对象存储。

以下步骤适用于全新的开发环境。开发服务启动时会自动迁移和初始化数据库。如果之前运行过本项目，请先[核对已有数据和挂载路径](docs/development.md#复用旧开发数据)。

### 启动后端

1. 将 [`backend/.env.sample`](backend/.env.sample) 复制为 `backend/.env`，设置随机密钥 `SECRET_KEY`、数据库密码 `DB_PASSWORD` 和测试管理员信息 `DEFAULT_SUPER_USER_*`。
2. 在 `backend/` 下创建 `media/`、`data/` 和 `resource-storage/`，确保容器用户（默认 UID/GID 为 `10001:10001`）有读写权限。也可以在 `.env` 中[指定其他资料目录](backend/deploy/resource-browser.md#开发环境)。
3. 从仓库根目录执行以下命令。

   ```sh
   cd backend
   docker compose up -d --build
   ```

当 [http://127.0.0.1:18000/readyz](http://127.0.0.1:18000/readyz) 返回 HTTP 200 时，后端已启动并能连接数据库。

### 启动前端

另开一个终端，从仓库根目录执行以下命令。

```sh
cd frontend
pnpm install --frozen-lockfile
pnpm dev
```

打开 Vite 输出的地址，默认是 [http://localhost:5173](http://localhost:5173/)。如果修改了后端端口，请在 `frontend/.env.local` 中同步设置 [`VITE_BACKEND_API_URL`](frontend/.env.example)。

## 服务器部署

新建 Debian 单机站点推荐使用 systemd + Caddy。Linux x86_64 可通过 [GitHub Actions 获取原生制品](backend/deploy/native/release.md#从-github-actions-获取制品)，在服务器上核验后安装。使用容器时，请按服务器所用 Linux 发行版的说明安装 Docker Engine 和 Compose。

| 部署方式 | 服务分工 | 操作手册 |
| --- | --- | --- |
| systemd + Caddy | Rust 服务和 PostgreSQL 直接在宿主机上运行。新站手册针对 Debian 13，需为资料、投稿和备份各准备一个空的 R2 桶。 | [首次安装](backend/deploy/native/fresh.md) · [升级与回滚](backend/deploy/native/README.md#升级和回滚) · [备份与恢复](backend/deploy/native/backup.md) |
| Docker Compose + 独立网关 | Nginx 或 OpenResty 将请求转发到网关。API、投稿处理和定时任务分别运行，可以分阶段更新。 | [首次安装](backend/deploy/first-install.md) · [日常更新](backend/deploy/quick-update.md) · [备份与恢复](backend/deploy/recovery.md) |
| Docker Compose + Caddy | Caddy 提供前端页面并转发 API。一个 Rust 容器同时处理请求和后台任务，PostgreSQL 独立运行在另一个容器中。 | [安装与升级](backend/deploy/single/README.md) · [备份与恢复](backend/deploy/single/backup.md) |

### 站点配置与数据

- **自建站点**　使用 [Compose 配置模板](backend/.env.production.example)或 [systemd 配置模板](backend/deploy/native/site.env.example)填写域名、站名、学校名称、校邮后缀和导航链接。新站初始化会载入[默认学院列表](backend/assets/schools.json)。为其他学校搭建站点时，请在构建前核对这份列表。
- **资料存储**　使用本地目录（`local`）时，需备份完整资料目录。使用 Cloudflare R2（`r2`）时，日常恢复点只记录已发布资料的清单和摘要，文件内容需另行备份。
- **升级与迁移**　前后端从同一个通过 CI 的提交构建。升级前先备份并验证能否恢复。无论是[旧版后端迁移到 Rust](backend/deploy/rust-migration.md)，还是[从容器迁入原生环境](backend/deploy/native/migration.md)，都应在隔离环境演练。请勿对已有业务库执行新站初始化。

## 参与开发

前后端共用一个仓库，可以在同一个 PR 中修改。按[开发指南](docs/development.md)配置环境，提交前完成[测试](docs/testing.md)和[隐私检查](docs/privacy-check.md)。私有配置、凭据和备份请保留在 Git 之外。

[Rust 架构与命令](backend/README.md) · [前端开发](frontend/README.md#本地开发) · [性能测试](backend/bench/README.md) · [原生制品](backend/deploy/native/release.md) · [容器镜像](backend/deploy/registry-images.md)
