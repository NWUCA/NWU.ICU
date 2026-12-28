# 历史库切换和验证

## 适用范围

从 `feat/single-host-recovery-r2` 的业务模型迁入。保留原始主键、外键、文件 UUID、存储摘要、投稿所有者、用户资料、审核记录、历史通知和时间戳。迁移只对已有业务表补列、约束和索引，加入新表并复制授权。新安装不会创建旧框架会话、权限表或 ZIP 任务表。已有库保留这些表供离线核查，无需旧应用参与服务。非常早期的快照若缺列或关键关系不符，事务失败，须从对应历史版本取得完整的业务导出。

### 增量迁移账本与回滚

已有 Rust 库首次升级时，`migrate --plan` 会在需要登记的步骤末尾列出 `[ ] migration ledger`。仅出现这一项也需要按站点发布手册停写、备份并执行迁移。原生和单机工具使用 `upgrade --migrate`，独立 gateway 站点使用一次性容器。运行 `migrate --check` 和 `check` 后再启动。全新安装与首次接管使用相同的增量步骤。

- 原有 `nwu_rust_schema` 保持唯一的 v1 记录及原指纹。`nwu_rust_migrations` 逐项记录增量版本、名称、DDL 摘要和登记时间。无账本旧库可补建缺失表，已有增量表须先通过列类型、非空性、默认值和关键约束检查。接管旧库时登记时间表示核验时间。
- 首版账本在同一事务中登记 v3 至 v8，缺少其中任何一项都会中止。下载统计 v2 可在首次开启时补登。已经登记的统计表在停用统计后仍须保留。
- 回滚到兼容的旧版时保留两张表，先用目标版本执行只读检查。不要删除账本或修改 v1 指纹。再次升级仍可修复旧版写入后过期的评价搜索数据。
- 若发现已登记的业务表缺失、结构不符、未知版本、历史缺口或摘要不符，停止切换，核对发布制品和完整备份。不要手工补写账本或新建空回执表，丢失的回执会影响消息、回复和投稿编辑的重试确认。
- 新增变更在 [增量步骤](../src/db/extensions.rs) 中追加版本，已登记的 DDL 保持不变。同步更新[单机迁入允许的计划](single/adopt.py)与升级、回滚测试。

### 前端监控升级

v9 在 `[ ] frontend monitoring` 步骤创建 `nwu_frontend_events` 和发生时间索引。v10 在 `[ ] frontend diagnostics` 步骤为该表增加可空的 `error_context jsonb` 列。旧客户端仍可提交不含诊断信息的事件，旧记录保留空值。新装自动执行这两步。

按站点手册核对备份和迁移计划，在隔离副本上验证迁移和回退版本的 `migrate --check`。只认识到 v9 的程序会因未知的 v10 拒绝启动。升级前准备兼容 v10 的回退制品，保留账本、监控表和诊断列。原生与单机站点使用 `upgrade --migrate`。升级后用合成异常验证[前端监控](../../frontend/docs/performance.md)的诊断字段、旧格式写入与管理权限。

监控表随业务库备份，定时任务每 10 分钟最多清理 2,000 条发生时间早于 30 天前的记录。恢复点中的历史记录遵循备份保留周期。

### 评价搜索升级

已有 Rust 库的 `migrate --plan` 若在 `[X] 001` 后显示 `[ ] review search`、`[ ] submission receipts`、`[ ] course classification` 或 `[ ] course indexes`，请按对应发布手册在停写窗口备份并迁移。原生和单机工具执行升级时都要显式加 `--migrate`。所有变更在同一事务内完成。

