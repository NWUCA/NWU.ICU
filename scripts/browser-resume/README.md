# 浏览器附件续传验收

测试用独立的 PostgreSQL、Django 和 Nginx 提供一个 8 MiB 的合成附件。Chrome 使用临时配置和系统下载目录以外的临时目录。测试页调用实际 CSRF 和文件授权接口，把签发的链接交给浏览器。它只替代资源列表的点击入口，文件权限、签名、Range 和文件传输都走应用代码。

本机代理在向浏览器转发 1.5 MiB 后断开 TCP 连接。测试打开 Chrome 下载列表，点击原生继续下载按钮，并记录浏览器实际发送的 Range。有效票据必须返回覆盖剩余文件的 206，最终落盘文件必须与源文件 SHA-256 一致。第二次下载在断开后等待票据到期，继续下载应返回 403 和 `download_ticket_expired`。用户再次从原页面授权下载，应从头获取完整文件，并再次通过哈希校验。两种情形使用各自的新浏览器配置。

## 运行

需要 Docker Compose 2.24.4 或更新版本、Python 3.11+、Node 22+（或 20.16+）、Chrome 或 Chromium，以及匹配版本的后端源码。浏览器运行在普通用户环境中，不需要关闭 Chrome 沙箱。前后端配对 CI 在发布网关镜像前使用固定后端提交和镜像运行此测试。

在提供 Docker CLI 的 Linux 或 WSL 环境，从前端仓库运行下列命令。标准工作区的后端目录是相邻的 `NWU.ICU`，其他目录可使用 `--backend` 指定。

```sh
python3 scripts/browser-resume/run.py
```

如果 WSL 使用 Windows 上安装的 Node 和 Chrome，可指定 Windows Node 的挂载路径。测试会调用 Windows 的 Chrome，下载数据仅经过回环接口。

```sh
RESUME_TEST_NODE='/mnt/c/Program Files/nodejs/node.exe' python3 scripts/browser-resume/run.py
```

可用 `CHROME_BIN` 指定浏览器可执行文件。如果本地已有包含目标后端代码的镜像，可通过 `RESUME_TEST_BACKEND_IMAGE` 复用。Django 直接使用镜像内的代码和日志目录，合成附件以只读方式挂载。测试使用唯一 Compose 项目名和 `.env.test`，不发布数据库端口。结束时停止本次测试的数据库，保留测试卷；默认开发栈不参与测试。

配对旧版后端时，`--legacy-expiry` 将过期响应的断言切换为旧接口的 429 和 `captcha_required`。新后端保持默认的严格检查。

输出只包含场景、续传状态和哈希校验结果，不打印签名 URL。文件哈希证明测试浏览器确实收齐了文件，线上服务端日志仍无法判断用户是否将文件保存到本机。
