# 发布验收与观察

在目标发布的 `$RELEASE/backend` 目录执行。按[日常更新速查](quick-update.md)加载目标环境、镜像和提交号，用 `release_init` 建立本轮状态。验收工具只读查询业务数据，把容器与队列的阶段记录写到私有文件 `$RELEASE_STATE_DIR/verification.json`。下列命令已由速查按阶段调用。检查失败时停止切换，保留现场和原始基线。

```bash
set -euo pipefail
export SITE_HOST="$(python3 -c 'import os, urllib.parse; print(urllib.parse.urlparse(os.environ["FRONTEND_URL"]).hostname or "")')"
test -n "$SITE_HOST"
```

## HTTP 与实际静态资源

| 时机 | 命令 | 自动检查 |
| --- | --- | --- |
| 停写及替换服务前，旧 web 仍运行 | `python3 deploy/verify_release.py baseline` | 固定项目、发布目录和提交，记录数据库、旧服务和队列 |
| 核心切换后 | `python3 deploy/verify_release.py core` | web、gateway、zip-transfer，回环与公网完整 HTTP 检查 |
| 两个 worker 切换后，切换 cron 前 | `python3 deploy/verify_release.py workers` | 已通过验收的核心服务、两个 worker 和到期积压，无 HTTP 请求 |
| cron 切换后 | `python3 deploy/verify_release.py all` | 六个应用服务，回环与公网完整 HTTP 检查 |
| 即时验收通过后 | `python3 deploy/verify_release.py observe` | 持续观察至少 15 分钟，结束时再完整检查一次 |

完整检查会核对首页实际加载的 JS 包含本次完整提交号。`FRONTEND_COMMIT`、`BACKEND_COMMIT` 均应等于当前单仓 HEAD。用浏览器确认页脚只显示一个“版本”链接，显示提交号前八位，目标地址含完整提交号。

切换前用 `source ../site-bootstrap.env` 加载本次[站点配置摘要](site-bootstrap.md)。核心切换后的验收会比对网关容器环境、`/run/nwuicu-site-bootstrap/fragment.html` 和已加载的摘要。即使 Django 回退接口可用，缺少固定片段也会失败。完整 HTTP 检查还会验证首页和 `/manage` 各有一个匹配摘要的 JSON 节点，响应含 `Cache-Control: no-store`，当前片段在 `/static/.site-bootstrap/` 下返回 404。单独排查 HTTP 时执行以下命令。

```bash
python3 deploy/verify-release-http.py --site "$FRONTEND_URL" \
  --commits "$FRONTEND_COMMIT" "$BACKEND_COMMIT" --bootstrap-sha256 "$SITE_BOOTSTRAP_SHA256"
```

首页、主要 HTML 路由、同源 CSRF 和学院接口须为 200，`/media/` 须为 404。
校验 JSON 结构、CSRF token 和学院列表，读取首页引用的实际 JS/CSS 并检查状态、类型和非空内容。
主站 3xx、以 HTML 代替 JS/CSS、返回错误 JSON 都会失败。