- `course classification` 创建课程名规范化函数、非唯一索引和分类更正申请表 `nwu_course_classification_requests`。保留同名课程、教师绑定、学院编号和原分类。备份包含申请表。迁移前后在同一快照上比对学院 ID 与名称、课程 ID 与所属学院、教师关系和评价归属。检查同名课程按完整授课组合分别展示，分类申请可由超级管理员在 `/admin/course_assessment/classification/` 核对。
- `course indexes` 可紧跟 `course classification`，也可单独出现。它创建 `public.nwu_course_parts(text)`，提取去空格、统一括号后的连续一字和二字片段。五个索引分别支持课程代码转大写后精确匹配、规范化课名的三元组匹配、短词片段 GIN 查找，以及评分和热门两种排序。两个排序索引都包含 `like_count` 和 `id`，用于同分或同热度时稳定分页。
  评分变化会影响多门课的标准化评分。迁移仅在定义与原版一致时移除 `normalized_rating` 的默认单列索引，保留评分数据。课程表设置 `fillfactor=60` 并执行 `ANALYZE`。新写入的数据页会预留空间供后续更新，表可能变大，已有页面不强制重写。若另有自定义评分索引，需单独评估写入成本。
  迁移期间需停写，部分操作还会阻塞读取。先在同规模副本测量耗时，除停写备份外还需为新增索引、WAL 和临时文件预留磁盘空间。全新安装和首次接管会自动建索引。已有 Rust 库仅升级此项时，无需另跑 `reindex`。迁移后运行 `migrate --check`，复核短词、大小写混合的课程代码、全半角括号、拼音混输及评分和热门列表的跨页顺序。回滚兼容的旧版时可保留新函数、索引及填充率，旧版不要求恢复标准化评分索引。
- `review search` 从原 HTML 分批提取显示文字，更新拼音和全文向量。首次升级到支持段落边界的版本时，已有 `visible_text` 的库也会新增 `search_layout_at` 并全量回填。保留原 HTML、匿名选择、评价时间和已有子串索引。迁移会锁表，先在副本测量耗时、WAL 和临时空间。完成后运行 `migrate --check`，验证跨加粗标签的词可搜索并高亮，跨段落的两个词不会拼成一个命中。
- `submission receipts` 新建 `nwu_submission_receipts`。私信和评价回复的幂等回执与原消息在同一事务写入，包含提交标识、目标、摘要和响应编号等元数据，不保存第二份正文。随业务库一起备份和恢复。旧版本不使用回执，回滚期间避免对已成功的提交重复发送。

升级后用两个账号核对匿名楼主跟帖、他人看到的回复和站内通知。回滚到不支持匿名回复的版本时，保留新增表和索引，暂停分类审核并限制留言写入，防止旧页面公开署名。再次升级后先复核待处理申请与当前授课组合，再恢复审核。

从 Django 首次接管时，迁移先只填充新增列，待原列核验完成后按下文运行 `reindex`。新版前后端应一并切换，旧页面更新或删除评价时需重新载入，提交时须带原 `review_id` 和 `version`。冲突返回 409，用户可以复制未提交的草稿后重载。

回滚到旧 Rust 版后，旧版新增或修改评价不会更新 `search_layout_at`。再次升级前先停写，重新运行 `migrate --plan`。若仍显示 `[ ] review search`，请按上面的步骤带 `--migrate` 升级。已有段落索引版本时只修复缺少可见文字或检索版本落后的行。检查通过前不会启动新版服务。若旧版还单独执行过 `reindex`，请在新版迁移后再做一次全量 `reindex`，因为仅重算旧向量不会更新评价修改时间。

### 投稿编辑回执升级

