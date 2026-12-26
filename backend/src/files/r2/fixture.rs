//! Local-only HTTP fixture. No production credentials, DNS or paid operations.
//! Simulates object semantics and response validation, not signature verification.
use super::*;
use bytes::Bytes;
use tokio::{
    net::TcpListener,
    sync::{Mutex, mpsc, oneshot},
};
tokio::task_local! {
    pub(super) static ENDPOINT: url::Url;
}
type Objects = Arc<Mutex<HashMap<String, Bytes>>>;
type Gate = mpsc::UnboundedSender<(Method, oneshot::Sender<()>)>;

pub(crate) async fn mock<F: Future>(f: F) -> anyhow::Result<F::Output> {
    mock_with(&[], f).await
}

pub(crate) async fn mock_with<F: Future>(keys: &[&str], f: F) -> anyhow::Result<F::Output> {
    mock_objects(
        keys.iter()
            .map(|&key| (key.to_owned(), Bytes::new()))
            .collect(),
        f,
    )
    .await
}

pub(crate) async fn mock_objects<F: Future>(
    data: HashMap<String, Bytes>,
    f: F,
) -> anyhow::Result<F::Output> {
    serve(data, None, f).await
}

// Let a test run other writes while an HTTP request is outstanding.
// Closing the receiver lets subsequent requests proceed normally.
pub(crate) async fn mock_paused<F: Future>(gate: Gate, f: F) -> anyhow::Result<F::Output> {
    serve(HashMap::new(), Some(gate), f).await
}

async fn serve<F: Future>(
    data: HashMap<String, Bytes>,
    gate: Option<Gate>,
    f: F,
) -> anyhow::Result<F::Output> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}", listener.local_addr()?).parse()?;
    let objects = Arc::new(Mutex::new(data));
    let router = Router::new()
        .fallback(service)
        .with_state(objects)
        .layer(Extension(gate));
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let outcome = ENDPOINT.scope(url, f).await;
    server.abort();
    Ok(outcome)
}

