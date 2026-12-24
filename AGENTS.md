# NWU.ICU 开发与部署

## 开发与测试

- 在仓库根目录执行[提交前隐私检查](docs/privacy-check.md)。私有配置、备份、存储和部署记录留在 Git 之外。
- 在 `backend/` 用 Docker Compose 运行 Rust 服务。开发环境未配置资料目录时，可将 `RESOURCE_STORAGE_HOST_PATH` 设为 `./resource-storage`。更换检出目录前核对现有挂载和卷。
- 按[测试说明](docs/testing.md)执行检查。在 `frontend/` 运行 `pnpm check`，在有 Docker CLI 的 Linux 或 WSL 环境从 `backend/` 运行 `bash scripts/test.sh`，核对跳过项。
- 后端测试须同时指定 `--env-file .env.test`、`-f docker-compose.yaml` 和 `-f docker-compose.test.yaml`。每次生成唯一的测试项目名，禁止使用开发项目名。
- 测试前后核对开发栈状态。测试结束后只停止隔离项目的 `db`，保留数据卷。凭据不匹配时换用新的测试项目名。

## 生产部署

- 从零创建原生站点只按[全新安装](backend/deploy/native/fresh.md)操作。已有业务、恢复点或非空桶使用迁入或恢复手册，禁止执行新站初始化。
- 先核实站点类型。systemd 管理的 Rust 和原生 PostgreSQL 站点按[原生发布手册](backend/deploy/native/README.md)和[备份手册](backend/deploy/native/backup.md)操作，使用预构建的固定制品与专属集群。通过 systemctl 检查服务，避免 Docker CLI 激活已停止的套接字。
- 既有单站容器按[单机 Compose 手册](backend/deploy/single/README.md)操作。禁止混用站点挂载、入口与恢复点。以下拆分进程步骤适用于使用 gateway 的站点。

- 首次安装见 [README](README.md#服务器部署)。更新前阅读[生产发布手册](backend/deploy/production-runbook.md)和[日常更新速查](backend/deploy/quick-update.md)。
- 每次在独立发布目录检出已推送且通过测试的固定提交。按[镜像发布说明](backend/deploy/registry-images.md)核对配套摘要。构建 gateway 时将 `FRONTEND_COMMIT` 和 `BACKEND_COMMIT` 都设为该提交的完整 SHA。
- 使用服务器的私有 `ENV_FILE`、生产 Compose 文件与对应覆盖文件。核对项目名、已有数据库卷和挂载。默认只发布 gateway 的回环端口，主站与同源 `/api/` 共用入口。
- 每次更新前备份业务库及已启用的统计库，校验归档可读性、对象清单和 SHA-256。通过一次性容器迁移。不要执行 `docker compose down`、重建数据库或删除持久数据与历史发布。
- 按[日常更新速查](backend/deploy/quick-update.md)先预检镜像和数据库，再分阶段验证核心服务、切换投稿 worker，最后单独确认并切换 cron。常规更新保持外层反代不变。按[发布验收说明](backend/deploy/release-validation.md)检查路由、下载、容器健康、重启次数、错误日志和前后端版本。启用旧资料域名时一并验证跳转。
