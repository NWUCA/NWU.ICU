use super::*;
use rusty_s3::{S3Action, actions::ListObjectsV2};
use std::{collections::BTreeSet, time::Duration};
use tokio::{fs::File, io::AsyncWriteExt};

pub async fn read(a: &App, sum: &str, size: i64, mut dst: Option<&mut File>) -> Result<()> {
    let mut response = r2::get(a, &format!("blobs/v1/{sum}"), size, 0, size, false).await?;
    let mut hash = Sha256::new();
    let mut n = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        n += chunk.len() as i64;
        ensure!(n <= size, "invalid object length");
        hash.update(&chunk);
        if let Some(f) = &mut dst {
            f.write_all(&chunk).await?;
        }
    }
    ensure!(
        n == size && hex::encode(hash.finalize()) == sum,
        "object checksum mismatch"
    );
    Ok(())
}

// ListObjectsV2 requests encoding-type=url. R2 escapes even the slashes,
// while some S3 implementations return them literally. Tokens stay opaque.
fn listed_digest(key: &str) -> Result<String> {
    let decoded = percent_encoding::percent_decode_str(key)
        .decode_utf8()
        .context("invalid object key encoding")?;
    let hash = decoded
        .strip_prefix("blobs/v1/")
        .context("invalid object prefix")?;
    ensure!(hash_ok(hash), "invalid object digest");
    Ok(hash.to_owned())
}

