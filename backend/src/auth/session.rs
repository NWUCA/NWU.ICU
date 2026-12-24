use super::*;
use axum::{
    extract::Request,
    http::{HeaderMap, HeaderValue, header},
    middleware::Next,
    response::Response,
};
use hmac::{Hmac, Mac};
use std::io::Read;
use subtle::ConstantTimeEq;
use url::Url;

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter_map(|(key, value)| (key == name).then_some(value));
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

fn set_cookie(
    response: &mut Response,
    name: &str,
    value: &str,
    age: i64,
    http_only: bool,
) -> Result<()> {
    let secure = if flag("DEBUG", false) { "" } else { "; Secure" };
    let private = if http_only { "; HttpOnly" } else { "" };
    let encoded = format!("{name}={value}; Path=/; Max-Age={age}; SameSite=Lax{secure}{private}");
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&encoded).map_err(anyhow::Error::from)?,
    );
    Ok(())
}

pub(super) fn rotate_session(mut response: Response, session: &str) -> Result {
    let age = if session.is_empty() { 0 } else { 14 * 86400 };
    set_cookie(&mut response, "sessionid", session, age, true)?;
    set_cookie(&mut response, "csrftoken", &token(), 31449600, false)?;
    Ok(response)
}

fn token_valid(token: &str) -> bool {
    matches!(token.len(), 32 | 43)
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || (token.len() == 43 && matches!(b, b'_' | b'-')))
}

pub(super) async fn csrf_token(headers: HeaderMap) -> Result {
    let csrf = cookie(&headers, "csrftoken")
        .filter(|v| v.len() == 43 && token_valid(v))
        .map(str::to_owned)
        .unwrap_or_else(token);
    let mut response = ok(json!({"csrf_token":csrf}));
    set_cookie(&mut response, "csrftoken", &csrf, 31449600, false)?;
    Ok(response)
}

fn allowed_origin(headers: &HeaderMap, origin: &str, secure: bool) -> bool {
    let scheme = if secure { "https://" } else { "http://" };
    let defaults = if flag("DEBUG", false) {
        "http://localhost:5173,http://127.0.0.1:5173"
    } else {
        ""
    };
    one(headers, "host").is_some_and(|host| origin.eq_ignore_ascii_case(&format!("{scheme}{host}")))
        || env("CSRF_TRUSTED_ORIGINS", defaults)
            .split(',')
            .any(|s| !s.trim().is_empty() && s.trim().eq_ignore_ascii_case(origin))
}

fn csrf(headers: &HeaderMap, secure: bool) -> bool {
    let Some(csrf) = one(headers, "x-csrftoken").filter(|s| token_valid(s)) else {
        return false;
    };
    if !cookie(headers, "csrftoken")
        .is_some_and(|c| bool::from(c.as_bytes().ct_eq(csrf.as_bytes())))
    {
        return false;
    }
    if headers.contains_key(header::ORIGIN) {
        return one(headers, "origin").is_some_and(|s| allowed_origin(headers, s, secure));
    }
    !secure
        || one(headers, "referer")
            .and_then(|s| Url::parse(s).ok())
            .is_some_and(|url| {
                url.scheme() == "https"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && allowed_origin(headers, &url.origin().ascii_serialization(), true)
            })
}

