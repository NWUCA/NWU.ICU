use serde_json::{Value, json};
pub fn env(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}
pub fn number(key: &str, default: i64) -> i64 {
    std::env::var(key)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}
pub fn flag(key: &str, default: bool) -> bool {
    match env(key, "").to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => true,
        "false" | "0" | "no" | "off" => false,
        _ => default,
    }
}
pub fn csv(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
pub fn site_config() -> Value {
    let origin = env("SITE_ORIGIN", &env("FRONTEND_URL", "http://localhost:5173"));
    let host = url::Url::parse(&origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    let school = env("UNIVERSITY_CHINESE_NAME", "西北大学");
    let mut email = vec![
        env("UNIVERSITY_TEACHER_MAIL_SUFFIX", "nwu.edu.cn").to_lowercase(),
        env("UNIVERSITY_STUDENT_MAIL_SUFFIX", "stumail.nwu.edu.cn").to_lowercase(),
    ];
    email.dedup();
    json!({"site_origin":origin.trim_end_matches('/'),"site_name":env("WEBSITE_NAME","本站"),
        "university_name":school,"university_short_name":env("UNIVERSITY_SHORT_NAME",&school),
        "college_email_domains":email,"registration_blocked_email_domains":[env("UNIVERSITY_MAIL_SUFFIX","nwu.edu.cn").to_lowercase()],
        "navigation_links":serde_json::from_str::<Value>(&env("SITE_NAVIGATION_LINKS","[]")).unwrap_or_default(),
        "analytics":{"website_id":env("ANALYTICS_WEBSITE_ID",""),"domains":csv(&env("ANALYTICS_DOMAINS",&host))},
        "sentry_dsn":env("SENTRY_DSN",""),"footer_start_year":number("SITE_START_YEAR",0),
        "frontend_repository_url":env("FRONTEND_GITHUB_URL",""),"backend_repository_url":env("BACKEND_GITHUB_URL","")})
}
pub fn validate_site() -> anyhow::Result<url::Url> {
    crate::auth::validate_rates()?;
    let (origin, _) = site_origins()?;
    validate_links(&site_config())?;
    Ok(origin)
}

fn parse_origin(raw: &str, debug: bool, setting: &str) -> anyhow::Result<url::Url> {
    let origin = url::Url::parse(raw).map_err(|_| anyhow::anyhow!("invalid {setting}"))?;
    // Check the input as well: URL parsing normalizes dot segments and backslashes.
    anyhow::ensure!(
        !raw.chars().any(|c| c.is_whitespace() || c.is_control())
            && raw.split_once("://").is_some_and(|(_, rest)| {
                !rest
                    .strip_suffix('/')
                    .unwrap_or(rest)
                    .contains(['/', '\\', '@'])
            })
            && origin.has_host()
            && origin.username().is_empty()
            && origin.password().is_none()
            && origin.query().is_none()
            && origin.fragment().is_none()
            && origin.path() == "/"
            && (origin.scheme() == "https" || debug && origin.scheme() == "http"),
        "invalid {setting}"
    );
    Ok(origin)
}

fn checked_origins(
    site: &str,
    frontend: &str,
    debug: bool,
    hosts: &str,
    trusted: &str,
) -> anyhow::Result<(url::Url, String)> {
    let origin = parse_origin(site, debug, "SITE_ORIGIN")?;
    let link = parse_origin(frontend, debug, "FRONTEND_URL")?;
    let same_site = link.origin() == origin.origin();
    let trusted_origin = trusted.split(',').any(|v| {
        parse_origin(v.trim(), debug, "CSRF_TRUSTED_ORIGINS")
            .is_ok_and(|u| u.origin() == link.origin())
    });
    let allowed_host = hosts.split(',').any(|h| {
        h.trim()
            .eq_ignore_ascii_case(link.host_str().unwrap_or_default())
    });
    anyhow::ensure!(
        trusted_origin || (same_site && (debug || allowed_host)),
        "FRONTEND_URL must match the site and an explicit ALLOWED_HOSTS entry or a trusted CSRF origin"
    );
    Ok((origin, link.origin().ascii_serialization()))
}

pub(crate) fn site_origins() -> anyhow::Result<(url::Url, String)> {
    let frontend = env("FRONTEND_URL", "http://localhost:5173");
    checked_origins(
        &env("SITE_ORIGIN", &frontend),
        &frontend,
        flag("DEBUG", false),
        &env("ALLOWED_HOSTS", "localhost,127.0.0.1"),
        &env("CSRF_TRUSTED_ORIGINS", ""),
    )
}
fn validate_links(site: &Value) -> anyhow::Result<()> {
    for item in site["navigation_links"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("invalid navigation links"))?
    {
        let url = url::Url::parse(item["url"].as_str().unwrap_or(""))?;
        anyhow::ensure!(
            item.as_object().is_some_and(|o| o.len() == 2)
                && url.has_host()
                && matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && item["label"].as_str().is_some_and(|s| !s.trim().is_empty()),
            "invalid navigation link"
        );
    }
    Ok(())
}
pub fn bootstrap() -> String {
    bootstrap_html(&site_config())
}
fn bootstrap_html(config: &Value) -> String {
    let content = config
        .to_string()
        .replace('<', r"\u003c")
        .replace('>', r"\u003e")
        .replace('&', r"\u0026");
    format!(r#"<script id="site-config-bootstrap" type="application/json">{content}</script>"#)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn email_origin_is_validated_independently_of_canonical_origin() -> anyhow::Result<()> {
        let site = "https://site.test";
        let validate = |raw| checked_origins(site, raw, false, "site.test", "https://app.test");
        assert_eq!(validate("https://SITE.test:443/")?.1, site);
        assert_eq!(validate("https://app.test/")?.1, "https://app.test");
        for bad in [
            "",
            "http://site.test",
            "https://other.test",
            "https://app.test:8443",
            "https://a@site.test",
            "https://site.test/path",
            "https://site.test/?query",
            "https://site.test#token",
            "https://site.test/../",
            "https://site.test\\",
            "https://site.test\n",
        ] {
            assert!(validate(bad).is_err(), "{bad:?}");
        }
        assert!(checked_origins(site, site, false, "*", "").is_err());
        let local = "http://localhost:5173";
        assert!(checked_origins(local, local, true, "", "").is_ok());
        assert!(checked_origins(local, site, false, "site.test", "").is_err());
        Ok(())
    }
    #[test]
    fn public_navigation_is_strict_and_cannot_end_script() {
        let link = json!({"label":"</script>&","url":"https://example.com/"});
        let mut site = json!({"navigation_links":[link]});
        assert!(validate_links(&site).is_ok());
        let html = bootstrap_html(&site);
        assert_eq!(html.matches("</script>").count(), 1);
        assert!(html.contains(r"\u003c/script\u003e\u0026"));
        site["navigation_links"][0]["unexpected"] = json!("secret");
        assert!(validate_links(&site).is_err());
    }
}
