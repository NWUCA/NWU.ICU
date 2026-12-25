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

// Decode the fields needed for a complete inventory in one pass. Missing
// continuation tokens or partial pages must not look like a successful LIST.
#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listing {
    name: String,
    key_count: usize,
    is_truncated: bool,
    prefix: Option<String>,
    #[serde(default)]
    contents: Vec<ListedObject>,
    common_prefixes: Option<serde::de::IgnoredAny>,
    next_continuation_token: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedObject {
    key: String,
    size: i64,
}

fn parse_page(body: &[u8], bucket: &str) -> Result<Listing> {
    #[derive(serde::Deserialize)]
    enum Response {
        ListBucketResult(Listing),
    }
    let Response::ListBucketResult(page) =
        quick_xml::de::from_reader(body).map_err(|_| anyhow::anyhow!("invalid bucket listing"))?;
    ensure!(
        page.name == bucket
            && page.common_prefixes.is_none()
            && page.key_count == page.contents.len()
            && page.is_truncated == page.next_continuation_token.is_some()
            && page
                .next_continuation_token
                .as_ref()
                .is_none_or(|s| !s.is_empty()),
        "incomplete or unexpected bucket listing"
    );
    Ok(page)
}

fn require_empty_page(body: &[u8], expected: &str) -> Result<()> {
    let page = parse_page(body, expected)?;
    ensure!(
        !page.is_truncated
            && page.contents.is_empty()
            && page.prefix.as_deref().unwrap_or_default().is_empty(),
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

const SAMPLE_OBJECTS: usize = 5;
const SAMPLE_BYTES: i64 = 16 << 20;

// Select whole objects without replacement. A partial range cannot prove
// the content hash. Large files still participate in the inventory check.
fn sample<'a>(
    wanted: &'a BTreeMap<String, i64>,
    rng: &mut impl rand::Rng,
) -> Vec<(&'a String, &'a i64)> {
    use rand::seq::{IteratorRandom, SliceRandom};

    let mut remaining = SAMPLE_BYTES;
    let mut selected = wanted
        .iter()
        .filter(|&(_, &size)| (1..=SAMPLE_BYTES).contains(&size))
        .choose_multiple(rng, SAMPLE_OBJECTS);
    // Reservoir order is not random when the whole pool fits in five slots.
    selected.shuffle(rng);
    selected.retain(|&(_, &size)| {
        if size > remaining {
            return false;
        }
        remaining -= size;
        true
    });
    selected
}

async fn list_blobs(a: &App) -> Result<BTreeMap<String, i64>> {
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
        let page = parse_page(&inventory(a, &list).await?, b.name())?;
        for entry in page.contents {
            let hash = listed_digest(&entry.key)?;
            ensure!(
                entry.size >= 0 && found.insert(hash, entry.size).is_none(),
                "invalid or duplicate object"
            );
        }
        let Some(next) = page.next_continuation_token else {
            return Ok(found);
        };
        ensure!(seen.insert(next.clone()), "repeated list cursor");
        continuation = Some(next);
    }
}

async fn verify_bodies<'a>(
    a: &App,
    entries: impl IntoIterator<Item = (&'a String, &'a i64)>,
) -> Result<(u64, u64)> {
    let mut objects = 0;
    let mut bytes = 0;
    for (sum, &size) in entries {
        read(a, sum, size, None)
            .await
            .with_context(|| format!("verify object {sum}"))?;
        objects += 1;
        bytes += size as u64;
    }
    Ok((objects, bytes))
}

pub(super) async fn check(
    a: &App,
    wanted: &BTreeMap<String, i64>,
    level: Verification,
) -> Result<()> {
    if level == Verification::CatalogOnly {
        println!(
            "{}",
            json!({"objects":wanted.len(),"verification":level,"verified_objects":0,"verified_bytes":0})
        );
        return Ok(());
    }

    let mut extra = list_blobs(a).await?;
    for (sum, size) in wanted {
        ensure!(
            extra.remove(sum) == Some(*size),
            "object missing or length mismatch: {sum}"
        );
    }

    // Validate the entire listing before issuing even one GET. Objects
    // newer than a restored snapshot are neither downloaded nor deleted.
    let (verified_objects, verified_bytes) = match level {
        Verification::Sample => {
            let selected = sample(wanted, &mut rand::thread_rng());
            verify_bodies(a, selected).await?
        }
        Verification::Full => verify_bodies(a, wanted).await?,
        _ => (0, 0),
    };
    println!(
        "{}",
        json!({"objects":wanted.len(), "verification":level,
            "verified_objects":verified_objects, "verified_bytes":verified_bytes,
            "unreferenced_retained":extra.into_keys().collect::<Vec<_>>()})
    );
    Ok(())
}

