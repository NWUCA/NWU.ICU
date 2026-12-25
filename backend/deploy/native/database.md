# 单机原生 PostgreSQL

适用于 Debian 13、systemd、cgroup v2 和 PostgreSQL 17。每个站点一个独立集群，由 Debian 自带的 `postgresql@17-nwu站点名.service` 管理。原有 PostgreSQL 服务、端口、数据卷和其他站点均保留。首次接管先核实空闲内存和磁盘，至少容纳源库、逻辑备份、新库、WAL 和本地媒体。以下命令在可信工具目录中由 root 执行。

## 准备数据库软件

先检查现状。已安装完整服务端且具备 `pg_trgm` 时跳过安装。发行版升级、卸载其他包、重启其他站点和切换主数据库须独立安排。

```sh
systemctl --version
locale -a
df -h /var/lib /var/log
free -m
command -v pg_lsclusters >/dev/null && pg_lsclusters
apt-get -s --no-install-recommends install postgresql-common postgresql-client-17 postgresql-17
```

源库字符集必须是 UTF8，排序规则和字符分类均为 `en_US.utf8`。若本机缺少这一 locale，先通过 Debian 的 locales 软件包生成 `en_US.UTF-8`，用 `locale -a` 确认，不必变更系统默认语言。若源库使用不同规则，先评估排序及唯一索引差异，不要直接套用。

首次安装 Debian 服务端包时，安装脚本默认可能创建 `17/main`。在无其他并行软件包操作的维护窗口，先安装管理工具，再临时关闭自动建集群。下例要求 `createcluster.conf` 启用发行版的 `createcluster.d` 包含目录，且临时配置文件不存在。若检查失败，先核对管理员已有配置和实际包含路径。不要覆盖默认集群，也不要为了复用端口删除它。

```sh
set -eu
apt-get --no-install-recommends install postgresql-common postgresql-client-17
pg_lsclusters
grep -E '^[[:space:]]*include_dir[[:space:]=]+.*createcluster[.]d' /etc/postgresql-common/createcluster.conf
(
  set -eu
  directory=/etc/postgresql-common/createcluster.d
  if ! test -d "$directory"; then install -d -o root -g root -m 0755 "$directory"; fi
  flag=$(mktemp --suffix=.conf "$directory/zz-nwuicu-XXXXXXXX")
  trap 'rm -f -- "$flag"' EXIT
  printf '%s\n' 'create_main_cluster = false' > "$flag"
  chmod 0644 "$flag"
  apt-get --no-install-recommends install postgresql-17
)
pg_lsclusters
test -r /usr/share/postgresql/17/extension/pg_trgm.control
```

软件由系统包管理器维护。安装前若软件包计划涉及现有业务，请先单独安排，不要自动确认。下文仅操作新建的具名实例。

## 创建空库

选择站点代号和未占用的本机端口。代号以小写字母开头，仅用小写字母和数字，最长 16 位。端口限定为 10000 到 65535。使用该站点私有的 systemd 环境文件，所有者为 root，权限 0600 或更严。数据库相关变量每个只出现一次，保持无引号的 `KEY=value`。其中 `DB_HOST` 固定为 `127.0.0.1`，`DB_PORT` 为独立端口，`DB_USER` 和 `DB_NAME` 为独立应用角色与业务库名，`DB_PASSWORD` 使用至少 32 个十六进制字符的随机值，建议 32 字节随机数编码为 64 个十六进制字符。通过私有凭据管理流程写入，避免在命令行、日志或终端展示。

```sh
SITE=demo
ENV="/etc/nwuicu/$SITE.env"
CLUSTER="nwu$SITE"
UNIT="postgresql@17-$CLUSTER.service"
pg_lsclusters
python3 -IB db.py create --site "$SITE" --env "$ENV"
systemctl is-active "$UNIT"
systemctl show -p MemoryMax -p MemorySwapMax "$UNIT"
systemctl is-enabled postgresql.service
systemctl list-dependencies --plain postgresql.service | grep -F "$UNIT"
pg_lsclusters
```

[db.py](db.py) 拒绝已有路径、已登记的集群和端口、活动 TCP 监听以及遗留套接字。新实例的配置在 `/etc/postgresql/17/nwu站点名`，数据在 `/var/lib/postgresql/17/nwu站点名`。初始化期间启动模式为 manual，工具只启动该实例。通过指定端口的本地 Unix 套接字核对数据目录、配置路径、监听地址和主版本后才创建非超级用户角色及其持有的业务库，由 DBA 预装 `pg_trgm`。只有系统 postgres 用户可通过 peer 进入，TCP 只允许指定角色使用 SCRAM 访问指定库。脚本通过终端以外的标准输入设置口令并实测应用角色登录，成功后改为 auto。Debian 的 systemd 生成器会将其挂到 postgresql.service 下。若主单元未启用，先核对其他 auto 实例和站点服务依赖再安排开机启动，不要为此重启全机 PostgreSQL。

默认实例限制为 210 MiB，禁止交换，连接上限为 40，Rust 连接池建议 8。共享缓冲区为 48 MiB，`work_mem` 为 2 MiB，维护内存为 32 MiB，禁用单条查询的并行 gather。WAL 的最小和最大目标分别为 64、256 MiB，后者不是磁盘硬上限。监控日志、剩余空间和 cgroup 的内存事件。不要在低内存单机上并行恢复或建索引。

若脚本中途停止，保留新集群及错误现场，查看 `journalctl -u "$UNIT"`、`pg_lsclusters` 和该实例日志。先核实实例身份及问题根因。不要直接重复初始化，不要在原数据目录重建。需要重试时使用新的隔离站点标识和端口。

## 接管与恢复

接管旧站先冻结写入并完成独立备份，包括应用配置、媒体、资料目录与哈希、投稿暂存和数据库。新库在业务恢复前不得运行应用初始化。使用可信的 PostgreSQL 自定义格式归档，限制单连接，恢复时不导入原站角色、所有权和授权。按[原生备份与灾难恢复手册](backup.md)检查摘要、表计数、序列、原始媒体、R2 清单和暂存完整性，随机抽查主桶正文，执行结构预检、应用检查和只读验收。恢复演练使用独立代号、配置文件、端口、用户和空库，不与运行站点共享数据目录。

切换后保留旧库和旧制品。没有新增写入时可退回原站点快照。出现写入后必须先核对增量，不能直接覆盖当前库。回滚应用不会逆转数据库迁移。

## 数据库维护

- 安全补丁和同一主版本升级前核对完整备份与恢复演练，检查包管理器列出的升级及服务影响。所有使用同一版本软件包的集群可能受到影响。单个服务需要重启时只操作已核对的具名单元，恢复后核验版本、扩展、内存上限、连接和 API。
- 更换 PostgreSQL 主版本或操作系统时，保留旧集群及其运行环境，在另一主机或新端口创建隔离目标集群，使用目标版本的工具执行逻辑恢复演练。按目标版本重新核对扩展、排序规则版本和索引。旧版本脚本固定只创建 PG17，不负责原地跨版本升级。
- 机器损毁后先恢复可信工具和私有凭据，按上述步骤重建空集群，再还原备份和校验站点。业务库归档不包含系统账号、站点密钥、TLS 资料、对象历史或整个服务器配置，需要分别保护。