仅当主站地址为 `https://nwu.icu` 时，脚本还会检查 `resour.nwu.icu`、`resource.nwu.icu` 和 `r.nwu.icu` 的 HTTP 与 HTTPS。
用合成的目录、下载和预览地址断言第一跳为 301 且 Location 精确指向主站，覆盖学院别名、中文编码和废弃签名过滤。
这些请求不跟随跳转，不消耗真实资料下载额度。实际文件验收见[资料下载验收](#资料下载验收)。
在浏览器中另行打开登录、课程详情、`/manage` 和资料浏览页面，检查渲染、控制台及网络请求。投稿和管理员操作使用专用的测试账号和数据。

维护期间公网保持 503，先用 `python3 deploy/verify_release.py core --loopback-only`。两个 worker 切换后照常执行 `workers`，切换 cron 后用 `python3 deploy/verify_release.py all --loopback-only`。带 `--loopback-only` 的命令只访问本机 gateway，按目标域名设置 Host，同时覆盖已启用的旧资料别名。解除维护后再执行 `all` 检查公网，确认通过再开始观察。

### 公网 HSTS

从能直接访问主站的机器运行。检查使用 GET，保留重复响应头并停在首个响应，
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

从公网检查主站的 HTTP 和 HTTPS。以下路径应直接返回 404，包含不带末尾斜杠的 `/admin` 和登录页。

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

切换前记录 PostgreSQL、已启用的 Umami 和外层代理容器的 ID、启动时间及重启次数，切换后确认未变化。将已核对的容器名或 ID 作为参数逐个传入以下只读命令，宿主机原生服务按其管理方式核对。

```bash
docker inspect --type container --format '{{.Id}} {{.State.StartedAt}} {{.RestartCount}}' "$DB_CONTAINER"
```

`baseline` 仅执行一次。中断后按[日常更新速查](quick-update.md)恢复原状态目录，核对已完成阶段。基线遗失或内容不符时停止并核实，切勿用切换后的状态覆盖旧基线。[应用回退](production-runbook.md#12-回滚边界)使用独立的 `rollback/` 子目录。回退脚本仅在需要时以 `baseline --rollback` 允许原应用异常或缺失，仍检查数据库，恢复核心服务后才取得队列基线。

`core`、`workers` 和 `all` 核对容器所属项目、服务集合、镜像、回环端口、运行状态、OOM 和健康检查，打印容器 ID、重启次数及启动时间。新建容器重启数必须为零，复用容器可保留历史计数。每个阶段按首次通过验收的服务身份继续比较，替换或重启已经通过的服务会阻断后续步骤。各阶段还核对数据库容器身份和健康。检查仅覆盖采样时能看到的 OOM 标记和重启证据，仍须复查主机与容器日志。
后台没有 healthcheck，不能用 `running` 代替下面的队列验证。

## 后台任务

`baseline`、核心及后台服务验收、观察开始和结束时都会读取队列摘要。单独复查时执行以下命令，不打印用户内容或通知载荷。

```bash
python3 deploy/verify_release.py queues
```

切换 worker 前执行 `python3 deploy/verify_release.py queues --idle`，有活动或到期任务就停下等待。维护中 web 已停止且已确认目标代码兼容当前数据库时，追加 `--one-off`，通过 `dc run --rm --no-deps -T web` 执行同一只读查询。目标代码不兼容旧库时，在迁移前用旧镜像查询下列摘要并人工检查，勿用消费任务或清理命令代替。

```bash
old_dc run --rm --no-deps -T web python manage.py shell -c \
  "$(cat deploy/release_queue_probe.py)
print(queue_snapshot())"
```

| 摘要字段 | 判断方法 |
| --- | --- |
| `due`、`oldest_due` | 已到期且尚未领取的任务数与最早到期时间。`workers` 阶段若某个队列较 `core` 增长，先查进度，再重试验收。观察结束仍有在开始时已到期的待领取任务也会失败。 |
| `future`、`next_scheduled`、`retry` | 未来调度数、下次到期时间和重试总数。未到期的重试不阻断 `--idle`。归档通知未启用时仍显示数量，不参与排空判断。 |
| `active`、`stale` | 处理中和超时任务。发布或通知锁超过 15 分钟、归档心跳超过打包时限加 30 秒、排队超过配置时限，均须查因。 |
| `failed`、`new_failures` | 当前保留的失败总数与从基线开始可识别的新增失败。阶段验收发现新增失败就停止。独立 `queues` 命令只展示当前快照。归档表没有失败时间，私有基线保存失败归档编号的单向摘要，逐项比对，避免清理历史任务抵消新失败。两次采样间已经清理的失败任务仍需对照日志。 |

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

运行 `release_init` 前指定宿主机上的 `DOWNLOAD_EDGE_LOG_FILE`（外层下载专用 JSONL）和 `DOWNLOAD_ACCESS_LOG_FILE`（主站 Nginx combined 访问日志）。某项未设置时，改读 `PROXY_CONTAINER` 对应的标准输出，须确认该输出覆盖本站，且不混入其他站点。应用检查通过 `dc logs` 读取当前 web 和 gateway。旧容器重建后其 stdout 可能不可用，优先使用连续覆盖整个窗口的外层记录。

```bash
# 只在第一次 release_begin core 之前执行，保存文件起点。
python3 deploy/verify_release_logs.py start
# 在核心验收、完整验收、观察结束或失败时分别执行。
python3 deploy/verify_release_logs.py check
```

命令只打印计数和问题类别。文件从记录的位置开始读取，容器按 `CUTOVER_STARTED_AT` 筛选。外层下载、主站访问与应用访问的 5xx 计数分别展示，不能相加。仅在记录的暂停窗口内且有 `pause_retry=true` 的下载 503 单列。该标记代表响应为 503 且携带 `Retry-After: 15`。旧代理未加载新版日志格式时按未知故障处理，需另行核实。日常更新不为增加日志字段重载外层代理。

脚本核对外层文件和 ZIP 的 GET 响应，检查传输长度、完成标记、206 区间和切换期间的 499。附件、ZIP 短传或暂停窗口内预览中断需排查。窗口外的预览取消单独统计。没有下载样本会明确提示，需用有授权的文件补验。无法识别普通访问样本、日志读取失败或检测到轮转时检查失败，保留原始偏移并补查归档。容器日志和原地截断后重新增长的文件可能缺少历史记录，另行核对轮转时间。

- 外层记录的 `layer=edge` 表示已向客户端发送的数据。内层记录 `layer=gateway` 用于定位差异。内层为每条请求生成独立的 `request_id`，外层从上游响应取得相同标识，并在公网响应中去掉两个内部观测头。外层直接拒绝请求或未收到响应头时使用自己的标识，可能没有配对记录。不要把两层字节数相加。
- 在文件和旧版文件记录中，`if_none_match` 和 `if_modified_since` 只标明是否携带非空条件头。`revalidation` 为 `none` 时没有这两个条件头，带条件时按最终状态分别记录 `not_modified`（304）、`transfer`（200 或 206）或 `other`（含拒绝和错误）。传输状态不代表文件有过修改或已发全。304 没有正文，可能没有用途和关联标识。`bingbot_ua` 只表示 UA 中含有 Bingbot 标识，不能验证身份。外层需按专项变更同步更新 `download-observation-http.conf` 才有这些字段，旧日志中的缺失值应视作未知。
- 用 `mode` 区分预览、附件与 ZIP。观察 206 时，将 `body_bytes_sent` 与**该段**的 `content_length` 对照，并检查 `response_range` 的起止与文件总长。HEAD 不传正文，响应缺少声明长度、分块编码或版本不确定时，不推断文件完整。两层下载代理关闭动态 gzip。`completion=OK` 是 Nginx 的请求完成标记，不能证明用户保存成功。
- 短期 `trace` 与授权分离。由浏览器点击或 ZIP 领取记录产生的关联标识才适合做跨段观察。合并同一文件版本的区间时去除重叠部分。缺少可靠标识的旧链接、超出关联时间窗口的后续请求和无法确认版本的响应均保留为未知。
- 下载位置的结构化访问日志替代该位置的通用访问日志，不记录 URL、路径、票据、原始请求头、IP、UA 或 Referer。Gunicorn 默认脱敏下载访问记录。Nginx 的原生 `error_log` 仍可能含有请求信息，预期限流消息使用 info 级别；不要为日常观察开启 info/debug 或导出原始错误日志。
- gateway 的 Docker 日志采用 `json-file` 轮转（10 MiB × 3）。外层日志轮转由代理所在环境管理。启用前用 `docker inspect --format '{{json .HostConfig.LogConfig}}' "$PROXY_CONTAINER"` 检查已有容量上限，若无上限，单独安排变更配置轮转。只统计近期样本，避免在根盘落一份长期全量副本。

对于同时承载多个站点、容器标准输出未配置轮转的代理容器，可将两个下载 location 的 `access_log` 指向同一个专用 JSONL 文件。文件放在站点可访问目录之外，权限设为 `0600`，只替换日志目的地，保留 `nwu_download` 格式。安装并验证只针对该文件的轮转规则后再启用下载日志。发布记录须列出宿主机文件位置、轮转频率和保留数量。此时从该文件读取外层记录，gateway 继续使用容器日志。

需要统计下载是否发全时，可在后端发布目录运行下面的只读命令。筛选外层日志可以避免把同一响应统计两遍。

```bash
if [[ -n "${DOWNLOAD_EDGE_LOG_FILE:-}" ]]; then
  python3 deploy/download_report.py < "$DOWNLOAD_EDGE_LOG_FILE"
else
  docker logs --since 6h "$PROXY_CONTAINER" 2>/dev/null | python3 deploy/download_report.py
fi
```

`whole_response` 表示单个响应按声明长度发全。`complete_segment` 只表示一段发全。对于带点击标识的附件、预览或同一领取记录的 ZIP，脚本按版本与总长合并区间。连接中断时只计该响应实际发出的前缀，再与后续 206 的范围核对。覆盖从首字节到末字节才计入 `full_byte_coverage_*`。这仍然不能证明浏览器已保存文件。授权前的 429 可以计数，但不能凭时间猜测它和某个后续成功请求属于同一个人。

关联标识每 6 小时更换，跨窗口时留为未知。旧链接没有点击标识时，`trace` 以 0 开头，只能帮助对照同一浏览器、文件版本和用途在窗口内的多次请求，不参与跨段完整判断。脚本不启动常驻进程；超过 `--max-groups`（默认 8192）或单组 256 个不连续区间时，会报告未能汇总的记录。可在运维工作站缩短时间窗分批核查。

### 资料下载验收

记录 [`switch_core` 等待下载](production-runbook.md#等待在途下载结束)的起止时间。检查外层下载日志中跨越切换时刻的普通文件和 ZIP，逐条核对已发字节和后续续传区间。仅在确认旧网关正在暂停新下载时，将该窗口内带 `Retry-After: 15` 的暂停响应单独计数。仍需排查在途响应提前结束、恢复下载后持续出现的 503 和其他异常。不能仅凭没有 5xx 判定下载完成。

使用已知内容且超过 1024 字节的小型测试资料，可复用符合条件的 `RESOURCE_TEST_PATH`。空站没有样本时记录下载未测。维护期间通过 `127.0.0.1:$GATEWAY_PORT` 验证本机 gateway，传入目标域名的 `Host` 和 `X-Forwarded-Proto: https`。公网恢复后复验主站。启用旧资料兼容时同时检查三个旧域名。

| 项目 | 通过条件 |
| --- | --- |
| 旧地址（可选） | 三个旧站的 HTTP、HTTPS 地址均一次 301 到主站。目录和资料页最终返回 200，`/d/[local/]` 与 `/p/[local/]` 最终到 `/api/resources/file/legacy/`，后者含 `inline=1`。核对目标文件、权限和下面的断点续传条件。 |
| 断点续传 | 普通文件与旧版下载 URL 的 `Range: bytes=0-1023` GET 均返回 206 和 `Content-Range: bytes 0-1023/<总长度>`。响应体恰好 1024 字节，SHA-256 与源文件前 1024 字节一致。携带当前 ETag 的 `If-Range` 可续传，过期 ETag 返回完整样本及 200，越界 Range 返回 416。 |
| 公开文件复验 | 下载授权关闭时，公开文件的新旧下载和预览地址均返回 `private, no-cache`。GET、HEAD 使用当前 ETag 的 `If-None-Match` 或单独使用当前 `If-Modified-Since` 返回无正文的 304，保留 ETag、Last-Modified 和缓存策略。过期 ETag 与当前日期同时发送应返回 200，有效 Range 则返回 206。 |
| 权限和预览 | 仅登录可见的样本对匿名请求返回 401 或 403，普通用户能读取。仅资料管理员可见的样本对普通用户返回 404，有权限的账号能读取。携带条件头仍须通过目录权限、票据或旧链接配额检查。受限、启用下载授权或带票据的文件使用 `private, no-store`。外部请求 gateway 的 `/_protected/resources/` 下的文件返回 404。PDF 预览保留 `inline`，HTML 作为附件。 |
| ZIP | 使用主站有权访问的测试领取记录，确认现行和兼容 ZIP 路径的单段续传返回正确的 206 和字节。在隔离环境检查两种 URL 合计并发上限为 2、满额返回 429、名额在请求结束后释放，并确认清理任务保留活动下载直到文件锁释放。 |

测试下载可能计入业务统计。发布记录只保存状态码、长度、哈希和验收结果，不收录签名 URL、Cookie 或响应正文。

### 持续观察

`release_begin core` 会在首次切换前持久保存 `CUTOVER_STARTED_AT`（UTC）。各阶段的完整 HTTP 检查和人工验收通过后，执行以下命令。

```bash
python3 deploy/verify_release.py observe
python3 deploy/verify_release_logs.py check
```

观察开始前必须通过公网 `all` 检查，脚本先与已保存的六服务记录比对。用单调时钟计时至少 900 秒，每 30 秒访问公网首页、学院接口和 CSRF，核对六个容器状态。请求慢时跳过错过的采样点，避免集中补发。结束时复验回环及公网完整 HTTP、版本、容器和队列。任一检查失败或容器 ID、启动时间、重启次数变化时返回非零。排除故障后重新验收并完整观察。

无论结果如何，都要复查[后台任务](#后台任务)，核对数据库、统计库、代理、主机内存、Swap 和磁盘与基线的变化。在私有终端核对切换以来的应用及代理错误日志。若日志已轮转，标记未覆盖的时间段。

```bash
python3 deploy/verify_release_logs.py check
# 仅限私有终端，人工核查后台异常，勿将原始日志复制到发布记录。
dc logs --since "${CUTOVER_STARTED_AT:?请恢复本次切换时间}" resource-worker cron archive-worker zip-transfer
```

观察期间出现非预期状态、OOM、重启增长、迁移错误或持续 5xx，判定未通过；保留现场，
按 Runbook 的兼容性分类处理，不自动恢复数据库。人工检查日志时避免外传个人数据和密钥。
在仓库外的私有运维记录中保存版本、迁移、备份位置、观察起止时间与结果。单列真实下载、权限、ZIP、写入等项目的验证环境和未测原因。缺少授权账号或样本时保留未测记录，避免附带 Cookie、签名链接或原始日志。
