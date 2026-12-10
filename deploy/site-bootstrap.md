# SPA 首屏的公开配置

站点名、导航链接等浏览器可见字段由 `common/site_config.py` 的 `public_site_config()` 统一选择。Django 的 JSON 接口、SSR 资料页和 SPA 首屏使用同一个白名单。SSI 片段通过 Django 的 `json_script` 序列化，即使站点名包含 HTML，也只能作为 JSON 数据读取。

## 发布与更改

按照生产发布手册，在目标发布使用目标环境执行 `python manage.py publish_site_bootstrap`。命令将 HTML 原子写入 `STATIC_ROOT/.site-bootstrap/<SHA-256>.html`，并在标准输出返回摘要。两次生成相同的字节会得到相同的摘要。新配置生成独立文件，准备发布期间，运行中的 gateway 继续使用自己的配置。

将本次摘要通过 gateway 的 `SITE_BOOTSTRAP_SHA256` 环境变量传入。镜像启动时从现有只读静态挂载复制对应文件，校验 SHA-256 后才让 Nginx 读取。文件只在启动时加载。在同一版本变更环境配置时，也要重新生成、保存新的发布摘要并用新环境重新创建受影响的 web 和 gateway。回滚时使用回滚目标对应的后端配置和摘要。旧 gateway 会继续通过原来的接口读取，不需要预先发布片段。

## 验证与回退

- 用发布环境中的 gateway 检查 `/run/nwuicu-site-bootstrap/fragment.html` 的 SHA-256 与本次记录一致。浏览器访问首页和管理页时均应收到一个 `id="site-config-bootstrap"` 的 JSON 节点，页面保持 `Cache-Control: no-store`。
- 片段不存在、摘要不匹配或未设置时，gateway 会保留原有行为。SSI 通过 Django 的 `/api/site-config/bootstrap/` 取公开配置，该请求不携带用户凭据并有两秒超时。若后端也不可用，页面继续输出，浏览器保留从 `/api/site-config/` 重试的能力。
- 共享静态目录中的历史片段不能通过 gateway 的 `/static/.site-bootstrap/` 访问。运行中的 gateway 已经持有独立的只读内容，发布时无需覆盖旧发布正在使用的文件。
