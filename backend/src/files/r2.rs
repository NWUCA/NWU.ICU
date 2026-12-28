//! One unsigned-key namespace per purpose. Remote reads require a catalog
//! decision or an explicit integrity check. Never retain a presigned URL in logs.
use super::*;
use image::{DynamicImage, ImageFormat, ImageReader};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use std::io::{BufReader, Cursor};

mod download;
pub(super) use download::stream_download;

#[cfg(test)]
mod fixture;
#[cfg(test)]
pub(crate) use fixture::{mock, mock_objects, mock_paused, mock_with};

pub(super) fn valid_hex(raw: &str, len: usize) -> bool {
    raw.len() == len
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
pub(super) fn pending(key: &str) -> bool {
    key.strip_prefix("pending/v1/")
        .is_some_and(|s| valid_hex(s, 32))
}
pub(crate) fn bucket(key: &str) -> Result<(Bucket, Credentials)> {
    let stage = pending(key);
    if !stage
        && !key
            .strip_prefix("blobs/v1/")
            .is_some_and(|s| valid_hex(s, 64))
    {
        return Err(unavailable());
    }
    configured_bucket(stage)
}

// Local rehearsals must opt into a non-Cloudflare account. Never redirect
// requests signed for a real account to a configurable hostname.
fn endpoint(account: &str, override_url: &str) -> Result<url::Url> {
    if override_url.is_empty() && valid_hex(account, 32) {
        return format!("https://{account}.r2.cloudflarestorage.com")
            .parse()
            .map_err(|_| unavailable());
    }
    let url = url::Url::parse(override_url).map_err(|_| unavailable())?;
    if account != "local"
        || url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(unavailable());
    }
    Ok(url)
}

