# 从 Rust 容器站迁入原生站点

先用隔离实例演练。保留旧版、数据库卷、镜像、附件、私有配置和恢复点。全程最多一个写入者，阻断外部请求、节点和管理入口，等待发布与在途上传结束。连到真实桶的演练只允许读。遇到尚有私有暂存的演练应使用隔离副本。

## 已有单站 Compose 恢复点

1. 源站按 [单机备份手册](../single/backup.md)生成可信的 `nwuicu-single-v1` 恢复点。备份后旧服务会恢复，最终迁入前先在外层阻断流量和其他写入者，核对停写后不再有队列变化或新任务。必要时重新冻结并制作最终点。确认旧站已停写后再开始接管。保留原始发布镜像与静态制品。
2. 核实是 PG17、单业务库、全部业务表位于 public，源数据库使用 UTF8、libc、`en_US.utf8` 排序和字符分类。旧格式缺少 locale 记录，在源库核对 `SELECT pg_encoding_to_char(encoding),datlocprovider,datcollate,datctype FROM pg_database WHERE datname=current_database()`。按可信渠道核对归档清单 SHA-256。
3. 新建独立代号、空集群与空数据目录。按[主手册](README.md)设置目标私有配置，保留签名密钥、站点身份、私有暂存与主桶命名空间。主机名、路径及代理地址按原生部署设置。按[制品手册](release.md)安装与恢复点同一提交的程序和完全一致的前端，沿用原有静态清单。跳过 `init`。本步骤要求没有 `current`，不要在旧站目录中执行。
4. 按下方命令恢复。`POINT` 为物理绝对路径，仅 root 可读。若为演练且无私有暂存，使用 `NWU_MODE=web` 和 `restore "$POINT" --from-compose --rehearsal`。已在 R2 运行的站点按[主桶清单和随机抽样](backup.md#r2-核验)验收。常规恢复按需补齐私有暂存，须有相应权限。旧版程序仍可能完整回读主桶，预先核对版本。

```bash
set -euo pipefail
umask 077
printf '%s  %s\n' "$POINT_SHA256" "$POINT/manifest.json" | sha256sum -c -
site_ctl restore "$POINT" --from-compose
```

恢复流程先校验旧点、源库表清单与安装的前端摘要。再用非特权角色单事务导入业务库，核对表计数、扩展、目录、图片和投稿。完成后保持维护状态，复核下文项目再执行 `site_ctl resume` 与 `site_ctl status`。确认入口、开机启动和独立备份均已就绪。

## 有独立逻辑归档的 Rust 站点

未由标准单站工具管理的站点需要专门核对。保留原站所有文件及角色、业务库和统计库快照。以下仅适用于相同 Rust 版本、PG17 和已确认的同一份 R2 权威目录。旧 Django 或自行改过表结构的站点先执行[历史库验证](../rust-migration.md)。不要将非标准归档伪装成原生恢复点。

- 在停写窗口按实际容器 ID 核对站点。使用 `pg_dump -Fc --no-owner --no-privileges` 导出单业务库，同时保存 `pg_restore --list`、三个本地数据目录、私有暂存、配置、完整文件清单和 SHA-256。对归档执行 `pg_restore --exit-on-error -f /dev/null`，对本地文件逐项核对。核对 R2 主桶标识、访问配置及已有外部同步状态。停止旧容器前确认快照可用。只有确定整机不再需要容器且获得授权时才停止 Docker 服务与套接字。
- 目标使用新集群和空目录，DBA 已预装 `pg_trgm`。从可信 `site.dump` 生成清单，排除仅 DBA 可写的扩展注释。使用独立 0600 `PGPASSFILE` 让应用角色恢复，禁止在命令行或日志展示密码。先在单独空实例验证，失败现场保留。下列命令需要预先确认目标确实为空。

```bash
PG=/usr/lib/postgresql/17/bin
"$PG/pg_restore" --list "$SOURCE/site.dump" > "$WORK/site.list"
grep -v ' COMMENT - EXTENSION ' "$WORK/site.list" > "$WORK/restore.list"
PGPASSFILE="$PASSFILE" "$PG/pg_restore" -w -h 127.0.0.1 -p "$DB_PORT" \
  -U "$DB_USER" -d "$DB_NAME" --no-owner --no-privileges --single-transaction \
  --exit-on-error --use-list "$WORK/restore.list" "$SOURCE/site.dump"
```

- 将已核实的本地媒体、匿名暂存和工作目录复制到准备好的独立挂载，保留空目录，拒绝链接及特殊文件。目录 0700、文件 0600，归本站服务用户所有。确认真实私有暂存仍完整可读。源和目标应使用相同存储模式。
- 在启动前核对数据和序列。非标准归档不会自动撤销 `pending_cleanup` 中的私有暂存清理任务。若有旧任务，先保持停写和后台任务隔离，逐项核实后处理。更新查询统计后执行 `site_ctl preflight "$REV"`。新站无链接时执行 `site_ctl activate "$REV"`。若在原目录接管已核验的旧静态链接 `current -> releases/<同一完整提交>`，使用 `site_ctl activate "$REV" --from-static`。仅此动作允许替换该形式的旧链接。接管前原应用已停止且端口空闲。

## 业务一致性和撤回

同一 PG 主版本和相同表结构下，分别从两端运行下面的检查。容器源端用 `docker exec -i` 对已核实的数据库执行同一条 psql 命令。源端和目标端都保持停写。保留结果于私有目录。

```bash
runuser -u postgres -- /usr/lib/postgresql/17/bin/psql -XAtqw -p "$DB_PORT" \
  -d "$DB_NAME" < "$TOOLS/native/compare.psql" > "$WORK/target.rows"
cmp "$WORK/source.rows" "$WORK/target.rows"
```

[compare.psql](compare.psql) 对 public 每行的 JSON 取 SHA-256，按摘要排序后聚合，保留重复行，比较表行数以及序列最后值和使用标志。按表扫描，会读取预览正文并使用排序空间。超大表分段校验，避免单个聚合结果超过 PostgreSQL 字段上限。务必在执行 R2 校验、重建索引、自动清理和用户访问前比对原始导入。恢复工具内置检查后，核实每个变化项。清单 LIST 和抽样 GET 会更新 `common_r2dailyusage` 的 A 类与 B 类操作计数。历史恢复可能撤销待执行的私有暂存清理任务。逐项解释差异，不能笼统跳过整表。

完成[验收清单](README.md#验收与监控)后才允许新写入。失败且没有新增业务时，保持维护、停止新应用，恢复旧静态入口和原配置，核实旧数据库身份及健康，按原手册启动旧站，再恢复流量。若已写入，先备份新状态并核对差异，按业务补齐增量，禁止直接覆盖。完成后对新站创建一次原生备份并演练恢复。
