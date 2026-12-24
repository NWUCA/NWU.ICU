# 浏览器附件续传与本地打包验收

测试用独立的 PostgreSQL、Rust 和 Nginx 提供两个 8 MiB 的合成附件，覆盖英文和中文文件名。Chrome 使用临时配置和系统下载目录以外的临时目录。测试页调用实际 CSRF 和文件授权接口，把签发的链接交给浏览器。它只替代资源列表的点击入口，文件权限、签名、Range 和文件传输都走应用代码。

本机代理在向浏览器转发 1.5 MiB 后断开 TCP 连接。测试打开 Chrome 下载列表，点击原生继续下载按钮，并记录浏览器实际发送的 Range。有效票据必须返回覆盖剩余文件的 206，最终落盘文件必须与源文件 SHA-256 一致。第二次下载在断开后等待票据到期，继续下载应返回 403 和 `download_ticket_expired`。用户再次从原页面授权下载，应从头获取完整文件，并再次通过哈希校验。两种情形使用各自的新浏览器配置。

批量下载验收使用 Vite 生产构建的 `resourceDownload.worker-*.js`。测试页从目录和批量配置接口读取元数据，依次响应 Worker 的两次授权请求，分别从 `/api/resources/file/transfer/` 取票。Chrome 下载 Worker 生成的 ZIP 后，测试通过标准库逐项解压，核对路径、长度、CRC 和 SHA-256。

## 运行

需要 Docker Compose 2.24.4 或更新版本、Python 3.11+、Node 22+（或 20.16+）、Chrome 或 Chromium，以及匹配版本的后端源码。浏览器运行在普通用户环境中，不需要关闭 Chrome 沙箱。发布工作流在构建网关前，使用同一提交的后端镜像运行此测试。

先在 `frontend/` 运行 `pnpm build` 或 `pnpm check` 生成本次前端构建。随后在提供 Docker CLI 的 Linux 或 WSL 环境从同一目录运行下列命令。默认后端目录是 `../backend/`，其他目录可使用 `--backend` 指定。

```sh
python3 scripts/browser-resume/run.py
```

只测两种续传场景可传 `--zip-runs 0`。单独采样打包性能可重复启动全新的 Chrome 配置，各次复用同一后端与数据库。

```sh
python3 scripts/browser-resume/run.py --zip-only --zip-runs 5
```

输出中的 `worker_ms` 从加载 Worker 前计至收到完整 ZIP Blob，含 Worker 启动、两次授权、原文件传输、写入及打包。浏览器启动、目录加载、最终保存和解压验证耗时另计。对比不同后端时应使用同一个前端构建，检查 `worker_sha256`、`source_bytes`、`zip_bytes` 和临时存储模式是否一致。使用 `RESUME_TEST_BACKEND_IMAGE` 选择测试镜像。若比较镜像使用其他命令，可用 `RESUME_TEST_COMMAND` 指定仅在隔离测试容器内由 `sh -ec` 执行的初始化与启动命令。

若在 WSL 中使用 Windows 的 Node 和 Chrome，将 `RESUME_TEST_NODE` 设置为 WSL 可访问的 `node.exe` 路径。下载数据仅经过回环接口。

可用 `CHROME_BIN` 指定浏览器可执行文件。测试直接使用镜像内的服务，合成附件以只读方式挂载。测试使用唯一 Compose 项目名和 `.env.test`，不发布数据库端口。结束时停止本次测试的数据库并保留测试卷。默认开发栈不参与测试。

配对旧版后端时，`--legacy-expiry` 将过期响应的断言切换为旧接口的 429 和 `captcha_required`。新后端保持默认的严格检查。

输出包含场景、续传状态、打包指标和哈希校验结果，不打印签名 URL。文件哈希证明测试浏览器确实收齐了文件，线上服务端日志仍无法判断用户是否将文件保存到本机。
