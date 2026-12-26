use super::*;

const HISTORY: &str = r"SELECT to_jsonb(q) FROM (
  SELECT u.id,u.target_path,u.creates_new_folder,u.status,u.total_size,u.created_at,u.updated_at,
   u.revision,u.reviewed_at,u.rejection_reason,u.publish_error,u.files_deleted_at,
   CASE WHEN a.id IS NOT NULL AND u.status=$7 AND u.files_deleted_at IS NULL THEN u.reviewed_at+interval '30 days' END AS files_expires_at,
   CASE WHEN a.id IS NOT NULL THEN json_build_object('id',a.id,'username',a.username,'nickname',a.nickname) END AS uploaded_by,
   CASE WHEN b.id IS NOT NULL THEN json_build_object('id',b.id,'username',b.username,'nickname',b.nickname) END AS reviewed_by,
   s.client_request_id,
   coalesce((SELECT json_agg(json_build_object('id',f.id,'original_name',f.original_name,'relative_path',f.relative_path,'size',f.size,
     'published_path',f.published_path,'published_at',f.published_at) ORDER BY f.id)
     FROM common_resourceuploadfile f WHERE f.upload_request_id=u.id),'[]') AS files
   FROM common_resourceuploadrequest u LEFT JOIN common_resourceuploadsubmission s ON u.id=s.upload_request_id
   LEFT JOIN user_user a ON a.id=u.uploaded_by_id LEFT JOIN user_user b ON b.id=u.reviewed_by_id
   WHERE ($1::int IS NULL OR u.id=$1) AND ($2::int IS NULL OR u.uploaded_by_id=nullif($2,0) OR (u.uploaded_by_id IS NULL AND s.guest_key=$3))
     AND ($4='' OR u.status=$4)
   ORDER BY CASE WHEN $2::int IS NOT NULL THEN CASE u.status WHEN $7 THEN 0 WHEN $8 THEN 1 ELSE 2 END ELSE 0 END,
     u.created_at DESC,u.id DESC LIMIT $5 OFFSET $6
) q";
pub fn resource_url(path: &str) -> String {
    format!(
        "{}{}",
        env("FRONTEND_URL", "http://localhost:5173").trim_end_matches('/'),
        disk_url(path)
    )
}
async fn history(
    app: &App,
    owner: Option<&Actor>,
    id: Option<i32>,
    status: &str,
    limit: Option<i64>,
    offset: i64,
) -> Result<Vec<Value>> {
    let guest = if let Some(a) = owner
        && a.user == 0
    {
        Some(guest_key(app, a)?)
    } else {
        None
    };
    let mut result: Vec<Value> = sqlx::query_scalar(HISTORY)
        .bind(id)
        .bind(owner.map(|a| a.user))
        .bind(guest)
        .bind(status)
        .bind(limit)
        .bind(offset)
        .bind(UploadStatus::Rejected.as_str())
        .bind(UploadStatus::Pending.as_str())
        .fetch_all(&app.db)
        .await?;
    for r in &mut result {
        if owner.is_none() {
            if let Some(obj) = r.as_object_mut() {
                obj.remove("client_request_id");
            }
        } else if r["uploaded_by"].is_null() {
            r["reviewed_by"] = Value::Null;
            r["publish_error"] = json!("");
        }
        let status = text(&r["status"]).parse::<UploadStatus>().ok();
        r["can_edit"] = json!(
            !r["uploaded_by"].is_null()
                && r["files_deleted_at"].is_null()
                && status.is_some_and(UploadStatus::editable)
        );
        r["resource_url"] = json!(
            (status == Some(UploadStatus::Approved)).then(|| resource_url(text(&r["target_path"])))
        );
        r["total_size_display"] = json!(display_size(r["total_size"].as_i64().unwrap_or_default()));
        if let Some(files) = r["files"].as_array_mut() {
            for f in files {
                f["size_display"] = json!(display_size(f["size"].as_i64().unwrap_or_default()))
            }
        }
    }
    Ok(result)
}
pub(super) async fn one(app: &App, owner: Option<&Actor>, id: i32) -> Result {
    let r = history(app, owner, Some(id), "", Some(1), 0)
        .await?
        .pop()
        .ok_or_else(missing)?;
    Ok(ok(json!({"upload_request":r})))
}
pub async fn mine(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    // Read the receipt first so the returned history includes at least the
    // committed revision. Later edits may already have superseded it.
    let mut result = json!({});
    if let Some(raw) = q.get("edit_request_id") {
        let token = raw
            .parse::<Uuid>()
            .map_err(|_| invalid("edit_request_id"))?;
        let receipt: Option<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('edit_request_id',edit_request_id,
                    'upload_request_id',upload_request_id,'revision',revision)
             FROM nwu_upload_edit_receipts WHERE user_id=$1 AND edit_request_id=$2",
        )
        .bind(a.login()?)
        .bind(token)
        .fetch_optional(&app.db)
        .await?;
        result["confirmed_edit"] = json!(receipt);
    }
    let rows = history(&app, Some(&a), None, "", None, 0).await?;
    result["upload_requests"] = Value::Array(rows);
    Ok(ok(result))
}
pub async fn all(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &a, REVIEW).await?;
    let status = param(&q, "status", "");
    if !status.is_empty() && status.parse::<UploadStatus>().is_err() {
        return Err(invalid("status"));
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM common_resourceuploadrequest WHERE $1='' OR status=$1",
    )
    .bind(status)
    .fetch_one(&app.db)
    .await?;
    let size = param(&q, "pageSize", param(&q, "page_size", "10"))
        .parse::<i64>()
        .unwrap_or(10)
        .clamp(1, 100);
    let pages = ((count + size - 1) / size).max(1);
    let page = if param(&q, "page", "") == "last" {
        pages
    } else {
        // A concurrent decision can remove the last item on this page.
        page_number(&q)?.min(pages)
    };
    let rows = history(&app, None, None, status, Some(size), (page - 1) * size).await?;
    Ok(ok(
        json!({"page":page,"count":count,"max_page":pages,"results":rows}),
    ))
}
