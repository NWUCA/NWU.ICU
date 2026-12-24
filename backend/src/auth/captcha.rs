use super::*;
use ::image::{GrayImage, ImageFormat, Luma};
use rand::{Rng, seq::SliceRandom};
use std::io::Cursor;
use subtle::ConstantTimeEq;

const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
// Five-bit rows. A fixed alphabet keeps rendering independent of the OS font set.
const GLYPHS: [[u8; 7]; 24] = [
    [14, 17, 17, 31, 17, 17, 17],
    [30, 17, 17, 30, 17, 17, 30],
    [15, 16, 16, 16, 16, 16, 15],
    [30, 17, 17, 17, 17, 17, 30],
    [31, 16, 16, 30, 16, 16, 31],
    [31, 16, 16, 30, 16, 16, 16],
    [14, 17, 16, 23, 17, 17, 14],
    [17, 17, 17, 31, 17, 17, 17],
    [7, 2, 2, 2, 2, 18, 12],
    [17, 18, 20, 24, 20, 18, 17],
    [16, 16, 16, 16, 16, 16, 31],
    [17, 27, 21, 17, 17, 17, 17],
    [17, 25, 25, 21, 19, 19, 17],
    [30, 17, 17, 30, 16, 16, 16],
    [14, 17, 17, 17, 21, 18, 13],
    [30, 17, 17, 30, 20, 18, 17],
    [15, 16, 16, 14, 1, 1, 30],
    [31, 4, 4, 4, 4, 4, 4],
    [17, 17, 17, 17, 17, 17, 14],
    [17, 17, 17, 17, 17, 10, 4],
    [17, 17, 17, 17, 21, 21, 10],
    [17, 17, 10, 4, 10, 17, 17],
    [17, 17, 10, 4, 4, 4, 4],
    [31, 1, 2, 4, 8, 16, 31],
];

fn render(text: &str) -> Result<Vec<u8>> {
    let mut rng = rand::thread_rng();
    let mut png = GrayImage::from_pixel(120, 50, Luma([255]));
    let ink = Luma([50]);
    let phase = rng.gen_range(0.0..6.3);
    for (index, letter) in text.bytes().take(4).enumerate() {
        let Some(char_index) = ALPHABET.iter().position(|b| *b == letter) else {
            continue;
        };
        let left = 6 + index as u32 * 28 + rng.gen_range(0..4);
        let top = rng.gen_range(8..15);
        for x in left..left + 20 {
            let start = (top as f32 + 3.0 * (phase + x as f32 / 8.0).sin()) as u32;
            for y in start..start + 28 {
                if GLYPHS[char_index][((y - start) / 4) as usize] & (16 >> ((x - left) / 4)) != 0 {
                    png.put_pixel(x, y, ink);
                }
            }
        }
    }
    for x in 0..120 {
        let y = (25.0 + 11.0 * (phase + x as f32 / 17.0).sin()) as u32;
        png.put_pixel(x, y, ink);
    }
    for _ in 0..510 {
        png.put_pixel(rng.gen_range(0..120), rng.gen_range(0..50), ink);
    }
    let mut bytes = Cursor::new(Vec::new());
    png.write_to(&mut bytes, ImageFormat::Png)
        .map_err(anyhow::Error::from)?;
    Ok(bytes.into_inner())
}

pub(super) async fn challenge(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
) -> Result {
    limit(&app, &actor, "captcha_issue").await?;
    let answer: String = (0..4)
        .filter_map(|_| ALPHABET.choose(&mut OsRng).copied().map(char::from))
        .collect();
    let id = digest(&token());
    let key = &id[..40];
    sqlx::query(
        "INSERT INTO nwu_captcha(id,answer,expires_at) VALUES($1,$2,now()+interval '5 minutes')",
    )
    .bind(key)
    .bind(answer)
    .execute(&app.db)
    .await?;
    Ok(ok(
        json!({"key":key,"image_url":format!("/api/captcha/image/{key}/")}),
    ))
}

pub(super) async fn image(State(app): State<App>, Path(id): Path<String>) -> Result {
    let answer: String =
        sqlx::query_scalar("SELECT answer FROM nwu_captcha WHERE id=$1 AND expires_at>now()")
            .bind(id)
            .fetch_optional(&app.db)
            .await?
            .ok_or_else(ApiError::missing)?;
    Ok(([("content-type", "image/png")], render(&answer)?).into_response())
}

