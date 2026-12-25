use super::*;

fn ids(data: &Value, key: &str, optional: bool) -> Result<Vec<i32>> {
    let raw = data[key]
        .as_str()
        .ok_or_else(|| ApiError::invalid(key))?
        .trim();
    if optional && raw.is_empty() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for part in raw.split([',', '，']) {
        if result.len() >= 1000 {
            return Err(ApiError::invalid(key));
        }
        let id = part
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| ApiError::invalid(key))?;
        result.push(id);
    }
    result.sort_unstable();
    result.dedup();
    Ok(result)
}

async fn resolve_classification(
    db: &mut PgConnection,
    id: i32,
    action: &str,
    old: &Value,
) -> Result<i32> {
    // Use the stored proposal, never a category supplied by the reviewer.
    match action {
        "approve" => {
            let course = integer(old, "course_id")?;
            let proposed = field(old, "proposed");
            if community::category(proposed).is_none() {
                return Err(ApiError::invalid("classification"));
            }
            let updated = query(
                "UPDATE course_assessment_course SET classification=$1
                    WHERE id=$2 AND classification=$3",
            )
            .bind(proposed)
            .bind(course)
            .bind(old["original"].as_str().unwrap_or_default())
            .execute(&mut *db)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(conflict("课程分类已更新，请刷新后核对。"));
            }
            clear_classifications(db, course).await?;
        }
        "dismiss" => {
            query("DELETE FROM nwu_course_classification_requests WHERE id=$1")
                .bind(id)
                .execute(db)
                .await?;
        }
        _ => return Err(ApiError::invalid("action")),
    }
    Ok(id)
}