async fn inventory(a: &App, list: &ListObjectsV2<'_>) -> Result<Vec<u8>> {
    let mut resp = a
        .client
        .get(list.sign(Duration::from_secs(90)))
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("inventory unavailable"))?;
    ensure!(resp.status() == 200, "object inventory denied");
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(
            bytes.len() + chunk.len() <= 8 << 20,
            "oversized inventory page"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

// rusty-s3's listing model deliberately ignores Name, KeyCount and
// IsTruncated. Never treat an error document or a partial page as empty.
fn require_empty_page(body: &[u8], expected: &str) -> Result<()> {
    #[derive(serde::Deserialize)]
    enum Response {
        ListBucketResult(Fields),
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Fields {
        name: String,
        key_count: usize,
        is_truncated: bool,
        prefix: Option<String>,
        contents: Option<serde::de::IgnoredAny>,
        common_prefixes: Option<serde::de::IgnoredAny>,
        next_continuation_token: Option<serde::de::IgnoredAny>,
    }
    let Response::ListBucketResult(page) =
        quick_xml::de::from_reader(body).map_err(|_| anyhow::anyhow!("invalid bucket listing"))?;
    ensure!(
        page.name == expected
            && !page.is_truncated
            && page.key_count == 0
            && page.prefix.as_deref().unwrap_or_default().is_empty()
            && page.contents.is_none()
            && page.common_prefixes.is_none()
            && page.next_continuation_token.is_none(),
        "expected a complete empty bucket listing"
    );
    Ok(())
}

pub(super) async fn require_empty(a: &App, stage: bool) -> Result<()> {
    let (bucket, credentials) = r2::configured_bucket(stage)?;
    let mut list = bucket.list_objects_v2(Some(&credentials));
    // No prefix or delimiter: even an unrelated key or folder marker counts.
    list.with_max_keys(1);
    require_empty_page(&inventory(a, &list).await?, bucket.name())
}

pub async fn check(a: &App, wanted: &BTreeMap<String, i64>, full: bool) -> Result<()> {
    let (b, c) = r2::configured_bucket(false)?;
    let mut continuation: Option<String> = None;
    let mut seen = BTreeSet::new();
    let mut found = BTreeMap::new();
    loop {
        let mut list = b.list_objects_v2(Some(&c));
        list.with_prefix("blobs/v1/");
        if let Some(key) = continuation.take() {
            list.with_continuation_token(key);
        }
        r2::usage(a, 1, 0, 0).await;
        let bytes = inventory(a, &list).await?;
        let page = ListObjectsV2::parse_response(std::str::from_utf8(&bytes)?)?;
        for entry in page.contents {
            let hash = listed_digest(&entry.key)?;
            ensure!(
                found.insert(hash, i64::try_from(entry.size)?).is_none(),
                "duplicate object"
            );
        }
        let Some(next) = page.next_continuation_token else {
            break;
        };
        ensure!(seen.insert(next.clone()), "repeated list cursor");
        continuation = Some(next);
    }
    for (sum, size) in wanted {
        ensure!(
            found.remove(sum) == Some(*size),
            "object missing or length mismatch"
        );
        if full {
            read(a, sum, *size, None).await?;
        }
    }
    println!(
        "{}",
        json!({"objects":wanted.len(),"unreferenced_retained":found.into_keys().collect::<Vec<_>>()})
    );
    Ok(())
}

#[test]
fn empty_bucket_requires_a_complete_matching_inventory() -> Result<()> {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
       <ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
       <Name>primary</Name><Prefix/><MaxKeys>1</MaxKeys><KeyCount>0</KeyCount>
       <EncodingType>url</EncodingType><IsTruncated>false</IsTruncated></ListBucketResult>"#;
    require_empty_page(body.as_bytes(), "primary")?;
    assert!(require_empty_page(body.as_bytes(), "staging").is_err());
    for bad in [
        body.replace("ListBucketResult", "Error"),
        body.replace("false", "true"),
        body.replace("<KeyCount>0</KeyCount>", ""),
        body.replace("<Prefix/>", "<Prefix>some/</Prefix>"),
        body.replace("<Prefix/>", "<Contents><Key>other</Key></Contents>"),
        body.replace(
            "<Prefix/>",
            "<NextContinuationToken>token</NextContinuationToken>",
        ),
    ] {
        assert!(require_empty_page(bad.as_bytes(), "primary").is_err());
    }
    Ok(())
}

#[test]
fn list_keys_decode_once_and_validate_the_entire_path() -> Result<()> {
    let sum = digest("file");
    for prefix in ["blobs/v1/", "blobs%2Fv1%2F", "blobs%2fv1%2f"] {
        assert_eq!(listed_digest(&format!("{prefix}{sum}"))?, sum);
    }
    for prefix in [
        "blobs%252Fv1%252F",
        "blobs%2Fv1%2F%2E%2E%2F",
        "blobs/v1/%FF",
        "blobs%2Gv1%2F",
        "pending/v1/",
    ] {
        assert!(listed_digest(&format!("{prefix}{sum}")).is_err());
    }
    assert!(listed_digest(&format!("blobs/v1/{sum}%00")).is_err());
    assert!(listed_digest("blobs/v1/abc").is_err());
    Ok(())
}

pub async fn repair(a: &App, e: &Entry) -> Result<()> {
    ensure!(!e.directory && !e.local_only, "not a mirrored object");
    let d = Disk::new(&e.name)?;
    let mut tmp = tempfile::NamedTempFile::new()?;
    ensure!(
        d.size == e.size && d.hash(Some(tmp.as_file_mut()))? == e.digest,
        "local object checksum mismatch"
    );
    let key = format!("blobs/v1/{}", e.digest);
    let (b, c) = r2::bucket(&key)?;
    let head = a
        .client
        .head(b.head_object(Some(&c), &key).sign(Duration::from_secs(90)))
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("object HEAD failed"))?;
    r2::usage(a, 0, 1, 0).await;
    ensure!(head.status() == 200, "object not present, use sync --full");
    let etag = head.headers().get("etag").context("missing ETag")?.clone();
    let length: u64 = head
        .headers()
        .get("content-length")
        .context("missing object size")?
        .to_str()?
        .parse()?;
    // A mismatched size already proves corruption. Do not try to read a
    // potentially unbounded bad object or require it to have the right size.
    if length == e.size as u64 {
        let mut response = a
            .client
            .get(b.get_object(Some(&c), &key).sign(Duration::from_secs(300)))
            .header("if-match", &etag)
            .header("accept-encoding", "identity")
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("conditional repair check failed"))?;
        r2::usage(a, 0, 1, 0).await;
        ensure!(
            response.status() == 200 && response.content_length() == Some(length),
            "object changed during repair"
        );
        let mut sum = Sha256::new();
        while let Some(bytes) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            sum.update(bytes);
        }
        if hex::encode(sum.finalize()) == e.digest {
            return Ok(());
        }
    }
    d.check()?;
    let req = a
        .client
        .put(b.put_object(Some(&c), &key).sign(Duration::from_secs(600)))
        .header("if-match", etag)
        .header("content-length", e.size)
        .body(reqwest::Body::wrap_stream(
            tokio_util::io::ReaderStream::new(File::open(tmp.path()).await?),
        ));
    r2::usage(a, 1, 0, 0).await;
    // A concurrent successful repair may make If-Match fail. In either
    // case only a complete read-back of the expected bytes is success.
    let result = req
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("conditional repair failed"))?;
    ensure!(
        result.status().is_success() || result.status() == 412,
        "conditional repair failed"
    );
    read(a, &e.digest, e.size, None).await
}

