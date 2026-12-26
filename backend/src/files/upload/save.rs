//! Check the request optimistically, stage outside the transaction, then
//! revalidate under the owner lock before changing any published state.
use super::*;

mod edit;

#[derive(Clone, Copy)]
enum Operation {
    Create { client: Option<Uuid> },
    Edit { id: i32, token: Option<Uuid> },
}

impl Operation {
    fn endpoint(self) -> &'static str {
        match self {
            Self::Create { .. } => "POST /api/upload/request/",
            Self::Edit { .. } => "PUT /api/upload/request/{id}/",
        }
    }

    fn event(self) -> UploadEvent {
        match self {
            Self::Create { .. } => UploadEvent::Created,
            Self::Edit { .. } => UploadEvent::Updated,
        }
    }
}

enum Owner {
    Member(i32),
    Guest(String),
}

impl Owner {
    fn user(&self) -> Option<i32> {
        match self {
            Self::Member(id) => Some(*id),
            Self::Guest(_) => None,
        }
    }

    fn guest(&self) -> Option<&str> {
        match self {
            Self::Member(_) => None,
            Self::Guest(key) => Some(key),
        }
    }

    async fn lock(&self, c: &mut PgConnection) -> Result<()> {
        match self {
            Self::Member(id) => lock_user(c, *id).await,
            Self::Guest(key) => {
                sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,2))")
                    .bind(key)
                    .execute(c)
                    .await?;
                Ok(())
            }
        }
    }
}

struct Submission {
    operation: Operation,
    owner: Owner,
    target: String,
    new_folder: bool,
    paths: Vec<String>,
    rules: Rules,
    blocked: Vec<String>,
    fingerprint: String,
    batch: Batch,
}

enum Saved {
    Committed(i32),
    Unchanged(i32),
}

pub(super) async fn save(app: &App, actor: &Actor, editing: Option<i32>, batch: Batch) -> Result {
    let mut submission = Submission::prepare(app, actor, editing, batch).await?;
    if let Some(id) = submission.preflight(app).await? {
        return one(app, Some(actor), id).await;
    }
    // A failed PUT can leave a partially staged batch. Include staging itself
    // in the cleanup boundary, as well as replays and ambiguous commits.
    let result = match staging::stage(app, &mut submission.batch).await {
        Ok(()) => submission.commit(app).await,
        Err(error) => Err(error),
    };
    if submission.owner.user().is_some() && !matches!(result, Ok(Saved::Committed(_))) {
        staging::abandon(app, &submission.batch).await;
    }
    let (Saved::Committed(id) | Saved::Unchanged(id)) = result?;
    one(app, Some(actor), id).await
}

impl Submission {
    async fn prepare(
        app: &App,
        actor: &Actor,
        editing: Option<i32>,
        mut batch: Batch,
    ) -> Result<Self> {
        let (target, new_folder, client) = check_target(&mut batch)?;
        let paths: Vec<_> = batch.files.iter().map(|f| f.relative.clone()).collect();
        if editing.is_none() && paths.is_empty() {
            return Err(err(
                "files",
                "resource_upload_files_required",
                "请至少上传一个文件",
            ));
        }
        let rules = Rules::load(app, actor).await?;
        let blocked = blocked_paths(&app.db).await?;
        validate(&rules, &blocked, &target, &paths)?;
        let owner = if actor.user == 0 {
            Owner::Guest(guest_key(app, actor)?)
        } else {
            Owner::Member(actor.user)
        };
        let operation = if let Some(id) = editing {
            let token = match batch.val("edit_request_id") {
                "" => None,
                raw => Some(
                    raw.parse::<Uuid>()
                        .map_err(|_| invalid("edit_request_id"))?,
                ),
            };
            Operation::Edit { id, token }
        } else {
            Operation::Create { client }
        };
        let fingerprint = match operation {
            Operation::Edit { id, token: Some(_) } => {
                let payload = json!([
                    id,
                    batch.val("expected_revision"),
                    batch.val("expected_status"),
                    batch.fields.get("remove_file_ids"),
                    batch.fingerprint(&target, new_folder),
                ]);
                format!("edit:{}", digest(payload.to_string()))
            }
            Operation::Create { client: Some(_) } => batch.fingerprint(&target, new_folder),
            _ => String::new(),
        };
        Ok(Self {
            operation,
            owner,
            target,
            new_folder,
            paths,
            rules,
            blocked,
            fingerprint,
            batch,
        })
    }

