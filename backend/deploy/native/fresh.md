# 全新 Debian 单机安装

适用范围是独占的 Debian 13、空 PostgreSQL、三个全新私有桶。目标机运行原生 PostgreSQL 17、Rust `serve` 和 Caddy。使用同一份制品就能从零搭站。**全程无需旧站数据、媒体、凭据或快照。** 已有业务请按[迁入](migration.md)或[恢复](backup.md)操作。若发现已有集群、活动站点、非空业务桶或来源不明的文件，暂停核对，禁止清空重试。

## 1. 准备机器、域名与存储

- 一台空白 Debian 13 目标机，需要 root、systemd、cgroup v2、可用软件源和准确时间。自行构建时另备一台同架构 Linux 构建机。小主机建议先在相同 CPU 数、可用内存、交换和磁盘上演练。为数据库、日志、两个恢复点、轮换期间的第三份、投稿和临时文件留足空间。部署期间防火墙只允许受限管理接入，软件包安装时可能启动默认网站。
- 准备站点代号（示例 `example`）、一个小写域名（示例 `example.org`）、管理员用户名、邮箱和强随机密码。正式站另备 SMTP、域名解析、私有凭据管理和离线恢复介质。先在受限环境验收，开放公网时另验 DNS、TLS、邮件、Passkey 和浏览器。
- 让同一账户中的资料桶和投稿桶在初始化时保持独占，阻止任何其他写入。应用需能列举两个桶、读写对象并按业务清理。建议分别授权。第三个桶只供 restic 列举、读写和清理，凭据仅交给备份服务。不要公开桶或设置独立删除 restic 对象的生命周期。真实站仅在资料桶按[只读 CORS 示例](../download-node/r2-cors.example.json)允许本站 HTTPS 来源、GET、HEAD 和 Range，核对响应头。不要让浏览器访问私有投稿或备份桶。
- 隔离演练可用本地 S3 模拟服务，准备三个新空桶、合成密钥和目标机回环地址，如 `http://127.0.0.1:9000`。模拟服务放在目标机之外，通过私有隧道映射到回环时，确保重启后隧道能重连。使用 `.test` 域名和 Caddy 内部 CA。此模式不验证 Cloudflare 权限、计费、CORS 或公网直连速度。

## 2. 构建和传递

按[制品手册](release.md)从 GitHub Actions 获取 Linux x86_64 制品，或在同架构构建机生成两个包和 `SHA256SUMS`。已提供本地候选检出时，使用手册的 `--allow-local` 流程，仅供演练。将核验后的目录 `$BUILD` 安全传到目标机的 `$HOME/incoming/$REV`。记录可信提交号和两个独立摘要。禁止在目标机检出源码或放入构建凭据。

在**目标机**使用 root Bash，下文命令在同一会话按顺序运行。先从可信发布记录设好 `REV`、`ARCHIVE_SHA256` 和 `TOOLS_SHA256`，分别为 40 位提交号、应用包和工具包的 64 位摘要。下文的 `SITE` 和 `HOST` 替换为实际值。主机时间决定 06:00 备份的当地时刻。

```bash
set -euo pipefail
umask 077
SITE=example
HOST=example.org
[[ "$REV" =~ ^[0-9a-f]{40}$ && "$ARCHIVE_SHA256" =~ ^[0-9a-f]{64}$ && "$TOOLS_SHA256" =~ ^[0-9a-f]{64}$ ]]
IN=$HOME/incoming/$REV
ARCHIVE=$IN/$REV.tar.gz
TOOLS_ARCHIVE=$IN/tools.tar
printf '%s  %s\n' "$ARCHIVE_SHA256" "$ARCHIVE" "$TOOLS_SHA256" "$TOOLS_ARCHIVE" | sha256sum -c -
cat /etc/debian_version
nproc
free -m
df -h / /srv
timedatectl
# 仅在确认目标机使用香港时间后执行
timedatectl set-timezone Asia/Hong_Kong
```

## 3. 安装运行环境

