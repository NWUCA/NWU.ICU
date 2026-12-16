# NWU.ICU 开发与部署

## 开发与测试

- 在后端仓库根目录用 Docker Compose 运行 Django。开发环境未配置资料目录时，可将 `RESOURCE_STORAGE_HOST_PATH` 设为 `./resource-storage`。
- 按[测试说明](docs/testing.md)执行检查。前端运行 `pnpm check`，后端在有 Docker CLI 的 Linux 或 WSL 环境运行 `bash scripts/test.sh`，核对跳过项。
- 后端测试须同时指定 `--env-file .env.test`、`-f docker-compose.yaml` 和 `-f docker-compose.test.yaml`。每次生成唯一的测试项目名，禁止使用开发项目名。
- 测试前后核对开发栈状态。测试结束后只停止隔离项目的 `db`，保留数据卷。凭据不匹配时换用新的测试项目名。

## 生产部署

- 首次安装见 [README](README.md#服务器部署)。更新前阅读[生产发布手册](deploy/production-runbook.md)和[日常更新速查](deploy/quick-update.md)。
- 使用已推送且通过测试的前后端固定提交，每次创建独立发布目录。按[镜像发布说明](deploy/registry-images.md)核对配套摘要。构建 gateway 时注入完整的 `FRONTEND_COMMIT` 和 `BACKEND_COMMIT`。
- 使用服务器的私有 `ENV_FILE`、生产 Compose 文件与对应覆盖文件。核对项目名、已有数据库卷和挂载。默认只发布 gateway 的回环端口，主站与同源 `/api/` 共用入口。
- 每次更新前备份业务库及已启用的统计库，校验归档可读性、对象清单和 SHA-256。通过一次性容器迁移。不要执行 `docker compose down`、重建数据库或删除持久数据与历史发布。
- 按[日常更新速查](deploy/quick-update.md)先预检镜像和数据库，再分阶段验证核心服务、切换两个 worker，最后单独确认并切换 cron。常规更新保持外层反代不变。按[发布验收说明](deploy/release-validation.md)检查路由、下载、容器健康、重启次数、错误日志和前后端版本。启用旧资料域名时一并验证跳转。
