//! Explicit projections keep passwords, tokens and file staging keys out of forms.
use super::*;
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
pub(super) struct Section {
    pub key: &'static str,
    pub title: &'static str,
    pub group: &'static str,
    pub table: &'static str,
    pub create: bool,
    pub edit: bool,
    #[serde(skip)]
    list: &'static str,
    #[serde(skip)]
    fields: &'static str,
}

macro_rules! section {
    ($path:literal,$name:literal,$group:literal,$table:literal,$create:literal,$list:literal,$fields:literal) => {
        Section {
            key: $path,
            title: $name,
            group: $group,
            table: $table,
            create: $create,
            edit: !$fields.is_empty(),
            list: $list,
            fields: $fields,
        }
    };
}

pub(super) const USERS: &str = "user_user";
pub(super) const POSTS: &str = "guestbook_guestbookentry";
pub(super) const REPORTS: &str = "guestbook_guestbookreport";
pub(super) const CLASSIFICATION: &str = "nwu_course_classification_requests";
pub(super) const UPLOADS: &str = "common_resourceuploadrequest";

pub(super) static SECTIONS:&[Section]=&[
    section!("user/user","账号与权限","系统","user_user",true,
        "v.username,concat_ws(' · ',v.nickname,v.name,v.email),
         CASE WHEN v.is_superuser THEN '超级管理员' WHEN v.is_staff THEN '管理员' ELSE '用户' END||' / '||
         CASE WHEN v.suspended THEN '已封禁' WHEN v.is_active THEN '正常' ELSE '待激活' END",
        "v.username,v.nickname,v.name,v.email,v.date_joined,v.last_login,
         CASE WHEN v.suspended THEN 'suspended' WHEN v.is_active THEN 'active' ELSE 'pending' END AS state,
         CASE WHEN v.is_superuser THEN 'superuser' WHEN v.is_staff THEN 'staff' ELSE 'user' END AS role,
         ARRAY(SELECT permission FROM nwu_permissions WHERE user_id=v.id) AS permissions"),
    section!("system/audit","操作记录","系统","nwu_console_audit",false,
        "concat('#',v.actor_id,' ',(SELECT username FROM user_user WHERE id=v.actor_id)),
         concat(v.section,' #',v.object_id,' · ',v.action),to_char(v.created_at,'YYYY-MM-DD HH24:MI:SS')",""),
    section!("course_assessment/course","课程","教务","course_assessment_course",true,
        "v.name,concat_ws(' · ',v.course_code,(SELECT name FROM course_assessment_school WHERE id=v.school_id),
         (SELECT string_agg(t.name,'、' ORDER BY t.id) FROM course_assessment_course_teachers ct
          JOIN course_assessment_teacher t ON ct.teacher_id=t.id WHERE ct.course_id=v.id)),v.review_count||' 条评价'",
        "v.name,v.classification,v.course_code,v.school_id,v.review_count,
         (SELECT string_agg(teacher_id::text,', ' ORDER BY teacher_id) FROM course_assessment_course_teachers WHERE course_id=v.id) AS teachers,
         (SELECT string_agg(semeseter_id::text,', ' ORDER BY semeseter_id) FROM course_assessment_course_semester WHERE course_id=v.id) AS terms"),
    section!("course_assessment/classification","课程分类纠错","教务","nwu_course_classification_requests",false,
        "(SELECT name FROM course_assessment_course WHERE id=v.course_id),
         concat('课程 #',v.course_id,' · ',(SELECT string_agg(t.name,'、' ORDER BY t.id)
           FROM course_assessment_course_teachers ct JOIN course_assessment_teacher t ON t.id=ct.teacher_id
           WHERE ct.course_id=v.course_id)),to_char(v.created_at,'YYYY-MM-DD HH24:MI')",
        "v.course_id,v.original,v.proposed,v.created_at,v.requested_by_id,
         (SELECT name FROM course_assessment_course WHERE id=v.course_id) AS course,
         (SELECT s.name FROM course_assessment_course c JOIN course_assessment_school s ON s.id=c.school_id
             WHERE c.id=v.course_id) AS school,
         (SELECT string_agg(t.name,'、' ORDER BY t.id) FROM course_assessment_course_teachers ct
            JOIN course_assessment_teacher t ON t.id=ct.teacher_id WHERE ct.course_id=v.course_id) AS teachers"),
    section!("course_assessment/teacher","教师","教务","course_assessment_teacher",true,
        "v.name,(SELECT name FROM course_assessment_school WHERE id=v.school_id),v.pinyin",
        "v.name,v.school_id,v.avatar_uuid"),
    section!("course_assessment/school","院系","教务","course_assessment_school",true,
        "v.name,NULL::text,(SELECT count(*) FROM course_assessment_course WHERE school_id=v.id)||' 门课'","v.name"),
    section!("course_assessment/semeseter","学期","教务","course_assessment_semeseter",true,
        "coalesce(v.name,'未命名'),NULL::text,(SELECT count(*) FROM course_assessment_review WHERE semester_id=v.id AND NOT is_deleted)||' 条评价'","v.name"),
    section!("course_assessment/review","课程评价","教务","course_assessment_review",false,
        "(SELECT name FROM course_assessment_course WHERE id=v.course_id),
         concat_ws(' · ',(SELECT username FROM user_user WHERE id=v.created_by_id),v.content),
         CASE WHEN v.is_deleted THEN '已移除' ELSE v.rating||' 分' END",
        "v.course_id,(SELECT name FROM course_assessment_course WHERE id=v.course_id) AS course,
         (SELECT username FROM user_user WHERE id=v.created_by_id) AS author,v.anonymous,v.content,v.rating,
         v.difficulty,v.homework,v.grade,v.reward,v.semester_id,v.is_deleted,v.modify_time"),
    section!("course_assessment/reviewreply","评价回复","教务","course_assessment_reviewreply",false,
        "(SELECT username FROM user_user WHERE id=v.created_by_id),v.content,CASE WHEN v.is_deleted THEN '已移除' ELSE '正常' END",
        "(SELECT username FROM user_user WHERE id=v.created_by_id) AS author,v.review_id,v.content,v.create_time,v.is_deleted"),
    section!("common/about","关于与博文","站点内容","common_about",true,
        "v.title,v.content,CASE WHEN v.type='blogs' THEN '博文' ELSE '关于' END","v.title,v.content,v.type,v.weight"),
    section!("common/announcement","站点提示","站点内容","common_announcement",true,
        "CASE WHEN v.type='course' THEN '课程评价' ELSE '全站' END,v.content,CASE WHEN v.enabled THEN '已发布' ELSE '已隐藏' END",
        "v.type,v.content,v.enabled"),
    section!("common/bulletin","系统公告","站点内容","common_bulletin",true,
        "v.title,v.content,CASE WHEN v.enabled THEN '已发布' ELSE '已隐藏' END",
        "v.title,v.content,v.enabled,v.system_notification_sent"),
    section!("guestbook/guestbookentry","留言与公告","社区","guestbook_guestbookentry",false,
        "concat_ws(' · ',coalesce((SELECT username FROM user_user WHERE id=CASE WHEN $4 OR NOT v.anonymous THEN v.author_id END),
             '匿名用户'),nullif(v.title,'')),v.content,
         CASE WHEN v.is_deleted THEN '已移除' WHEN v.board='announcement' AND v.parent_id IS NULL AND v.root_id IS NULL THEN '公告'
              WHEN v.parent_id IS NOT NULL THEN '回复' ELSE '留言' END",
        "v.board,v.title,v.content,v.anonymous,CASE WHEN $4 OR NOT v.anonymous THEN v.author_id END AS author_id,
         v.parent_id,v.created_at,v.is_visible,v.is_deleted,(v.board='announcement' AND v.parent_id IS NULL AND v.root_id IS NULL) AS root"),
    section!("guestbook/guestbookreport","举报处理","社区","guestbook_guestbookreport",false,
        "v.reason,concat_ws(' · ',(SELECT username FROM user_user WHERE id=v.reporter_id),v.detail,v.handling_note),v.status",
        "v.entry_id,v.reporter_id,v.reason,v.detail,v.status,v.handling_note,v.created_at,
         (SELECT content FROM guestbook_guestbookentry WHERE id=v.entry_id) AS content"),
    section!("guestbook/guestbooklike","留言点赞","社区","guestbook_guestbooklike",false,
        "(SELECT username FROM user_user WHERE id=v.user_id),'留言 #'||v.entry_id,to_char(v.created_at,'YYYY-MM-DD HH24:MI')",""),
    section!("common/resourceuploadrequest","投稿审核","资源","common_resourceuploadrequest",false,
        "v.target_path,concat_ws(' · ',coalesce((SELECT concat_ws(' · ',username,nickname) FROM user_user WHERE id=v.uploaded_by_id),'匿名投稿'),
          (SELECT string_agg(relative_path,', ' ORDER BY id) FROM common_resourceuploadfile WHERE upload_request_id=v.id)),
         CASE v.status WHEN 'pending' THEN '未审核' WHEN 'publishing' THEN '发布中'
         WHEN 'approved' THEN '审核通过' WHEN 'rejected' THEN '审核拒绝' WHEN 'publish_failed' THEN '发布异常' ELSE v.status END",
        "v.target_path,v.status,v.revision,v.total_size,v.created_at,v.updated_at,v.reviewed_at,v.rejection_reason,v.publish_error,
         v.files_deleted_at,v.uploaded_by_id,v.creates_new_folder,
         coalesce((SELECT concat_ws(' · ',username,nickname) FROM user_user WHERE id=v.uploaded_by_id),'匿名投稿') AS submitter,
         (SELECT username FROM user_user WHERE id=v.reviewed_by_id) AS reviewer"),
];

#[derive(Default)]
pub(super) struct Access {
    pub root: bool,
    pub publish: bool,
    pub moderate: bool,
    pub review: bool,
    pub manage_files: bool,
    pub manage_notifications: bool,
}

impl Access {
    pub async fn load(db: &mut PgConnection, actor: &Actor) -> Result<Self> {
        if actor.superuser {
            return Ok(Self {
                root: true,
                publish: true,
                moderate: true,
                review: true,
                manage_files: true,
                manage_notifications: true,
            });
        }
        let grants: Vec<String> =
            query_scalar("SELECT permission FROM nwu_permissions WHERE user_id=$1")
                .bind(actor.user)
                .fetch_all(db)
                .await?;
        let has = |permission: &str| grants.iter().any(|p| p == permission);
        Ok(Self {
            root: false,
            publish: has("guestbook.publish_announcements"),
            moderate: has("guestbook.moderate_reports"),
            review: has("common.review_resource_uploads"),
            manage_files: has("common.manage_resource_files"),
            manage_notifications: has(crate::admin::PERM),
        })
    }
    pub fn allowed(&self, section: &Section) -> bool {
        self.root
            || match section.table {
                POSTS => self.publish || self.moderate,
                REPORTS => self.moderate,
                UPLOADS => self.review,
                _ => false,
            }
    }
}

impl Section {
    pub fn path(&self) -> String {
        format!("/admin/{}/", self.key)
    }
    fn filter(&self) -> &'static str {
        if self.table == POSTS {
            "CASE WHEN v.board='announcement' AND v.parent_id IS NULL AND v.root_id IS NULL THEN $2::boolean ELSE $3::boolean END"
        } else {
            "true"
        }
    }
    pub async fn list(
        &self,
        db: &mut PgConnection,
        access: &Access,
        q: &str,
        page: i32,
    ) -> Result<Value> {
        if q.chars().count() > 120 || q.contains('\0') {
            return Err(ApiError::invalid("q"));
        }
        if page < 1 {
            return Err(ApiError::invalid("page"));
        }
        let selectable = match self.table {
            UPLOADS => "CASE WHEN v.status='pending' THEN v.revision END",
            POSTS => {
                "CASE WHEN NOT v.is_deleted AND NOT (v.board='announcement' AND v.parent_id IS NULL AND v.root_id IS NULL AND v.is_visible) THEN 1 END"
            }
            _ => "NULL::int",
        };
        let sql=format!("SELECT to_jsonb(x) FROM (SELECT id,left(title,80) AS title,left(detail,140) AS detail,state,version,revision
             FROM (SELECT v.id,{},v.xmin::text,{selectable} FROM {} v WHERE {}) AS item(id,title,detail,state,version,revision)
             WHERE $1::text='' OR strpos(lower(concat_ws(' ',id,title,detail,state)),lower($1))>0
             ORDER BY id DESC LIMIT 31 OFFSET {}) x",self.list,self.table,self.filter(),i64::from(page-1)*30);
        let mut stmt = query_scalar(&sql).bind(q);
        if self.table == POSTS {
            stmt = stmt
                .bind(access.publish)
                .bind(access.moderate)
                .bind(access.root)
        }
        let mut rows: Vec<Value> = stmt.fetch_all(&mut *db).await?;
        let more = rows.len() > 30;
        rows.truncate(30);
        let total = if self.table == UPLOADS {
            let size:i64=query_scalar("SELECT coalesce(sum(total_size),0)::bigint FROM common_resourceuploadrequest WHERE files_deleted_at IS NULL").fetch_one(db).await?;
            Some(format!("暂存文件共 {:.2} MiB", size as f64 / 1048576.0))
        } else {
            None
        };
        Ok(
            json!({"rows":rows,"q":q,"query":url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>(),
            "more":more,"page":page,"hint":total}),
        )
    }
    pub async fn record(
        &self,
        db: &mut PgConnection,
        access: &Access,
        id: i64,
        lock: bool,
    ) -> Result<Value> {
        if lock && matches!(self.table, "course_assessment_course" | CLASSIFICATION) {
            // Take the normal write lock before reading the form version. A
            // registrar import takes SHARE ROW EXCLUSIVE on this same table.
            query("LOCK TABLE course_assessment_course IN ROW EXCLUSIVE MODE")
                .execute(&mut *db)
                .await?;
            if self.table == CLASSIFICATION {
                // Follow the course -> proposal lock order used by submissions.
                query("SELECT id FROM course_assessment_course WHERE id=(
                        SELECT course_id FROM nwu_course_classification_requests WHERE id=$1) FOR UPDATE")
                    .bind(id).execute(&mut *db).await?;
            }
        }
        if id == 0 && self.create {
            return Ok(json!({}));
        }
        let guard = if lock { "FOR UPDATE OF v" } else { "" };
        let sql = format!(
            "SELECT to_jsonb(item) FROM (SELECT v.xmin::text AS version,{} FROM {} v WHERE v.id=$1 AND {} {guard}) item",
            self.fields,
            self.table,
            self.filter()
        );
        let mut stmt = query_scalar(&sql).bind(id);
        if self.table == POSTS {
            stmt = stmt
                .bind(access.publish)
                .bind(access.moderate)
                .bind(access.root)
        }
        let mut record: Value = stmt.fetch_one(db).await?;
        if self.table == CLASSIFICATION {
            for key in ["original", "proposed"] {
                let code = field(&record, key);
                let label = if code.is_empty() {
                    "未分类"
                } else {
                    community::category(code).unwrap_or(code)
                };
                record[format!("{key}_label")] = json!(label);
            }
        }
        if self.table == "course_assessment_course" {
            // A review elsewhere can change every normalized score. Compare
            // only the form fields, including the ordered relation IDs.
            let fields = (
                id,
                &record["name"],
                &record["classification"],
                &record["course_code"],
                &record["school_id"],
                &record["teachers"],
                &record["terms"],
            );
            let bytes = serde_json::to_vec(&fields).map_err(|_| ApiError::internal())?;
            record["version"] = json!(hex::encode(Sha256::digest(bytes)));
        }
        Ok(record)
    }
}