先执行下列命令。检查软件包变更计划再确认。[依赖脚本](prerequisites.sh)仅供全新系统使用，会生成 `en_US.utf8`、安装 Caddy、restic、Python 3、PostgreSQL 17 并避免自动创建多余的 `main` 集群。中断后不要盲目重跑，参照[数据库手册](database.md)核对已完成的步骤和包状态。

```bash
tar -xOf "$TOOLS_ARCHIVE" native/prerequisites.sh > "$IN/prerequisites.sh"
bash "$IN/prerequisites.sh"  # 交互安装，分两次确认
pg_lsclusters
ss -lntp
```

无人值守的独占空机在确认软件包计划后，改用 `bash "$IN/prerequisites.sh" --yes`。不要向多个 apt 进程管道输入确认字符。确认 `pg_lsclusters` 只有表头。然后执行[安装管理工具](README.md#安装管理工具)中的目标机代码块一次，保留 `SITE`、`ROOT`、`TOOLS`、`ENV` 变量。只安装工具，不执行该页的后续步骤，回到本页。

## 4. 配置新站

模板已复制为 `/etc/nwuicu/$SITE.env`。以下命令只在未填写的模板上执行一次。自动替换域名和四个目录，分别生成签名密钥和数据库口令。管理员的临时文件单独保存在 `/run`，不加载到常驻进程，不进入恢复点。

```bash
ADMIN=/run/nwuicu-$SITE.admin
test ! -e "$ADMIN"
test ! -L "$ADMIN"
install -m 0600 "$TOOLS/native/admin.env.example" "$ADMIN"
python3 -IB - "$ENV" "$SITE" "$HOST" <<'PY'
from pathlib import Path
import re, secrets, sys
path, site, host = sys.argv[1:]
if not re.fullmatch(r"[a-z0-9.-]+", host) or host == "example.org":
    sys.exit("Choose your site domain")
p = Path(path)
s = p.read_text().replace("example.org", host).replace("/srv/nwuicu-example/", f"/srv/nwuicu-{site}/")
for key in ("SECRET_KEY", "DB_PASSWORD"):
    blank = f"\n{key}=\n"
    if s.count(blank) != 1:
        sys.exit("Expected untouched template")
    s = s.replace(blank, f"\n{key}={secrets.token_hex(32)}\n")
p.write_text(s)
PY
```

通过安全编辑器或私有配置管理填写空值。环境文件每行 `KEY=value`，不带外层引号，不做 shell 展开，不传入命令行，不打印凭据。

| 文件 | 必填和复核 |
| --- | --- |
| [站点模板](site.env.example)的私有副本 `$ENV` | `FILE_STORAGE_MODE=r2`，填 `R2_ACCOUNT_ID`、`R2_BUCKET`、`R2_ACCESS_KEY_ID`、`R2_SECRET_ACCESS_KEY` 和不同的 `R2_UPLOAD_BUCKET`。私有投稿凭据两项同时填或同时留空以复用。确认端口未占用，正式站不设 `R2_ENDPOINT` |
| 同一文件的业务项 | 核对名称、学校邮箱后缀、导航、Passkey 域、限流和上传大小。开通注册前填好 `EMAIL_HOST`、`EMAIL_PORT`、`EMAIL_HOST_USER`、`EMAIL_HOST_PASSWORD` 并实测投递。按需启用 Telegram、统计、HSTS、下载 IP 记录。隔离演练关闭所有外部投递 |
| [管理员模板](admin.env.example)的临时副本 `$ADMIN` | 只填写模板所列三项。建议用 8 至 29 位字母、数字和下划线组成的用户名，至少一个字母。使用有效邮箱和至少 16 位的独立随机密码，不带首尾空白，先另存到密码管理器。勿将密码写入站点文件 |

**仅本地模拟**将 `R2_ACCOUNT_ID` 设为 `local`，新增 `R2_ENDPOINT=http://127.0.0.1:9000`（按映射端口调整），将已有的 `R2_BROWSER_DIRECT_ENABLED` 改为 `false`。填入本次模拟服务的桶名和合成凭据。保留 `DEBUG=false`、`NWU_MODE=serve` 和 `AUTO_INIT=false`。无需修改 DNS。

## 5. 安装与初始化

```bash
site_ctl() { python3 -IB "$TOOLS/native/site.py" --site "$SITE" "$@"; }
site_ctl prepare
python3 -IB "$TOOLS/native/db.py" create --site "$SITE" --env "$ENV"
pg_lsclusters
python3 -IB "$TOOLS/native/release.py" install --root "$ROOT" \
    --archive "$ARCHIVE" --sha256 "$ARCHIVE_SHA256" --commit "$REV"
site_ctl init "$REV" --admin-file "$ADMIN"
site_ctl status
systemd-analyze verify "nwuicu@$SITE.service"
systemctl enable "nwuicu@$SITE.service"
```

`init` 要求无当前发布、空数据库和四个空目录。在 R2 模式下不带前缀列举两个业务桶，各最多取一个键，任一非空、不可列举或响应异常都会中止。它在同一数据库事务内建表、写入存储权威和空目录、学院、学期、头像引用及首个管理员。本地只有两张默认头像，不上传历史资料，不执行 `promote`。

若初始化中断，先检查 `pg_lsclusters`、`$ROOT/current`、维护标记和 `$ROOT/native/data`。可用 `runuser -u postgres -- psql -X -p 25432 -d siteapp` 检查 `\dt`、`common_storagestate` 和管理员记录（端口与库名以实际值为准）。数据库提交和头像目录改名无法跨系统原子完成。未提交时只在确认来源后隔离此次新建的头像文件，重新核对所有空站条件。已提交且还没有当前版本或维护标记时，核实版本和数据后用 `site_ctl activate "$REV"`。已进入维护时按[中断处理](README.md#升级和回滚)复验。不要用反复初始化修复启动问题。

## 6. HTTPS、登录和管理

按[单域入口](edge.md)完成生成、安装和探测。本地演练务必设置 `TLS=(--internal-tls)` 并做一次暂停与恢复测试。沿用入口手册设置的 `TLS` 和 `CA`。下列新站检查校验证书、同源接口、发行提交、种子数据、空目录和登录登出。只连接本机 443，不向外发送管理员密码。

```bash
SMOKE=()
if (( ${#TLS[@]} )); then SMOKE+=(--ca-file "$CA"); fi
python3 -IB "$TOOLS/native/smoke.py" --site "$SITE" --commit "$REV" \
    "${SMOKE[@]}" --admin-file "$ADMIN"
```

确认已单独保管管理员凭据后移除 `/run` 中本次创建的临时文件。真实站在安全的交互终端中运行下列命令，用实际账号替换 `ADMIN_NAME` 的值。在五分钟内登录 `/manage` 绑定 Passkey，建议绑定两个独立设备。不要把绑定码复制到日志。无真实设备的无人值守演练跳过绑定，保留权限检查。

```bash
ADMIN_NAME=your_username
systemd-run --quiet --wait --pipe --collect -p "User=nwu-$SITE" \
    -p "EnvironmentFile=$ENV" -p UMask=0077 --working-directory="$ROOT/current" \
    "$ROOT/current/nwuicu" passkey enroll "$ADMIN_NAME"
```

## 7. 备份、取回和空库还原

先在本站启用独立的备份配置。进入运维目录，执行[异地与计划任务](backup.md#异地与计划任务)中**从创建配置到首次推送**的步骤，先不要启用定时器。第三个桶必须专用。生产使用模板的 HTTPS 地址。仅在本地模拟时改成 `RESTIC_REPOSITORY=s3:http://127.0.0.1:9000/备份桶名/站点代号`，填模拟密钥。不要复用资料桶、投稿桶或已存在的仓库。

```bash
cd "$TOOLS/native"
POINTS=/var/backups/nwuicu/$SITE
```

保存第一次输出的完整 `SNAPSHOT_ID`。首次推送已检查仓库结构，用下面的步骤从远端取回并验证。生产环境在隔离恢复主机按[从空机恢复](backup.md#从空机恢复)操作。以下代码仅用于**本地模拟的空站**，演示在同一虚拟机上用第二个独立实例做常规恢复。确认没有外部投递、未处理投稿和其他写入者，空间足够，端口和代号空闲。演练实例禁用后台任务，不给它配置入口或定时器。

```bash
WORK=$(mktemp -d /var/backups/nwuicu/restore.XXXXXXXX)
POINT=$WORK/point
with_backup /usr/bin/python3 -IB backup.py fetch "$SNAPSHOT_ID" "$POINT"
test "$(python3 -IB backup.py verify "$POINT")" = "$REV"
DR=restorelab
test "$DR" != "$SITE"
DR_ENV=/etc/nwuicu/$DR.env
python3 -IB - "$POINT/config/site.env" "$DR_ENV" "$SITE" "$DR" <<'PY'
from pathlib import Path
import secrets, sys
src, dst, old, new = sys.argv[1:]
values = dict(s.split("=",1) for s in Path(src).read_text().splitlines() if s and not s.startswith("#"))
if values.get("R2_ACCOUNT_ID") != "local" or values.get("EMAIL_HOST") or values.get("TELEGRAM_BOT_API_TOKEN"):
    sys.exit("Only for isolated simulated storage without external delivery")
values.update(NWU_MODE="web", DB_PORT="25433", DB_USER="druser", DB_NAME="drapp",
              LISTEN_ADDR="127.0.0.1:18001")
values["DB_PASSWORD"] = secrets.token_hex(32)
with Path(dst).open("x") as file:
    for k,v in values.items():
        if k in ("TMPDIR","MEDIA_ROOT","RESOURCE_STORAGE_ROOT","GUEST_UPLOAD_ROOT"):
            v = v.replace(f"/srv/nwuicu-{old}/", f"/srv/nwuicu-{new}/")
        print(f"{k}={v}", file=file)
PY
dr_ctl() { python3 -IB site.py --site "$DR" "$@"; }
dr_ctl prepare
python3 -IB db.py create --site "$DR" --env "$DR_ENV"
python3 -IB release.py install --root "/srv/nwuicu-$DR" --archive "$ARCHIVE" \
    --sha256 "$ARCHIVE_SHA256" --commit "$REV"
dr_ctl restore "$POINT"
dr_ctl resume
dr_ctl status
dr_ctl pause
pg_ctlcluster 17 "nwu$DR" stop
printf 'manual\n' > "/etc/postgresql/17/nwu$DR/start.conf"
systemctl daemon-reload
site_ctl status
```

还原检查行数、扩展、对象目录和本地媒体。空站无可抽样的主桶正文，抽样数应为零。确认演练实例保持停止，保留恢复材料。回到[异地与计划任务](backup.md#异地与计划任务)的安装模板步骤，启动一次备份服务，检查成功后再启用定时器。备份期间持续探测首页和 CSRF，核对 Rust 主进程 PID 不变。本地最近 2 份，远端最近 7 日、4 周、12 个月的并集，按主机时区 06:00 加 0～5 分钟延迟。restic 保护目录、数据库、媒体、配置及暂存，不复制整桶资料正文。主桶发生故障时按[Dropbox 人工恢复](backup.md#主桶故障)处理。

## 8. 重启与交接

只在独占演练机做整机重启，确认启用的服务可自行恢复。重新登录后重新设定 `SITE` 和 `REV`，核实模拟隧道可用。恢复演练集群应保持停止。

```bash
TOOLS=$(readlink -f /opt/nwuicu-native/current)
python3 -IB "$TOOLS/native/site.py" --site "$SITE" status
pg_lsclusters
systemctl is-active "nwuicu@$SITE" "postgresql@17-nwu$SITE" caddy "nwuicu-backup@$SITE.timer"
systemctl list-timers "nwuicu-backup@$SITE.timer"
systemctl --failed
```

复验 HTTPS，在空站上重跑第 6 节 `smoke.py`（无临时密码时省去 `--admin-file`，本地仍指定 CA）。按[验收与监控](README.md#验收与监控)核对内存上限、重启和错误。在 Git 外保存提交号、两份摘要、软件版本、站点参数来源、备份 ID、离线恢复密码位置和恢复结果，勿保存明文密码到报告。后续按[升级与回滚](README.md#升级和回滚)操作。正式开站前还需实测带真实权限的资料上传、审核、下载和断点续传、发信和域名访问。
