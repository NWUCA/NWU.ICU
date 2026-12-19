# 测试

## 仓库检查

在仓库根目录使用 Python 3.11 运行以下检查。最后一项需要 PowerShell 7。

```sh
python -B scripts/check_privacy.py --all
python -B scripts/check_privacy_test.py
python -B scripts/verify_gateway_test.py
python -B scripts/test_start_windows.py -v
```

隐私检查读取 Git 索引，测试会验证旧目录和新目录里的本地数据及嵌套 ZIP 即使强制暂存也会被拦截。网关测试模拟按摘要拉取镜像、核对标签和检查首页引用的脚本。Windows 启动测试在临时目录中模拟 Docker，覆盖原地升级、不同检出共用数据库、残留数据库卷和检查失败时保留原配置。这两组模拟测试都不会启动容器。

代码风格检查使用根目录的 [.pre-commit-config.yaml](../.pre-commit-config.yaml)。使用本地 pre-commit 时也选用 Python 3.11，避免旧版 flake8 在更高版本的 Python 下无法启动。

## 前端

在 `frontend/` 运行 `pnpm check`。首次使用或锁文件变更后先运行 `pnpm install --frozen-lockfile`。检查包括类型检查、ESLint、开发代理配置测试、Vitest 和生产构建。

前端 CI 还会验证网关启动时的站点配置和下载访问记录。要在本地复现，先完成前端构建，再在有 Docker 的 Linux 或 WSL 中进入 `frontend/` 执行。

```bash
python3 scripts/test_gateway_bootstrap.py
python3 scripts/test_download_observation.py
python3 scripts/zip-transfer/gateway_integration.py
python3 scripts/browser-resume/run.py
```

后两项也是[手动发布](../.github/workflows/release.yml)前的联调检查。ZIP 测试默认从同一仓库的 `backend/deploy/zip-transfer/` 构建服务。浏览器测试还需 Node.js 和 Chromium，使用独立数据库和合成附件，详见[断点续传说明](../frontend/scripts/browser-resume/README.md)。

网关联调会在普通文件和 ZIP 传输中途暂停新下载，检查在途响应能否传完、连接未结束时切换检查能否按时退出，以及恢复后的 Range 请求。后端的发布脚本测试另用模拟 Docker 命令检查切换顺序、同一 ID 的网关重启、暂停目录丢失、替换和失败清理。

## 后端

后端应用要求 Python 3.11.5 或更高的 3.x 版本。使用下方 Docker 流程时，镜像会提供所需的 Python 环境。

在有 Docker Engine、Compose、Bash 和 `ss` 的 Linux 或 WSL 环境中，从 `backend/` 执行。

```bash
bash scripts/test.sh
```

脚本在同一个临时容器中依次运行 Django 系统检查、缺失迁移检查和 `pytest -q -rs`。可在命令后追加 pytest 参数，例如 `bash scripts/test.sh test_project/test_assessment`。发布前运行不带参数的完整检查。

默认头像迁移可单独运行 `bash scripts/test.sh test_project/test_common/test_create_init_avatar.py`。用例使用临时媒体目录，检查空目录初始化、自定义模板、重复启动和缺失文件恢复。

### 拼音实现

测试容器默认使用 `PINYIN_BACKEND=rust`，扩展缺失时测试会失败。修改拼音逻辑或升级词典时，在同一终端依次验证两种实现。

```bash
PINYIN_BACKEND=rust bash scripts/test.sh --deploy-checks
PINYIN_BACKEND=python bash scripts/test.sh --deploy-checks
```

[拼音测试](../backend/test_project/test_assessment/test_pinyin.py)逐条对比 pypinyin 的单字与词组，检查混合文本高亮、按需加载、自动回退、资料排序和新建及编辑后的搜索结果。调整 pypinyin 版本时需一并检查 [生成脚本](../backend/native/pinyin/make_tables.py) 的版本校验和 Rust 分词规则。CI 从 Docker 的 `pinyin-extension` 阶段导出同一扩展，强制使用 Rust 跑全套测试，再使用 Python 跑拼音专项测试。

### 隔离与退出

