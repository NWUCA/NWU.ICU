# 浏览器批量下载

资料页在点击“批量下载”时读取 `GET /api/resources/archives/config/`。响应中的 `max_files` 和 `max_bytes` 控制选择上限，默认 20 个文件、200 MiB。文件夹不递归。单文件下载另走单文件流程。

同一查询翻页或排序时保留其他页的勾选，点击已选数量可查看完整路径并移除文件。进入文件详情后隐藏选择栏，返回列表时重新核对。切换目录清空选择并提示。更换关键词后只保留新结果页中仍能核对的文件，清空关键词则按整个当前目录核对。新查询未完成或发生错误时暂停打包。

核对依据为路径、大小、修改时间和目录返回的 `revision`。下载授权时浏览器原样回传该字段，服务端对 R2 文件核对目录中的对象摘要，对 Linux 本地文件核对设备、inode 和状态变更时间，全程无需额外的 R2 查询。版本变化时返回 412，界面指出失效文件，刷新后再勾选。普通网络失败仍可重试。单文件下载或 ZIP 打包完成后，页面自动发起浏览器下载。如果浏览器拦截，可在窗口中手动保存。

1. [页面控制器](../../frontend/src/lib/useResourceArchives.ts)启动独立 Worker。页面保管 Cookie、CSRF 和交互验证码，Worker 收到文件描述和短期授权。
2. Worker 即将读取某个文件时，页面才请求 `POST /api/resources/file/transfer/`。Rust 每次复核路径、访问规则和下载配额。直连、版本校验、Range 和网络切换见[浏览器下载和批量打包](recovery.md#浏览器下载和批量打包)。
3. [下载逻辑](../../frontend/src/lib/resourceDownload.ts)按选择顺序生成 ZIP，使用 stored 模式，保留从资料根开始的相对路径，拒绝不安全的条目名称。每个浏览器单独生成自己的文件，服务端没有 ZIP 创建、查询、领取、复用或下载接口。
4. [Worker](../../frontend/src/lib/resourceDownload.worker.ts)优先写入浏览器的私有文件系统 OPFS。如果浏览器无法提供临时文件，最多使用 32 MiB 的源文件内存回退。更大的批量任务需要分批选择，单个大文件可以交给浏览器原生下载。浏览器开始保存前请保持页面打开。取消时中止读取，清理临时文件。保存后的临时对象延迟释放，下一次任务清理中断后遗留超过一天的临时文件。

`RESOURCE_ARCHIVE_ENABLED` 只控制是否开放批量选择，`RESOURCE_ARCHIVE_MAX_FILES` 和 `RESOURCE_ARCHIVE_MAX_BYTES` 控制前端展示的上限。每次下载仍独立鉴权。客户端上限不能替代服务端的单文件权限和限流。ZIP 没有单独的服务器配额或磁盘预算。

## 验收

在 `frontend/` 先执行 `pnpm check`，再按[浏览器测试](../../frontend/scripts/browser-resume/README.md)运行 `python3 scripts/browser-resume/run.py --zip-runs 3`。脚本使用同一构建产物、真实 Chrome、临时存储和合成文件，检查条目路径、大小和解压后的 SHA-256。另在实际需要支持的移动端浏览器验证取消、小容量回退和保存。

从仍有服务端 ZIP 的旧部署升级时先按[维护流程](production-runbook.md)排空旧任务与下载。原有表、缓存卷和旧发布保留供回滚。升级后请刷新旧标签页重新选择文件。
