//! One row per file transfer. Client observations and the bytes
//! actually streamed by this process have independent writers.
use super::*;
use futures_util::TryStreamExt;
use std::time::Instant;
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

const MAX_MS: i64 = 86_400_000;
const PENDING: u32 = 32;
static SLOTS: Semaphore = Semaphore::const_new(PENDING as usize);

pub(super) fn enabled() -> bool {
    flag("DOWNLOAD_STATS_ENABLED", false)
}

pub(crate) fn available() -> bool {
    enabled() && remote()
}

// Reject bad retention settings before starting cleanup. A nonzero day count
// always allows the default 24-hour query and fits PostgreSQL's hour parameter.
pub(crate) fn retention_days(value: &str) -> anyhow::Result<i32> {
    value
        .trim()
        .parse::<std::num::NonZeroU16>()
        .map(|days| i32::from(days.get()))
        .map_err(|_| {
            anyhow::anyhow!("DOWNLOAD_STATS_RETENTION_DAYS must be an integer in 1..=65535")
        })
}

fn retention_hours(app: &App) -> i32 {
    app.download_stats_retention_days * 24
}

fn client_ip(actor: &Actor) -> Option<String> {
    actor
        .ip
        .parse::<std::net::IpAddr>()
        .ok()
        .map(|ip| ip.to_canonical().to_string())
}

fn key(path: &str) -> Vec<u8> {
    Sha256::digest(store::key(path)).to_vec()
}

// Sign separate capabilities for submitting browser measurements and
// associating a same-origin response. Never put the report token in a URL.
fn proof(app: &App, actor: &Actor, id: Uuid, purpose: &str) -> Result<String> {
    let tag = delivery::mac(app, purpose, &format!("{id}\n{}", actor.id()))?;
    Ok(format!("{id}.{tag}"))
}
fn verify(app: &App, actor: &Actor, token: &str, purpose: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(token.split_once('.')?.0).ok()?;
    let signed = proof(app, actor, id, purpose).ok()?;
    bool::from(signed.as_bytes().ct_eq(token.as_bytes())).then_some(id)
}

// Never make a successful grant contingent on telemetry availability.
async fn recorded(
    query: impl Future<Output = std::result::Result<sqlx::postgres::PgQueryResult, sqlx::Error>>,
) -> bool {
    match tokio::time::timeout(Duration::from_millis(250), query).await {
        Ok(Ok(row)) => row.rows_affected() == 1,
        _ => {
            tracing::warn!("download metric write skipped");
            false
        }
    }
}

pub(super) async fn begin(
    app: &App,
    actor: &Actor,
    e: &Entry,
    direct: bool,
    preview: bool,
    result: &mut Value,
) {
    result["route"] = json!(if direct {
        "r2"
    } else if remote() {
        "relay"
    } else {
        "local"
    });
    // Native inline transfers are metered on GET. Only a browser-managed
    // preview needs a grant for its direct bytes and potential handoff.
    if !available() || (preview && !direct) {
        return;
    }
    let initial = if preview {
        "preview"
    } else if direct {
        "r2"
    } else {
        "relay"
    };
    let id = Uuid::new_v4();
    let insert = sqlx::query(
        "INSERT INTO nwu_download_metrics(id, resource_key, size, initial, client_ip)
         VALUES($1, $2, $3, $4, $5::text::inet)",
    )
    .bind(id)
    .bind(key(&e.path))
    .bind(e.size)
    .bind(initial)
    .bind(client_ip(actor));
    if !recorded(insert.execute(&app.db)).await {
        return;
    }
    if let Ok(token) = proof(app, actor, id, "download-report") {
        result["stats_token"] = json!(token);
    }
    if !direct {
        attach(app, actor, id, e, preview, result);
    }
}

fn stream_purpose(e: &Entry, preview: bool) -> String {
    let kind = if preview { "preview" } else { "download" };
    format!("{kind}-stream:{}", e.path)
}

fn attach(app: &App, actor: &Actor, id: Uuid, e: &Entry, preview: bool, result: &mut Value) {
    if let (Ok(tag), Value::String(url)) = (
        proof(app, actor, id, &stream_purpose(e, preview)),
        &mut result["url"],
    ) {
        url.push_str("&meter=");
        url.push_str(&tag);
    }
}

fn reason(s: &str) -> bool {
    matches!(s, "slow" | "stall" | "connect_error" | "interrupted")
}