async fn clear_classifications(db: &mut PgConnection, course: i32) -> Result<()> {
    query("DELETE FROM nwu_course_classification_requests WHERE course_id=$1")
        .bind(course)
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn save(
    db: &mut PgConnection,
    s: &Section,
    actor: &Actor,
    id: i32,
    action: &str,
    data: &mut Value,
    old: &Value,
) -> Result<i32> {
    if s.table == CLASSIFICATION {
        return resolve_classification(db, id, action, old).await;
    }
    if action == "remove" && id != 0 {
        match s.table {
            "course_assessment_review" => {
                community::remove_review_in(db, actor, id, None).await?;
                return Ok(id);
            }
            "course_assessment_reviewreply" => {
                community::remove_reply_in(db, actor, integer(old, "review_id")?, id, true).await?;
                return Ok(id);
            }
            "course_assessment_course" => {
                query("DELETE FROM course_assessment_course_teachers WHERE course_id=$1")
                    .bind(id)
                    .execute(&mut *db)
                    .await?;
                query("DELETE FROM course_assessment_course_semester WHERE course_id=$1")
                    .bind(id)
                    .execute(&mut *db)
                    .await?;
            }
            "course_assessment_teacher"
            | "course_assessment_school"
            | "course_assessment_semeseter" => {}
            _ => return Err(ApiError::missing()),
        }
        query(&format!("DELETE FROM {} WHERE id=$1", s.table))
            .bind(id)
            .execute(db)
            .await?;
        return Ok(id);
    }
    if action != "save" {
        return Err(ApiError::invalid("action"));
    }
    let limit = match s.table {
        "course_assessment_review" => {
            data["course"] = old["course_id"].clone();
            data["semester"] = data["semester_id"].clone();
            if old["anonymous"] == true {
                data["anonymous"] = json!(true)
            }
            community::edit_review_in(db, actor, id, data).await?;
            return Ok(id);
        }
        "course_assessment_course" => 30,
        "course_assessment_teacher" | "course_assessment_semeseter" => 20,
        "course_assessment_school" => 255,
        _ => return Err(ApiError::invalid("action")),
    };
    let name = required(data, "name", limit)?;
    if matches!(
        s.table,
        "course_assessment_school" | "course_assessment_semeseter"
    ) {
        if id == 0 {
            return Ok(query_scalar(&format!(
                "INSERT INTO {}(name) VALUES($1) RETURNING id",
                s.table
            ))
            .bind(name)
            .fetch_one(db)
            .await?);
        }
        query(&format!("UPDATE {} SET name=$1 WHERE id=$2", s.table))
            .bind(name)
            .bind(id)
            .execute(db)
            .await?;
        return Ok(id);
    }
    let py = community::pinyin(name);
    if py.chars().count() > 100 {
        return Err(ApiError::invalid("name"));
    }
    let vector = "setweight(to_tsvector($1::text),'A') || setweight(to_tsvector($2::text),'B')";
    if s.table == "course_assessment_teacher" {
        let school = if data["school_id"].is_null() || data["school_id"] == "" {
            None
        } else {
            Some(integer(data, "school_id")?)
        };
        let avatar = field(data, "avatar_uuid");
        let avatar = if avatar.is_empty() {
            None
        } else {
            let bad = || ApiError::invalid("avatar_uuid");
            let uuid = Uuid::parse_str(avatar).map_err(|_| bad())?;
            if !query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM common_uploadedfile WHERE id=$1 AND file_type IN ('avatar','img'))")
                .bind(uuid).fetch_one(&mut *db).await?{return Err(bad())}
            Some(uuid)
        };
        let sql = if id == 0 {
            format!("INSERT INTO course_assessment_teacher(name,pinyin,search_vector,school_id,avatar_uuid,created_by_id,created_time)
                VALUES($1,$2,{vector},$3,$4,$5,now()) RETURNING id")
        } else {
            format!(
                "UPDATE course_assessment_teacher SET name=$1,pinyin=$2,search_vector={vector},school_id=$3,avatar_uuid=$4 WHERE id=$5 RETURNING id"
            )
        };
        return Ok(query_scalar(&sql)
            .bind(name)
            .bind(py)
            .bind(school)
            .bind(avatar)
            .bind(if id == 0 { actor.user } else { id })
            .fetch_one(db)
            .await?);
    }
    let school = integer(data, "school_id")?;
    let code = field(data, "course_code");
    let kind = field(data, "classification");
    if code.chars().count() > 30 {
        return Err(ApiError::invalid("course_code"));
    }
    let keep_unclassified = id != 0 && old["classification"] == "" && data["classification"] == "";
    if !keep_unclassified && community::category(kind).is_none() {
        return Err(ApiError::invalid("classification"));
    }
    let teachers = ids(data, "teachers", false)?;
    // Keep metadata-only edits possible even for historical duplicates.
    let identity_changed = id == 0
        || old["school_id"] != school
        || community::course_name(field(old, "name")) != community::course_name(name)
        || old["teachers"].is_null()
        || ids(old, "teachers", true)? != teachers;
    if identity_changed {
        community::lock_school(db, school).await?;
        community::check_course_identity(db, school, name, &teachers, id).await?;
    }
    if id != 0 && (identity_changed || old["classification"] != kind) {
        clear_classifications(db, id).await?;
    }
    let terms = data
        .get("terms")
        .map(|_| ids(data, "terms", true))
        .transpose()?;
    let sql = if id == 0 {
        format!("INSERT INTO course_assessment_course(name,pinyin,search_vector,school_id,classification,course_code,created_by_id,
          created_time,average_rating,normalized_rating,like_count,dislike_count,review_count)
          VALUES($1,$2,{vector},$3,$4,$5,$6,now(),0,0,0,0,0) RETURNING id")
    } else {
        format!(
            "UPDATE course_assessment_course SET name=$1,pinyin=$2,search_vector={vector},
          school_id=$3,classification=$4,course_code=$5 WHERE id=$6 RETURNING id"
        )
    };
    let course: i32 = query_scalar(&sql)
        .bind(name)
        .bind(py)
        .bind(school)
        .bind(kind)
        .bind(code)
        .bind(if id == 0 { actor.user } else { id })
        .fetch_one(&mut *db)
        .await?;
    query("WITH removed AS (DELETE FROM course_assessment_course_teachers WHERE course_id=$1 AND NOT teacher_id=ANY($2::int[]))
           INSERT INTO course_assessment_course_teachers(course_id,teacher_id)
           SELECT $1,t FROM unnest($2::int[]) t ON CONFLICT DO NOTHING")
        .bind(course).bind(teachers).execute(&mut *db).await?;
    // Only edit the persistent catalogue. Reviews contribute terms at read time.
    if let Some(terms) = terms {
        query("WITH removed AS (
               DELETE FROM course_assessment_course_semester WHERE course_id=$1 AND NOT semeseter_id=ANY($2::int[]))
               INSERT INTO course_assessment_course_semester(course_id,semeseter_id)
               SELECT $1,term FROM unnest($2::int[]) term ON CONFLICT DO NOTHING")
            .bind(course).bind(terms).execute(db).await?;
    }
    Ok(course)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn teacher_ids() {
        assert_eq!(
            ids(&json!({"ids":"3， 2, 2"}), "ids", false).ok(),
            Some(vec![2, 3])
        );
        for text in ["", "1,", "-1", "0", "1.5", "abc"] {
            assert!(ids(&json!({"ids":text}), "ids", false).is_err())
        }
    }
}
