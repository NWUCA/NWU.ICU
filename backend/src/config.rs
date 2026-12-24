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
    let site = site_config();
    let origin = url::Url::parse(site["site_origin"].as_str().unwrap_or(""))?;
    anyhow::ensure!(
        origin.has_host()
            && origin.username().is_empty()
            && origin.password().is_none()
            && origin.query().is_none()
            && origin.fragment().is_none()
            && origin.path() == "/"
            && (origin.scheme() == "https" || flag("DEBUG", false) && origin.scheme() == "http"),
        "invalid SITE_ORIGIN"
    );
    validate_links(&site)?;
    Ok(origin)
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