// CSRF cookies are shared between tabs and rotate on login. A stale tab can
// therefore carry a perfectly valid cookie pair for a different account.
// This header is only a precondition. The session remains the authority.
fn account_write(path: &str) -> bool {
    [
        "/admin/",
        "/api/management/",
        "/api/upload/",
        "/api/delete/",
        "/api/assessment/",
        "/api/message/",
        "/api/guestbook/",
        "/api/announcements/",
        "/api/user/bind-college-email/",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
        || matches!(
            path,
            "/api/user/profile/"
                | "/api/user/private/"
                | "/api/user/reset-login/"
                | "/api/user/logout/"
        )
}

fn check_expected_user(headers: &HeaderMap, user: i32, writing: bool) -> Result<()> {
    let key = "x-expected-user";
    // Older non-browser API clients have no page to bind. Browsers sending
    // Fetch Metadata must upgrade stale pages before making further changes.
    let required = writing && headers.contains_key("sec-fetch-mode");
    if (required || headers.contains_key(key))
        && one(headers, key) != Some(user.to_string().as_str())
    {
        return Err(ApiError::new(
            409,
            "auth",
            "account_changed",
            "登录账号已变化，请刷新页面后重试",
        ));
    }
    Ok(())
}

fn sign(key: &[u8], data: &str) -> Option<String> {
    let mut h = Hmac::<Sha256>::new_from_slice(key).ok()?;
    h.update(data.as_bytes());
    Some(URL_SAFE_NO_PAD.encode(h.finalize().into_bytes()))
}

// Guest uploads remain attached to the original browser. Authenticate the old
// envelope before decoding it and cap the size even after decompression.
fn import_browser(secret: &str, value: &str) -> Option<Uuid> {
    if value.len() > 384 {
        return None;
    }
    let (signed, mac) = value.rsplit_once(':')?;
    let (payload, stamp) = signed.split_once(':')?;
    if stamp.is_empty() {
        return None;
    }
    let key = Sha256::digest(format!("nwuicu.browser-identity.v1signer{secret}"));
    if !bool::from(sign(&key, signed)?.as_bytes().ct_eq(mac.as_bytes())) {
        return None;
    }
    let mut data = URL_SAFE_NO_PAD
        .decode(payload.strip_prefix('.').unwrap_or(payload))
        .ok()?;
    if payload.starts_with('.') {
        let mut buf = Vec::new();
        flate2::read::ZlibDecoder::new(data.as_slice())
            .take(128)
            .read_to_end(&mut buf)
            .ok()?;
        if buf.len() >= 128 {
            return None;
        }
        data = buf;
    }
    serde_json::from_slice(&data).ok()
}

fn browser_id(secret: &str, raw: &str) -> (String, Option<String>) {
    let mac = |id: &str| sign(secret.as_bytes(), &format!("browser:{id}"));
    if let Some((id, sig)) = raw.split_once('.')
        && id.len() == 36
        && Uuid::parse_str(id).is_ok()
        && mac(id).is_some_and(|m| bool::from(m.as_bytes().ct_eq(sig.as_bytes())))
    {
        return (id.to_owned(), None);
    }
    let id = import_browser(secret, raw)
        .unwrap_or_else(Uuid::new_v4)
        .to_string();
    let signed = mac(&id).map(|sig| format!("{id}.{sig}"));
    (id, signed)
}

async fn handle(app: App, mut req: Request, next: Next) -> Result {
    // Delivery nodes authenticate with their own bearer and file capability.
    // Never attach a browser session, even if a client supplied cookies.
    if req.method() == axum::http::Method::POST && req.uri().path() == "/api/resources/delivery/" {
        return Ok(next.run(req).await);
    }
    let headers = req.headers();
    let secure = !flag("DEBUG", false)
        || (flag("TRUST_X_FORWARDED_PROTO", false)
            && one(headers, "x-forwarded-proto")
                .and_then(|v| v.split(',').next())
                .is_some_and(|v| v.trim() == "https"));
    if !req.method().is_safe() && !csrf(headers, secure) {
        return Err(ApiError::new(
            403,
            "csrf",
            "csrf_failed",
            "CSRF 验证失败，请刷新页面重试",
        ));
    }
    let name = env("THROTTLE_BROWSER_COOKIE_NAME", "nwu_client_id");
    let (browser, new_cookie) = browser_id(&app.secret, cookie(headers, &name).unwrap_or_default());
    let (ip, route_ip) = app.network.addresses(&req);
    let mut actor = Actor {
        browser,
        ip,
        route_ip,
        proof: one(headers, "x-captcha-proof")
            .unwrap_or_default()
            .to_string(),
        ..Actor::default()
    };
    if let Some(raw) = cookie(headers, "sessionid").filter(|s| s.len() == 43 && token_valid(s)) {
        let session = digest(raw);
        if let Some((user,staff,superuser))=sqlx::query_as::<_,(i32,bool,bool)>(
            "SELECT u.id,u.is_staff,u.is_superuser FROM nwu_sessions s JOIN user_user u ON u.id=s.user_id
             WHERE s.digest=$1 AND s.expires_at>now() AND u.is_active AND NOT u.suspended")
            .bind(&session).fetch_optional(&app.db).await? {
            actor.user=user;
            actor.staff=staff;
            actor.superuser=superuser;
            actor.session=session;
        }
        // A slow response from a previous session must never delete a new cookie.
    }
    check_expected_user(
        headers,
        actor.user,
        !req.method().is_safe() && account_write(req.uri().path()),
    )?;
    let private = req.uri().path().starts_with("/api/user/")
        || req.uri().path().starts_with("/api/management/")
        || req.uri().path().starts_with("/api/captcha/");
    let issue = req.uri().path().starts_with("/admin/")
        && !cookie(headers, "csrftoken").is_some_and(token_valid);
    req.extensions_mut().insert(actor);
    let mut response = next.run(req).await;
    if issue && response.status().is_success() {
        set_cookie(&mut response, "csrftoken", &token(), 31449600, false)?;
    }
    if let Some(value) = new_cookie {
        set_cookie(
            &mut response,
            &name,
            &value,
            number("THROTTLE_BROWSER_COOKIE_MAX_AGE", 31536000),
            true,
        )?;
    }
    if private {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    Ok(response)
}

pub async fn middleware(State(app): State<App>, req: Request, next: Next) -> Response {
    handle(app, req, next).await.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_writes_require_exactly_one_matching_account() {
        assert!(account_write("/api/user/profile/"));
        assert!(account_write("/api/upload/request/"));
        assert!(account_write("/admin/logout/"));
        assert!(!account_write("/api/captcha/"));
        assert!(!account_write("/api/resources/file/authorize/"));
        assert!(!account_write("/api/resources/file/transfer/"));
        assert!(!account_write("/api/resources/file/report/"));
        let mut headers = HeaderMap::new();
        assert!(check_expected_user(&headers, 2, true).is_ok());
        headers.insert("sec-fetch-mode", HeaderValue::from_static("cors"));
        assert!(check_expected_user(&headers, 2, false).is_ok());
        assert!(check_expected_user(&headers, 2, true).is_err());
        headers.insert("x-expected-user", HeaderValue::from_static("0"));
        assert!(check_expected_user(&headers, 0, true).is_ok());
        assert!(check_expected_user(&headers, 2, true).is_err());
        headers.insert("x-expected-user", HeaderValue::from_static("2"));
        assert!(check_expected_user(&headers, 2, true).is_ok());
        assert!(check_expected_user(&headers, 1, true).is_err());
        assert!(check_expected_user(&headers, 0, true).is_err());
        headers.append("x-expected-user", HeaderValue::from_static("2"));
        assert!(check_expected_user(&headers, 2, true).is_err());
    }

    #[test]
    fn preserves_authenticated_guest_ownership() {
        let id = "21cb0864-1250-415e-98c9-83a363297647";
        let signed = "IjIxY2IwODY0LTEyNTAtNDE1ZS05OGM5LTgzYTM2MzI5NzY0NyI:1tjNnc:OPDqAWTWEh3_uFYzFGRChHd8OeoIIJOj7UmajRI0XAY";
        let zipped = ".eJxTMjJMTjKwMDPRNTQyNdA1MTRN1bW0SLbUtTBONDYzNrI0NzMxVwIApo8Icg:1tjNnc:FBIgz9EgfUImjYBQasNgkZcLkjXgkNnBJ2l9JP4xbT8";
        for raw in [signed, zipped] {
            let (browser, reissue) = browser_id("test-secret", raw);
            assert_eq!(browser, id);
            assert_eq!(
                browser_id("test-secret", &reissue.unwrap_or_default()),
                (browser, None)
            );
            assert_ne!(browser_id("unknown", raw).0, id);
            assert_ne!(browser_id("test-secret", &format!("{raw}x")).0, id);
        }
    }

    #[test]
    fn csrf_checks_origin_and_duplicate_tokens() {
        let mut h = HeaderMap::new();
        let text = "01234567890123456789012345678901";
        h.insert(header::HOST, HeaderValue::from_static("example.test"));
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("csrftoken=01234567890123456789012345678901"),
        );
        h.insert("x-csrftoken", HeaderValue::from_static(text));
        assert!(!csrf(&h, true));
        h.insert(
            header::REFERER,
            HeaderValue::from_static("https://example.test/path"),
        );
        assert!(csrf(&h, true));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.test.other.test"),
        );
        assert!(!csrf(&h, true));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.test"),
        );
        assert!(csrf(&h, true));
        h.append("x-csrftoken", HeaderValue::from_static(text));
        assert!(!csrf(&h, true));
    }
}