    async fn replay<'a>(&self, db: impl sqlx::PgExecutor<'a>) -> Result<Option<i32>> {
        let (receipt, field) = match self.operation {
            Operation::Edit {
                token: Some(token), ..
            } => (
                sqlx::query_as::<_, (i32, String)>(
                    "SELECT upload_request_id,fingerprint FROM nwu_upload_edit_receipts
                     WHERE edit_request_id=$1 AND user_id=$2",
                )
                .bind(token)
                .bind(self.owner.user())
                .fetch_optional(db)
                .await?,
                "edit_request_id",
            ),
            Operation::Create {
                client: Some(client),
            } => (
                sqlx::query_as::<_, (i32, String)>(
                    "SELECT upload_request_id,fingerprint FROM common_resourceuploadsubmission
                     WHERE client_request_id=$1 AND (uploaded_by_id=$2 OR guest_key=$3)",
                )
                .bind(client)
                .bind(self.owner.user())
                .bind(self.owner.guest())
                .fetch_optional(db)
                .await?,
                "client_request_id",
            ),
            _ => return Ok(None),
        };
        let Some((id, old)) = receipt else {
            return Ok(None);
        };
        if !self
            .batch
            .matches(&self.target, self.new_folder, &self.fingerprint, &old)
            .await?
        {
            return Err(ApiError::new(
                409,
                field,
                "upload_submission_conflict",
                "该投稿编号已用于其他内容",
            ));
        }
        Ok(Some(id))
    }

    /// Validate the combined file list in both phases. Only the locked pass
    /// removes files. The return values are final size and net quota change.
    async fn sizes(&self, c: &mut PgConnection, user: i32, apply: bool) -> Result<(i64, i64)> {
        let size = self.batch.total;
        let Operation::Edit { id, .. } = self.operation else {
            return Ok((size, size));
        };
        let mut paths = self.paths.clone();
        let (kept, change) = edit::edit_delta(c, id, user, &self.batch, &mut paths, apply).await?;
        validate(&self.rules, &self.blocked, &self.target, &paths)?;
        Ok((size + kept, size + change))
    }

    async fn preflight(&self, app: &App) -> Result<Option<i32>> {
        if let Some(id) = self.replay(&app.db).await? {
            return Ok(Some(id));
        }
        let Some(user) = self.owner.user() else {
            return Ok(None);
        };
        let mut c = app.db.acquire().await?;
        let sizes = self.sizes(&mut c, user, false).await;
        // A concurrent first submission may change the revision or consume
        // the last quota bytes after our initial receipt lookup.
        if sizes.is_err()
            && let Some(id) = self.replay(&mut *c).await?
        {
            return Ok(Some(id));
        }
        let (_, delta) = sizes?;
        if let Some(excess) = quota_exceeded(&mut c, user, delta).await? {
            if let Some(id) = self.replay(&mut *c).await? {
                return Ok(Some(id));
            }
            drop(c);
            return Err(excess.reject(app, self.operation.endpoint()).await);
        }
        Ok(None)
    }

    async fn commit(&mut self, app: &App) -> Result<Saved> {
        let mut tx = app.db.begin().await?;
        self.rules.verify(&mut *tx).await?;
        self.owner.lock(&mut tx).await?;
        if let Some(id) = self.replay(&mut *tx).await? {
            tx.rollback().await?;
            return Ok(Saved::Unchanged(id));
        }
        let total = if let Some(user) = self.owner.user() {
            let (total, delta) = self.sizes(&mut tx, user, true).await?;
            if let Some(excess) = quota_exceeded(&mut tx, user, delta).await? {
                tx.rollback().await?;
                return Err(excess.reject(app, self.operation.endpoint()).await);
            }
            total
        } else {
            self.batch.total
        };
        let id = match self.operation {
            Operation::Create { client } => self.create(&mut tx, client, total).await?,
            Operation::Edit { id, token } => {
                if !self.update(&mut tx, id, token, total).await? {
                    // Even a no-op edit can have a new confirmation receipt.
                    tx.commit().await?;
                    return Ok(Saved::Unchanged(id));
                }
                id
            }
        };
        staging::attach(&mut tx, id, &self.batch, self.owner.user().is_some()).await?;
        worker::enqueue(&mut tx, id, self.operation.event()).await?;
        let receiving = self.batch.keep()?;
        tx.commit().await?;
        if let Some((path, marker)) = receiving {
            drop(marker);
            let _ = std::fs::remove_file(path);
        }
        Ok(Saved::Committed(id))
    }

    async fn create(&self, c: &mut PgConnection, client: Option<Uuid>, total: i64) -> Result<i32> {
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO common_resourceuploadrequest(uploaded_by_id,target_path,creates_new_folder,
             status,total_size,created_at,updated_at,revision,publish_error,rejection_reason)
             VALUES($1,$2,$3,$4,$5,now(),now(),1,'','') RETURNING id",
        )
        .bind(self.owner.user())
        .bind(&self.target)
        .bind(self.new_folder)
        .bind(UploadStatus::Pending.as_str())
        .bind(total)
        .fetch_one(&mut *c)
        .await?;
        if let Some(uuid) = client {
            sqlx::query(
                "INSERT INTO common_resourceuploadsubmission(upload_request_id,uploaded_by_id,
                guest_key,client_request_id,fingerprint) VALUES($1,$2,$3,$4,$5)",
            )
            .bind(id)
            .bind(self.owner.user())
            .bind(self.owner.guest())
            .bind(uuid)
            .bind(&self.fingerprint)
            .execute(c)
            .await?;
        }
        Ok(id)
    }

    async fn update(
        &self,
        c: &mut PgConnection,
        id: i32,
        token: Option<Uuid>,
        total: i64,
    ) -> Result<bool> {
        // Revision and status are locked. Only a rejected submission can
        // be resubmitted without changing anything.
        let changed = sqlx::query(
            "UPDATE common_resourceuploadrequest SET target_path=$2,creates_new_folder=$3,total_size=$4,
             status=$6,reviewed_at=NULL,reviewed_by_id=NULL,rejection_reason='',publish_error='',
             revision=revision+1,updated_at=now()
             WHERE id=$1 AND ($5 OR status<>$6 OR target_path<>$2 OR creates_new_folder<>$3)",
        )
        .bind(id)
        .bind(&self.target)
        .bind(self.new_folder)
        .bind(total)
        .bind(!self.batch.files.is_empty() || self.batch.fields.contains_key("remove_file_ids"))
        .bind(UploadStatus::Pending.as_str())
        .execute(&mut *c)
        .await?;
        if let Some(token) = token {
            sqlx::query(
                "INSERT INTO nwu_upload_edit_receipts(user_id,edit_request_id,
                 upload_request_id,revision,fingerprint)
                 SELECT uploaded_by_id,$2,id,revision,$3 FROM common_resourceuploadrequest WHERE id=$1",
            )
                .bind(id).bind(token).bind(&self.fingerprint).execute(c).await?;
        }
        Ok(changed.rows_affected() != 0)
    }
}