async fn service(
    State(objects): State<Objects>,
    Extension(gate): Extension<Option<Gate>>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    let p = uri.path();
    let query = uri.query().unwrap_or_default();
    if !query.contains("X-Amz-Signature=") {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(gate) = gate {
        let (resume, wait) = oneshot::channel();
        if gate.send((method.clone(), resume)).is_ok() {
            let _ = wait.await;
        }
    }
    let mut objects = objects.lock().await;
    let etag = |v: &Bytes| format!("\"{}\"", digest(v));
    let bucket = p.trim_matches('/');
    if method == Method::GET
        && matches!(bucket, "primary" | "staging")
        && query.contains("list-type=2")
    {
        let params: HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes()).collect();
        let prefix = params.get("prefix").map_or("", |p| p.as_ref());
        let offset = params
            .get("continuation-token")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0_usize);
        let limit = params
            .get("max-keys")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1000_usize);
        let root = format!("/{bucket}/");
        let mut entries: Vec<_> = objects
            .iter()
            .filter_map(|(path, value)| {
                let key = path.strip_prefix(&root)?;
                key.starts_with(prefix).then_some((key, value))
            })
            .collect();
        entries.sort_unstable_by_key(|(key, _)| *key);
        let next = offset.saturating_add(limit);
        let more = next < entries.len();
        let mut xml = format!(
            "<ListBucketResult><Name>{bucket}</Name><EncodingType>url</EncodingType><IsTruncated>{more}</IsTruncated>",
        );
        if more {
            xml.push_str(&format!(
                "<NextContinuationToken>{next}</NextContinuationToken>"
            ));
        }
        let mut count = 0;
        for (key, value) in entries.into_iter().skip(offset).take(limit) {
            let encoded =
                percent_encoding::utf8_percent_encode(key, percent_encoding::NON_ALPHANUMERIC);
            xml.push_str(&format!("<Contents><Key>{encoded}</Key><LastModified>2025-01-01T00:00:00.000Z</LastModified><ETag>{}</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>",etag(value),value.len()));
            count += 1;
        }
        xml.push_str(&format!("<KeyCount>{count}</KeyCount></ListBucketResult>"));
        return ([(header::CONTENT_TYPE, "application/xml")], xml).into_response();
    }
    if !(p.starts_with("/primary/blobs/v1/") || p.starts_with("/staging/pending/v1/")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match method {
        Method::PUT => {
            let matched = match objects.get(p) {
                Some(previous) => header_value(&h, "if-match") == etag(previous),
                None => header_value(&h, "if-none-match") == "*",
            };
            if !matched {
                return StatusCode::PRECONDITION_FAILED.into_response();
            }
            objects.insert(p.to_owned(), body);
            StatusCode::OK.into_response()
        }
        Method::DELETE if p.starts_with("/staging/") => {
            objects.remove(p);
            StatusCode::NO_CONTENT.into_response()
        }
        Method::GET | Method::HEAD => {
            let Some(v) = objects.get(p) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let mut response = Response::builder().header(header::ETAG, etag(v));
            let mut data = v.clone();
            if h.contains_key("range") {
                let Some((start, len)) = delivery::range(header_value(&h, "range"), v.len() as i64)
                else {
                    return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                };
                response = response.status(206).header(
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{}/{}", start + len - 1, v.len()),
                );
                data = data.slice(start as usize..(start + len) as usize);
            }
            response
                .header(header::CONTENT_LENGTH, data.len())
                .body(if method == Method::HEAD {
                    Body::empty()
                } else {
                    Body::from(data)
                })
                .unwrap_or_default()
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

#[test]
fn endpoint_override_is_local_only() -> anyhow::Result<()> {
    let id = "1".repeat(32);
    assert_eq!(
        endpoint(&id, "")?.as_str(),
        format!("https://{id}.r2.cloudflarestorage.com/")
    );
    let url = "http://127.0.0.1:9000/";
    assert_eq!(endpoint("local", url)?.as_str(), url);
    assert!(endpoint(&id, url).is_err());
    for invalid in [
        "",
        "http://127.0.0.1:9000/extra",
        "http://localhost:9000",
        "http://127.0.0.1@external.example",
        "http://user@127.0.0.1",
        "http://127.0.0.1?bucket=a",
        "http://127.0.0.1#test",
    ] {
        assert!(endpoint("local", invalid).is_err());
    }
    Ok(())
}
#[tokio::test]
async fn conditional_put_range_and_staging() -> anyhow::Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let mut app = crate::testing::app().await?;
    app.client = reqwest::ClientBuilder::new()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    super::mock(async {
        let path = tempfile::NamedTempFile::new()?;
        std::fs::write(path.path(), b"12345678")?;
        let key = format!("blobs/v1/{}", digest("12345678"));
        let bad = format!("blobs/v1/{}", digest("corrupt!"));
        let staging = format!("pending/v1/{}", random());
        assert!(head(&app, &key).await?.is_none());
        put(&app, &key, 8, path.path()).await?;
        put(&app, &key, 8, path.path()).await?;
        assert_eq!(head(&app, &key).await?, Some(8));
        let mut tx=app.db.begin().await?;
        sqlx::query("CREATE TEMP TABLE common_storagepage (LIKE public.common_storagepage INCLUDING INDEXES) ON COMMIT DROP")
            .execute(&mut *tx).await?;
        let original=Entry{path:"/notes.md".into(),size:8,ns:0,dir:false,hash:digest("12345678"),local_identity:None};
        store::move_page(&mut tx,&app,&original,"/README.md").await?;
        let page:Vec<u8>=sqlx::query_scalar("SELECT data FROM common_storagepage WHERE entry_id=$1 AND kind='readme'")
            .bind(digest("resources/README.md")).fetch_one(&mut *tx).await?;
        assert_eq!(&page,b"12345678");
        tx.rollback().await?;
        assert!(put(&app, &bad, 8, path.path()).await.is_err());
        assert!(get(&app, &key, 9, 1, 3, true).await.is_err());
        assert_eq!(get(&app, &key, 8, 1, 3, true).await?.bytes().await?, "234");
        assert!(delete_pending(&app, &key).await.is_err());
        put(&app, &staging, 8, path.path()).await?;
        assert!(put(&app, &staging, 8, path.path()).await.is_err());
        assert_eq!(
            get(&app, &staging, 8, 0, 8, false).await?.bytes().await?,
            "12345678"
        );
        delete_pending(&app, &staging).await?;
        assert!(head(&app, &staging).await?.is_none());
        Ok(())
    })
    .await?
}
