use super::*;
use crate::traffic::Stage;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use std::time::UNIX_EPOCH;
use subtle::ConstantTimeEq;

pub(crate) fn mac(app: &App, domain: &str, data: &str) -> Result<String> {
    let key = Sha256::digest(format!("{domain}{}", app.secret));
    let mut m = Hmac::<Sha256>::new_from_slice(&key).map_err(|_| ApiError::internal())?;
    m.update(data.as_bytes());
    Ok(hex::encode(m.finalize().into_bytes()))
}
fn sign(app: &App, a: &Actor, kind: &str, claim: &str, until: i64) -> Result<String> {
    Ok(format!(
        "{until}.{}",
        mac(app, kind, &format!("{}\n{until}\n{claim}", a.id()))?
    ))
}
fn verify(app: &App, a: &Actor, kind: &str, claim: &str, ticket: &str) -> Result<()> {
    let denied = || {
        ApiError::body(
            429,
            json!({"message":"","errors":[{"field":"captcha","err_code":"captcha_required","err_msg":"操作过于频繁，请完成验证码后继续"}],"contents":{"captcha_scope":"resource_download"}}),
        )
    };
    let until = ticket
        .split_once('.')
        .and_then(|(n, _)| n.parse().ok())
        .ok_or_else(denied)?;
    if !bool::from(
        sign(app, a, kind, claim, until)?
            .as_bytes()
            .ct_eq(ticket.as_bytes()),
    ) {
        return Err(denied());
    }
    if until <= Utc::now().timestamp() {
        return Err(ApiError::new(
            403,
            "download",
            "download_ticket_expired",
            "下载链接已过期。请回到资料页，再次点击下载或预览。",
        ));
    }
    Ok(())
}
async fn gate(app: &App, a: &Actor, path: &str) -> Result<()> {
    if !gate_enabled() {
        return Ok(());
    }
    let actor = digest(a.id());
    let mut tx = app.db.begin().await?;
    let n=sqlx::query("INSERT INTO resource_gate AS g(actor,path_digest,accepted_at) VALUES($1,$2,now())
        ON CONFLICT(actor,path_digest) DO UPDATE SET accepted_at=now() WHERE g.accepted_at<=now()-$3::bigint*interval '1 second'")
        .bind(actor).bind(digest(path)).bind(number("RESOURCE_DOWNLOAD_DEDUPE_TTL",300)).execute(&mut *tx).await?.rows_affected();
    if n > 0 {
        auth::limit_in(&mut tx, a, "resource_download").await?
    }
    tx.commit().await?;
    Ok(())
}
pub fn inline_type(p: &str) -> Option<&'static str> {
    match ext(p).as_str() {
        "pdf" => Some("application/pdf"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "txt" => Some("text/plain; charset=utf-8"),
        _ => None,
    }
}
pub fn disposition(n: &str, inline: bool) -> String {
    let mode = if inline { "inline" } else { "attachment" };
    if n.bytes().all(|b| (32..127).contains(&b)) {
        format!(
            "{mode}; filename=\"{}\"",
            n.replace('\\', "\\\\").replace('"', "\\\"")
        )
    } else {
        format!("{mode}; filename*=utf-8''{}", encoded(n))
    }
}
pub fn media_response(body: Body, n: &str, len: i64) -> Result {
    let mime = mime_guess::from_path(n).first_or_octet_stream();
    Response::builder()
        .header(header::CONTENT_LENGTH, len)
        .header(header::CONTENT_TYPE, mime.essence_str())
        .header(header::CONTENT_DISPOSITION, disposition(n, false))
        .header("Content-Security-Policy", "sandbox; default-src 'none'")
        .body(body)
        .map_err(|_| ApiError::internal())
}
async fn inspect(app: &App, a: &Actor, p: &str) -> Result<Entry> {
    check_path(p, false)?;
    let rules = Rules::load(app, a).await?;
    rules.require(p)?;
    let e = stat(&app.db, p).await?;
    rules.verify(&app.db).await?;
    if e.dir {
        return Err(missing());
    }
    Ok(e)
}
fn local_url(app: &App, a: &Actor, p: &str, inline: bool) -> Result<(String, Option<i64>)> {
    let ttl = gate_enabled().then(|| number("RESOURCE_DOWNLOAD_TICKET_TTL", 600));
    let mut url = format!("/api/resources/file/?path={}&dl={}", encoded(p), random());
    if inline {
        url.push_str("&inline=1")
    }
    if let Some(ttl) = ttl {
        let token = sign(
            app,
            a,
            "file",
            &format!("{inline}\n{p}"),
            Utc::now().timestamp() + ttl,
        )?;
        url.push_str(&format!("&access={token}"));
    }
    Ok((url, ttl))
}

const HANDOFF_TTL: i64 = 90;

// The local rehearsal endpoint is only reachable from the server. Never
// publish it in a redirect, even if its operator enables browser downloads.
fn direct_allowed() -> bool {
    flag("R2_BROWSER_DIRECT_ENABLED", true) && env("R2_ACCOUNT_ID", "") != "local"
}

fn resume_claim(e: &Entry) -> String {
    format!("{}\n{}\n{}\n{}", gate_enabled(), e.hash, e.ns, e.path)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Purpose {
    Preview,
    Single,
    Batch,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Region {
    Mainland,
    Overseas,
    Unknown,
}

impl From<Option<bool>> for Region {
    fn from(value: Option<bool>) -> Self {
        match value {
            Some(true) => Self::Mainland,
            Some(false) => Self::Overseas,
            None => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Trigger {
    // Pre-budget clients did not always send a reason when metrics were off.
    Legacy,
    Slow(u64),
    Stall,
    Interrupted,
    ConnectError,
}

impl Trigger {
    fn allowed_at(self, limit: u64) -> bool {
        match self {
            Self::Legacy => limit == Stage::Normal.minimum_bps(),
            Self::Slow(rate) => rate < limit,
            Self::Stall | Self::Interrupted | Self::ConnectError => true,
        }
    }

    // The observations come from the client. Check their consistency even
    // when statistics are disabled. The window includes prefetched bytes,
    // whereas trigger_at only counts the prefix already sent to the writer.
    fn parse(data: &Value, size: i64) -> Result<Self> {
        if data.get("reason").is_none() {
            return Ok(Self::Legacy);
        }
        let at = data["trigger_at"]
            .as_i64()
            .filter(|n| (0..size).contains(n))
            .ok_or_else(denied)?;
        let ms = data["trigger_ms"]
            .as_u64()
            .filter(|n| (1..=86_400_000).contains(n))
            .ok_or_else(denied)?;
        match text(&data["reason"]) {
            "connect_error" if at == 0 => Ok(Self::ConnectError),
            "interrupted" if at > 0 => Ok(Self::Interrupted),
            "stall" if ms >= 3000 => Ok(Self::Stall),
            "slow" if data.get("window_ms").is_none() && data.get("window_bytes").is_none() => {
                Ok(Self::Legacy)
            }
            "slow" => {
                let window = data["window_ms"]
                    .as_u64()
                    .filter(|n| (5000..=ms).contains(n))
                    .ok_or_else(denied)?;
                let bytes = data["window_bytes"]
                    .as_u64()
                    .filter(|&n| n <= size as u64 && (ms >= 10_000 || n >= at as u64))
                    .ok_or_else(denied)?;
                Ok(Self::Slow(bytes.saturating_mul(1000) / window))
            }
            _ => Err(denied()),
        }
    }
}

// A long-lived grant has no trigger. An actual handoff carries the validated
// trigger and the original purpose and region through to the final GET.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Permit {
    purpose: Purpose,
    region: Region,
    trigger: Option<Trigger>,
}

impl Permit {
    // None disables takeover. Zero allows failures only.
    fn limit(self, app: &App) -> Option<u64> {
        let stage = app.traffic.stage();
        if stage.allows_raw() {
            if !crate::network::mainland_only() || self.region == Region::Mainland {
                return Some(stage.minimum_bps());
            }
            return (app.traffic.enabled()
                && self.region == Region::Overseas
                && self.purpose == Purpose::Single)
                .then_some(0);
        }
        (self.region == Region::Mainland
            && match stage {
                Stage::FailureOnly => true,
                Stage::DownloadOnly => self.purpose == Purpose::Single,
                _ => false,
            })
        .then_some(0)
    }

    fn allows(self, app: &App) -> bool {
        self.trigger
            .zip(self.limit(app))
            .is_some_and(|(cause, limit)| cause.allowed_at(limit))
    }

    fn issue(self, app: &App, a: &Actor, e: &Entry, domain: &str, until: i64) -> Result<String> {
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&self)?);
        let claim = format!("{}\n{encoded}", resume_claim(e));
        Ok(format!(
            "{encoded}.{}",
            sign(app, a, domain, &claim, until)?
        ))
    }

    fn read(app: &App, a: &Actor, e: &Entry, domain: &str, raw: &str) -> Result<Self> {
        let (encoded, proof) = raw
            .split_once('.')
            .filter(|(s, _)| s.len() <= 256)
            .ok_or_else(denied)?;
        let claim = format!("{}\n{encoded}", resume_claim(e));
        verify(app, a, domain, &claim, proof).map_err(|_| denied())?;
        let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| denied())?;
        serde_json::from_slice(&bytes).map_err(|_| denied())
    }
}

// The signed URL is valid for any Range of this immutable blob. Estimate
// class B operations once at grant time, even when the URL is refreshed.
fn direct_plan(size: i64) -> (i64, i64) {
    const PART: i64 = 4 << 20;
    // Avoid extra Range requests and out-of-order buffering on short transfers.
    if size < 2 * PART {
        return (0, 1);
    }
    (PART, 1 + (size - 1) / PART)
}

async fn sign_direct(app: &App, actor: &Actor, e: &Entry, result: &mut Value) -> Result<()> {
    // Issuing or renewing a direct URL must not consume relay capacity.
    let key = client_key(app, actor, "r2-sign")?;
    limit(app, &key, -1).await?;
    let ttl = 300;
    result["url"] = json!(r2::signed(&format!("blobs/v1/{}", e.hash), ttl)?.as_str());
    result["expires_in"] = json!(ttl);
    result["route"] = json!("r2");
    Ok(())
}

pub async fn authorize(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    h: HeaderMap,
    Input(data): Input,
) -> Result {
    let p = data["path"].as_str().ok_or_else(|| invalid("path"))?;
    let e = inspect(&app, &a, p).await?;
    // The browser may keep a selection across pages. Check the catalog
    // revision before issuing any URL, including for native downloads.
    if let Some(revision) = data.get("revision")
        && revision.as_str() != Some(e.version().as_str())
    {
        return Err(changed());
    }
    let requested = match &data["inline"] {
        Value::Null => false,
        Value::Bool(v) => *v,
        _ => match text(&data["inline"]) {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => return Err(invalid("inline")),
        },
    };
    let inline = requested && inline_type(p).is_some();
    if uri.path().ends_with("/authorize/") {
        gate(&app, &a, p).await?;
        let (mut url, ttl) = local_url(&app, &a, p, inline)?;
        // A native attachment may be fetched (or resumed) after a replacement.
        // Inline images can be served as thumbnails with their own digest.
        if !inline {
            let version = open_transfer(&e).await?.version;
            url.push_str("&v=");
            url.push_str(&version);
        }
        return Ok(ok(
            json!({"url":url,"expires_in":ttl,"gate_enabled":gate_enabled()}),
        ));
    }
    // Never issue a preview transfer for a download-only file.
    if requested && !inline {
        return Err(invalid("inline"));
    }
    let resume = data.get("resume");
    let refresh = match &data["refresh"] {
        Value::Null | Value::Bool(false) => false,
        Value::Bool(true) if resume.is_some() => true,
        _ => return Err(invalid("refresh")),
    };
    let mut result = e.file();
    let version = open_transfer(&e).await?.version;
    result["version"] = json!(version);
    result["resume"] = Value::Null;
    let direct = remote() && flag("R2_BROWSER_DIRECT_ENABLED", true);
    if remote()
        && !direct_allowed()
        && (!app.traffic.stage().allows_raw() || app.network.direct_only(a.route_ip, &h).await)
    {
        return Err(denied());
    }
    result["relay_min_bps"] = json!(0);
    result["relay_failure_only"] = json!(false);
    if direct {
        let purpose = if inline {
            Purpose::Preview
        } else if data["single"] == true {
            Purpose::Single
        } else {
            Purpose::Batch
        };
        let region = Region::from(app.network.mainland_region(a.route_ip).await);
        let permit = if let Some(t) = resume {
            let grant = Permit::read(&app, &a, &e, "resume", text(t))?;
            if grant.purpose != purpose {
                return Err(denied());
            }
            grant
        } else {
            Permit {
                purpose,
                region,
                trigger: None,
            }
        };
        let target = if region != permit.region || crate::network::is_crawler(a.route_ip, &h) {
            None
        } else if inline || (region == Region::Overseas && crate::network::mainland_only()) {
            Some(Accelerator::Local)
        } else {
            accelerator()
        };
        let target = target.filter(|_| {
            let Some(limit) = permit.limit(&app) else {
                return false;
            };
            result["relay_min_bps"] = json!(limit);
            result["relay_failure_only"] = json!(limit == 0);
            true
        });
        if resume.is_some() {
            if refresh {
                // The original proof already binds the actor, ACL gate and file
                // version. Renew only the short GET URL, never the proof or job.
                sign_direct(&app, &a, &e, &mut result).await?;
                return Ok(ok(result));
            }
            let permit = Permit {
                trigger: Some(Trigger::parse(&data, e.size)?),
                ..permit
            };
            if !permit.allows(&app) {
                return Err(denied());
            }
            let same_origin = matches!(&target, Some(Accelerator::Local));
            let (url, ttl) = match target.ok_or_else(denied)? {
                Accelerator::Local => {
                    // Keep the long-lived resume proof out of URLs. The short-lived
                    // handoff also distinguishes retries from new downloads at byte 0.
                    let (url, ttl) = local_url(&app, &a, p, inline)?;
                    let ttl = ttl.unwrap_or(HANDOFF_TTL).min(HANDOFF_TTL);
                    let until = Utc::now().timestamp() + ttl;
                    let proof = permit.issue(&app, &a, &e, "handoff", until)?;
                    (format!("{url}&v={version}&handoff={proof}"), ttl)
                }
                Accelerator::Node(node) => (
                    ticket(&app, &a, &e, &node, TicketKind::Resume(permit), &h).await?,
                    HANDOFF_TTL,
                ),
            };
            result["url"] = json!(url);
            result["expires_in"] = json!(ttl);
            metrics::attempt(&app, &a, &e, &data, same_origin, inline, &mut result).await;
        } else {
            gate(&app, &a, p).await?;
            sign_direct(&app, &a, &e, &mut result).await?;
            if target.is_some() {
                result["resume"] = json!(permit.issue(
                    &app,
                    &a,
                    &e,
                    "resume",
                    Utc::now().timestamp() + number("DOWNLOAD_RESUME_TTL", 86400)
                )?)
            }
            let (part, requests) = direct_plan(e.size);
            result["range_bytes"] = json!(part);
            if !inline {
                record(&app, a.user, &a.ip, header_value(&h, "user-agent"), p).await;
            }
            r2::usage(&app, 0, 0, requests).await;
        }
    } else {
        if resume.is_some() {
            return Err(missing());
        }
        gate(&app, &a, p).await?;
        let (url, ttl) = local_url(&app, &a, p, inline)?;
        result["url"] = json!(format!("{url}&v={version}"));
        result["expires_in"] = json!(ttl);
    }
    if resume.is_none() {
        metrics::begin(&app, &a, &e, direct, inline, &mut result).await;
    }
    Ok(ok(result))
}
pub(super) fn client(app: &App, a: &Actor) -> Result<String> {
    client_key(app, a, "r2-download")
}
fn client_key(app: &App, a: &Actor, purpose: &str) -> Result<String> {
    let ip = crate::network::quota_address(&a.ip);
    mac(app, purpose, &ip)
}
pub(super) async fn limit(app: &App, client: &str, length: i64) -> Result<()> {
    let now = Utc::now().timestamp();
    let small = (0..number("R2_SMALL_RANGE_BYTES", 16384)).contains(&length);
    let count=sqlx::query("INSERT INTO common_r2downloadwindow AS w(minute,client,requests,small_ranges)
        VALUES($1,$2,1,$3) ON CONFLICT(minute,client) DO UPDATE SET requests=w.requests+1,small_ranges=w.small_ranges+excluded.small_ranges
        WHERE w.requests<$4 AND w.small_ranges+excluded.small_ranges<=$5")
        .bind(now/60).bind(client).bind(i32::from(small)).bind(number("R2_DOWNLOADS_PER_MINUTE",240)).bind(number("R2_SMALL_RANGES_PER_MINUTE",60))
        .execute(&app.db).await?.rows_affected();
    if count == 0 {
        return Err(
            ApiError::new(429, "download", "throttled", "下载请求过于频繁")
                .retry_after((60 - now % 60) as i32),
        );
    }
    Ok(())
}
pub async fn limit_read(app: &App, a: &Actor) -> Result<()> {
    limit(app, &client(app, a)?, -1).await
}
pub(crate) async fn record(app: &App, user: i32, ip: &str, ua: &str, p: &str) {
    record_many(app, user, ip, ua, &[p]).await;
}
pub(crate) async fn record_many(app: &App, user: i32, ip: &str, ua: &str, paths: &[&str]) {
    let agent: String = ua.chars().filter(|c| !c.is_control()).take(2048).collect();
    let id = if user > 0 {
        format!("user:{user}")
    } else {
        format!("{ip}:{agent}")
    };
    let slot = Utc::now().timestamp() / 300;
    let Ok(keys) = paths
        .iter()
        .map(|p| mac(app, "resource-download", &format!("{id}\n{p}\n{slot}")))
        .collect::<Result<Vec<_>>>()
    else {
        return;
    };
    if sqlx::query("INSERT INTO common_resourcedownloadevent(dedupe_key,path,authenticated,created_at,ip_address,user_agent,user_id,username)
        SELECT k,p,$3::int<>0,now(),nullif($4,'')::inet,$5,nullif($3::int,0),coalesce((SELECT username FROM user_user WHERE id=$3::int),'') FROM unnest($1::text[],$2::text[]) AS batch(k,p) ON CONFLICT(dedupe_key) DO NOTHING")
        .bind(keys).bind(paths).bind(user).bind(ip).bind(agent).execute(&app.db).await.is_err(){tracing::warn!("download accounting failed")}
}
pub(crate) fn range(raw: &str, size: i64) -> Option<(i64, i64)> {
    let (a, b) = raw.strip_prefix("bytes=")?.split_once('-')?;
    if size <= 0
        || !a.bytes().chain(b.bytes()).all(|b| b.is_ascii_digit())
        || a.is_empty() && b.is_empty()
    {
        return None;
    }
    let parse = |s: &str| s.parse::<i64>().unwrap_or(size);
    let (start, end) = if a.is_empty() {
        ((size - parse(b)).max(0), size - 1)
    } else {
        (parse(a), parse(b).min(size - 1))
    };
    (start <= end).then_some((start, end - start + 1))
}
fn modified(e: &Entry) -> String {
    httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs((e.ns.max(0) / 1_000_000_000) as u64))
}
fn condition(h: &HeaderMap, etag: &str, modified: &str) -> Option<StatusCode> {
    let time = httpdate::parse_http_date(modified).ok()?;
    let matches = |k: &str, weak: bool| {
        header_value(h, k).split(',').any(|t| {
            let t = t.trim();
            t == "*" || t == etag || weak && t.strip_prefix("W/") == Some(etag)
        })
    };
    if if h.contains_key("if-match") {
        !matches("if-match", false)
    } else {
        httpdate::parse_http_date(header_value(h, "if-unmodified-since")).is_ok_and(|t| time > t)
    } {
        return Some(StatusCode::PRECONDITION_FAILED);
    }
    if if h.contains_key("if-none-match") {
        matches("if-none-match", true)
    } else {
        httpdate::parse_http_date(header_value(h, "if-modified-since")).is_ok_and(|t| time <= t)
    } {
        return Some(StatusCode::NOT_MODIFIED);
    }
    None
}
fn trace(
    app: &App,
    a: &Actor,
    e: &Entry,
    version: &str,
    inline: bool,
    nonce: &str,
) -> Result<String> {
    let valid = r2::valid_hex(nonce, 32);
    let data = format!(
        "{}\n{}\n{inline}\n{}\n{}\n{}",
        Utc::now().timestamp() / 21600,
        a.browser,
        e.path,
        version,
        if valid { nonce } else { "" }
    );
    Ok(format!(
        "{}{}",
        u8::from(valid),
        &mac(app, "nwu.download-observation.v1", &data)?[..31]
    ))
}
fn trial_match(prefix: &str, path: &str) -> bool {
    if prefix == "/" {
        return true;
    }
    let prefix = prefix.trim_end_matches('/');
    !prefix.is_empty()
        && check_path(prefix, false).is_ok()
        && (path == prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|s| s.starts_with('/')))
}

struct TransferSource {
    local: Option<File>,
    version: String,
    stamp: String,
}
fn changed() -> ApiError {
    ApiError::new(
        412,
        "download",
        "resource_changed",
        "资料已更新，请重新选择。",
    )
}
/// Local versions are bound to the descriptor that supplies the response.
/// An atomic replacement can preserve both size and modification time.
async fn open_transfer(e: &Entry) -> Result<TransferSource> {
    if remote() {
        return Ok(TransferSource {
            local: None,
            version: e.hash.clone(),
            stamp: String::new(),
        });
    }
    let p = e.path.clone();
    let (fd, m) = store::blocking(move || {
        let file = store::open(&storage_root(), &p)?;
        let metadata = file.metadata()?;
        Ok((file, metadata))
    })
    .await
    .map_err(|_| missing())?;
    #[cfg(unix)]
    if let Some(snapshot) = e.local_identity {
        use std::os::unix::fs::MetadataExt;
        if (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()) != snapshot {
            return Err(changed());
        }
    }
    if m.len() != e.size as u64 || store::epoch_ns(m.modified()?) != e.ns {
        return Err(changed());
    }
    let stamp = crate::storage::stamp(&m)?;
    Ok(TransferSource {
        local: Some(File::from_std(fd)),
        version: digest(&stamp),
        stamp,
    })
}
/// Mirror reads are opt-in. Require the catalog to describe this exact local
/// object, including its inode and change time, before consulting R2.
async fn trial_digest(app: &App, e: &Entry, stamp: &str) -> Result<Option<String>> {
    if env("FILE_STORAGE_MODE", "local") != "mirror"
        || !trial_match(&env("R2_TRIAL_PATH", ""), &e.path)
    {
        return Ok(None);
    }
    let k = store::key(&e.path);
    let hash = sqlx::query_scalar::<_, String>(
        "SELECT digest FROM common_storageentry WHERE token=$1 AND name=$2 AND source=$3
         AND size=$4 AND NOT directory AND NOT local_only",
    )
    .bind(digest(&k))
    .bind(k)
    .bind(stamp)
    .bind(e.size)
    .fetch_optional(&app.db)
    .await?;
    Ok(hash.filter(|h| r2::valid_hex(h, 64)))
}
pub async fn serve(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    h: HeaderMap,
    Query(q): Query<Params>,
) -> Result {
    let p = param(&q, "path", "/");
    check_path(p, false)?;
    let acl = Rules::load(&app, &a).await?;
    acl.require(p)?;
    let e = stat(&app.db, p).await?;
    acl.verify(&app.db).await?;
    if e.dir {
        return Err(missing());
    }
    let requested = param(&q, "inline", "") == "1";
    let inline = requested && inline_type(p).is_some();
    if gate_enabled() {
        if uri.path().ends_with("/legacy/") {
            gate(&app, &a, p).await?
        } else {
            verify(
                &app,
                &a,
                "file",
                &format!("{inline}\n{p}"),
                param(&q, "access", ""),
            )?
        }
    }
    let auto = param(&q, "thumbnail", "") == "1" || header_value(&h, "sec-fetch-dest") == "image";
    if auto && (!inline || !r2::is_thumbnail(p)) {
        return Err(missing());
    }
    let thumb = if remote() && auto {
        Some(bytes::Bytes::from(
            store::read_page(&app.db, &e, "thumbnail").await?,
        ))
    } else {
        None
    };
    let source = open_transfer(&e).await?;
    let version = thumb.as_ref().map_or_else(|| source.version, digest);
    let size = thumb.as_ref().map_or(e.size, |x| x.len() as i64);
    if q.get("v").is_some_and(|v| *v != version) {
        return Ok(StatusCode::PRECONDITION_FAILED.into_response());
    }
    let handoff = if let Some(proof) = q.get("handoff") {
        if !remote()
            || requested != inline
            || !q.contains_key("v")
            || uri.path().ends_with("/legacy/")
        {
            return Err(denied());
        }
        let permit = Permit::read(&app, &a, &e, "handoff", proof)?;
        if (permit.purpose == Purpose::Preview) != inline {
            return Err(denied());
        }
        Some(permit)
    } else {
        None
    };
    let etag = format!("\"{version}\"");
    let changed = modified(&e);
    let public = handoff.is_none()
        && !gate_enabled()
        && !q.contains_key("access")
        && acl.mode(p) == Access::Public;
    let mut builder = Response::builder()
        .header(header::ETAG, &etag)
        .header(header::LAST_MODIFIED, &changed)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CACHE_CONTROL,
            if public {
                "private, no-cache"
            } else {
                "private, no-store"
            },
        );
    if public && let Some(code) = condition(&h, &etag, &changed) {
        return builder
            .status(code)
            .body(Body::empty())
            .map_err(|_| ApiError::internal());
    }
    let ranged = h.contains_key("range")
        && (!h.contains_key("if-range")
            || [&etag, &changed]
                .iter()
                .any(|s| s.as_str() == header_value(&h, "if-range")));
    let (start, len) = if ranged {
        let Some((start, len)) = range(header_value(&h, "range"), size)
            .filter(|_| h.get_all("range").iter().count() == 1)
        else {
            return builder
                .status(416)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())
                .map_err(|_| ApiError::internal());
        };
        builder = builder.status(206).header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", start + len - 1),
        );
        (start, len)
    } else {
        (0, size)
    };
    let track = method == Method::GET && !requested && start == 0 && handoff.is_none();
    // Check the final request too. Native URLs, legacy links and previously
    // granted handoffs do not necessarily pass through /transfer/ first.
    let trial = if !remote() && !auto && method == Method::GET {
        trial_digest(&app, &e, &source.stamp).await?
    } else {
        None
    };
    let direct_only = if auto || !(remote() || trial.is_some()) {
        false
    } else if let Some(permit) = handoff {
        // Check the live budget and validated client again. A handoff can
        // outlive a stage change, and a URL can move across networks.
        crate::network::is_crawler(a.route_ip, &h)
            || permit.region != Region::from(app.network.mainland_region(a.route_ip).await)
            || !permit.allows(&app)
    } else {
        !app.traffic.stage().allows_raw() || app.network.direct_only(a.route_ip, &h).await
    };
    if direct_only && method == Method::GET {
        if !direct_allowed() {
            return Err(denied());
        }
        limit(&app, &client(&app, &a)?, if ranged { len } else { -1 }).await?;
        let hash = trial.as_deref().unwrap_or(&e.hash);
        let url = r2::signed(&format!("blobs/v1/{hash}"), 300)?;
        if track {
            record(&app, a.user, &a.ip, header_value(&h, "user-agent"), p).await;
        }
        r2::usage(&app, 0, 0, 1).await;
        return Ok(crate::network::direct_redirect(url.as_str()));
    }
    if public
        && remote()
        && !auto
        && !direct_only
        && !q.contains_key("v")
        && let Some(node) = select_node(&app, &a, size, inline).await
    {
        let url = ticket(
            &app,
            &a,
            &e,
            &node,
            TicketKind::Public { track, inline },
            &h,
        )
        .await?;
        return Response::builder()
            .status(307)
            .header(header::LOCATION, url)
            .body(Body::empty())
            .map_err(|_| ApiError::internal());
    }
    let mime = if thumb.is_some() {
        "image/webp".to_string()
    } else if inline {
        inline_type(p).unwrap_or_default().into()
    } else {
        mime_guess::from_path(p).first_or_octet_stream().to_string()
    };
    let trace = trace(&app, &a, &e, &version, inline, param(&q, "dl", ""))?;
    builder = builder
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_DISPOSITION, disposition(name(p), inline))
        .header("Content-Security-Policy", "sandbox; default-src 'none'");
    // A versioned transfer must never reopen a mutable path in Nginx.
    let accel = !q.contains_key("v")
        && trial.is_none()
        && !remote()
        && flag("RESOURCE_DOWNLOAD_X_ACCEL", false);
    if !accel {
        builder = builder
            .header("X-NWU-Download-Trace", &trace)
            .header(header::CONTENT_LENGTH, len)
    }
    let body = if accel {
        builder = builder.header(
            "X-Accel-Redirect",
            format!(
                "/_protected/resources{}?nwu_trace={trace}",
                encoded(p).replace("%2F", "/")
            ),
        );
        Body::empty()
    } else if method == Method::HEAD {
        Body::empty()
    } else if let Some(data) = thumb {
        Body::from(data.slice(start as usize..(start + len) as usize))
    } else if remote() || trial.is_some() {
        let key = client(&app, &a)?;
        limit(&app, &key, if ranged { len } else { -1 }).await?;
        let hash = trial.as_deref().unwrap_or(&e.hash);
        let stream = r2::stream_download(&app, key, hash, size, start, len, ranged).await?;
        metrics::body(&app, &a, &e, &q, (start, len), stream)
    } else {
        let mut f = source.local.ok_or_else(unavailable)?;
        if start > 0 {
            f.seek(io::SeekFrom::Start(start as u64)).await?;
        }
        Body::from_stream(ReaderStream::with_capacity(
            f.take(len as u64),
            (len as usize).clamp(8 << 10, 256 << 10),
        ))
    };
    if track {
        record(&app, a.user, &a.ip, header_value(&h, "user-agent"), p).await
    }
    builder.body(body).map_err(|_| ApiError::internal())
}

