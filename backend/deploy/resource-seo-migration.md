# 资料页 SEO 与 resour.nwu.icu 迁移

主站使用 `/disk` 展示资料。Django 生成页面标题、canonical、面包屑和目录链接，gateway 将资料页、`/robots.txt` 和 `/sitemap.xml` 转交后端。浏览器和爬虫使用相同的权限规则。站点地图只收录可匿名访问的资料。

自建站点使用 `FRONTEND_URL` 或 `SITE_ORIGIN` 配置规范地址。下文的旧域名、学院别名和跳转目标用于兼容 NWU.ICU 的历史链接。没有这些链接的站点可跳过旧域名配置。

## 前后端交付顺序

按[发布手册](production-runbook.md)核对同一提交构建的两个镜像、迁移计划、备份和回退条件。

1. 部署支持 HTML 和 sitemap 的后端，再部署对应前端 gateway。
2. 前端构建在原有 hashed assets 外生成 `resource-entry.js` 和 `resource-entry.css`。它们引用同一份前端产物；gateway 对稳定入口使用 `no-cache`，hashed assets 保持长期缓存。
3. gateway 将 `/disk`、`/robots.txt`、`/sitemap.xml` 代理给 Django，保留真实状态码。后端容器不需要复制前端文件或运行 Node。
4. `pnpm dev` 也代理资料文档到配置的后端；开发入口由 Vite 提供，因此本地检查应将 `VITE_BACKEND_API_URL` 指向本地后端。
5. 新站验收通过后再切换旧域名。回退时前后端使用匹配版本，先恢复静态 gateway 路由，再回退后端。

## 旧域名切换

单端口版本通过 [frontend/nginx/snippets/legacy-resource-server.conf](../../frontend/nginx/snippets/legacy-resource-server.conf) 接收旧站请求。
服务器上的 [旧站 location 片段](resour-redirect.locations.conf) 只转发原始路径和 Host。
已有 OpenResty 直接改写到 `/api/resources/legacy-redirect/` 的方式仍然可用。
先发布并验收新 gateway 对旧域名的处理，再替换外层片段，回退时先恢复旧片段。
切换顺序见[生产手册](production-runbook.md#旧资料链接)。

切换前，选取有代表性的公开链接检查以下情况。

- 普通详情页路径是否与新资料路径一致；改名/移动的路径添加精确映射。
- `/d/`、`/p/` 等旧直链通过兼容文件接口读取，不能将 HTML 当成文件发给下载客户端。
- 根目录是否存在恰好名为 `api`、`d`、`p`、`assets`、`static` 的真实资料目录；如有，应调整保留路径规则。
- 旧查询参数是否存在必须迁移的语义；资料页面保留普通参数并去掉旧 sign/signature/token/access/password；文件目标只保留规范 path 与预览 inline 标记，新页 canonical 不带旧查询参数。

在旧域名 HTTP/HTTPS server 中合并片段：

1. 保留现有证书、续期配置及站长平台验证文件；ACME 和验证文件的 location 必须独立保留。
2. 替换原 `location /`，检查已有正则、`^~` location 和 server 级 return/rewrite，避免绕过跳转或把 HTTP 先跳到旧站 HTTPS。
3. 精确映射直接指向最终规范新地址，不能统一跳首页。
4. 备份配置，执行实际 OpenResty 的配置检查，通过后平滑重载；不重启数据库、修改数据卷或删除旧发布。
5. 保留旧域名的访问日志、DNS、有效证书和 301，至少一年，建议长期保留。

## 验收

- 示例旧链接：恰好一次 301，Location 为对应 `https://nwu.icu/disk/...`，最终 200。
- 根目录、带尾斜杠目录、HTTP、HTTPS、查询参数都检查。
- 中文、空格、括号、`#`、`%`、`&` 文件名往返一致，没有重复编码。
- 无 JavaScript 获取新资料页时仍能读到文件名、说明、目录链接；有 JavaScript 时目录浏览、搜索、刷新、下载、预览均正常。
- 删除文件为 404；存储离线或索引缺失返回 503；私有文件不出现在匿名文档、bootstrap 或 sitemap 中。
- sitemap 每页只包含规范资料页面 URL，XML 可解析；未修改资料不人为更新 lastmod。
- 全站访问时间线、课程、登录、资料、设置与错误页，标题只有一个 ` - NWU.ICU` 后缀；跨页面切换不会保留旧资料的 canonical/noindex。
- 在 `frontend/` 执行 `pnpm check`。后端按[测试说明](../../docs/testing.md)使用唯一隔离 Compose 项目，完整测试并检查 migrations 和 Django 配置。

上线后提交新 sitemap，使用搜索平台 URL 检查确认渲染内容，记录新旧站合计搜索点击量、收录变化及重定向错误。搜索平台提交和线上 OpenResty 切换需要在实际部署阶段完成。

## 历史链接兼容实现

- 学院别名集中在 `common/file/resource_legacy_aliases.json`，包含 11 个旧名称及“物理学学院”旧拼写。随版本发布，进程启动时读取一次；修改后重新发布，不依赖数据库或后台动态配置。
- `resource_legacy.py` 仅匹配 `【3】学院课程` 下的完整学院目录段，保留其后文件路径。部分旧客户端会在同一地址中混用原始中文和百分号编码。Django 先从 WSGI 请求头还原 UTF-8，再对路径进行一次百分号解码，保留文件名中的字面 `%23`。
- gateway 在旧域名的独立 server 中将 `$request_uri` 写入覆盖后的 `X-Legacy-URI`，内部代理到 `/api/resources/legacy-redirect/`。后端合并 `/local` 前缀处理、学院改名、尾斜杠规范化，只返回一次 301，目标固定为 `https://nwu.icu`。
- `/d/[local/]…` 和 `/p/[local/]…` 直接 301 到稳定的 `/api/resources/file/legacy/?path=…`，预览增加 `inline=1`。该接口复用文件接口的 ACL、真实文件解析、Range、HEAD、安全预览类型与下载统计；每次读取调用新站相同的限额/验证码授权逻辑。不会把临时签名放进永久重定向。
- 达到限额返回 429，需在新站资料页完成验证再下载；需要登录的文件仍需新站登录。旧站的 Cookie、签名不会作为授权依据。缺失文件返回 404，README 与隐藏文件不暴露，旧 `/api`、`/assets`、`/static` 返回 410。
- 兼容接口的成功与错误响应都禁止共享缓存。保留旧资料域名的 DNS、证书和验证入口，移除重复的 rewrite 规则。若旧文件服务仍在运行，确认它无法绕过主站权限直接对外提供文件。

## 回退

若新 gateway 暂时无法处理旧域名，先恢复原代理规则并验证目录、预览和下载，再按[回滚说明](production-runbook.md#12-回滚边界)切换应用。保留资料目录、数据库和备份。
