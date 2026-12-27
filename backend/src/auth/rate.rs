use super::*;
use anyhow::anyhow;

fn parse(rate: &str) -> Result<(i32, i32)> {
    let invalid = || anyhow!("invalid request quota");
    let (n, unit) = rate.trim().split_once('/').ok_or_else(invalid)?;
    let count: i32 = n
        .trim()
        .parse()
        .ok()
        .filter(|n| (1..=100000).contains(n))
        .ok_or_else(invalid)?;
    let seconds = match unit.trim().to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86400,
        _ => return Err(invalid().into()),
    };
    Ok((count, seconds))
}

// An explicitly empty quota disables just this dimension in legacy configs.
// Reject malformed values during preflight, before the first affected request.
fn configured(rate: &str) -> Result<Option<(i32, i32)>> {
    if rate.trim().is_empty() {
        Ok(None)
    } else {
        parse(rate).map(Some)
    }
}

pub(crate) fn validate_rates() -> anyhow::Result<()> {
    for key in [
        "REGISTER_TARGET_RATE",
        "REGISTER_ATTEMPT_RATE",
        "REGISTER_SUCCESS_RATE",
        "EMAIL_THROTTLE_NOT_LOGIN",
        "EMAIL_THROTTLE_LOGIN",
        "EMAIL_THROTTLE_ADDRESS",
        "LOGIN_EMERGENCY_IP_RATE",
        "CAPTCHA_ISSUE_IP_RATE",
        "MESSAGE_WRITE_RATE",
        "ADMIN_PASSKEY_IP_THROTTLE",
        "ADMIN_PASSKEY_USER_THROTTLE",
        "CAPTCHA_VALIDATION_USER_RATE",
        "CAPTCHA_VALIDATION_ANON_RATE",
        "SEARCH_USER_RATE",
        "SEARCH_ANON_RATE",
        "SEARCH_ANON_IP_RATE",
        "INTERACTION_USER_RATE",
        "INTERACTION_ANON_RATE",
        "RESOURCE_DOWNLOAD_USER_RATE",
        "RESOURCE_DOWNLOAD_ANON_RATE",
        "GUESTBOOK_WRITE_DAILY_RATE",
        "GUESTBOOK_WRITE_BURST_RATE",
        "REVIEW_WRITE_DAILY_RATE",
        "REVIEW_WRITE_BURST_RATE",
        "REPLY_WRITE_DAILY_RATE",
        "REPLY_WRITE_BURST_RATE",
        "CATALOG_WRITE_DAILY_RATE",
        "CATALOG_WRITE_BURST_RATE",
    ] {
        if let Some(raw) = std::env::var_os(key) {
            anyhow::ensure!(
                raw.to_str().is_some_and(|v| configured(v).is_ok()),
                "invalid quota in {key}"
            );
        }
    }
    Ok(())
}

fn key(policy: &str, subject: &str) -> String {
    format!("{policy}:{}", digest(&subject.trim().to_lowercase()))
}

fn limited(wait: i32) -> ApiError {
    ApiError::new(429, "throttle", "too_many_requests", "请求过多").retry_after(wait.max(1))
}

async fn admit(db: &mut PgConnection, policy: &str, subject: &str, rate: &str) -> Result<i32> {
    let Some((quota, seconds)) = configured(rate)? else {
        return Ok(0);
    };
    Ok(sqlx::query_scalar("SELECT nwu_admit($1,$2,$3)")
        .bind(key(policy, subject))
        .bind(quota)
        .bind(seconds)
        .fetch_one(db)
        .await?)
}

async fn enforce(db: &mut PgConnection, policy: &str, subject: &str, rate: &str) -> Result<()> {
    let wait = admit(db, policy, subject, rate).await?;
    if wait > 0 {
        return Err(limited(wait));
    }
    Ok(())
}

