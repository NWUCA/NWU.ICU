use super::*;
use anyhow::Result;
use image::{DynamicImage, ImageFormat};
use std::io::Cursor;

fn png(w: u32, h: u32) -> Result<Vec<u8>> {
    let mut data = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(w, h).write_to(&mut data, ImageFormat::Png)?;
    Ok(data.into_inner())
}

fn upload(kind: &str, mime: &str, bytes: &[u8]) -> Result<Request<Body>> {
    let mut body = format!("--image-part\r\nContent-Disposition: form-data; name=\"file_type\"\r\n\r\n{kind}\r\n\
        --image-part\r\nContent-Disposition: form-data; name=\"file\"; filename=\"头像.png\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n--image-part--\r\n");
    Ok(request("/api/upload/")
        .method(Method::POST)
        .header("content-type", "multipart/form-data; boundary=image-part")
        .body(Body::from(body))?)
}

async fn member(app: &App) -> Result<Router> {
    let id = Uuid::new_v4();
    let user = sqlx::query_scalar("INSERT INTO user_user(username,email,password,nickname,avatar_uuid,uuid,date_joined,
        first_name,last_name,is_staff,is_active,is_superuser,college_email_verified,private_reply,private_review)
        VALUES($1,$2,'!','头像测试',$3,$4,now(),'','',false,true,false,false,0,0) RETURNING id")
        .bind(id.to_string()).bind(format!("{id}@example.org")).bind(app.default_avatar)
        .bind(id).fetch_one(&app.db).await?;
    Ok(routes()
        .merge(auth::routes())
        .layer(Extension(Actor {
            user,
            ..Default::default()
        }))
        .with_state(app.clone()))
}

#[tokio::test]
async fn invalid_avatars_leave_no_upload_records() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let client = member(&app).await?;
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM common_uploadedfile").fetch_one(&app.db)
    };
    let before = count().await?;
    let large = png(2048, 2049)?;
    assert!(large.len() < 66 * 1024);
    for (mime, data) in [
        ("image/png", b"not a png".to_vec()),
        ("text/plain", png(2, 2)?),
        ("image/png", large),
    ] {
        call(&client, upload("avatar", mime, &data)?, 400).await?;
        assert_eq!(count().await?, before);
    }
    Ok(())
}

#[tokio::test]
async fn avatar_resize_preserves_aspect_format_and_byte_budget() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let client = member(&app).await?;
    for (w, h, expected) in [
        (1024, 768, (512, 384)),
        (768, 1024, (384, 512)),
        (2048, 2048, (512, 512)),
    ] {
        let saved = call(&client, upload("avatar", "image/png", &png(w, h)?)?, 201).await?;
        let id: Uuid = serde_json::from_value(saved["uuid"].clone())?;
        let (path, size): (String, i32) = sqlx::query_as(
            "SELECT file,file_size FROM common_uploadedfile
            WHERE id=$1 AND file_type='avatar'",
        )
        .bind(id)
        .fetch_one(&app.db)
        .await?;
        let bytes = std::fs::read(media_root().join(path))?;
        assert_eq!(size as usize, bytes.len());
        assert!(size <= 66 * 1024);
        assert_eq!(image::guess_format(&bytes)?, ImageFormat::WebP);
        let img = image::load_from_memory(&bytes)?;
        assert_eq!((img.width(), img.height()), expected);
        call(
            &client,
            request(&format!("/api/delete/{id}/"))
                .method(Method::DELETE)
                .body(Body::empty())?,
            204,
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn avatar_selection_enforces_ownership_type_and_shared_exceptions() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let owner = member(&app).await?;
    let other = member(&app).await?;
    let picture = png(16, 16)?;
    let send = |kind| upload(kind, "image/png", &picture);
    let own = call(&owner, send("avatar")?, 201).await?["uuid"].clone();
    let foreign = call(&other, send("avatar")?, 201).await?["uuid"].clone();
    assert_ne!(own, foreign);
    let profile = "/api/user/profile/";
    let select = |id: Value| json!({"avatar_uuid":id});
    let saved = post(&owner, profile, select(own.clone()), 200).await?;
    assert_eq!(saved["avatar"], own);
    assert_eq!(saved["has_avatar"], true);
    post(&owner, profile, select(foreign), 400).await?;
    for kind in ["img", "file"] {
        let uploaded = call(&owner, send(kind)?, 201).await?;
        post(&owner, profile, select(uploaded["uuid"].clone()), 400).await?;
    }
    assert_eq!(get(&owner, profile).await?["avatar"], own);
    call(
        &owner,
        request(&format!("/api/delete/{}/", text(&own)))
            .method(Method::DELETE)
            .body(Body::empty())?,
        409,
    )
    .await?;
    for id in [app.anonymous_avatar, app.default_avatar] {
        let saved = post(&owner, profile, select(json!(id)), 200).await?;
        assert_eq!(saved["avatar"], id.to_string());
        assert_eq!(saved["has_avatar"], id != app.default_avatar);
    }
    Ok(())
}
