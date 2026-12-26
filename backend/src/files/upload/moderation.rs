use super::*;

use status::{PublishStatus, Review};

pub async fn lock_owner(c: &mut PgConnection, id: i32) -> Result<()> {
    sqlx::query("SELECT id FROM user_user WHERE id=(SELECT uploaded_by_id FROM common_resourceuploadrequest WHERE id=$1) FOR NO KEY UPDATE").bind(id).execute(c).await?;
    Ok(())
}
pub async fn review_http(
    state: State<App>,
    actor: Extension<Actor>,
    path: UploadId,
    input: Input,
) -> Result {
    review(state, actor, path.map_err(|_| missing())?, input).await
}
pub async fn review(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i32>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, REVIEW).await?;
    let revision = data["expected_revision"]
        .as_i64()
        .or_else(|| text(&data["expected_revision"]).parse().ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| invalid("expected_revision"))?;
    let action = text(&data["action"]);
    let reason = text(&data["reason"]).trim();
    let target = text(&data["target_path"]);
    let mut tx = app.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared(854733163)")
        .execute(&mut *tx)
        .await?;
    lock_owner(&mut tx, id).await?;
    let (status, rev, guest): (String, i32, bool) = sqlx::query_as(
        "SELECT status,revision,uploaded_by_id IS NULL
         FROM common_resourceuploadrequest WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if rev as i64 != revision {
        return Err(Review::conflict());
    }
    let decision = Review::decide(&status, action)?;
    match decision {
        Review::Reject => {
            if reason.is_empty() || reason.chars().count() > 2000 {
                return Err(invalid("reason"));
            }
            sqlx::query(
                "UPDATE common_resourceuploadrequest SET status=$4,reviewed_by_id=$2,
                 reviewed_at=now(),updated_at=now(),rejection_reason=$3,publish_error=''
                 WHERE id=$1",
            )
            .bind(id)
            .bind(a.user)
            .bind(reason)
            .bind(UploadStatus::Rejected.as_str())
            .execute(&mut *tx)
            .await?;
            worker::enqueue(&mut tx, id, UploadEvent::Rejected).await?;
        }
        Review::Publish => {
            if target == "/" || target.chars().count() > 2048 || check_path(target, false).is_err()
            {
                return Err(invalid("target_path"));
            }
            let paths: Vec<String> = sqlx::query_scalar(
                "SELECT relative_path FROM common_resourceuploadfile WHERE upload_request_id=$1",
            )
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
            if paths.is_empty() || !paths.iter().all(|p| publishable(target, p)) {
                return Err(bad_path());
            }
            sqlx::query(
                "UPDATE common_resourceuploadrequest SET status=$4,reviewed_by_id=$2,
                 reviewed_at=greatest(now(),reviewed_at+interval '1 microsecond'),updated_at=now(),
                 target_path=$3,creates_new_folder=false,rejection_reason='',publish_error=''
                 WHERE id=$1",
            )
            .bind(id)
            .bind(a.user)
            .bind(target)
            .bind(UploadStatus::Publishing.as_str())
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO common_resourcepublishjob(upload_request_id,revision,target_path,
                 status,attempts,available_at,last_error,created_at,updated_at)
                 VALUES($1,$2,$3,$4,0,now(),'',now(),now())
                 ON CONFLICT(upload_request_id,revision) DO UPDATE SET
                    target_path=excluded.target_path,status=excluded.status,attempts=0,
                    available_at=now(),last_error='',locked_at=NULL,updated_at=now()",
            )
            .bind(id)
            .bind(rev)
            .bind(target)
            .bind(PublishStatus::Pending.as_str())
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query("INSERT INTO nwu_console_audit(actor_id,section,object_id,action) VALUES($1,'common/resourceuploadrequest',$2,$3)")
        .bind(a.user).bind(i64::from(id)).bind(action).execute(&mut *tx).await?;
    tx.commit().await?;
    if guest && decision == Review::Reject && worker::clean(&app, id).await.is_err() {
        tracing::warn!("guest cleanup pending")
    }
    one(&app, None, id).await
}
