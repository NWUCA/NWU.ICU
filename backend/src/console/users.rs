use super::*;

async fn revoke(db: &mut PgConnection, id: i32, passkeys: bool) -> Result<()> {
    for statement in [
        "DELETE FROM nwu_sessions WHERE user_id=$1",
        "DELETE FROM nwu_actions WHERE user_id=$1",
        "DELETE FROM management_panel_adminpasskeyenrollment WHERE user_id=$1 AND used_at IS NULL",
    ] {
        query(statement).bind(id).execute(&mut *db).await?;
    }
    query("DELETE FROM nwu_proofs WHERE actor=$1")
        .bind(format!("user:{id}"))
        .execute(&mut *db)
        .await?;
    if passkeys {
        let changed=query("UPDATE management_panel_adminpasskeycredential SET revoked_at=now() WHERE user_id=$1 AND revoked_at IS NULL")
            .bind(id).execute(&mut *db).await?;
        if changed.rows_affected() > 0 {
            query(auth::BUMP).bind(id).execute(db).await?;
        }
    }
    Ok(())
}

pub(super) async fn save(
    db: &mut PgConnection,
    avatar: Uuid,
    admin: i32,
    id: i32,
    action: &str,
    data: &Value,
    old: &Value,
) -> Result<i32> {
    if action == "revoke" && id != 0 && id != admin {
        revoke(db, id, false).await?;
        return Ok(id);
    }
    if (id == 0 && action != "create") || (id != 0 && action != "save") {
        return Err(ApiError::invalid("action"));
    }
    if id == admin && (field(data, "state") != "active" || field(data, "role") != "superuser") {
        return Err(conflict("无法封禁自己或移除自己的超级管理员身份。"));
    }
    let username = required(data, "username", 150)?;
    let nickname = required(data, "nickname", 30)?;
    let name = field(data, "name");
    if name.chars().count() > 255 {
        return Err(ApiError::invalid("name"));
    }
    let renamed = old["username"] != username;
    if renamed {
        auth::name_rules(username)?;
        if query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM user_user WHERE username=$1 AND id<>$2)",
        )
        .bind(username)
        .bind(id)
        .fetch_one(&mut *db)
        .await?
        {
            return Err(auth::duplicate_name());
        }
    }
    if id == 0 {
        let email = auth::address(data, "email")?;
        query("SELECT pg_advisory_xact_lock(hashtextextended($1,41))")
            .bind(&email)
            .execute(&mut *db)
            .await?;
        return query_scalar("INSERT INTO user_user(username,nickname,name,email,password,avatar_uuid,uuid,date_joined,
            first_name,last_name,is_staff,is_active,is_superuser,college_email_verified,private_reply,private_review)
            SELECT $1,$2,nullif($3::text,''),$4::text,'!',$5,$6,now(),'','',false,true,false,false,0,0
            WHERE NOT EXISTS(SELECT 1 FROM user_user WHERE lower(email)=$4) RETURNING id")
            .bind(username).bind(nickname).bind(name).bind(email).bind(avatar).bind(Uuid::new_v4())
            .fetch_optional(db).await?.ok_or_else(||auth::duplicate_email("email"));
    }
    let role = field(data, "role");
    let state = field(data, "state");
    if !matches!(role, "user" | "staff" | "superuser") {
        return Err(ApiError::invalid("role"));
    }
    if !matches!(state, "active" | "pending" | "suspended") {
        return Err(ApiError::invalid("state"));
    }
    let staff = role != "user";
    let active = state == "active";
    let mut permissions = Vec::new();
    for (permission, value) in auth::PERMISSIONS {
        if staff && checked(data, &format!("grant_{permission}"))? {
            permissions.push(value)
        }
    }
    let old_permissions = old["permissions"]
        .as_array()
        .ok_or_else(ApiError::internal)?;
    let changed = permissions.len() != old_permissions.len()
        || permissions
            .iter()
            .any(|p| !old_permissions.iter().any(|g| g == *p));
    query("UPDATE user_user SET username=$2,nickname=$3,name=nullif($4::text,''),is_active=$5,suspended=$6,
        is_staff=$7,is_superuser=$8 WHERE id=$1")
        .bind(id).bind(username).bind(nickname).bind(name).bind(active).bind(state=="suspended").bind(staff)
        .bind(role=="superuser").execute(&mut *db).await?;
    if changed {
        query("DELETE FROM nwu_permissions WHERE user_id=$1")
            .bind(id)
            .execute(&mut *db)
            .await?;
        query(
            "INSERT INTO nwu_permissions(user_id,permission) SELECT $1,p FROM unnest($2::text[]) p",
        )
        .bind(id)
        .bind(permissions)
        .execute(&mut *db)
        .await?;
    }
    if renamed || changed || old["role"] != role || old["state"] != state {
        revoke(db, id, !active || !staff).await?;
    }
    Ok(id)
}
