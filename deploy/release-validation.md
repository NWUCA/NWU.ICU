# 发布验收与观察

在目标发布的后端目录执行。沿用[发布手册](production-runbook.md#6-加载镜像和运行配置)的 `dc` 函数、`ENV_FILE`、`BACKEND_PORT`、`GATEWAY_PORT` 和前后端提交号。使用预构建镜像时加载 `release-images.env`，本地构建则将 `BACKEND_IMAGE` 和 `GATEWAY_IMAGE` 设为实际的镜像标签。

```bash
set -euo pipefail
export SITE_HOST="$(python3 -c 'import os, urllib.parse; print(urllib.parse.urlparse(os.environ["FRONTEND_URL"]).hostname or "")')"
test -n "$SITE_HOST"
```

## HTTP 与实际静态资源

如使用独立 API 域名，将 `API_URL` 设为其 HTTPS 源地址。核心切换后、后台切换后各执行一次：

```bash
python3 deploy/verify-release-http.py --site "$FRONTEND_URL" --api "${API_URL:-$FRONTEND_URL}"
```

脚本只读访问主站和指定的 API 入口，检查各自的 CSRF 接口。首页、主要 HTML 路由、同源 CSRF 和学院接口须为 200，`/media/` 须为 404。
校验 JSON 结构、CSRF token 和学院列表，读取首页引用的实际 JS/CSS 并检查状态、类型和非空内容。
主站 3xx、以 HTML 代替 JS/CSS、返回错误 JSON 都会失败。

启用旧资料域名时，另按[资料下载验收](#资料下载验收)核对跳转与实际文件。
在浏览器中另行打开登录、课程详情、`/manage` 和资料浏览页面，检查渲染、控制台及网络请求。投稿和管理员操作使用专用的测试账号和数据。

维护期间公网必须保持 503，先绕过外层入口验证本机应用：

```bash
python3 deploy/verify-release-http.py \
  --site "http://127.0.0.1:$GATEWAY_PORT" --api "http://127.0.0.1:$BACKEND_PORT" --host "$SITE_HOST"
```

该命令只访问回环端口。后台恢复检查通过后解除维护，再执行公网检查。

### 公网 HSTS

如启用独立 API 站点，对该域名也检查 CSRF、管理入口和 HSTS。检查使用 GET，保留重复响应头并停在首个响应，
以便分别验证 HTTPS 的单个策略值、HTTP 跳转以及入口直接返回的 404。

```bash
python3 - <<'PY'
import os
from http.client import HTTPConnection, HTTPSConnection

site_host = os.environ["SITE_HOST"]

def check(host, path, tls, status):
    conn = (HTTPSConnection if tls else HTTPConnection)(host, timeout=15)
    try:
        conn.request("GET", path)
        res = conn.getresponse()
        values = res.headers.get_all("Strict-Transport-Security", [])
        expected = ["max-age=31536000"] if tls else []
        if res.status != status or values != expected:
            raise SystemExit(f"{host} {path} TLS={tls}: HTTP {res.status}, HSTS={values}")
    finally:
        conn.close()

check(site_host, "/api/user/csrf/", True, 200)
check(site_host, "/admin/", True, 404)
check(site_host, "/api/user/csrf/", False, 301)
check(site_host, "/admin/", False, 404)
for path, status in (("/", 200), ("/disk", 200), ("/assets/nwuicu-hsts-check-missing.css", 404)):
    check(site_host, path, True, status)
print("HSTS checks passed")
PY
```

### 公网管理入口

从公网检查主站和已启用的独立 API 站点的 HTTP 和 HTTPS。以下路径应直接返回 404，包含不带末尾斜杠的 `/admin` 和登录页。

```bash
for scheme in http https; do
  for path in /admin /admin/ /admin/login/; do
    url="$scheme://$SITE_HOST$path"
    code=$(curl -sS --max-time 10 -o /dev/null -w '%{http_code}' "$url")
    printf '%s %s\n' "$code" "$url"
    test "$code" = 404 || exit 1
  done
done
```

浏览器打开 `$FRONTEND_URL/manage`，页面文档和管理页面的 JS 应返回 200。未登录时，
`/api/management/session/` 应返回带 `detail` 的 JSON 404，页面显示“页面不存在”。
使用已绑定 Passkey 的 staff 测试账号登录并完成验证后，应能打开该账号有权限的管理页签。

## 六个服务、固定镜像与重启基线

切换前记录 PostgreSQL 和已启用的 Umami 的容器 ID、启动时间和重启次数，切换后确认未变化。
对本次六个应用服务执行以下断言（备用构建的两个 IMAGE 变量须设成 override 中的标签）：

```bash
export BACKEND_IMAGE GATEWAY_IMAGE BACKEND_PORT GATEWAY_PORT
mapfile -t ids < <(dc ps -q web gateway resource-worker cron archive-worker zip-transfer)
test "${#ids[@]}" -eq 6
docker inspect "${ids[@]}" | python3 -c '
import json, os, sys
containers = json.load(sys.stdin)
assert len(containers) == 6
for c in containers:
    service = c["Config"]["Labels"]["com.docker.compose.service"]
    ports = c["HostConfig"]["PortBindings"] or {}
    expected_ports = {}
    if service == "gateway":
        expected_ports = {"80/tcp": [{"HostIp": "127.0.0.1", "HostPort": os.environ["GATEWAY_PORT"]}]}
    if service == "web":
        expected_ports = {"8000/tcp": [{"HostIp": "127.0.0.1", "HostPort": os.environ["BACKEND_PORT"]}]}
    assert ports == expected_ports, service + ": unexpected host port"
    expected = os.environ["GATEWAY_IMAGE" if service == "gateway" else "BACKEND_IMAGE"]
    assert c["Config"]["Image"] == expected, service + ": wrong image"
    assert c["State"]["Running"], service + ": not running"
    assert not c["State"].get("OOMKilled"), service + ": OOM"
    if service in ("web", "gateway", "zip-transfer"):
        assert c["State"]["Health"]["Status"] == "healthy", service
    print(service, c["Id"], "restarts=" + str(c["RestartCount"]))
'
dc exec -T gateway sh -lc \
  "grep -R -q '$FRONTEND_COMMIT' /usr/share/nginx/html/assets && \
   grep -R -q '$BACKEND_COMMIT' /usr/share/nginx/html/assets"
```

新建容器重启数应为零；未重建服务可以有历史计数，但观察期不能增加，容器 ID 不能意外变化。
后台没有 healthcheck，不能用 `running` 代替下面的队列验证。

## 后台任务

切换前、切换后和观察结束均保存以下只读统计，不输出用户内容或通知载荷：

```bash
dc exec -T web python manage.py shell <<'PY'
from django.db.models import Count
from common.file.models import ResourcePublishJob, ResourceNotificationOutbox
from common.archive_models import ResourceArchive, ResourceArchiveNotice
for model in (ResourcePublishJob, ResourceNotificationOutbox, ResourceArchive):
    print(model.__name__, list(model.objects.values('status').annotate(count=Count('pk')).order_by('status')))
print('pending_archive_notices', ResourceArchiveNotice.objects.count())
PY
```

维护中 web 已停止时，用 Runbook 的 `old_dc run --rm --no-deps -T web python manage.py shell`
执行同一段查询；恢复后使用新发布的 `dc exec`。不得用会消费任务或修改状态的命令代替查询。

- 停写前检查发布/通知的 `processing`、归档的 `running/cancelling`，以及所有可执行待处理队列。
  还需检查 cron/cleaner 子任务和正在访问文件的进程；这些活动不能只靠上述状态计数推断。
- 可执行任务须有进展，失败/重试不能异常增加；延迟重试要核对 `available_at`，不能要求其立即清零。
  通知外发仍遵循既有授权，不为验收临时制造通知。队列为空时只能确认空闲与进程状态，
  不宣称已完成消费测试；需要端到端证明时使用已批准的测试任务。
- 当前 worker 没有暂停领取或优雅排空接口；统计与停止之间也非原子操作。入口阻断、上游生产者
  停止后，再排空、停止并复查。排空超时则停止发布并按预先确认的中止/恢复方案处理。
  不强杀任务、删除队列或清理卷来让检查通过。

## 下载与持续观察

### 空闲内存与混合负载

比较同一台机器在更新前后相近流量下的数据。记录主机的 `MemAvailable`、`vmstat 1` 的换入换出和 `/proc/pressure/memory`，同时记录 web、投稿 worker、归档 worker 和 ZIP 传输服务的匿名内存与 Swap。文件缓存和进程匿名内存要分开，旧 cleaner 的容器上限也不等于节省量。

投稿队列空闲超过 15 秒后，确认 Django 子进程退出；连续作业期间应复用同一子进程。用隔离测试环境测第一项投稿从入队到领取的时间、两条慢 ZIP 下载时普通 API 的 p95 延迟、第三条 ZIP 的 429 和客户端下载断开后的恢复。生产观察使用已有流量。单次内存采样或单个 200 响应不能用于推算高峰容量。

### 下载记录与轮转

内外层下载位置使用 JSON 访问日志，默认输出到各自容器的标准输出。两层都安装[下载网关配置](production-runbook.md#站点代理)后再核对。外层变更按首次配置或专项变更执行，先备份涉及的站点配置，检查 `openresty -t` 后再受控重载。日常应用发布仍保持 OpenResty 不变。回滚外层配置时一并恢复站点模板和 `http` 级 include。

在授权的测试下载后只查看脱敏记录。若代理以容器运行，将 `PROXY_CONTAINER` 设为实际容器名或 ID。宿主机代理使用对应的访问日志。以下示例不读取错误流。

```bash
docker logs --since 5m "$PROXY_CONTAINER" 2>/dev/null | grep '^{"event":"resource_download"' | tail -5
docker logs --since 5m "$(dc ps -q gateway)" 2>/dev/null | grep '^{"event":"resource_download"' | tail -5
```

- 外层记录的 `layer=edge` 表示已向客户端发送的数据。内层记录 `layer=gateway` 用于定位差异。内层为每条请求生成独立的 `request_id`，外层从上游响应取得相同标识，并在公网响应中去掉两个内部观测头。外层直接拒绝请求或未收到响应头时使用自己的标识，可能没有配对记录。不要把两层字节数相加。
- 用 `mode` 区分预览、附件与 ZIP。观察 206 时，将 `body_bytes_sent` 与**该段**的 `content_length` 对照，并检查 `response_range` 的起止与文件总长。HEAD 不传正文，响应缺少声明长度、分块编码或版本不确定时，不推断文件完整。两层下载代理关闭动态 gzip。`completion=OK` 是 Nginx 的请求完成标记，不能证明用户保存成功。
- 短期 `trace` 与授权分离。由浏览器点击或 ZIP 领取记录产生的关联标识才适合做跨段观察。合并同一文件版本的区间时去除重叠部分。缺少可靠标识的旧链接、超出关联时间窗口的后续请求和无法确认版本的响应均保留为未知。
- 下载位置的结构化访问日志替代该位置的通用访问日志，不记录 URL、路径、票据、原始请求头、IP、UA 或 Referer。Gunicorn 默认脱敏下载访问记录。Nginx 的原生 `error_log` 仍可能含有请求信息，预期限流消息使用 info 级别；不要为日常观察开启 info/debug 或导出原始错误日志。
- gateway 的 Docker 日志采用 `json-file` 轮转（10 MiB × 3）。外层日志轮转由代理所在环境管理。启用前用 `docker inspect --format '{{json .HostConfig.LogConfig}}' "$PROXY_CONTAINER"` 检查已有容量上限，若无上限，单独安排变更配置轮转。只统计近期样本，避免在根盘落一份长期全量副本。

对于同时承载多个站点、容器标准输出未配置轮转的代理容器，可将两个下载 location 的 `access_log` 指向同一个专用 JSONL 文件。文件放在站点可访问目录之外，权限设为 `0600`，只替换日志目的地，保留 `nwu_download` 格式。安装并验证只针对该文件的轮转规则后再启用下载日志。发布记录须列出宿主机文件位置、轮转频率和保留数量。此时从该文件读取外层记录，gateway 继续使用容器日志。

需要统计下载是否发全时，可在后端发布目录运行下面的只读命令。筛选外层日志可以避免把同一响应统计两遍。

```bash
docker logs --since 6h "$PROXY_CONTAINER" 2>/dev/null | python3 deploy/download_report.py
```

`whole_response` 表示单个响应按声明长度发全。`complete_segment` 只表示一段发全。对于带点击标识的附件、预览或同一领取记录的 ZIP，脚本按版本与总长合并区间。连接中断时只计该响应实际发出的前缀，再与后续 206 的范围核对。覆盖从首字节到末字节才计入 `full_byte_coverage_*`。这仍然不能证明浏览器已保存文件。授权前的 429 可以计数，但不能凭时间猜测它和某个后续成功请求属于同一个人。

关联标识每 6 小时更换，跨窗口时留为未知。旧链接没有点击标识时，`trace` 以 0 开头，只能帮助对照同一浏览器、文件版本和用途在窗口内的多次请求，不参与跨段完整判断。脚本不启动常驻进程；超过 `--max-groups`（默认 8192）或单组 256 个不连续区间时，会报告未能汇总的记录。可在运维工作站缩短时间窗分批核查。

### 资料下载验收

使用已知内容且超过 1024 字节的小型测试资料。维护期间通过 `127.0.0.1:$GATEWAY_PORT` 验证本机 gateway，传入目标域名的 `Host` 和 `X-Forwarded-Proto: https`。公网恢复后复验主站和独立 API 入口。启用旧资料兼容时同时检查三个旧域名。

| 项目 | 通过条件 |
| --- | --- |
| 旧地址（可选） | 三个旧站的 HTTP、HTTPS 地址均一次 301 到主站。目录和资料页最终返回 200，`/d/[local/]` 与 `/p/[local/]` 最终到 `/api/resources/file/legacy/`，后者含 `inline=1`。核对目标文件、权限和下面的断点续传条件。 |
| 断点续传 | 普通文件与旧版下载 URL 的 `Range: bytes=0-1023` GET 均返回 206 和 `Content-Range: bytes 0-1023/<总长度>`。响应体恰好 1024 字节，SHA-256 与源文件前 1024 字节一致。携带当前 ETag 的 `If-Range` 可续传，过期 ETag 返回完整样本及 200，越界 Range 返回 416。 |
| 权限和预览 | 公共样本可下载。仅登录可见的样本对匿名请求返回 401 或 403，普通用户能读取。仅资料管理员可见的样本对普通用户返回 404，有权限的账号能读取。外部请求 gateway 的 `/_protected/resources/` 下的文件返回 404。PDF 预览保留 `inline`，HTML 作为附件，文件响应带有 `private, no-store`。 |
| ZIP | 在各个下载入口使用有权访问的测试领取记录，确认现行和兼容 ZIP 路径的单段续传返回正确的 206 和字节。在隔离环境检查两种 URL 合计并发上限为 2、满额返回 429、名额在请求结束后释放，并确认清理任务保留活动下载直到文件锁释放。 |

测试下载可能计入业务统计。发布记录只保存状态码、长度、哈希和验收结果，不收录签名 URL、Cookie 或响应正文。

### 持续观察

在第一次 `up` 前记录并保存 `CUTOVER_STARTED_AT`（UTC）。全部后台服务启动且即时检查通过后，
每 30 秒执行 HTTP 检查，连续观察至少 900 秒，同时在起止点比较容器 ID/重启数与队列状态：

```bash
OBSERVE_END=$((SECONDS + 900))
while :; do
  date -u +%Y-%m-%dT%H:%M:%SZ
  python3 deploy/verify-release-http.py --site "$FRONTEND_URL" --api "${API_URL:-$FRONTEND_URL}"
  if (( SECONDS >= OBSERVE_END )); then break; fi
  sleep 30
done
dc logs --since "$CUTOVER_STARTED_AT" web gateway resource-worker cron archive-worker zip-transfer
```

观察期间出现非预期状态、OOM、重启增长、迁移错误或持续 5xx，判定未通过；保留现场，
按 Runbook 的兼容性分类处理，不自动恢复数据库。人工检查日志时避免外传个人数据和密钥。
在仓库外的私有运维记录中保存版本、迁移、备份位置和验收结果，避免附带 Cookie、签名链接或原始日志。
