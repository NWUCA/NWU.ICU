//! Optimistic edit validation and locked removal of replaced originals.
use super::*;

pub(super) async fn edit_delta(
    c: &mut PgConnection,
    id: i32,
    user: i32,
    b: &Batch,
    paths: &mut Vec<String>,
    apply: bool,
) -> Result<(i64, i64)> {
    let revision = b
        .val("expected_revision")
        .parse::<i32>()
        .map_err(|_| invalid("expected_revision"))?;
    const CURRENT: &str = "SELECT revision,status,files_deleted_at IS NOT NULL,total_size FROM common_resourceuploadrequest WHERE id=$1 AND uploaded_by_id=$2";
    let lock = if apply { " FOR UPDATE" } else { "" };
    let (rev, status, gone, old): (i32, String, bool, i64) =
        sqlx::query_as(&format!("{CURRENT}{lock}"))
            .bind(id)
            .bind(user)
            .fetch_one(&mut *c)
            .await?;
    if gone {
        return Err(ApiError::new(
            409,
            "upload_request",
            "resource_upload_staging_expired",
            "投稿暂存文件已清理，无法继续编辑",
        ));
    }
    if !status
        .parse::<UploadStatus>()
        .is_ok_and(UploadStatus::editable)
    {
        return Err(ApiError::new(
            409,
            "upload_request",
            "resource_upload_not_editable",
            "只有待审核或已退回的投稿可以编辑",
        ));
    }
    // A rejection changes state without changing the submitted revision.
    // An old pending editor must not silently resubmit a rejected version.
    let expected_status = b
        .fields
        .get("expected_status")
        .map_or(UploadStatus::Pending.as_str(), |_| b.val("expected_status"));
    if rev != revision || status != expected_status {
        return Err(bad_revision());
    }
    let mut remove = HashSet::new();
    let bad = || {
        err(
            "remove_file_ids",
            "resource_upload_invalid_file_ids",
            "投稿文件编号无效",
        )
    };
    if let Some(ids) = b.fields.get("remove_file_ids") {
        for raw in ids {
            remove.insert(raw.parse::<i32>().map_err(|_| bad())?);
        }
    }
    let rows = sqlx::query_as::<_, Source>(if apply {
        SOURCES
    } else {
        SOURCES.trim_end_matches(" FOR UPDATE")
    })
    .bind(id)
    .fetch_all(&mut *c)
    .await?;
    let mut kept = 0;
    for item in rows {
        if remove.remove(&item.id) {
            if !apply {
                continue;
            }
            let key = if item.staging_key.is_empty() {
                &item.file
            } else {
                &item.staging_key
            };
            sqlx::query("INSERT INTO pending_cleanup(key,created_at) VALUES($1,now()-interval '25 hours') ON CONFLICT DO NOTHING").bind(key).execute(&mut *c).await?;
            sqlx::query("DELETE FROM common_resourceuploadfile WHERE id=$1")
                .bind(item.id)
                .execute(&mut *c)
                .await?;
        } else {
            paths.push(item.relative_path);
            kept += item.size;
        }
    }
    if !remove.is_empty() {
        return Err(bad());
    }
    if paths.is_empty() {
        return Err(err(
            "files",
            "resource_upload_files_required",
            "请至少保留一个文件",
        ));
    }
    Ok((kept, kept - old))
}
