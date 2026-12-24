//! Local-only HTTP fixture. No production credentials, DNS or paid operations.
//! Simulates object semantics and response validation, not signature verification.
use super::*;
use bytes::Bytes;
use tokio::{net::TcpListener, sync::Mutex};
tokio::task_local! {
    pub(super) static ENDPOINT: url::Url;
}
type Objects = Arc<Mutex<HashMap<String, Bytes>>>;

pub(crate) async fn mock<F: Future>(f: F) -> anyhow::Result<F::Output> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}", listener.local_addr()?).parse()?;
    let router = Router::new()
        .fallback(service)
        .with_state(Objects::default());
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let outcome = ENDPOINT.scope(url, f).await;
    server.abort();
    Ok(outcome)
}

async fn service(
    State(objects): State<Objects>,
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
    let mut objects = objects.lock().await;
    let etag = |v: &Bytes| format!("\"{}\"", digest(v));
    if method == Method::GET
        && p.trim_end_matches('/') == "/primary"
        && query.contains("list-type=2")
    {
        let mut xml = String::from(
            "<ListBucketResult><Name>primary</Name><EncodingType>url</EncodingType><IsTruncated>false</IsTruncated>",
        );
        for (path, value) in objects.iter() {
            if let Some(hash) = path.strip_prefix("/primary/blobs/v1/")
                && valid_hex(hash, 64)
            {
                xml.push_str(&format!("<Contents><Key>blobs%2Fv1%2F{hash}</Key><LastModified>2025-01-01T00:00:00.000Z</LastModified><ETag>{}</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>",etag(value),value.len()));
            }
        }
        xml.push_str("</ListBucketResult>");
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
        let original=Entry{path:"/notes.md".into(),size:8,ns:0,dir:false,hash:digest("12345678")};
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