#[test]
fn sample_is_random_distinct_and_bounded() {
    use rand::{SeedableRng, rngs::StdRng};
    let mut rng = StdRng::seed_from_u64(4);
    let mut items = BTreeMap::from([(digest("empty"), 0), (digest("large"), SAMPLE_BYTES + 1)]);
    assert!(sample(&items, &mut rng).is_empty());
    items.insert(digest("limit"), SAMPLE_BYTES);
    assert_eq!(sample(&items, &mut rng).len(), 1);
    for i in 0..100 {
        items.insert(digest(i.to_string()), 1 << 22);
    }
    let mut seen = HashSet::new();
    for _ in 0..16 {
        let selected = sample(&items, &mut rng);
        assert!(!selected.is_empty() && selected.len() <= SAMPLE_OBJECTS);
        let mut bytes = 0;
        let mut unique = HashSet::new();
        for (key, &size) in selected {
            assert!(size > 0 && unique.insert(key));
            seen.insert(key);
            bytes += size;
        }
        assert!(bytes <= SAMPLE_BYTES);
    }
    assert!(seen.len() > SAMPLE_OBJECTS);

    // Both fit the per-file cap, but only one can fit the combined budget.
    let pair = BTreeMap::from([(digest("a"), 9 << 20), (digest("b"), 9 << 20)]);
    let draws: HashSet<_> = (0..32)
        .map(|_| {
            let chosen = sample(&pair, &mut rng);
            assert_eq!(chosen.len(), 1);
            chosen[0].0
        })
        .collect();
    assert_eq!(draws.len(), 2);
}

#[test]
fn empty_bucket_requires_a_complete_matching_inventory() -> Result<()> {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
       <ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
       <Name>primary</Name><Prefix/><MaxKeys>1</MaxKeys><KeyCount>0</KeyCount>
       <EncodingType>url</EncodingType><IsTruncated>false</IsTruncated></ListBucketResult>"#;
    require_empty_page(body.as_bytes(), "primary")?;
    assert!(require_empty_page(body.as_bytes(), "staging").is_err());
    let truncated = body.replace("false", "true");
    assert!(parse_page(truncated.as_bytes(), "primary").is_err());
    assert!(parse_page(body.replace(">0<", ">1<").as_bytes(), "primary").is_err());
    assert!(
        parse_page(
            body.replace("ListBucketResult", "Error").as_bytes(),
            "primary"
        )
        .is_err()
    );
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
#[derive(FromRow)]
struct Usage {
    period: String,
    day: String,
    writes: i64,
    reads: i64,
    node_reads: i64,
}

async fn totals(db: &sqlx::PgPool, today: chrono::NaiveDate, days: i32) -> Result<Vec<Usage>> {
    Ok(sqlx::query_as(
        "SELECT 'DAILY' AS period,day::text AS day,writes,reads+node_reads AS reads,node_reads
         FROM common_r2dailyusage WHERE day > $1::date-$2::int AND day <= $1
         UNION ALL SELECT 'MONTHLY',to_char(day,'YYYY-MM'),sum(writes)::bigint,
            sum(reads+node_reads)::bigint,sum(node_reads)::bigint
         FROM common_r2dailyusage
         WHERE day >= date_trunc('month',$1::date-($2::int-1))::date AND day <= $1
         GROUP BY 2 ORDER BY 1,2",
    )
    .bind(today)
    .bind(days)
    .fetch_all(db)
    .await?)
}

pub async fn usage(a: &App, args: &[String]) -> Result<()> {
    let days = option(args, "--days").unwrap_or("7").parse::<i32>()?;
    ensure!((1..=366).contains(&days), "days out of range");
    let notify = args.iter().any(|s| s == "--notify");
    let today = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'UTC')::date")
        .fetch_one(&a.db)
        .await?;
    let stats = totals(&a.db, today, if notify { 2 } else { days }).await?;
    if !notify {
        for row in stats {
            println!(
                "{}",
                json!({"period":row.period,"date":row.day,"A":row.writes,
                "B":row.reads,"node_GET":row.node_reads})
            );
        }
        return Ok(());
    }
    let configured = !env("TELEGRAM_BOT_API_TOKEN", "").trim().is_empty()
        && !env("TELEGRAM_CHAT_ID", "").trim().is_empty();
    alert(&a.db, &stats, |message| async move {
        if configured {
            crate::send_telegram(a, &message).await?;
        }
        Ok(())
    })
    .await
}

async fn alert<F: Future<Output = Result<()>>>(
    db: &sqlx::PgPool,
    stats: &[Usage],
    send: impl Fn(String) -> F,
) -> Result<()> {
    let mut failed = false;
    for row in stats {
        let (period, day) = (&row.period, &row.day);
        for (class, total, threshold) in [("A", row.writes, 25000), ("B", row.reads, 250000)] {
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
            // The marker is durable only after delivery. An interrupted call
            // must leave the period eligible for the next scheduler pass.
            let mut tx = db.begin().await?;
            let inserted=sqlx::query("INSERT INTO common_r2usagealert(key,created_at) VALUES($1,now()) ON CONFLICT DO NOTHING").bind(&key).execute(&mut *tx).await?;
            if inserted.rows_affected() == 0 {
                tx.commit().await?;
                continue;
            }
            if send(format!("R2 {day} {class} 类请求估计已达 {total} 次。"))
                .await
                .is_err()
            {
                tx.rollback().await?;
                tracing::error!(day, class, total, "R2 threshold notification failed");
                failed = true;
            } else {
                tx.commit().await?;
                tracing::warn!(day, class, total, "R2 request threshold reached");
            }
        }
    }
    ensure!(!failed, "R2 usage notification failed, will retry");
    Ok(())
}

#[cfg(test)]
mod usage_tests;
