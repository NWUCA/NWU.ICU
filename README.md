# NWU.ICU 部署指南

网站地址　[https://nwu.icu](https://nwu.icu/)

![NWU.ICU 首页, 展示最近评价, 留言板, 公告栏和常用校内入口](docs/images/homepage.png)

本仓库包含 [Vue 前端](frontend/) 和 [Rust 后端](backend/)。每次部署选定一个通过 CI 的提交，`FRONTEND_COMMIT` 和 `BACKEND_COMMIT` 都使用该提交的 40 位 SHA。服务器上的部署命令默认在 `backend/` 执行。

[Rust 架构与命令](backend/README.md) · [开发](docs/development.md) · [功能与测试](docs/testing.md) · [性能复测](backend/bench/README.md) · [备份与恢复](backend/deploy/native/backup.md)

## 服务器部署

**全新 Debian 13 主机从[新站安装手册](backend/deploy/native/fresh.md)开始**。使用空数据库、三个独立空桶，无需旧站备份或历史数据。手册包含一键构建、初始管理员、HTTPS、备份取回及重启验收。

**小内存单机推荐使用[原生发布流程](backend/deploy/native/README.md)**。宿主 Caddy 提供入口，systemd 管理一个 Rust 进程和原生 PostgreSQL 17，构建机生成固定制品。参阅[存量迁入](backend/deploy/native/migration.md)、[备份和空机恢复](backend/deploy/native/backup.md)、[原生部署演练](docs/testing.md#原生部署演练)。

新站按[原生备份手册](backend/deploy/native/backup.md#异地与计划任务)配置独立的 R2 加密仓库并启用定时器。默认按主机时区每天 06:00 在线备份，随机延迟 0～5 分钟。本地保留最近 2 份，异地保留 7 个日备份、4 个周备份和 12 个月备份，重叠的快照只保留一份。

R2 主桶是已发布资料的唯一在线权威存储。日常备份保存目录、哈希、配置和本地数据，故障后通过[主桶清单与随机抽样](backend/deploy/native/backup.md#r2-核验)恢复服务，无需下载整桶。主桶误删或丢失时，可从每天只增不删的外部 Dropbox 备份人工找回。

已有单机 Compose 站点沿用[容器单站手册](backend/deploy/single/README.md)，在独立空实例中演练迁入。原生站点不需要运行 Docker。

以下表格和步骤供使用独立 gateway 的站点选择。

| 服务器状态 | 从哪里开始 |
| --- | --- |
| 空白 Debian 主机 | [首次安装](backend/deploy/first-install.md), 在服务器构建镜像并初始化数据库 |
| 已完成首次安装, 准备第一次更新 | [准备回滚目录](backend/deploy/first-install.md#首次转入常规更新), 确认可以恢复当前版本 |
| 旧站首次切换到 Rust | 先做[历史数据迁移演练](backend/deploy/rust-migration.md)，按[生产手册](backend/deploy/production-runbook.md)停写和核对回退条件 |
| 已使用 Rust 固定镜像发布的站点 | [日常更新](backend/deploy/quick-update.md), 按摘要拉取同一次发布的两个镜像 |

### 独立 gateway 首次安装

1. [准备服务器](backend/deploy/first-install.md#1-准备服务器), 安装 Docker Engine, Buildx, Compose, Git, OpenSSL 和 Python 3.9 或以上版本, 配置域名与 HTTPS 证书.
2. [检出指定提交](backend/deploy/first-install.md#2-获取前后端代码), 将 `backend/.env.production.example` 复制为 `backend/.env.production`. 按[配置清单](backend/deploy/first-install.md#3-填写配置)填写数据库, 邮件, 域名和存储路径. `DEPLOY_ROOT` 指向包含 `backend/` 和 `frontend/` 的仓库根目录.
3. [构建并启动服务](backend/deploy/first-install.md#4-构建并启动). 在宿主机 Nginx 或使用 host 网络的 OpenResty 上配置[反向代理](backend/deploy/first-install.md#5-接入域名和-https), 将主站和 `/api/` 转发到 `http://127.0.0.1:18080`.
4. [建立资料索引并绑定管理员 Passkey](backend/deploy/first-install.md#6-导入资料与启用管理), 然后[检查首页, 接口和资料下载](backend/deploy/first-install.md#7-检查是否部署成功).

### 日常更新

1. 在 GitHub Actions 手动运行 [Publish release images](.github/workflows/release.yml). 成功后按[镜像发布说明](backend/deploy/registry-images.md#2-在-github-发布一组固定版本)保存提交号和两个镜像的完整引用 (含 `@sha256:`). 镜像面向 `linux/amd64`, 发布后需在服务器上单独执行更新.
2. 按[日常更新速查](backend/deploy/quick-update.md)创建独立发布目录, 核验配套镜像和旧版回滚条件, 检查数据库卷, 存储挂载及迁移计划. 迁移前[备份并校验](backend/deploy/production-runbook.md#7-更新前备份与维护)业务库和已启用的统计库, 保存角色, 配置, 上传文件和静态文件.
3. [分阶段切换服务](backend/deploy/quick-update.md#4-迁移和切换). 切换 `web` 和 `gateway`. 核心验收通过后切换投稿 worker, 最后确认清理任务并单独切换 `cron`.
4. 按[发布验收说明](backend/deploy/release-validation.md)核对前端版本, 同源 API, 下载, 队列和容器状态. 即时验收通过后连续观察至少 15 分钟. 需要停写或回滚时按[生产发布手册](backend/deploy/production-runbook.md)操作.

[资料挂载预检](backend/deploy/README.md#资料目录预检与备份)按存储模式执行。本地或镜像模式另行备份完整目录及隐藏回收站，批量变更前制作专项快照。R2 模式用小型公开样本验收授权、下载和续传。
