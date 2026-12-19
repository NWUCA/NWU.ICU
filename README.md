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
2. 在 `backend/` 按[开发环境说明](backend/deploy/README.md#开发环境)配置本机环境文件和存储挂载，用 Docker Compose 启动后端。已有开发数据时先核对项目名、数据库卷及媒体和资料目录，默认开发项目仍为 `nwuicu`。
3. 在 `frontend/` 按[前端说明](frontend/README.md)配置本地 API 地址，执行 `pnpm install --frozen-lockfile` 和 `pnpm dev`。

## 服务器部署

<a name="3-填写配置"></a>

[首次安装](backend/deploy/first-install.md) · [配置说明](backend/deploy/first-install.md#3-填写配置) · [更新与维护](backend/deploy/README.md)

前后端共用一个完整提交号。普通推送和 PR 执行 [CI](.github/workflows/ci.yml)。手动运行[镜像发布](.github/workflows/release.yml)后，按[发布说明](backend/deploy/registry-images.md)保存后端和 gateway 的配套镜像摘要。服务器切换需单独执行。

## 反馈与贡献

使用问题可以在站内留言板反馈，代码问题和改进建议可以提交 Issue 或 PR。

接口改动可在同一 PR 中提交前后端代码及对应测试。提交前按[测试说明](docs/testing.md)完成检查。
