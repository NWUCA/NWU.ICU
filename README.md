# NWU.ICU

NWU.ICU 是面向西北大学师生的课程评价与资料分享网站。本仓库包含 Vue 前端、Django 后端、资料处理服务及部署配置。

[访问网站](https://nwu.icu/) · [前端](frontend/) · [后端](backend/) · [开发与测试](docs/testing.md)

## 功能与使用

- **课程评价**　按课程名、教师姓名或拼音搜索，查看评价、分享选课体验并参与讨论。
- **资料下载**　浏览目录或搜索文件，在线预览 PDF、图片和文本，也可以选择多个文件打包下载。
- **资料投稿**　登录后进入“分享资料”，选择目录并上传文件。投稿页面可查看审核进度，审核结果会通过站内信和邮件通知。
- **留言与公告**　在留言板交流、反馈问题，在公告栏查看站点通知。
- **站内消息**　查看私信、回复、收到的赞和系统通知。

游客可以浏览和下载公开资料，部分目录需要登录或管理员权限。管理员可审核投稿、管理资料和公告、设置目录权限并查看下载统计。

## 本地开发

克隆一次即可同时修改前后端。前端的依赖和锁文件在 `frontend/`，Django、uv 锁文件和 Compose 在 `backend/`。两个目录各自保留独立的 Docker 构建上下文。

1. 在仓库根目录按[隐私检查说明](docs/privacy-check.md)安装提交钩子。
2. 已有开发环境时，先按[复用旧开发数据](#复用旧开发数据)核对挂载。新环境在 `backend/` 按[开发环境说明](backend/deploy/README.md#开发环境)配置本机环境文件和存储挂载，用 Docker Compose 启动后端。
3. 在 `frontend/` 按[前端说明](frontend/README.md)配置本地 API 地址，执行 `pnpm install --frozen-lockfile` 和 `pnpm dev`。

### 复用旧开发数据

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

默认头像模板随后端镜像提供。复用旧媒体目录时，`create_init_avatar` 优先读取 `media/default_file/` 里的自定义模板，缺少模板时使用内置图片。普通启动保留已有记录。原先由 Git 跟踪的默认头像文件若随迁移移走，只有在系统头像记录、原存储路径和文件哈希均匹配时才自动补回。其他缺失的上传文件需从原存储或备份恢复。

## 服务器部署

<a name="3-填写配置"></a>

[首次安装](backend/deploy/first-install.md) · [配置说明](backend/deploy/first-install.md#3-填写配置) · [更新与维护](backend/deploy/README.md)

前后端共用一个完整提交号。普通推送和 PR 执行 [CI](.github/workflows/ci.yml)。手动运行[镜像发布](.github/workflows/release.yml)后，按[发布说明](backend/deploy/registry-images.md)保存后端和 gateway 的配套镜像摘要。服务器切换需单独执行。

## 反馈与贡献

使用问题可以在站内留言板反馈，代码问题和改进建议可以提交 Issue 或 PR。

接口改动可在同一 PR 中提交前后端代码及对应测试。提交前按[测试说明](docs/testing.md)完成检查。
