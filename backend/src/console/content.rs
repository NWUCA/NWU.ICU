use super::*;

pub(super) async fn post(db: &mut PgConnection, id: i64, action: &str, old: &Value) -> Result<()> {
    if old["is_deleted"] == true {
        return Err(ApiError::missing());
    }
    let announcement = old["root"] == true;
    if announcement && old["is_visible"] == true {
        if action != "hide" {
            return Err(conflict("请先隐藏公告再删除。"));
        }
        query("UPDATE guestbook_guestbookentry SET is_visible=false,updated_at=now() WHERE id=$1")
            .bind(id)
            .execute(db)
            .await?;
    } else {
        if action != "remove" {
            return Err(ApiError::invalid("action"));
        }
        community::delete_entry(db, id, announcement).await?;
    }
    Ok(())
}

pub(super) async fn save(
    db: &mut PgConnection,
    s: &Section,
    user: i32,
    mut id: i32,
    action: &str,
    data: &Value,
    old: &Value,
) -> Result<i32> {
    if id != 0 && action == "remove" {
        files::check_references(db, "", field(old, "content"), Some(user)).await?;
        query(&format!("DELETE FROM {} WHERE id=$1", s.table))
            .bind(id)
            .execute(db)
            .await?;
        return Ok(id);
    }
    if action != "save" {
        return Err(ApiError::invalid("action"));
    }
    let content = required(data, "content", 200000)?;
    let kind = field(data, "type");
    let title = if s.table == "common_announcement" {
        ""
    } else {
        required(data, "title", 500)?
    };
    let enabled = checked(data, "enabled")?;
    files::check_references(db, content, field(old, "content"), Some(user)).await?;
    match s.table {
        "common_about" => {
            if !matches!(kind, "about" | "blogs") {
                return Err(ApiError::invalid("type"));
            }
            let weight = integer(data, "weight")?;
            if id == 0 {
                id=query_scalar("INSERT INTO common_about(title,type,weight,content,create_time,update_time) VALUES($1,$2,$3,$4,now(),now()) RETURNING id")
                  .bind(title).bind(kind).bind(weight).bind(content).fetch_one(db).await?;
            } else {
                query("UPDATE common_about SET title=$1,type=$2,weight=$3,content=$4,update_time=now() WHERE id=$5")
                  .bind(title).bind(kind).bind(weight).bind(content).bind(id).execute(db).await?;
            }
        }
        "common_announcement" => {
            if !matches!(kind, "all" | "course") {
                return Err(ApiError::invalid("type"));
            }
            if id == 0 {
                id=query_scalar("INSERT INTO common_announcement(type,content,enabled,create_time,update_time) VALUES($1,$2,$3,now(),now()) RETURNING id")
                    .bind(kind).bind(content).bind(enabled).fetch_one(db).await?;
            } else {
                query("UPDATE common_announcement SET type=$1,content=$2,enabled=$3,update_time=now() WHERE id=$4")
                    .bind(kind).bind(content).bind(enabled).bind(id).execute(db).await?;
            }
        }
        "common_bulletin" => {
            if id == 0 {
                id=query_scalar("INSERT INTO common_bulletin(title,content,enabled,publisher_id,create_time,update_time,system_notification_sent)
                    VALUES($1,$2,$3,$4,now(),now(),false) RETURNING id")
                    .bind(title).bind(content).bind(enabled).bind(user).fetch_one(&mut *db).await?;
            } else {
                query("UPDATE common_bulletin SET title=$1,content=$2,enabled=$3,update_time=now() WHERE id=$4")
                    .bind(title).bind(content).bind(enabled).bind(id).execute(&mut *db).await?;
            }
            if enabled {
                query("WITH published AS (UPDATE common_bulletin SET system_notification_sent=true
                     WHERE id=$1 AND enabled AND NOT system_notification_sent RETURNING id)
                     INSERT INTO common_notification(recipient_id,kind,dedupe_key,payload,created_at,updated_at)
                     SELECT u.id,'system','bulletin:publish:'||b.id||':'||u.id,
                     jsonb_build_object('source','bulletin','bulletin',jsonb_build_object('id',b.id),'datetime',now()),now(),now()
                     FROM published b CROSS JOIN user_user u ON CONFLICT DO NOTHING").bind(id).execute(db).await?;
            }
        }
        _ => return Err(ApiError::missing()),
    }
    Ok(id)
}