pub(super) async fn registration(app: &App, actor: &Actor, name: &str, email: &str) -> Result<()> {
    if !flag("REGISTER_RATE_LIMIT_ENABLED", true) {
        return Ok(());
    }
    let mut tx = app.db.begin().await?;
    let target = env("REGISTER_TARGET_RATE", "5/hour");
    for subject in [name, email] {
        enforce(&mut tx, "register_target", subject, &target).await?;
    }
    enforce(
        &mut tx,
        "register_success",
        &actor.browser,
        &env("REGISTER_SUCCESS_RATE", "3/day"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn email(app: &App, actor: &Actor, address: &str) -> Result<()> {
    if !flag("EMAIL_RATE_LIMIT_ENABLED", true) {
        return Ok(());
    }
    let quota = if actor.user == 0 {
        "EMAIL_THROTTLE_NOT_LOGIN"
    } else {
        "EMAIL_THROTTLE_LOGIN"
    };
    let mut db = app.db.acquire().await?;
    enforce(&mut db, "mail", &actor.id(), &env(quota, "1/minute")).await?;
    enforce(
        &mut db,
        "address",
        address,
        &env("EMAIL_THROTTLE_ADDRESS", "2/minute"),
    )
    .await
}

pub(crate) async fn limit_notification_test(app: &App, actor: &Actor, channel: &str) -> Result<()> {
    let mut db = app.db.acquire().await?;
    enforce(
        &mut db,
        "notification_test",
        &format!("{}:{channel}", actor.id()),
        "3/minute",
    )
    .await
}

/// Charge new events, not HTTP requests. Like nwu_admit, retain only the N
/// latest timestamps, but admit the whole batch under one lock per quota.
/// The caller rolls back both the inserts and all counters on any rejection.
pub(crate) async fn limit_monitoring(
    db: &mut PgConnection,
    actor: &Actor,
    count: i32,
) -> Result<()> {
    let address = crate::network::quota_address(&actor.ip);
    for (policy, subject, quota, seconds) in [
        ("monitor:browser", actor.browser.as_str(), 40, 60),
        ("monitor:ip", address.as_str(), 90, 60),
        ("monitor:minute", "all", 180, 60),
        ("monitor:hour", "all", 840, 3600),
    ] {
        let hit = sqlx::query(
            "INSERT INTO nwu_limit AS l(id,hits,expires_at)
             VALUES($1,array_fill(statement_timestamp(), ARRAY[$2::int]),
                    statement_timestamp()+make_interval(secs=>$3::int))
             ON CONFLICT (id) DO UPDATE
             SET hits=excluded.hits || l.hits[1:$4], expires_at=excluded.expires_at
             WHERE l.hits[$4+1] IS NULL OR
                   l.hits[$4+1] <= statement_timestamp()-make_interval(secs=>$3::int)
             RETURNING true",
        )
        .bind(key(policy, subject))
        .bind(count)
        .bind(seconds)
        .bind(quota - count)
        .fetch_optional(&mut *db)
        .await?;
        if hit.is_none() {
            return Err(limited(60));
        }
    }
    Ok(())
}

pub async fn limit(app: &App, actor: &Actor, kind: &str) -> Result<()> {
    if (kind == "search" && actor.user == 0)
        || matches!(
            kind,
            "guestbook_write"
                | "review_write"
                | "reply_write"
                | "catalog_write"
                | "resource_download"
        )
    {
        let mut tx = app.db.begin().await?;
        limit_in(&mut tx, actor, kind).await?;
        tx.commit().await?;
        return Ok(());
    }
    let mut db = app.db.acquire().await?;
    limit_in(&mut db, actor, kind).await
}

/// Reuse the caller's transaction for quota and one-time proof consumption.
pub async fn limit_in(db: &mut PgConnection, actor: &Actor, kind: &str) -> Result<()> {
    let prefix = kind.to_ascii_uppercase();
    let policy = if kind.starts_with("register_") {
        "REGISTER"
    } else {
        &prefix
    };
    if !flag(&format!("{policy}_RATE_LIMIT_ENABLED"), true)
        || (kind == "resource_download" && !flag("RESOURCE_DOWNLOAD_GATE_ENABLED", false))
    {
        return Ok(());
    }
    let id = actor.id();
    let suffix = if actor.user == 0 { "ANON" } else { "USER" };
    // Charge both dimensions in the same transaction. A browser already
    // over its own limit must not consume the whole shared address budget.
    if kind == "search" && actor.user == 0 {
        enforce(
            db,
            "search:ip",
            &crate::network::quota_address(&actor.ip),
            &env("SEARCH_ANON_IP_RATE", "300/minute"),
        )
        .await?;
    }
    let (subject, quota) = match kind {
        "captcha_issue" => (&actor.ip, env("CAPTCHA_ISSUE_IP_RATE", "120/minute")),
        "login" => (&actor.ip, env("LOGIN_EMERGENCY_IP_RATE", "300/minute")),
        "register_attempt" => (&id, env("REGISTER_ATTEMPT_RATE", "10/hour")),
        "register_success" => (&actor.browser, env("REGISTER_SUCCESS_RATE", "3/day")),
        "message_write" => (&id, env("MESSAGE_WRITE_RATE", "30/minute")),
        "search" | "interaction" | "captcha_validation" => {
            (&id, env(&format!("{prefix}_{suffix}_RATE"), "30/minute"))
        }
        "admin_passkey" => {
            enforce(
                db,
                "admin_passkey:ip",
                &actor.ip,
                &env("ADMIN_PASSKEY_IP_THROTTLE", "30/minute"),
            )
            .await?;
            return enforce(
                db,
                "admin_passkey:user",
                &id,
                &env("ADMIN_PASSKEY_USER_THROTTLE", "10/minute"),
            )
            .await;
        }
        "guestbook_write" | "review_write" | "reply_write" | "catalog_write"
        | "resource_download" => {
            let (policy, rate) = if kind == "resource_download" {
                let quota = if actor.user == 0 {
                    "10/hour"
                } else {
                    "50/hour"
                };
                (
                    kind.to_owned(),
                    env(&format!("{prefix}_{suffix}_RATE"), quota),
                )
            } else {
                let (daily, burst) = match kind {
                    "reply_write" => ("100/day", "10/minute"),
                    "catalog_write" => ("20/day", "5/minute"),
                    _ => ("30/day", "5/minute"),
                };
                enforce(
                    db,
                    &format!("{kind}:daily"),
                    &id,
                    &env(&format!("{prefix}_DAILY_RATE"), daily),
                )
                .await?;
                (
                    format!("{kind}:burst"),
                    env(&format!("{prefix}_BURST_RATE"), burst),
                )
            };
            let wait = admit(db, &policy, &id, &rate).await?;
            if wait > 0 {
                captcha::spend(db, actor, kind, &actor.proof)
                    .await
                    .map_err(|e| {
                        if actor.proof.is_empty() {
                            e.retry_after(wait)
                        } else {
                            e
                        }
                    })?;
                if kind == "resource_download" {
                    let (_, seconds) = parse(&rate)?;
                    sqlx::query("UPDATE nwu_limit SET hits=ARRAY[clock_timestamp()],expires_at=clock_timestamp()+make_interval(secs=>$2::int) WHERE id=$1")
                        .bind(key(kind,&id)).bind(seconds).execute(&mut *db).await?;
                }
            }

            return Ok(());
        }
        _ => return Err(anyhow!("unconfigured throttle {kind}").into()),
    };

    enforce(db, kind, subject, &quota).await
}

pub(super) struct Attempt {
    browser: String,
    name: String,
}

fn seconds(name: &str, default: i64) -> i32 {
    number(name, default).clamp(1, 86400) as i32
}

impl Attempt {
    pub(super) async fn begin(app: &App, actor: &Actor, name: &str) -> Result<Self> {
        let attempt = Attempt {
            browser: key("browser", &actor.browser),
            name: key("name", name),
        };
        if !flag("LOGIN_RATE_LIMIT_ENABLED", true) {
            return Ok(attempt);
        }
        // Reserve a slot *before* queueing the expensive password verification.
        // Never hold a pool connection during hashing. Cancellation retains the
        // reservation, while a rejected CAPTCHA rolls back both increments.
        let mut tx = app.db.begin().await?;
        let (failures,blocked):(i32,i32)=sqlx::query_as(
            "WITH reserved AS (
                INSERT INTO nwu_login_state AS s(id,failures,expires_at)
                SELECT v,1,now()+make_interval(secs=>$3::int) FROM unnest(ARRAY[$1::text,$2::text]) v ORDER BY v
                ON CONFLICT(id) DO UPDATE SET
                failures=CASE WHEN s.expires_at>now() THEN s.failures+1 ELSE 1 END,
                level=CASE WHEN s.expires_at>now() THEN s.level ELSE 0 END,
                grants=CASE WHEN s.expires_at>now() THEN s.grants ELSE 0 END,
                blocked_until=CASE WHEN s.expires_at>now() THEN s.blocked_until END,
                expires_at=excluded.expires_at RETURNING failures,blocked_until
             ) SELECT max(failures),coalesce(ceil(extract(epoch FROM max(blocked_until)-now()))::int,0)
             FROM reserved")
            .bind(&attempt.browser).bind(&attempt.name).bind(seconds("LOGIN_FAILURE_TTL",3600))
            .fetch_one(&mut *tx).await?;
        if blocked > 0 {
            return Err(limited(blocked));
        }
        if i64::from(failures) <= number("LOGIN_CAPTCHA_AFTER_FAILURES", 5) {
            tx.commit().await?;
            return Ok(attempt);
        }
        let ttl = seconds("LOGIN_CAPTCHA_TTL", 600);
        let grants:Option<i32>=sqlx::query_scalar("UPDATE nwu_login_state SET grants=grants-1,
            grant_until=now()+make_interval(secs=>$2::int) WHERE id=$1 AND grants>0 AND grant_until>now()
            AND expires_at>now() RETURNING grants")
            .bind(&attempt.browser).bind(ttl).fetch_optional(&mut *tx).await?;
        let remaining = if let Some(n) = grants {
            n
        } else {
            captcha::spend(&mut tx, actor, "login", &actor.proof).await?;
            let n = number("LOGIN_CAPTCHA_ATTEMPTS", 3).clamp(1, 100) as i32 - 1;
            sqlx::query("UPDATE nwu_login_state SET grants=$2,grant_until=now()+make_interval(secs=>$3::int) WHERE id=$1")
                .bind(&attempt.browser).bind(n).bind(ttl)
                .execute(&mut *tx).await?;
            n
        };
        if remaining == 0 {
            let delays: Vec<i32> = env("LOGIN_BACKOFF_SECONDS", "30,60,120,300")
                .split(',')
                .map(|s| {
                    s.trim()
                        .parse::<i32>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| anyhow!("invalid login backoff"))
                })
                .collect::<anyhow::Result<_>>()?;
            sqlx::query("UPDATE nwu_login_state SET blocked_until=now()+
              ($2::int[])[least(level+1,cardinality($2))]*interval '1 second',level=level+1 WHERE id=$1")
                .bind(&attempt.browser).bind(delays).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(attempt)
    }

    pub(super) async fn accepted(self, app: &App) -> Result<()> {
        if flag("LOGIN_RATE_LIMIT_ENABLED", true) {
            sqlx::query(
                "DELETE FROM nwu_login_state WHERE id IN
                (SELECT id FROM nwu_login_state WHERE id IN ($1,$2) ORDER BY id FOR UPDATE)",
            )
            .bind(self.browser)
            .bind(self.name)
            .execute(&app.db)
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn disk_and_catalog_search_share_quotas_without_charging_directory_views()
    -> anyhow::Result<()> {
        use axum::{
            body::{Body, to_bytes},
            http::{Request, header},
        };
        use tower::ServiceExt;
        let app = crate::testing::with_temp_tables(&["nwu_limit"]).await?;
        let mut guest = Actor {
            browser: Uuid::new_v4().to_string(),
            ip: "192.0.2.10".into(),
            ..Actor::default()
        };
        let routes = |actor: &Actor| {
            crate::files::routes()
                .merge(crate::community::routes())
                .layer(Extension(actor.clone()))
                .with_state(app.clone())
        };
        let router = routes(&guest);
        let api = "/api/resources/search/?q=sample";
        let page = "/disk?q=sample";
        let catalog = || {
            Request::post("/api/search/")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"keyword":"sample","type":"resource"}"#))
        };
        let get = |uri: &str| Request::get(uri).body(Body::empty());
        for req in [
            get("/disk")?,
            get("/api/resources/browse/")?,
            get(api)?,
            get(page)?,
            catalog()?,
        ] {
            assert_eq!(router.clone().oneshot(req).await?.status(), StatusCode::OK);
        }
        let hits: Vec<i32> = sqlx::query_scalar("SELECT cardinality(hits) FROM nwu_limit")
            .fetch_all(&app.db)
            .await?;
        assert_eq!(hits, [3, 3]);
        let fill = |id: String| {
            sqlx::query("UPDATE nwu_limit SET hits=array_fill(now(),ARRAY[10000]) WHERE id=$1")
                .bind(id)
                .execute(&app.db)
        };
        assert_eq!(fill(key("search", &guest.id())).await?.rows_affected(), 1);
        assert_eq!(router.clone().oneshot(get(api)?).await?.status(), 429);
        let address = key("search:ip", &guest.ip);
        assert_eq!(fill(address).await?.rows_affected(), 1);
        guest.browser = Uuid::new_v4().to_string();
        let other = routes(&guest);
        for req in [get(api)?, catalog()?, get(page)?] {
            let html = req.uri().path() == "/disk";
            let res = other.clone().oneshot(req).await?;
            assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
            let retry: i32 = res.headers()[header::RETRY_AFTER].to_str()?.parse()?;
            assert!(retry > 0);
            if html {
                let body = String::from_utf8(to_bytes(res.into_body(), 4 << 20).await?.to_vec())?;
                assert!(
                    body.contains("resource-search-bootstrap") && body.contains("搜索过于频繁")
                );
                assert!(body.contains(&format!(r#""retry_after":{retry}"#)));
            }
        }
        for uri in ["/disk", "/api/resources/browse/"] {
            assert_eq!(other.clone().oneshot(get(uri)?).await?.status(), 200);
        }
        guest.user = 42;
        assert_eq!(routes(&guest).oneshot(get(api)?).await?.status(), 200);
        assert_eq!(fill(key("search", &guest.id())).await?.rows_affected(), 1);
        assert_eq!(routes(&guest).oneshot(get(page)?).await?.status(), 429);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn search_charges_anonymous_browsers_and_networks_atomically() -> anyhow::Result<()> {
        let app = crate::testing::with_temp_tables(&["nwu_limit"]).await?;
        let mut guest = Actor {
            browser: Uuid::new_v4().to_string(),
            ip: "2001:db8:1::1".into(),
            ..Actor::default()
        };
        let address = key("search:ip", &crate::network::quota_address(&guest.ip));
        let browser = key("search", &guest.id());
        limit(&app, &guest, "search").await?;
        let fill = |id: String| {
            sqlx::query("UPDATE nwu_limit SET hits=array_fill(now(),ARRAY[10000]) WHERE id=$1")
                .bind(id)
                .execute(&app.db)
        };
        assert_eq!(fill(browser).await?.rows_affected(), 1);
        let err = limit(&app, &guest, "search").await.unwrap_err();
        assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
        let hits: i32 = sqlx::query_scalar("SELECT cardinality(hits) FROM nwu_limit WHERE id=$1")
            .bind(&address)
            .fetch_one(&app.db)
            .await?;
        assert_eq!(hits, 1);
        fill(address).await?;
        guest.ip = "2001:db8:1::2".into();
        guest.browser = Uuid::new_v4().to_string();
        let err = limit(&app, &guest, "search").await.unwrap_err();
        assert_eq!(err.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(err.retry.is_some_and(|s| s > 0));
        guest.user = 42;
        limit(&app, &guest, "search").await?;
        guest.user = 0;
        guest.ip = "2001:db8:2::2".into();
        limit(&app, &guest, "search").await?;
        assert_eq!(
            crate::network::quota_address("::ffff:192.0.2.1"),
            "192.0.2.1"
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn pending_requests_share_login_budget() -> anyhow::Result<()> {
        let app = crate::testing::app().await?;
        let name = format!("account_{}", Uuid::new_v4());
        let mut actor = Actor {
            browser: Uuid::new_v4().to_string(),
            ..Actor::default()
        };
        let threshold = number("LOGIN_CAPTCHA_AFTER_FAILURES", 5) as i32;
        sqlx::query("INSERT INTO nwu_login_state(id, failures, expires_at) VALUES($1,$2,now()+interval '1 hour')")
            .bind(key("name", &name)).bind(threshold-1).execute(&app.db).await?;
        let other = Actor {
            browser: Uuid::new_v4().to_string(),
            ..Actor::default()
        };
        let alias = name.to_uppercase();
        let (first, second) = tokio::join!(
            Attempt::begin(&app, &actor, &name),
            Attempt::begin(&app, &other, &alias)
        );
        assert_ne!(first.is_ok(), second.is_ok());
        let rejected = first
            .err()
            .or_else(|| second.err())
            .ok_or_else(|| anyhow!("expected CAPTCHA"))?;
        assert_eq!(rejected.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(rejected.body["contents"]["captcha_scope"], "login");
        actor.proof = token();
        sqlx::query("INSERT INTO nwu_proofs(digest,actor,scope,expires_at) VALUES($1,$2,'login',now()+interval '60 seconds')")
            .bind(digest(&actor.proof)).bind(actor.id()).execute(&app.db).await?;
        let mut last = Attempt::begin(&app, &actor, &name).await?;
        actor.proof.clear();
        for _ in 1..number("LOGIN_CAPTCHA_ATTEMPTS", 3) {
            last = Attempt::begin(&app, &actor, &name).await?;
        }
        let blocked = Attempt::begin(&app, &actor, &name)
            .await
            .err()
            .ok_or_else(|| anyhow!("expected backoff"))?;
        assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(blocked.body["errors"][0]["err_code"], "too_many_requests");
        last.accepted(&app).await?;
        Attempt::begin(&app, &actor, &name)
            .await?
            .accepted(&app)
            .await?;
        Ok(())
    }

    #[test]
    fn bounded_quotas() {
        assert_eq!(configured("  ").ok(), Some(None));
        for rate in ["10/hr", "10/h", " 10 / HR ", "10/hours"] {
            assert_eq!(configured(rate).ok(), Some(Some((10, 3600))));
        }
        assert_eq!(parse("5/min").ok(), Some((5, 60)));
        assert_eq!(parse("1/sec").ok(), Some((1, 1)));
        assert!(configured("2/malformed").is_err());
        assert_eq!(parse("300/minute").ok(), Some((300, 60)));
        assert_eq!(parse("3/day").ok(), Some((3, 86400)));
        for rate in ["-1/s", "100001/day", "1/week", "2/", "0/minute"] {
            assert!(parse(rate).is_err());
        }
    }
}