- 首次 `docker compose ps --all` 会检查 Docker Engine 是否可连接。连接失败时脚本直接退出。测试结束后再次执行，比较开发栈容器名称、ID、状态和健康情况。
- 使用原开发环境执行。若启动时另传了 `-p`、`-f` 或 `--env-file`，用对应的 `COMPOSE_PROJECT_NAME`、`COMPOSE_FILE` 或 `COMPOSE_ENV_FILES` 指定原配置。不要在已加载生产变量的终端运行。
- 测试库使用回环端口 `55432`，端口被占用时等待原任务结束。每次生成独立的 `nwuicu-test-<UUID>` 项目。测试命令固定传入 `--env-file .env.test` 和两份 Compose 文件，避免数据库和测试容器使用不同凭据。凭据异常时检查环境后重跑，保留旧卷。
- pytest 将上传文件写入本次测试的临时目录，保留 Django 的文件权限检查，避免向开发环境的媒体目录写入测试图片。
- 正常退出、测试失败或按 Ctrl+C 时，脚本只停止本次测试项目的 `db`，保留数据卷并复查开发栈。测试失败、清理失败或开发栈变化都会返回非零状态。无需执行 `docker compose down`。

### 如何判断结果

系统检查应无问题，迁移检查应报告 `No changes detected`，pytest 应无失败或错误。`settings.test` 清空 Telegram 凭据，`conftest.py` 模拟通知发送。

查看 `SKIPPED` 的原因。常规容器以普通用户运行且不带 Docker CLI，[首次安装测试](../backend/deploy/tests/test_first_install_guard.py)中的 root 用例和[镜像部署配置测试](../backend/deploy/tests/test_registry_compose.py)可能跳过。其他跳过项需单独核对。

### 部署专项检查

改动部署流程时，可直接运行下面的命令。它先执行完整常规检查，再用两个临时容器补测上述用例。已经跑过完整检查时，可在末尾追加 `deploy/tests` 缩小常规检查范围。

```bash
bash scripts/test.sh --deploy-checks
```

常规检查里的 `deploy/tests` 使用临时目录、合成日志和模拟容器，验证回环入口、资料试读、备份范围、中断后恢复、分阶段回滚、队列、站点摘要及下载中断识别。[队列集成测试](../backend/test_project/test_common/test_release_queue_probe.py)在隔离数据库执行与发布验收相同的 ORM 查询。缩小检查时用 `bash scripts/test.sh --deploy-checks deploy/tests test_project/test_common/test_release_queue_probe.py` 覆盖两部分。

仅在本地可信代码和 Linux Docker 环境中使用。两个补测容器都只读挂载源码，首个容器以 root 运行使用模拟命令的安装保护用例，第二个以普通用户只读挂载本机 Docker CLI 和 Compose 插件，执行配置解析。无需挂载 Docker 套接字。确认常规检查之后的两组补测均报告 `OK`，无额外跳过。

[后端 CI](../.github/workflows/ci.yml) 还对变更文件执行 pre-commit，并单独测试和编译 Linux ZIP 传输服务。

### 中断与恢复

如果终端被强制关闭导致清理未执行，核对脚本打印的测试项目名，确认测试已结束后再手动停止该项目的数据库。

```bash
read -r -p '本次测试项目全名 ' project
[[ "$project" =~ ^nwuicu-test-[0-9a-f-]{36}$ ]] &&
  ENV_FILE=.env.test docker compose --env-file .env.test -p "$project" \
    -f docker-compose.yaml -f docker-compose.test.yaml stop db
```

如果误影响了原本运行的开发数据库，先核对原开发项目名、配置和数据卷，使用原开发参数恢复。以下适用于默认开发栈。若环境和 `.env` 均未配置资料目录，先执行 `export RESOURCE_STORAGE_HOST_PATH="$PWD/resource-storage"`。原本已停止的开发栈保持停止。在全新检出目录执行测试时，缺少本地 `.env` 则仅在只读状态查询中使用测试模板的默认值。

```bash
(
  set -eu
  docker compose up -d --wait --wait-timeout 90 db
  docker compose ps --all
  address=$(docker compose port web 8000)
  status=$(curl -sS -o /dev/null -w '%{http_code}' "http://$address/api/user/csrf/")
  printf 'HTTP %s\n' "$status"
  test "$status" = 200
)
```

确认数据库为 `healthy`，原先运行的 `web`、`cron`、`resource-worker`、`archive-worker` 均恢复运行，CSRF 接口返回 HTTP 200。若某个进程仍反复重启，先查看该服务日志，按需单独重启该服务并复查。