pub(super) async fn check(app: &App, data: &Value) -> Result<()> {
    let key = field(data, "captcha_key");
    let value = field(data, "captcha_value").to_ascii_uppercase();
    let bad = || ApiError::new(400, "captcha", "captcha_error", "验证码错误");
    if key.is_empty() || value.is_empty() {
        return Err(bad());
    }
    if flag("DEBUG", false) && flag("CAPTCHA_TEST_MODE", false) {
        return Ok(());
    }
    consume(app, key, &value).await
}

async fn consume(app: &App, key: &str, value: &str) -> Result<()> {
    let answer: String = sqlx::query_scalar(
        "DELETE FROM nwu_captcha WHERE id=$1 AND expires_at>now() RETURNING answer",
    )
    .bind(key)
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(|| ApiError::new(400, "captcha", "captcha_overdue", "验证码已失效"))?;
    if !bool::from(answer.as_bytes().ct_eq(value.as_bytes())) {
        return Err(ApiError::new(400, "captcha", "captcha_error", "验证码错误"));
    }
    Ok(())
}

fn invalid() -> ApiError {
    ApiError::new(
        400,
        "captcha",
        "invalid_captcha_proof",
        "验证码凭证无效或已失效",
    )
}

pub(super) async fn validate(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    limit(&app, &actor, "captcha_validation").await?;
    check(&app, &data).await?;
    let scope = match data.get("scope") {
        None => "",
        Some(Value::String(text)) => text.trim(),
        _ => return Err(invalid()),
    };
    let mut result = json!({});
    match scope {
        "" => {}
        "login" | "review_write" | "guestbook_write" | "reply_write" | "catalog_write"
        | "resource_download" | "guest_upload" => {
            let value = token();
            let ttl = number("CAPTCHA_PROOF_TTL", 120).clamp(1, 3600) as i32;
            sqlx::query(
                "INSERT INTO nwu_proofs(digest,actor,scope,expires_at)
                VALUES($1,$2,$3,now()+make_interval(secs=>$4::int))",
            )
            .bind(digest(&value))
            .bind(actor.id())
            .bind(scope)
            .bind(ttl)
            .execute(&app.db)
            .await?;
            result = json!({"captcha_proof":value,"expires_in":ttl});
        }
        _ => return Err(invalid()),
    }
    Ok(success(result, "Captcha validated successfully!"))
}

pub(super) async fn spend(
    db: &mut PgConnection,
    actor: &Actor,
    scope: &str,
    value: &str,
) -> Result<()> {
    if value.is_empty() {
        return Err(ApiError::body(
            429,
            json!({"message":"","contents":{"captcha_scope":scope},
          "errors":[{"field":"captcha","err_code":"captcha_required","err_msg":"操作过于频繁，请完成验证码后继续"}]}),
        ));
    }
    let deleted = sqlx::query(
        "DELETE FROM nwu_proofs WHERE digest=$1 AND actor=$2 AND scope=$3 AND expires_at>now()",
    )
    .bind(digest(value))
    .bind(actor.id())
    .bind(scope)
    .execute(db)
    .await?;
    if deleted.rows_affected() != 1 {
        return Err(invalid());
    }
    Ok(())
}

pub async fn proof(app: &App, actor: &Actor, scope: &str, value: &str) -> Result<()> {
    let mut db = app.db.acquire().await?;
    spend(&mut db, actor, scope, value).await
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn challenges_are_spent_even_on_invalid_answer() -> anyhow::Result<()> {
        if std::env::var_os("NWU_INTEGRATION").is_none() {
            return Ok(());
        }
        let app = crate::testing::app().await?;
        for value in ["ABCC", "ABCD"] {
            let key = super::token();
            sqlx::query("INSERT INTO nwu_captcha(id,answer,expires_at) VALUES($1,'ABCD',now()+interval '1 minute')")
                .bind(&key).execute(&app.db).await?;
            assert_eq!(
                super::consume(&app, &key, value).await.is_ok(),
                value == "ABCD"
            );
            assert!(super::consume(&app, &key, "ABCD").await.is_err());
        }
        Ok(())
    }

    #[test]
    fn bounded_png() -> anyhow::Result<()> {
        for chunk in super::ALPHABET.chunks(4) {
            let encoded = super::render(std::str::from_utf8(chunk)?)
                .map_err(|_| anyhow::anyhow!("render failed"))?;
            let png = ::image::load_from_memory(&encoded)?;
            assert_eq!((png.width(), png.height()), (120, 50));
        }
        Ok(())
    }
}
