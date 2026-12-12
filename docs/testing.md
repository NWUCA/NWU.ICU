# 测试

## 前端

在前端仓库根目录安装锁定的依赖并运行检查。

```sh
pnpm install --frozen-lockfile
pnpm check
```

检查包括类型检查、ESLint、Vitest 和生产构建。

## 后端

在提供 Docker Engine、Compose 和 Bash 的 Linux 或 WSL 环境中，从后端仓库根目录执行。测试数据库默认使用回环端口 `55432`。端口已被占用时先确认占用者，避免中断其他测试。

### 检查开发环境

先查看开发栈，保留运行状态供测试后核对。若开发栈使用了额外的配置文件或项目名，检查时也要使用原参数。

```bash
docker compose version
RESOURCE_STORAGE_HOST_PATH="${RESOURCE_STORAGE_HOST_PATH:-./resource-storage}" docker compose -f docker-compose.yaml ps
```

### 运行隔离测试

在独立的子 Shell 中执行以下命令。全局 `--env-file .env.test` 让 Compose 为 PostgreSQL 和 Django 使用相同的测试配置。每次生成独立项目名，隔离容器、网络和测试卷。不要在已载入生产或开发数据库变量的 Shell 中运行测试。

```bash
(
  set -eu
  project="nwuicu-test-$(date +%Y%m%d%H%M%S)-$$-$RANDOM"
  test_dc() {
    docker compose --env-file .env.test -p "$project" \
      -f docker-compose.yaml -f docker-compose.test.yaml "$@"
  }
  printf 'Test project %s\n' "$project"
  trap 'test_dc stop db' EXIT
  test_dc run --rm test
  test_dc run --rm test python manage.py makemigrations --check --dry-run
  test_dc run --rm test python manage.py check
)
```

Pytest 应全部通过，迁移检查应报告 `No changes detected`，Django 系统检查应无问题。
`settings.test` 清空 Telegram 凭据，`conftest.py` 模拟通知发送，测试无需真实通知账号。

退出时只停止本次测试项目的 `db`，保留测试卷。再次运行开发环境检查命令，对比测试前后的服务状态。

### 常见问题

- 数据库认证失败时，检查全局 `--env-file`、同一组 Compose 文件和项目名。若测试卷使用了旧凭据，重新生成唯一项目名，保留旧卷。
- 测试中断后如需手动停止测试数据库，使用输出的测试项目名和相同的 Compose 参数执行 `stop db`。禁止把测试覆盖文件用于开发项目。
- 如果测试误改了正在运行的开发数据库，先确认原项目名、配置和数据卷，再用原开发参数恢复 `db`。以下示例适用于默认开发配置。

```bash
docker compose -f docker-compose.yaml up -d db
docker compose -f docker-compose.yaml ps
curl -fsS -o /dev/null -w 'HTTP %{http_code}\n' http://127.0.0.1:8000/api/user/csrf/
```

确认数据库健康，原先运行的服务恢复，开发接口返回 HTTP 200。若资料发布进程在数据库恢复后仍因连接失败而重启，检查日志并按需执行 `docker compose -f docker-compose.yaml restart resource-worker`。
