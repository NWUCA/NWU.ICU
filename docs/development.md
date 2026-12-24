# 本地开发

1. 在仓库根目录按[隐私检查说明](privacy-check.md)安装提交钩子。
2. 如果当前 Docker 引擎上已有开发栈或数据卷，启动前先[核对旧开发数据](#复用旧开发数据)。新环境直接在 `backend/` 按[后端开发环境说明](../backend/deploy/README.md#开发环境)配置环境文件和挂载，用 Docker Compose 启动后端。
3. 在 `frontend/` 按[前端说明](../frontend/README.md#本地开发)配置 API 地址，执行 `pnpm install --frozen-lockfile` 和 `pnpm dev`。
4. 前后端改动可以一起提交到同一个 PR。提交前按[测试说明](testing.md)完成检查。

开发栈使用官方 PostgreSQL 17 和一个 Rust 容器。`web` 的 `/nwuicu serve` 共用连接池运行 API、投稿、通知和定时任务。开发端口默认是 `127.0.0.1:18000`，前端的 `VITE_BACKEND_API_URL` 应与其对应。代码结构、数据兼容边界和独立命令见 [Rust 服务说明](../backend/README.md)。

## 复用旧开发数据

**已有数据库在切换代码前先备份并核对镜像。** 如果原卷由 `abcfy2/zhparser:17` 初始化，先在对应环境文件中显式设置 `POSTGRES_IMAGE=abcfy2/zhparser:17`。如原来固定了摘要，继续使用原摘要。首次运行会添加会话、权限和搜索索引等表结构。先在副本中测试并核对数据，切换前停止原应用的后台任务，避免重复调度。

原地升级只会移动 Git 跟踪的文件。旧的 `.env`、`.env.windows` 和上传数据仍留在原目录。新检出也可能连接到同一个 Docker 引擎上的旧开发栈。项目名默认仍为 `nwuicu`，数据库卷可以沿用，但相对挂载路径现在从 `backend/` 解析。直接启动可能让旧数据库指向空目录。

1. 启动前，在原 Docker 引擎上通过 `docker compose ps -a` 和 `docker inspect` 核对项目名、数据库卷、开发端口和原容器的挂载来源。保留现有卷和文件，避免从新旧两个检出同时管理同一项目。
2. 将原配置复制到新检出的 `backend/.env`，Windows 启动脚本优先使用 `backend/.env.windows`。保留原数据库凭据和项目名。将下表中的变量逐项填为 Docker 主机可见的**原目录绝对路径**，不要直接沿用旧的相对值。WSL 和 Windows 使用各自的路径格式。

   | 变量 | 对照原容器挂载目标 |
   | --- | --- |
   | `MEDIA_STORAGE_HOST_PATH` | `/app/media`（头像、投稿原件） |
   | `RESOURCE_INDEX_HOST_PATH` | `/app/data`（资料索引） |
   | `RESOURCE_STORAGE_HOST_PATH` | `/resource-storage`（已发布资料） |

3. 如需迁移文件，先备份数据库和文件，暂停写入并确认后台任务已排空。复制到独立目录，保留隐藏文件、权限和原件，核对内容及读写权限后再更新路径。不要删除旧文件、卷或重建数据库。
4. 在 `backend/` 用相同的环境文件和项目参数运行 `docker compose config`，私下核对实际挂载与数据库卷。输出含敏感配置，不要公开。确认无误后启动并检查旧头像、投稿附件、资料搜索和下载。

在 `backend/` 运行 `scripts/start-windows.ps1` 时，脚本会检查仓库根目录的旧配置和存储，并比对当前 Docker 引擎上同一 Compose 项目的 `web` 挂载，包括已停止的容器。即使是全新检出，只要挂载不同，或已有数据库卷却找不到可供核对的 `web` 容器，脚本也会在写入本地配置和启动服务前停止。先按上表核实路径和凭据。确认已完成迁移或核实了其他挂载来源后，才可传入 `-ConfirmMigratedStorage`。在 WSL 直接运行 Compose 时需手动核对。

默认头像模板随后端镜像提供。复用旧媒体目录时，`/nwuicu init` 优先读取 `media/default_file/` 里的自定义模板，缺少模板时使用内置图片。普通启动保留已有记录。原先由 Git 跟踪的默认头像文件若随迁移移走，只有在系统头像记录、原存储路径和文件哈希均匹配时才自动补回。其他缺失的上传文件需从原存储或备份恢复。