已有 Rust 库的 `migrate --plan` 若显示 `[ ] upload edit receipts`，先按站点手册备份业务库和投稿暂存，再迁移。原生和单机 Compose 工具使用 `upgrade` 的 `--migrate` 选项。独立 gateway 站点按[生产手册](production-runbook.md#8-迁移和核心启动)在一次性容器中执行 `migrate`、`migrate --check` 和 `check`。全新安装和首次接管会自动建表。

新表 `nwu_upload_edit_receipts` 与投稿修改在同一事务写入，记录用户、编辑请求 UUID、投稿编号、提交后的版本和内容摘要，不复制文件，也不回填历史编辑。随业务库备份和恢复。新建投稿仍使用原有的 `client_request_id`。旧页面未提供 `edit_request_id` 时仍检查版本，无法凭回执确认编辑结果。

在隔离环境编辑测试投稿，模拟提交后响应丢失。确认页面能查回本人的回执，同一编辑重试后只增加一个版本。若首次查回执也失败，待网络恢复后使用“核对保存结果”。即使剩余额度为零，也应能查回回执，无需再次上传。兼容回退可保留新表。旧版服务不读写编辑回执，切换或回退期间遇到结果不明的保存，先刷新记录核对最新文件和版本，避免重复提交。

### 资料索引升级

已有 Rust 库在 `migrate --plan` 中显示 `[ ] resource index changes` 时，先迁移再启动新版服务。该项适用于本地、镜像和 R2。迁移会新建 `nwu_resource_index_change`，补齐 `resource_index_revision` 的单行记录并增加 `directory_revision` 列。它不搬动文件、复制 R2 对象或预先生成搜索索引。新装和首次接管会自动创建这些结构。

1. **备份与迁移。** 按站点手册检查全部待迁移项、业务库备份及匹配的存储恢复点。原生和单机 Compose 站点在升级命令中加 `--migrate`，工具会停服并制作恢复点。独立 gateway 站点按[生产手册](production-runbook.md#8-迁移和核心启动)在一次性容器中执行 `migrate`、`migrate --check` 和 `check`。迁移或检查失败时停止切换，保留现场。
2. **切换与补齐。** 前后端和后台进程使用同一提交。等旧进程全部退出后再开放目录重命名。若新版 Web 曾与不记录资料变更的旧 R2 写入进程同时运行，切换完成后在管理后台“目录索引”点击一次“重建索引”，或在独立 gateway 发布会话中执行一次 `dc exec -T web /nwuicu index`。旧进程的写入只更新全局存储版本，新版 Web 可能漏掉这段时间的变更。停服升级且没有其他写入者时无需此步。课程和评价使用的 `reindex` 不处理资料。
3. **验收。** 用已有公开和受限样本检查浏览、投稿选目录、搜索和网站地图。第一次搜索或访问网站地图会加载全部资料元数据，复查后续请求和内存占用。在隔离环境先搜索，再审核一份测试投稿，等待发布成功，确认无需手动重建即可搜到并下载。给测试目录改名后核对子项新路径、访问权限、投稿黑名单及待审投稿目标。旧链接会失效，避免用正式目录试改名。
4. **回退。** 兼容的旧 Rust 版可保留新增表和列。回退程序不会撤销目录改名、权限变动或已发布投稿。发生写入后先停写，核对数据库与实际存储，按站点回滚流程处理。再次升级时即使迁移计划为空，也要检查是否有上述 R2 进程重叠。

本地和镜像模式下，目录改名需要 Web 进程对父目录有写入和遍历权限。Linux 挂载还需支持 `renameat2` 的 `RENAME_NOREPLACE`，上线前用同类型挂载演练。详见[索引刷新条件](resource-browser.md#搜索索引)和[目录改名限制](resource-browser.md#管理文件)。

### 先备份并停止写入

1. 按[生产手册](production-runbook.md)确认当前提交、容器、数据库名、卷、存储模式、站点域名与 Passkey RP ID。保留旧版运行配置、浏览器 Cookie 名和原签名密钥。禁止将密钥或私有清单写到 Git。
2. 业务库与启用的统计库都要做 PostgreSQL 自定义格式备份，独立保存角色、授权、对象清单、SHA-256 和发布信息。核对 `pg_restore --list` 和可恢复性。备份媒体、资料、图片、页面预览，分别列出本地匿名卷和私有投稿桶内待审文件。仅恢复数据库无法找回缺失正文。
3. 首次演练仅使用副本。正式切换另开维护窗口，阻止新写入，等待在途下载、审核和发布完成，按旧版手册停止旧调度器和 worker，核实没有其它写入者。停写后再做一份最终备份并重新校验。禁止在未测试的数据目录上更换 PostgreSQL 发行版。

### 切换前的投稿与配置检查

停止接收新写入后，在旧业务库检查以下两个计数，均应为零。普通待审投稿保留，不需要为了迁移提前批准。

```sql
SELECT count(*) FROM common_resourceuploadrequest WHERE status = 'publishing';
SELECT count(*) FROM common_resourcepublishjob WHERE status IN ('pending', 'processing', 'retry');
```

另用以下查询找出可能保留旧发布路径的失败投稿。逐件比对旧目标、暂存和发布日志，勿仅凭该字段重置审批结果。

```sql
SELECT DISTINCT r.id FROM common_resourceuploadrequest r
JOIN common_resourceuploadfile f ON f.upload_request_id = r.id
WHERE r.status = 'publish_failed' AND f.published_path <> '';
```

若旧进程在写入正文后中断，先在原版本核对发布记录、暂存、目标和摘要，完成或撤销在途任务后重新取快照。扫描发现旧版 `.<文件名>.nwuicu-<编号或 upload>.part` 或 Rust 的 `.nwu-publish-*` 时须停止接管。不要按文件名直接清理，也不要把同名同内容视为已发布。

Rust 在写入第一件文件前检查整批路径，逐层比较大小写和 Unicode 归一化后的名称。冲突时保留暂存，审核员可根据提示调整目标再试。本地发布用同目录硬链接识别本次任务，备份和恢复须保留硬链接关系。若中断后暂存也损坏，检查日志中的 `preserved private publication copy` 和私有 `MEDIA_ROOT/resource_uploads/recovered-*`。副本可能只是残片，先与原清单核对大小和 SHA-256，再决定恢复或清理。R2 上因网络中断而没有目录引用的对象按存储核验流程保留，不可直接删除共享正文。

设置 `FRONTEND_URL` 为用户访问的前台地址。社区 Telegram 通知链接优先用它，缺失时用 `SITE_ORIGIN`。投稿通知和账号邮件仍应显式配置 `FRONTEND_URL`。用 `/nwuicu check` 预检限流配置，兼容 `10/hr` 和 `5/min`。显式空值会停用对应限流项，需要默认值时应移除该变量。富文本超限静态图片由浏览器尝试缩小，动画或无法解码的格式需手动处理或改传附件。服务端保持 1600 万像素和 96 MiB 解码预算。

### 在隔离环境验证旧快照

从 `backend/` 执行。`DUMP` 指可信的业务库自定义归档，`DUMP_SHA256` 从独立保存的清单取值。机器须有足够内存容纳恢复后的数据、索引和临时排序，默认临时卷容量为 2 GiB。旧归档具有可执行的 SQL，禁止使用来历不明的输入。

```bash
docker build --target runtime -t nwuicu-rust:local .
RUST_IMAGE=nwuicu-rust:local bash scripts/rehearse.sh "$DUMP" "$DUMP_SHA256"
```

[演练脚本](../scripts/rehearse.sh)强制新项目、测试环境、内部网络、无映射端口、官方 PostgreSQL 17 和临时内存数据目录。脚本先在单独的空库依次运行站点配置预检、迁移计划、初始化、版本检查与完整检查。历史库另行恢复，随后按升级顺序复查。只在容器里恢复。停止隔离数据库后临时内存目录消失。不会启动业务 HTTP、定时器、邮件、对象同步或通知发送。

- 先校验归档摘要。对 `pg_restore --list` 只过滤旧中文解析器扩展、对应扩展注释和 `public.chinese_zh` 搜索配置。原始归档不变。未知扩展或残余依赖会使恢复失败。不能用忽略错误或删表的方式继续。
- 记录源表的列顺序、行数、按行 SHA-256 排序后的整表摘要，以及所有原序列的 `last_value` 和 `is_called`。每一行都参与，重复记录也参与。检查只覆盖 `public` 里的原表和列，新增列不参与。极大表按表聚合摘要需要额外工作空间，可将大表按主键等分后分段校验。
- 依次执行 `migrate --plan`、`migrate`、`migrate --check`、再次 `migrate`。前后表摘要或原序列发生任何差异、授权缺失、必需列缺失即失败。另报告口令格式分布和授权映射数量，不输出用户内容。口令统计列为格式、数量、启用数量。空串仍拒绝登录，有可用主邮箱的账户可走邮件重置。另按顺序报告空口令启用账户中员工、超级管理员、主邮箱为空及同邮箱有更早启用账户的数量。后两类无法正常自助重设，须单独核实身份。遇到未知口令格式，先离线确认兼容或安排安全重置。
- 通过原始数据检查后，在隔离副本上连续两次执行 `reindex`，分别对教师、课程和评价除 `pinyin`、`search_vector` 以外的列做原值核对。第二轮全表摘要须与第一轮重建结果一致。最后执行 `ANALYZE`。
- 直接授权和组授权按应用名与代码展开为 `nwu_permissions`，覆盖举报、公告、投稿审核、资料管理与 Telegram 配置。保留员工和超级管理员标记。旧框架管理站点对象级权限不自动扩大为上述权限。逐个角色核对最小授权，重点检查同名代码、禁用账号和仅组授权的账号。超级管理员进入后台也需 Passkey 验证。
- 原登录态、旧验证码、未发送的短期认证令牌和已签发的下载链接不会转换。用户需重新登录，重新申请激活、找回密码或绑定链接。已有凭据与计数继续保留。旧标签页的服务端 ZIP 任务不续跑，刷新后由浏览器重新选择。

### 使用原库或新建标准 PostgreSQL 实例

生产默认保留原数据库镜像、卷和数据库进程。使用已推送且校验过的固定镜像，在[发布预检](verify-release-compose.py)通过并有可恢复快照后，按[更新步骤](quick-update.md)通过一次性 web 容器执行计划、迁移和检查。应用管理命令在 `/nwuicu`，已有业务库不要执行 `init` 或 `serve`。

需要迁离旧中文扩展时，使用另一套空的官方 PostgreSQL 17 实例和新数据库目录。先按备份清单恢复专用角色，核对数据库编码、排序规则、默认全文检索配置、时区和权限。在已核实为空的目标业务库上，以预先创建的业务所有者恢复。下列命令从隔离目标机执行，`PGSERVICE` 必须指向此次新建的维护目标，`WORK` 是权限 0700 的新目录。核对清单差异后才允许导入。统计库与业务库分开恢复，使用各自的角色和原始目录清单。

```bash
set -euo pipefail
: "${PGSERVICE:?}" "${WORK:?}" "${DUMP:?}" "${DUMP_SHA256:?}"
test "$(sha256sum <"$DUMP" | cut -d' ' -f1)" = "$DUMP_SHA256"
psql -X -v ON_ERROR_STOP=1 -c 'SELECT current_database(),current_user,version()'
test "$(psql -XAt -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM pg_tables WHERE schemaname NOT IN ('pg_catalog','information_schema')")" = 0
pg_restore --list "$DUMP" > "$WORK/source.list"
sed -E '/ (EXTENSION - zhparser|COMMENT - EXTENSION zhparser|TEXT SEARCH CONFIGURATION public chinese_zh)( |$)/d' "$WORK/source.list" > "$WORK/restore.list"
diff -u "$WORK/source.list" "$WORK/restore.list" || test "$?" = 1
```

```bash
pg_restore --dbname="service=$PGSERVICE" --use-list="$WORK/restore.list" \
  --single-transaction --exit-on-error --no-owner --no-acl "$DUMP"
```

目标所有者需可安装 `pg_trgm`，否则由数据库管理员提前提供。`--no-owner --no-acl` 只适用于已确认由专用角色接管的目标。另行恢复备份中经确认的授权，核对角色、RLS、序列、扩展、触发器和对象计数。比较源、目标与演练的原列摘要。新实例的选择和切换需要独立变更窗口，不在日常更新中重建或替换运行中的数据库。

### 放行条件与回滚界限

1. 核对原列摘要后，运行 `reindex` 重建评价显示文字、拼音和全文向量，通过原值校验后运行 `recount-reviews`，按有效评价修复历史计数和最近评价时间。复跑应为零。再做 `ANALYZE` 和 `index`。此后拼音和向量可能与旧版不同。核查中文、拼音、混输、多音字和首尾页。用样本核对评级、软删除、私密回复、消息、管理员权限、待审投稿和审批重试。
2. 依照[恢复说明](recovery.md)校验媒体、资料、空目录、本地图片和 R2 引用。首次迁入旧 R2 目录时，在停写状态用 `storage verify --full --verify-staging` 核对全部引用正文及暂存，预留回读流量。[单机首次接管](single/adopt.md)已自动执行完整核验，无需重复。后续常规恢复按[清单和随机抽样](native/backup.md#r2-核验)检查主桶。核对 `staging_missing`、`staging_unverified` 和失败队列。存在缺失或未解释差异时保持维护。
3. 仅用新应用验证。检查登录、邮件、Passkey、公告、下载权限、Range、浏览器 ZIP、旧地址和前后端提交。核对数据库和域名没有指错。按[验收步骤](release-validation.md)依次切换 HTTP、资源 worker 和 cron，再观察至少 15 分钟。
4. 导入失败时保留归档、目标卷和日志，定位原因后在另一空目标重演。原地迁移事务失败自动回滚。迁移后还没有新写入时可按原手册恢复旧实例、文件、配置和固定镜像。已发生写入后先停写并另存快照，核对两边增量、口令升级、提交与通知。优先向前修复。退回旧库前必须有经过验证的增量回放或明确的数据处置决策，不能只换镜像或直接覆盖库。
