# NWU.ICU 前端

NWU.ICU 面向西北大学师生，提供课程评价、资料下载与投稿、留言板和站内消息。

[访问网站](https://nwu.icu/) · [项目首页](../README.md)

## 使用

- 在“课程评价”中搜索课程或教师，查看评价并参与讨论。
- 在“资料下载”中浏览目录、搜索文件，打开文件详情后预览或下载。需要多个文件时，点击“批量下载”，选择文件后打包下载。
- 进入“分享资料”，选择目标目录并提交文件，等待管理员审核。支持匿名投稿和登录投稿，投稿页面可查看进度。
- 在留言板交流或反馈问题，在公告栏查看通知，在“消息”中查看私信和互动提醒。

资料默认允许游客浏览和下载，部分目录有访问限制。需要账号的操作会提示登录。管理员通过 `/manage` 进入管理页面，并完成 Passkey 验证。

## 本地开发

从仓库根目录进入 `frontend/`，使用 Node.js 22 和 pnpm 9。`pnpm dev` 默认将 API、资料页、robots.txt 和 sitemap.xml 代理到 `http://127.0.0.1:18000`。需要其他开发地址时，将 [.env.example](.env.example) 复制为 `.env.local` 并设置 `VITE_BACKEND_API_URL`。后端启动步骤见[开发环境](../backend/deploy/README.md#开发环境)。

```sh
pnpm install --frozen-lockfile
pnpm dev
```

`pnpm check` 依次执行类型检查、ESLint、Vitest 和生产构建。网关启动、下载、浏览器打包和断点续传的测试步骤见[测试说明](../docs/testing.md)。

## 构建与部署

生产构建将脱敏的异常和性能样本发往本站，离线补报、后台查看和验证方式见[前端监控](docs/performance.md)。

[首次安装](../backend/deploy/first-install.md) · [日常更新](../backend/deploy/quick-update.md) · [镜像发布](../backend/deploy/registry-images.md)

前端 Docker 镜像以本目录为构建上下文，内含 Nginx gateway。gateway 提供页面和同源 `/api/`，按后端授权从只读挂载发送资料。批量下载时，浏览器从 `/api/resources/archives/config/` 获取数量和大小上限，逐个申请文件授权并在本地生成 ZIP。宿主机 Nginx 或 OpenResty 负责 HTTPS，代理至 gateway 回环端口。外层代理接入见[站点代理](../backend/deploy/production-runbook.md#站点代理)。

前后端从同一提交构建，保留两个版本参数以兼容现有校验。开发环境默认读取仓库 HEAD。站点名称、域名、仓库链接及统计等由后端[站点配置](../backend/deploy/site-bootstrap.md)提供。两个仓库 URL 均指向本站使用的单仓，页脚显示一个版本链接。

提交改动前请安装[隐私检查](../docs/privacy-check.md)。