fn node_config(n: &str) -> Option<(String, String)> {
    if !matches!(n, "hk" | "us" | "origin") {
        return None;
    }
    let prefix = format!("DOWNLOAD_{}_", n.to_ascii_uppercase());
    let host = env(&(prefix.clone() + "HOST"), "");
    let secret = env(&(prefix + "TOKEN"), "");
    if host.is_empty()
        || !host
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-')
        || secret.len() < 32
    {
        return None;
    }
    if ["hk", "us", "origin"]
        .iter()
        .any(|&k| k != n && env(&format!("DOWNLOAD_{}_TOKEN", k.to_uppercase()), "") == secret)
    {
        return None;
    }
    Some((host, secret))
}
enum Accelerator {
    Local,
    Node(String),
}

fn accelerator() -> Option<Accelerator> {
    let n = env("DOWNLOAD_ACCELERATOR", "");
    if n == "local" {
        return Some(Accelerator::Local);
    }
    if !n.is_empty() {
        return node_config(&n).map(|_| Accelerator::Node(n));
    }
    ["hk", "us", "origin"]
        .iter()
        .find(|k| node_config(k).is_some())
        .map(|s| Accelerator::Node(s.to_string()))
}
async fn select_node(app: &App, a: &Actor, size: i64, inline: bool) -> Option<String> {
    let mainland = app.network.mainland(a.route_ip).await;
    let n = if !mainland {
        "origin"
    } else if !inline
        && size >= number("DOWNLOAD_US_MIN_BYTES", 10 << 20)
        && node_config("us").is_some()
    {
        "us"
    } else {
        "hk"
    };
    node_config(n).map(|_| n.into())
}
#[derive(Serialize, Deserialize)]
struct Grant {
    node: String,
    path: String,
    hash: String,
    ns: i64,
    trace: String,
    client: String,
    user: i32,
    gate: bool,
    inline: bool,
    resume: bool,
    #[serde(default)]
    permit: Option<Permit>,
    issued: i64,
    track: bool,
}
enum TicketKind {
    Resume(Permit),
    Public { track: bool, inline: bool },
}
pub(super) fn denied() -> ApiError {
    ApiError::body(403, json!({"detail":"无权执行该操作。"}))
}
async fn ticket(
    app: &App,
    a: &Actor,
    e: &Entry,
    node: &str,
    kind: TicketKind,
    h: &HeaderMap,
) -> Result<String> {
    let (host, _) = node_config(node).ok_or_else(denied)?;
    let (permit, inline, track) = match kind {
        TicketKind::Resume(permit) => (Some(permit), false, false),
        TicketKind::Public { track, inline } => (None, inline, track),
    };
    let resume = permit.is_some();
    let token = format!("stream.{}", random());
    let grant = Grant {
        node: node.to_owned(),
        path: e.path.clone(),
        hash: e.hash.clone(),
        ns: e.ns,
        trace: trace(app, a, e, &e.hash, inline, "")?,
        client: client(app, a)?,
        user: if resume { a.user } else { 0 },
        gate: gate_enabled(),
        inline,
        resume,
        permit,
        issued: Utc::now().timestamp(),
        track,
    };
    let ttl = if resume {
        HANDOFF_TTL
    } else {
        number("DOWNLOAD_RESUME_TTL", 86400)
    };
    sqlx::query("INSERT INTO resource_capability(token,expires_at,payload) VALUES($1,now()+$2::bigint*interval '1 second',$3)")
        .bind(digest(&token)).bind(ttl).bind(json!(grant)).execute(&app.db).await?;
    if track {
        sqlx::query("INSERT INTO resource_capability(token,expires_at,payload) VALUES($1,now()+interval '10 minutes',$2)")
            .bind(digest(format!("track:{token}"))).bind(json!([a.user,a.ip,header_value(h,"user-agent").chars().take(2048).collect::<String>()])).execute(&app.db).await?;
    }
    Ok(format!("https://{host}/fetch?t={token}"))
}
pub async fn redeem(State(app): State<App>, h: HeaderMap, raw: bytes::Bytes) -> Result {
    let node = header_value(&h, "x-transfer-node");
    let (_, token) = node_config(node).ok_or_else(denied)?;
    let method = header_value(&h, "x-transfer-method");
    if !remote()
        || !bool::from(
            format!("Bearer {token}")
                .as_bytes()
                .ct_eq(header_value(&h, "authorization").as_bytes()),
        )
        || !matches!(method, "GET" | "HEAD")
    {
        return Err(denied());
    }
    let token = std::str::from_utf8(&raw).map_err(|_| denied())?;
    if !token
        .strip_prefix("stream.")
        .is_some_and(|id| r2::valid_hex(id, 32))
    {
        return Err(denied());
    }
    let payload: Value = sqlx::query_scalar(
        "SELECT payload FROM resource_capability WHERE token=$1 AND expires_at>now()",
    )
    .bind(digest(token))
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(denied)?;
    let g: Grant = serde_json::from_value(payload).map_err(|_| denied())?;
    if g.node != node || g.gate != gate_enabled() || (!g.resume && g.gate) {
        return Err(denied());
    }
    let mut actor = Actor::default();
    if g.resume && g.user != 0 {
        (actor.user,actor.staff,actor.superuser)=sqlx::query_as("SELECT id,is_staff,is_superuser FROM user_user WHERE id=$1 AND is_active AND NOT suspended").bind(g.user).fetch_optional(&app.db).await?.ok_or_else(denied)?;
    }
    let e = inspect(&app, &actor, &g.path).await.map_err(|_| denied())?;
    if e.hash != g.hash || e.ns != g.ns {
        return Err(denied());
    }
    let age = Utc::now().timestamp() - g.issued;
    let track = g.track && !g.inline && method == "GET" && age <= 600;
    if header_value(&h, "x-transfer-event") == "started" {
        if !track {
            return Err(denied());
        }
        if let Some(data) = sqlx::query_scalar::<_, Value>(
            "DELETE FROM resource_capability WHERE token=$1 AND expires_at>now() RETURNING payload",
        )
        .bind(digest(format!("track:{token}")))
        .fetch_optional(&app.db)
        .await?
        {
            let (id, ip, ua): (i32, String, String) = serde_json::from_value(data)?;
            record(&app, id, &ip, &ua, &e.path).await;
        }
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let etag = format!("\"{}\"", e.hash);
    let stamp = modified(&e);
    let cond = header_value(&h, "x-transfer-if-none-match");
    let ir = header_value(&h, "x-transfer-if-range");
    let part = header_value(&h, "x-transfer-bytes");
    let ranged = header_value(&h, "x-transfer-range") == "1";
    let len = if !ir.is_empty() && ir != etag && ir != stamp {
        Some(-1)
    } else if part.is_empty() {
        Some(if ranged { 0 } else { -1 })
    } else {
        range(part, e.size).map(|(_, n)| n)
    };
    let mut url = String::new();
    if method == "GET"
        && cond != etag
        && (!cond.is_empty() || header_value(&h, "x-transfer-if-modified-since") != stamp)
        && let Some(len) = len
    {
        if !g.resume && !g.inline && age > 300 && (!ranged || len < 0) {
            return Err(denied());
        }
        // The node cannot tell which budget stage is active. Re-evaluate
        // on redemption, before signing. Pre-upgrade resume tickets have
        // no evidence of a failed transfer and cannot authorize a relay.
        let allowed = match g.permit {
            Some(permit) => {
                g.resume
                    && permit.purpose != Purpose::Preview
                    && (permit.region == Region::Mainland || !crate::network::mainland_only())
                    && permit.allows(&app)
            }
            None => !g.resume && app.traffic.stage().allows_raw(),
        };
        if !allowed {
            return Err(denied());
        }
        limit(&app, &g.client, len).await?;
        url = r2::signed(&format!("blobs/v1/{}", e.hash), 45)?.into();
        r2::usage(&app, 0, 0, 1).await;
    }
    let mime = if g.inline {
        inline_type(&g.path).ok_or_else(denied)?
    } else {
        "application/octet-stream"
    };
    Ok(axum::Json(json!({
        "url": url, "type": mime, "disposition": disposition(name(&e.path),g.inline),
        "etag": etag, "size": e.size, "modified": stamp, "trace": g.trace, "track": track,
        "crawler_direct_only": flag("R2_CRAWLER_DIRECT_ONLY", true),
        "mainland_relay_only": crate::network::mainland_only() || !app.traffic.stage().allows_raw(),
        "relay_region": g.permit.map(|p| p.region),
        "direct_allowed": direct_allowed(),
    }))
    .into_response())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reduced_stage_rechecks_the_last_window_instead_of_the_overall_average() -> Result<()> {
        let mut input = json!({
            "reason":"slow", "trigger_at":7_000_000, "trigger_ms":10_000,
            "window_bytes":1_000_000, "window_ms":5_000
        });
        let slow = Trigger::parse(&input, 10_000_000)?;
        assert!(slow.allowed_at(Stage::Normal.minimum_bps()));
        assert!(!slow.allowed_at(Stage::Reduced.minimum_bps()));
        input["window_bytes"] = json!(999_999);
        let slow = Trigger::parse(&input, 10_000_000)?;
        assert!(slow.allowed_at(Stage::Reduced.minimum_bps()));
        assert!(!slow.allowed_at(0));
        input["trigger_ms"] = json!(5000);
        assert!(Trigger::parse(&input, 10_000_000).is_err());
        Ok(())
    }

    #[test]
    fn trial_paths_require_a_full_component() {
        assert!(trial_match("/试卷/", "/试卷/讲义.pdf"));
        assert!(trial_match("/", "/试卷.pdf"));
        assert!(trial_match("/试卷.pdf", "/试卷.pdf"));
        assert!(!trial_match("/试卷", "/试卷解答/讲义.pdf"));
        assert!(!trial_match("", "/试卷.pdf"));
        assert!(!trial_match("/.", "/./试卷.pdf"));
    }
    #[test]
    fn range_plan_counts_tail_once() {
        const MIB: i64 = 1 << 20;
        assert_eq!(super::direct_plan(0), (0, 1));
        assert_eq!(super::direct_plan(8 * MIB - 1), (0, 1));
        assert_eq!(super::direct_plan(8 * MIB), (4 * MIB, 2));
        assert_eq!(super::direct_plan(8 * MIB + 1), (4 * MIB, 3));
        assert_eq!(super::direct_plan(32 * MIB), (4 * MIB, 8));
        assert_eq!(super::direct_plan(553 * MIB), (4 * MIB, 139));
    }

    #[test]
    fn range_validation() {
        assert_eq!(range("bytes=3-", 10), Some((3, 7)));
        assert_eq!(range("bytes=-20", 10), Some((0, 10)));
        assert_eq!(range("bytes=3-4", 10), Some((3, 2)));
        for s in [
            "bytes=9-1",
            "bytes=-0",
            "bytes=10-",
            "bytes=-",
            "bytes=1-3,4-5",
            "bytes=+1-3",
        ] {
            assert_eq!(range(s, 10), None)
        }
        assert_eq!(range("bytes=0-", 0), None);
        assert_eq!(inline_type("photo.avif"), None);
    }
    #[test]
    fn validators() {
        let mut h = HeaderMap::new();
        h.insert("if-none-match", header::HeaderValue::from_static("W/\"a\""));
        let stamp = httpdate::fmt_http_date(UNIX_EPOCH);
        assert_eq!(
            condition(&h, "\"a\"", &stamp),
            Some(StatusCode::NOT_MODIFIED)
        );
        h.insert("if-match", header::HeaderValue::from_static("\"b\""));
        assert_eq!(
            condition(&h, "\"a\"", &stamp),
            Some(StatusCode::PRECONDITION_FAILED)
        );
    }
}
