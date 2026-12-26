use super::*;
use status::UploadStatus;

// Serialize retargeting with submission edits and review. The resource edit
// lock already excludes workers while they publish files.
pub(super) async fn references(c: &mut PgConnection, src: &str, dst: &str) -> Result<()> {
    // Do not wait for a submitter holding the owner lock while a worker
    // waits for our file-edit lock.
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(854733163)")
        .fetch_one(&mut *c)
        .await?
    {
        return Err(file_error(409, "有投稿正在保存或审核，请重试。"));
    }
    // A reader must not use rules from one side of the rename to authorize
    // paths from the other. Ordinary uploads leave this generation alone.
    sqlx::query("UPDATE resource_index_revision SET directory_revision=gen_random_uuid() WHERE id")
        .execute(&mut *c)
        .await?;
    // An interrupted local publication may own hidden, path-bound recovery
    // receipts. Never move these out from under a queued or retrying worker.
    let busy: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT FROM common_resourceuploadrequest u
            WHERE (u.status=$2 OR (u.status=$3 AND u.files_deleted_at IS NULL))
              AND (u.target_path=$1 OR starts_with(u.target_path,$1||'/')
                   OR EXISTS(SELECT FROM common_resourceuploadfile f WHERE f.upload_request_id=u.id
                          AND starts_with(u.target_path||'/'||f.relative_path,$1||'/'))))",
    )
    .bind(src)
    .bind(UploadStatus::Publishing.as_str())
    .bind(UploadStatus::Approved.as_str())
    .fetch_one(&mut *c)
    .await?;
    if busy {
        return Err(file_error(409, "该目录有投稿正在发布或清理，请稍后重试。"));
    }
    // Keep a submission's own filenames intact. A pending folder upload may
    // span the directory boundary even when its target is an ancestor.
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM common_resourceuploadrequest u
            JOIN common_resourceuploadfile f ON f.upload_request_id=u.id
            WHERE u.status IN ($2,$3)
              AND starts_with($1,u.target_path||'/')
              AND starts_with(u.target_path||'/'||f.relative_path,$1||'/'))",
    )
    .bind(src)
    .bind(UploadStatus::Pending.as_str())
    .bind(UploadStatus::PublishFailed.as_str())
    .fetch_one(&mut *c)
    .await?
    {
        return Err(file_error(
            409,
            "有待处理的投稿包含此目录，请先处理该投稿。",
        ));
    }
    // Permissions match Unicode-folded paths. Do not strand a legacy rule
    // whose spelling differs from the actual directory.
    let folded = fold(src);
    let prefix = format!("{folded}/");
    for path in sqlx::query_scalar::<_, String>("SELECT path FROM common_resourceaccessrule")
        .fetch_all(&mut *c)
        .await?
    {
        let key = fold(&path);
        if (key == folded || key.starts_with(&prefix))
            && path != src
            && !path.starts_with(&format!("{src}/"))
        {
            return Err(file_error(
                409,
                "权限规则中的目录名称与实际路径不一致，请先核对权限。",
            ));
        }
    }
    // Exact or slash-delimited prefixes only. '%' and '_' are literal names.
    for sql in [
        "UPDATE common_resourceaccessrule SET path=$2||substr(path,length($1)+1)
         WHERE path=$1 OR starts_with(path,$1||'/') RETURNING path",
        "UPDATE common_resourceuploaddirectoryblacklist SET path=$2||substr(path,length($1)+1)
         WHERE path=$1 OR starts_with(path,$1||'/') RETURNING path",
        "UPDATE common_resourceuploadrequest SET target_path=$2||substr(target_path,length($1)+1),
         revision=revision+CASE WHEN status='approved' THEN 0 ELSE 1 END
         WHERE target_path=$1 OR starts_with(target_path,$1||'/') RETURNING target_path",
    ] {
        let paths = sqlx::query_scalar::<_, String>(sql)
            .bind(src)
            .bind(dst)
            .fetch_all(&mut *c)
            .await?;
        if paths.iter().any(|p| p.chars().count() > 2048) {
            return Err(file_error(400, "新名称会使关联路径过长，请缩短名称。"));
        }
    }
    sqlx::query("UPDATE common_resourceuploadfile SET published_path=$2||substr(published_path,length($1)+1)
        WHERE starts_with(published_path,$1||'/')")
        .bind(src).bind(dst).execute(&mut *c).await?;
    Ok(())
}