pub(crate) fn configured_bucket(stage: bool) -> Result<(Bucket, Credentials)> {
    #[cfg(test)]
    if let Ok(url) = fixture::ENDPOINT.try_with(Clone::clone) {
        let name = if stage { "staging" } else { "primary" };
        let b = Bucket::new(url, UrlStyle::Path, name, "auto").map_err(|_| unavailable())?;
        return Ok((b, Credentials::new("test-account", "synthetic-secret")));
    }
    let id = env("R2_ACCOUNT_ID", "");
    let primary = env("R2_BUCKET", "");
    let bucket = if stage {
        env("R2_UPLOAD_BUCKET", "nwu-upload")
    } else {
        primary.clone()
    };
    if (stage && bucket == primary)
        || !(3..=63).contains(&bucket.len())
        || bucket.contains("..")
        || !bucket
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
    {
        return Err(unavailable());
    }
    let url = endpoint(&id, &env("R2_ENDPOINT", ""))?;
    let prefix = if stage
        && (!env("R2_UPLOAD_ACCESS_KEY_ID", "").is_empty()
            || !env("R2_UPLOAD_SECRET_ACCESS_KEY", "").is_empty())
    {
        "R2_UPLOAD"
    } else {
        "R2"
    };
    let access = env(&format!("{prefix}_ACCESS_KEY_ID"), "");
    let secret = env(&format!("{prefix}_SECRET_ACCESS_KEY"), "");
    if access.is_empty() || secret.is_empty() {
        return Err(unavailable());
    }
    let b = Bucket::new(url, UrlStyle::Path, bucket, "auto").map_err(|_| unavailable())?;
    Ok((b, Credentials::new(access, secret)))
}
pub(super) fn signed(key: &str, seconds: u64) -> Result<url::Url> {
    let (b, c) = bucket(key)?;
    Ok(b.get_object(Some(&c), key)
        .sign(Duration::from_secs(seconds)))
}
pub(crate) async fn usage(app: &App, w: i64, r: i64, n: i64) {
    let query=sqlx::query("INSERT INTO common_r2dailyusage AS d(day,writes,reads,node_reads)
        VALUES((now() AT TIME ZONE 'UTC')::date,$1,$2,$3) ON CONFLICT(day) DO UPDATE SET
        writes=d.writes+excluded.writes,reads=d.reads+excluded.reads,node_reads=d.node_reads+excluded.node_reads")
        .bind(w).bind(r).bind(n).execute(&app.db);
    if !matches!(
        tokio::time::timeout(Duration::from_millis(200), query).await,
        Ok(Ok(_))
    ) {
        tracing::warn!("R2 usage update skipped")
    }
}
async fn send(req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    req.header(header::ACCEPT_ENCODING, "identity")
        .timeout(Duration::from_secs(900))
        .send()
        .await
        .map_err(|_| unavailable())
}
pub async fn head(app: &App, key: &str) -> Result<Option<i64>> {
    let (b, c) = bucket(key)?;
    let req = app
        .client
        .head(b.head_object(Some(&c), key).sign(Duration::from_secs(90)));
    usage(app, 0, 1, 0).await;
    let resp = send(req).await?;
    match resp.status() {
        StatusCode::NOT_FOUND => Ok(None),
        StatusCode::OK => Ok(Some(
            header_value(resp.headers(), "content-length")
                .parse()
                .map_err(|_| unavailable())?,
        )),
        _ => Err(unavailable()),
    }
}
fn get_request(
    app: &App,
    key: &str,
    size: i64,
    start: i64,
    len: i64,
    ranged: bool,
) -> Result<reqwest::RequestBuilder> {
    if start < 0 || len < 0 || size < 0 || start > size - len || (ranged && len == 0) {
        return Err(unavailable());
    }
    let mut req = app.client.get(signed(key, 300)?);
    let end = start + len - 1;
    if ranged {
        req = req.header(header::RANGE, format!("bytes={start}-{end}"))
    }
    Ok(req)
}

fn checked_get(
    resp: reqwest::Response,
    size: i64,
    start: i64,
    len: i64,
    ranged: bool,
) -> Result<reqwest::Response> {
    let end = start + len - 1;
    if resp.content_length() != Some(len as u64)
        || if ranged {
            resp.status() != StatusCode::PARTIAL_CONTENT
                || header_value(resp.headers(), "content-range")
                    != format!("bytes {start}-{end}/{size}")
        } else {
            resp.status() != StatusCode::OK
        }
    {
        return Err(unavailable());
    }
    Ok(resp)
}
pub async fn get(
    app: &App,
    key: &str,
    size: i64,
    start: i64,
    len: i64,
    ranged: bool,
) -> Result<reqwest::Response> {
    let req = get_request(app, key, size, start, len, ranged)?;
    usage(app, 0, 1, 0).await;
    checked_get(send(req).await?, size, start, len, ranged)
}
pub async fn delete_pending(app: &App, key: &str) -> Result<()> {
    if !pending(key) {
        return Err(unavailable());
    }
    let (b, c) = bucket(key)?;
    let req = app
        .client
        .delete(b.delete_object(Some(&c), key).sign(Duration::from_secs(90)));
    let status = send(req).await?.status();
    if !status.is_success() && status != StatusCode::NOT_FOUND {
        return Err(unavailable());
    }
    Ok(())
}
pub async fn put(app: &App, key: &str, size: i64, path: &FsPath) -> Result<()> {
    let (b, c) = bucket(key)?;
    if size < 0 || tokio::fs::metadata(path).await?.len() != size as u64 {
        return Err(unavailable());
    }
    let url = b.put_object(Some(&c), key).sign(Duration::from_secs(900));
    let req = app
        .client
        .put(url)
        .header(header::IF_NONE_MATCH, "*")
        .header(header::CONTENT_LENGTH, size)
        .body(reqwest::Body::wrap_stream(ReaderStream::with_capacity(
            File::open(path).await?,
            128 << 10,
        )));
    usage(app, 1, 0, 0).await;
    let status = send(req).await?.status();
    if pending(key) {
        return if status.is_success() {
            Ok(())
        } else {
            Err(unavailable())
        };
    }
    if !status.is_success() && status != StatusCode::PRECONDITION_FAILED {
        return Err(unavailable());
    }
    // Never bind a catalog row to an object solely on the basis of its key.
    let mut resp = get(app, key, size, 0, size, false).await?;
    let mut hasher = Sha256::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| unavailable())? {
        hasher.update(&chunk)
    }
    if hex::encode(hasher.finalize()) != name(key) {
        return Err(unavailable());
    }
    Ok(())
}

