# SPA 首屏的公开配置

`src/config.rs` 的 `site_config()` 只选取站点名、导航等公开字段。JSON 接口、资料页和 SPA 首屏共用这些数据。`bootstrap_html()` 转义 HTML 特殊字符，配置写入 `type="application/json"` 的脚本节点。

## 发布与更改

在[生产发布手册](production-runbook.md#8-迁移和核心启动)的静态配置阶段执行 `bash deploy/prepare-site-bootstrap`，再用 `source ../site-bootstrap.env` 加载摘要。脚本用目标镜像运行 `/nwuicu publish-site-bootstrap`，将 HTML 原子写入 `/app/staticfiles/.site-bootstrap/<SHA-256>.html`，并把摘要保存到发布目录。同一份内容始终生成同一摘要。新配置生成独立文件，运行中的 gateway 继续使用原片段。

gateway 从 `SITE_BOOTSTRAP_SHA256` 获得目标摘要，在启动时从 `/srv/site-static/.site-bootstrap/` 只读挂载中复制对应文件，校验 SHA-256 后交给 Nginx。变更站点配置后重新生成摘要，用新环境重新创建 web 和 gateway。回退时恢复旧配置和旧摘要。

## 验证与回退

- 用发布环境中的 gateway 检查 `/run/nwuicu-site-bootstrap/fragment.html` 的 SHA-256 与本次记录一致。浏览器访问首页和管理页时均应收到一个 `id="site-config-bootstrap"` 的 JSON 节点，页面保持 `Cache-Control: no-store`。
- 片段不存在、摘要不匹配或未设置时，SSI 会通过 `/api/site-config/bootstrap/` 获取公开配置。该请求不携带用户凭据，超时为两秒。若后端也不可用，页面仍可输出，浏览器可从 `/api/site-config/` 重试。生产验收要求摘要和固定片段均有效。
- 共享静态目录中的历史片段不能通过 gateway 的 `/static/.site-bootstrap/` 访问。运行中的 gateway 已经持有独立的只读内容，发布时无需覆盖旧发布正在使用的文件。
