use crate::{App, db, env};
pub async fn app() -> anyhow::Result<App> {
    anyhow::ensure!(
        env("NWU_INTEGRATION", "") == "1"
            && env("DB_NAME", "") == "nwuicu_test"
            && env("DB_HOST", "") == "db"
            && env("EMAIL_HOST", "").is_empty()
            && env("TELEGRAM_BOT_API_TOKEN", "").is_empty(),
        "test isolation required"
    );
    let app = App::connect().await?;
    db::migrate(&app, &[]).await?;
    db::seed(&app).await?;
    std::fs::create_dir_all(env("RESOURCE_STORAGE_ROOT", "/tmp/resources"))?;
    Ok(app)
}

// Original client-facing paths, expanded for the supported message types.
// OPTIONS asks the live router for its Allow header without mutating state.
#[tokio::test]
async fn client_routes_and_browser_only_archives() -> anyhow::Result<()> {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let router = crate::router(app().await?);
    let call = |method: &str, path: &str| -> anyhow::Result<_> {
        Ok(router.clone().oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::HOST, "localhost")
                .header("x-forwarded-proto", "https")
                .body(Body::empty())?,
        ))
    };
    let mut missing = Vec::new();
    for line in include_str!("api_routes.txt").lines() {
        let (path, required) = line
            .split_once(' ')
            .ok_or_else(|| anyhow::anyhow!("invalid route fixture"))?;
        let response = call("OPTIONS", path)?.await?;
        let allow = response
            .headers()
            .get(header::ALLOW)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        for method in required.split_whitespace() {
            if !allow.split(',').any(|v| v.trim() == method) {
                missing.push(format!("{method} {path}: {} {allow}", response.status()));
            }
        }
    }
    assert!(missing.is_empty(), "{missing:?}");
    let redirect = call("GET", "/admin/upload/")?.await?;
    assert_eq!(redirect.status(), StatusCode::FOUND);
    assert_eq!(
        redirect.headers()[header::LOCATION],
        "/admin/common/resourceuploadrequest/"
    );
    for path in [
        "/api/resources/archives/",
        "/api/resources/archives/1/",
        "/api/resources/file/archives/1/",
    ] {
        assert_eq!(
            call("OPTIONS", path)?.await?.status(),
            StatusCode::NOT_FOUND
        );
    }
    Ok(())
}