pub(super) fn is_thumbnail(p: &str) -> bool {
    matches!(ext(p).as_str(), "jpg" | "jpeg" | "gif" | "png" | "webp")
}
pub fn local_image(p: &str) -> bool {
    p.starts_with("uploads/images/")
        || is_thumbnail(p)
        || matches!(
            ext(p).as_str(),
            "avif" | "bmp" | "heic" | "heif" | "ico" | "jfif" | "svg" | "tif" | "tiff"
        )
}
static IMAGE_JOB: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
fn decode(path: &FsPath, limit: u32) -> io::Result<DynamicImage> {
    let mut decoder =
        ImageReader::new(BufReader::new(std::fs::File::open(path)?)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(96 << 20);
    decoder.limits(limits);
    let decoder = decoder.into_decoder().map_err(io::Error::other)?;
    let (w, h) = image::ImageDecoder::dimensions(&decoder);
    if w == 0 || h == 0 || w > limit / h {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    DynamicImage::from_decoder(decoder).map_err(io::Error::other)
}
pub(super) async fn picture(path: &FsPath, mode: &'static str) -> Result<Option<Vec<u8>>> {
    let permit = IMAGE_JOB.acquire().await.map_err(|_| unavailable())?;
    let path = path.to_owned();
    store::blocking(move || {
        let _permit = permit;
        let avatar = mode == "avatar";
        let img = decode(&path, if avatar { 2048 * 2048 } else { 16_000_000 })?;
        if mode == "img"
            || (avatar
                && img.width().max(img.height()) <= 512
                && path.metadata()?.len() <= 66 << 10)
        {
            return Ok(None);
        }
        let (sizes, cap): (&[u32], usize) = if avatar {
            (&[512, 384, 256, 192, 128, 96, 64], 66 << 10)
        } else {
            (&[1280, 800, 480, 240], 256 << 10)
        };
        for &width in sizes {
            let mut out = Cursor::new(Vec::new());
            let side = img.width().max(img.height()).min(width);
            img.thumbnail(side, side)
                .write_to(&mut out, ImageFormat::WebP)
                .map_err(io::Error::other)?;
            if out.get_ref().len() <= cap {
                return Ok(Some(out.into_inner()));
            }
        }
        Err(io::ErrorKind::InvalidData.into())
    })
    .await
    .map_err(|_| ApiError::new(400, "file", "invalid", "上传内容不是有效图片或像素过多"))
}
pub(crate) fn required_page(logical: &str, size: i64) -> Option<&'static str> {
    if !(0..=1 << 20).contains(&size) {
        None
    } else if name(logical).eq_ignore_ascii_case("readme.md") {
        Some("readme")
    } else if parent(logical).ends_with(TRASH) && ext(logical) == "json" {
        Some("trash")
    } else {
        None
    }
}
pub async fn page(
    path: &FsPath,
    logical: &str,
    size: i64,
) -> Result<Option<(&'static str, Vec<u8>)>> {
    if let Some(k) = required_page(logical, size) {
        let mut data = Vec::new();
        File::open(path)
            .await?
            .take((1 << 20) + 1)
            .read_to_end(&mut data)
            .await?;
        if data.len() as i64 != size {
            return Err(unavailable());
        }
        return Ok(Some((k, data)));
    }
    if size <= 32 << 20
        && is_thumbnail(logical)
        && let Ok(Some(data)) = picture(path, "thumbnail").await
    {
        return Ok(Some(("thumbnail", data)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn avatar_within_dimensions_is_resized_until_it_fits_the_byte_budget()
    -> anyhow::Result<()> {
        use rand::{RngCore, SeedableRng};

        // The original fits the 512px limit but even its lossless WebP
        // rendition is too large. A solid colour would pass on the first try.
        let mut rgb = image::RgbImage::new(512, 512);
        rand::rngs::StdRng::seed_from_u64(42).fill_bytes(rgb.as_mut());
        let file = tempfile::NamedTempFile::new()?;
        rgb.save_with_format(file.path(), ImageFormat::Png)?;
        let mut full = Cursor::new(Vec::new());
        rgb.write_to(&mut full, ImageFormat::WebP)?;
        assert!(full.get_ref().len() > 66 * 1024);

        let data = picture(file.path(), "avatar")
            .await?
            .expect("resized avatar");
        assert!(data.len() <= 66 * 1024);
        let result = image::load_from_memory_with_format(&data, ImageFormat::WebP)?;
        assert!(result.width() < 512);
        assert_eq!(result.width(), result.height());
        Ok(())
    }

    #[test]
    fn pixel_limit_is_checked_before_decoding_image_data() -> anyhow::Result<()> {
        let mut data = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(2, 2).write_to(&mut data, ImageFormat::Png)?;
        let bytes = data.into_inner();
        let header = bytes
            .windows(4)
            .position(|s| s == b"IDAT")
            .ok_or_else(|| anyhow::anyhow!("missing IDAT"))?
            + 4;
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), &bytes[..header])?;
        // A truncated pixel stream fails decoding, but an oversized header
        // must return the dimension error before reading that stream.
        assert_eq!(
            decode(file.path(), 3).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_ne!(
            decode(file.path(), 4).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        Ok(())
    }

    #[test]
    fn stage_keys_and_original_only_formats() {
        assert!(pending(&format!("pending/v1/{}", random())));
        for key in ["pending/../blob", "pending/v1/", "blobs/v1/abc"] {
            assert!(!pending(key))
        }
        assert!(local_image("/image.AVIF"));
        assert!(!is_thumbnail("/image.AVIF"));
    }
}