pub(super) async fn attempt(
    app: &App,
    actor: &Actor,
    e: &Entry,
    data: &Value,
    same_origin: bool,
    preview: bool,
    result: &mut Value,
) {
    result["route"] = json!("relay");
    if !enabled() {
        return;
    }
    let Some(id) = data["stats_token"]
        .as_str()
        .and_then(|s| verify(app, actor, s, "download-report"))
    else {
        return;
    };
    let (Some(why), Some(at), Some(ms)) = (
        data["reason"].as_str(),
        data["trigger_at"].as_i64(),
        data["trigger_ms"].as_i64(),
    ) else {
        return;
    };
    if !reason(why) || !(0..=e.size).contains(&at) || !(0..=MAX_MS).contains(&ms) {
        return;
    }
    // A fresh handoff can follow a lost authorization response or a broken
    // relay. Keep the original trigger and use the same server meter.
    let update = sqlx::query_scalar::<_, String>(
        "UPDATE nwu_download_metrics SET reason=coalesce(reason,$2),
         trigger_at=coalesce(trigger_at,$3),trigger_ms=coalesce(trigger_ms,$4)
        WHERE id=$1 AND resource_key=$5 AND size=$6 AND initial=$7 AND status IS NULL
        AND started_at > now()-interval '1 day' RETURNING reason",
    )
    .bind(id)
    .bind(why)
    .bind(at)
    .bind(ms)
    .bind(key(&e.path))
    .bind(e.size)
    .bind(if preview { "preview" } else { "r2" });
    match tokio::time::timeout(Duration::from_millis(250), update.fetch_optional(&app.db)).await {
        Ok(Ok(Some(first))) => {
            result["metric_reason"] = json!(first);
            if same_origin {
                attach(app, actor, id, e, preview, result);
            }
        }
        Ok(Ok(None)) => {}
        _ => tracing::warn!("download metric write skipped"),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    stats_token: String,
    status: String,
    reason: Option<String>,
    #[serde(default)]
    diagnostics: Vec<String>,
    direct_bytes: i64,
    relay_bytes: i64,
    direct_ms: i64,
    relay_ms: i64,
    range_start: Option<i64>,
    resume_at: Option<i64>,
}
impl Report {
    // Closed vocabulary only. Do not accept arbitrary browser errors, URLs,
    // duplicate events or client-supplied labels in the service log.
    fn valid_diagnostics(&self) -> bool {
        self.diagnostics.iter().enumerate().all(|(i, event)| {
            matches!(self.status.as_str(), "complete" | "failed")
                && !self.diagnostics[..i].contains(event)
                && match event.as_str() {
                    "refresh_failed"
                    | "part_failed"
                    | "handoff_timeout"
                    | "relay_connect_failed"
                    | "relay_interrupted" => true,
                    "local_write_failed" => self.status == "failed",
                    _ => false,
                }
        })
    }

    fn valid(&self) -> bool {
        let bounded = |v: i64| (0..=MAX_MS).contains(&v);
        matches!(
            self.status.as_str(),
            "progress" | "complete" | "failed" | "cancelled"
        )
            && self.valid_diagnostics()
            && self.reason.as_deref().is_none_or(reason)
            && self.direct_bytes >= 0
            && self.relay_bytes >= 0
            && self.direct_bytes.checked_add(self.relay_bytes).is_some()
            && bounded(self.direct_ms)
            && bounded(self.relay_ms)
            && (self.direct_bytes == 0 || self.direct_ms > 0)
            && (self.relay_bytes == 0 || self.relay_ms > 0)
            && self
                .range_start
                .is_none_or(|v| (0..=self.direct_bytes).contains(&v))
            // Completed, verified R2 tail parts can be reused after the
            // relay fills a gap. Only the prefix precedes the handoff.
            && self.resume_at.is_some() == (self.relay_bytes > 0)
            && self.resume_at.is_none_or(|at| (self.range_start.unwrap_or(0)..=self.direct_bytes).contains(&at))
            && (self.range_start.is_none() || self.reason.is_some())
    }
}

pub(super) async fn report(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    data: bytes::Bytes,
) -> Result {
    if !enabled() {
        return Ok(ok(json!({"accepted":false})));
    }
    let r: Report = serde_json::from_slice(&data).map_err(|_| invalid("report"))?;
    let id = verify(&app, &a, &r.stats_token, "download-report").ok_or_else(delivery::denied)?;
    if !r.valid() {
        return Err(invalid("report"));
    }
    let total = r.direct_bytes + r.relay_bytes;
    // Progress replaces cumulative counters on the grant. Leave status NULL
    // so a later handoff or terminal report can still claim it. Only an
    // authorized handoff can set the reason before the terminal report.
    // PostgreSQL rechecks the predicate after any concurrent writer.
    let accepted = recorded(
        sqlx::query(
            "UPDATE nwu_download_metrics SET status=nullif($2,'progress'),
        reason=CASE WHEN $2='progress' THEN reason ELSE coalesce(reason,$3) END,
        direct_bytes=$4,direct_ms=$5,relay_bytes=$6,relay_ms=$7,range_start=$8,resume_at=$9
        WHERE id=$1 AND status IS NULL AND started_at > now()-interval '1 day'
        AND ($10 <= size AND ($2 <> 'complete' OR $10=size))
        AND ($2 <> 'progress' OR direct_ms IS NULL OR (
            direct_bytes<=$4 AND direct_ms<=$5 AND relay_bytes<=$6 AND relay_ms<=$7
            AND (direct_ms+relay_ms < $5+$7 OR direct_bytes+relay_bytes < $10)))
        AND (reason IS NULL OR reason=$3)
        AND ((initial IN ('r2','preview') AND ($6=0 OR (reason IS NOT NULL AND $8 IS NOT NULL)))
          OR (initial='relay' AND $4=0 AND $3 IS NULL))",
        )
        .bind(id)
        .bind(&r.status)
        .bind(r.reason)
        .bind(r.direct_bytes)
        .bind(r.direct_ms)
        .bind(r.relay_bytes)
        .bind(r.relay_ms)
        .bind(r.range_start)
        .bind(r.resume_at)
        .bind(total)
        .execute(&app.db),
    )
    .await;
    if accepted && !r.diagnostics.is_empty() {
        tracing::warn!(status = %r.status, diagnostics = ?r.diagnostics, "download client diagnostics");
    }
    Ok(ok(json!({"accepted":accepted})))
}

// Count chunks once as the HTTP body is consumed. Dropping the stream on
// disconnect records the partial total, not Content-Length or the object size.
struct Meter {
    db: PgPool,
    ip: Option<String>,
    id: Uuid,
    file: Vec<u8>,
    size: i64,
    kind: &'static str,
    start: i64,
    expected: i64,
    sent: i64,
    since: Instant,
}
impl Drop for Meter {
    fn drop(&mut self) {
        let (Ok(permit), Ok(runtime)) =
            (SLOTS.try_acquire(), tokio::runtime::Handle::try_current())
        else {
            tracing::warn!("download meter saturated");
            return;
        };
        let elapsed = i64::try_from(self.since.elapsed().as_millis())
            .unwrap_or(i64::MAX)
            .max(1);
        let query = sqlx::query(
            "INSERT INTO nwu_download_metrics AS m
            (id,resource_key,size,initial,server_start,server_bytes,server_requests,server_incomplete,server_ms,client_ip)
            VALUES ($1,$2,$3,$4,$5,$6,1,$7,$8,$9::text::inet)
            ON CONFLICT(id) DO UPDATE SET server_start=coalesce(m.server_start,excluded.server_start),
              server_bytes=m.server_bytes+excluded.server_bytes,server_requests=m.server_requests+1,
              server_incomplete=m.server_incomplete+excluded.server_incomplete,server_ms=m.server_ms+excluded.server_ms
            WHERE m.resource_key=excluded.resource_key AND m.size=excluded.size")
            .bind(self.id).bind(std::mem::take(&mut self.file)).bind(self.size).bind(self.kind)
            .bind(self.start).bind(self.sent).bind(i32::from(self.expected!=self.sent)).bind(elapsed).bind(self.ip.take());
        let db = self.db.clone();
        runtime.spawn(async move {
            let _permit = permit;
            recorded(query.execute(&db)).await;
        });
    }
}

pub(super) fn body(
    app: &App,
    actor: &Actor,
    e: &Entry,
    q: &Params,
    span: (i64, i64),
    stream: impl futures_util::Stream<Item = io::Result<bytes::Bytes>> + Send + 'static,
) -> Body {
    if !enabled() {
        return Body::from_stream(stream);
    }
    let preview = q.get("inline").is_some_and(|s| s == "1");
    let id = q
        .get("meter")
        .and_then(|tag| verify(app, actor, tag, &stream_purpose(e, preview)))
        .unwrap_or_else(Uuid::new_v4);
    let kind = if preview {
        "preview"
    } else if q.contains_key("handoff") {
        "handoff"
    } else {
        "native"
    };
    let mut meter = Meter {
        db: app.db.clone(),
        ip: client_ip(actor),
        id,
        file: key(&e.path),
        size: e.size,
        kind,
        start: span.0,
        expected: span.1,
        sent: 0,
        since: Instant::now(),
    };
    Body::from_stream(stream.inspect_ok(move |bytes| meter.add(bytes.len())))
}

impl Meter {
    fn add(&mut self, n: usize) {
        self.sent += n as i64;
    }
}

pub async fn drain() {
    drop(SLOTS.acquire_many(PENDING).await);
}

// Match the rolling hour window used by the dashboard and CLI. Limit each
// transaction so a backlog cannot tie up a connection at startup.
pub(super) async fn prune_batch(app: &App) -> sqlx::Result<u64> {
    let rows = sqlx::query(
        "DELETE FROM nwu_download_metrics WHERE id IN (
         SELECT id FROM nwu_download_metrics WHERE started_at < now()-make_interval(hours=>$1)
         ORDER BY started_at LIMIT 4096)",
    )
    .bind(retention_hours(app))
    .execute(&app.db)
    .await?;
    Ok(rows.rows_affected())
}

pub async fn prune(app: App) {
    // Keep expiring existing data even when collection has been turned off.
    if !enabled()
        && matches!(
            sqlx::query_scalar::<_, bool>(
                "SELECT to_regclass('public.nwu_download_metrics') IS NOT NULL"
            )
            .fetch_one(&app.db)
            .await,
            Ok(false)
        )
    {
        return;
    }
    loop {
        let delay = match prune_batch(&app).await {
            Ok(4096) => 5,
            Ok(_) => 900,
            Err(_) => {
                tracing::warn!("download metrics cleanup failed");
                900
            }
        };
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
}

// Only file managers with a live elevation can read per-transfer addresses.
// The optional table may not exist at all on sites without collection.
pub(super) async fn dashboard(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &actor, MANAGE).await?;
    if !available() {
        return Ok(ok(json!({"enabled":false})));
    }
    let hours = param(&q, "hours", "24")
        .parse::<i32>()
        .ok()
        .filter(|n| (1..=retention_hours(&app)).contains(n))
        .ok_or_else(|| invalid("hours"))?;
    let page = page_number(&q)?;
    let kind = param(&q, "kind", "all");
    if !matches!(kind, "all" | "download" | "preview") {
        return Err(invalid("kind"));
    }
    let path = param(&q, "path", "").trim();
    if !path.is_empty() && (path == "/" || check_path(path, false).is_err()) {
        return Err(ApiError::new(
            400,
            "path",
            "invalid",
            "请输入以 / 开头的完整文件路径",
        ));
    }
    let network = param(&q, "network", "").trim();
    if !network.is_empty()
        && network.parse::<std::net::IpAddr>().is_err()
        && network.parse::<ipnet::IpNet>().is_err()
    {
        return Err(ApiError::new(
            400,
            "network",
            "invalid",
            "请输入有效的 IP 地址或 CIDR 网段",
        ));
    }
    let mut result: Value = sqlx::query_scalar(include_str!("metrics.query"))
        .bind(hours)
        .bind((!path.is_empty()).then(|| key(path)))
        .bind(network)
        .bind(page)
        .bind(app.download_stats_retention_days)
        .bind(kind)
        .fetch_one(&app.db)
        .await?;
    app.ip_locations.annotate(&mut result, network).await;
    Ok(ok(result))
}

// CLI output omits IPs unless the operator explicitly requests them.
pub async fn stats(app: &App, args: &[String]) -> anyhow::Result<Value> {
    anyhow::ensure!(enabled(), "download stats disabled");
    let max_hours = retention_hours(app);
    let mut hours: i32 = 24;
    let mut limit: i64 = 20;
    let mut file = None;
    let mut cidr = None;
    let mut show_ip = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--with-ip" {
            show_ip = true;
            continue;
        }
        let Some(value) = args.next() else {
            anyhow::bail!("missing value for {arg}")
        };
        match arg.as_str() {
            "--hours" => hours = value.parse()?,
            "--limit" => limit = value.parse()?,
            "--path" => file = Some(key(value)),
            "--network" => cidr = Some(value.parse::<ipnet::IpNet>()?.to_string()),
            _ => anyhow::bail!(
                "download-stats [--hours 1..{max_hours}] [--limit 0..100] [--path PATH] [--network CIDR] [--with-ip]"
            ),
        }
    }
    anyhow::ensure!(
        (1..=max_hours).contains(&hours) && (0..=100).contains(&limit),
        "expected --hours 1..{max_hours} and --limit 0..100"
    );
    let result:Value=sqlx::query_scalar(r#"
        WITH recent AS NOT MATERIALIZED (
            SELECT *, initial IN ('r2','relay') AS download FROM nwu_download_metrics
            WHERE started_at >= now()-make_interval(hours=>$1)
            AND ($2::bytea IS NULL OR resource_key=$2)
            AND ($3::text IS NULL OR client_ip <<= $3::text::inet)
        ), detail AS (
            SELECT started_at, left(encode(resource_key,'hex'),12) file_key, size, initial,
                CASE WHEN resume_at IS NOT NULL THEN direct_bytes-resume_at END AS reused_tail_bytes,
                CASE WHEN $5 THEN host(client_ip) END AS client_ip,
                reason, coalesce(status,CASE WHEN direct_ms IS NOT NULL THEN 'progress' END) AS status,
                trigger_at, trigger_ms, range_start, resume_at,
                direct_bytes,direct_ms,round(1000.0*direct_bytes/nullif(direct_ms,0)) AS direct_bytes_per_sec,
                relay_bytes,relay_ms,round(1000.0*relay_bytes/nullif(relay_ms,0)) AS relay_bytes_per_sec,
                server_start,server_bytes,server_ms,server_requests,server_incomplete
            FROM recent ORDER BY started_at DESC LIMIT $4
        )
        SELECT jsonb_build_object(
            'hours',$1,'grants',count(*) FILTER (WHERE download),
            'reports',count(status) FILTER (WHERE download),
            'partial',count(*) FILTER (WHERE download AND status IS NULL AND direct_ms IS NOT NULL),
            'r2_completed',count(*) FILTER (WHERE initial='r2' AND status='complete' AND relay_bytes=0),
            'attempted',count(reason) FILTER (WHERE download),'switched',count(*) FILTER (WHERE initial='r2' AND relay_bytes>0),
            'relay_completed',count(*) FILTER (WHERE download AND relay_bytes>0 AND status='complete'),
            'reasons',(SELECT coalesce(jsonb_object_agg(reason,n),'{}') FROM
                (SELECT reason,count(*) n FROM recent WHERE download AND reason IS NOT NULL GROUP BY reason) g),
            'ips_present',count(client_ip),'server_requests',coalesce(sum(server_requests),0),
            'server_incomplete',coalesce(sum(server_incomplete),0),
            'server_bytes',coalesce(sum(server_bytes),0),
            'preview_bytes',coalesce(sum(server_bytes) FILTER (WHERE initial='preview'),0),
            'preview_direct_bytes',coalesce(sum(direct_bytes) FILTER (WHERE initial='preview'),0),
            'preview_client_relay_bytes',coalesce(sum(relay_bytes) FILTER (WHERE initial='preview'),0),
            'reused_tail_bytes',coalesce(sum(direct_bytes-resume_at) FILTER (WHERE download),0),
            'direct_bytes',coalesce(sum(direct_bytes) FILTER (WHERE download),0),
            'client_relay_bytes',coalesce(sum(relay_bytes) FILTER (WHERE download),0),
            'recent',(SELECT coalesce(jsonb_agg(to_jsonb(d) ORDER BY started_at DESC),'[]') FROM detail d))
        FROM recent"#)
        .bind(hours).bind(file).bind(cidr).bind(limit).bind(show_ip).fetch_one(&app.db).await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_are_distinct_closed_labels_and_never_trace_cancellation() {
        let valid = |status: &str, diagnostics: Value| {
            serde_json::from_value::<Report>(json!({
                "stats_token":"test", "status":status, "diagnostics":diagnostics,
                "direct_bytes":0, "relay_bytes":0, "direct_ms":1, "relay_ms":0
            }))
            .is_ok_and(|report| report.valid())
        };
        assert!(valid("failed", json!(["local_write_failed"])));
        assert!(valid(
            "complete",
            json!([
                "handoff_timeout",
                "refresh_failed",
                "part_failed",
                "relay_connect_failed",
                "relay_interrupted"
            ])
        ));
        assert!(valid("cancelled", json!([])));
        assert!(valid("progress", json!([])));
        assert!(!valid("progress", json!(["relay_interrupted"])));
        assert!(!valid("pending", json!([])));
        assert!(!valid("cancelled", json!(["part_failed"])));
        assert!(!valid("complete", json!(["local_write_failed"])));
        assert!(!valid("failed", json!(["part_failed", "part_failed"])));
        assert!(!valid("failed", json!(["part_failed\nprivate"])));
        assert!(!valid("failed", json!([{"part_failed":null}])));
    }

    #[test]
    fn retention_requires_whole_positive_days() {
        assert_eq!(retention_days(" 1 ").unwrap(), 1);
        assert_eq!(retention_days("90").unwrap(), 90);
        for invalid in ["", "0", "-1", "0.5", "30d", "65536"] {
            assert!(retention_days(invalid).is_err());
        }
    }
}