fn private_dir(path: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}

fn finish_file(file: std::fs::File, modified_ns: i64) -> Result<()> {
    let delta = Duration::from_nanos(modified_ns.unsigned_abs());
    let stamp = if modified_ns < 0 {
        std::time::UNIX_EPOCH.checked_sub(delta)
    } else {
        std::time::UNIX_EPOCH.checked_add(delta)
    }
    .context("invalid modification time")?;
    file.set_modified(stamp)?;
    file.sync_all()?;
    Ok(())
}

pub async fn export(a: &App, items: &Index, target: &Path) -> Result<()> {
    ensure!(
        target.is_absolute() && target.parent().is_some() && !target.try_exists()?,
        "new absolute export directory required"
    );
    private_dir(target)?;
    for (name, e) in items {
        let path = target.join(name);
        if e.directory {
            private_dir(&path)?;
            continue;
        }
        let mut opts = tokio::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut f = opts.open(path).await?;
        if e.local_only {
            let mut file = f.into_std().await;
            ensure!(
                Disk::new(name)?.hash(Some(&mut file))? == e.digest,
                "image changed during export"
            );
            finish_file(file, e.modified_ns)?;
        } else {
            read(a, &e.digest, e.size, Some(&mut f)).await?;
            f.flush().await?;
            finish_file(f.into_std().await, e.modified_ns)?;
        }
    }
    #[cfg(unix)]
    {
        for e in items.values().rev().filter(|e| e.directory) {
            std::fs::File::open(target.join(&e.name))?.sync_all()?;
        }
        std::fs::File::open(target)?.sync_all()?;
    }
    Ok(())
}
pub async fn usage(a: &App, args: &[String]) -> Result<()> {
    let days = option(args, "--days").unwrap_or("7").parse::<i32>()?;
    ensure!((1..=366).contains(&days), "days out of range");
    let notify = args.iter().any(|s| s == "--notify");
    let stats:Vec<(String,String,i64,i64,i64)>=sqlx::query_as(
        "WITH limits AS (SELECT (now() AT TIME ZONE 'UTC')::date today)
        SELECT 'DAILY',day::text,writes,reads+node_reads,node_reads FROM common_r2dailyusage,limits WHERE day>today-$1::int
        UNION ALL SELECT 'MONTHLY',to_char(day,'YYYY-MM'),sum(writes)::bigint,sum(reads+node_reads)::bigint,sum(node_reads)::bigint FROM common_r2dailyusage,limits
        WHERE day>=date_trunc('month',today-($1::int-1))::date GROUP BY 2 ORDER BY 1,2")
        .bind(if notify{2}else{days}).fetch_all(&a.db).await?;
    for (period, day, w, r, n) in stats {
        if !notify {
            println!(
                "{}",
                json!({"period":period,"date":day,"A":w,"B":r,"node_GET":n})
            );
            continue;
        }
        for (class, total, threshold) in [("A", w, 25000), ("B", r, 250000)] {
            let limit = number(
                &format!("R2_{period}_ALERT_{class}"),
                if period == "DAILY" {
                    threshold
                } else {
                    threshold * 32
                },
            );
            if limit <= 0 || total < limit {
                continue;
            }
            let key = format!("{day}-{class}");
            let inserted=sqlx::query("INSERT INTO common_r2usagealert(key,created_at) VALUES($1,now()) ON CONFLICT DO NOTHING").bind(&key).execute(&a.db).await?;
            if inserted.rows_affected() == 0 {
                continue;
            }
            tracing::warn!(day, class, total, "R2 request threshold reached");
            if crate::send_telegram(a, &format!("R2 {day} {class} 类请求估计已达 {total} 次。"))
                .await
                .is_err()
            {
                sqlx::query("DELETE FROM common_r2usagealert WHERE key=$1")
                    .bind(key)
                    .execute(&a.db)
                    .await?;
            }
        }
    }
    Ok(())
}
