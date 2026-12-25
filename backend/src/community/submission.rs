use super::*;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// A client may miss the success response after commit. Serialize only retries
/// of this submission, before acquiring conversation or review locks.
pub(super) struct Submission {
    user: i32,
    kind: &'static str,
    token: Option<Uuid>,
    target: i32,
    parent: i32,
    hash: Vec<u8>,
}

impl Submission {
    pub fn new(
        data: &Value,
        user: i32,
        kind: &'static str,
        target: i32,
        parent: i32,
        content: &str,
    ) -> Result<Self> {
        Ok(Self {
            user,
            kind,
            token: board::submission(data)?,
            target,
            parent,
            hash: Sha256::digest(content.as_bytes()).to_vec(),
        })
    }

    pub async fn previous(&self, conn: &mut PgConnection) -> Result<Option<Value>> {
        let Some(token) = self.token else {
            return Ok(None);
        };
        query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("{}:{}:{token}", self.user, self.kind))
            .execute(&mut *conn)
            .await?;
        let previous: Option<(bool, Value)> = query_as(
            "SELECT target_id=$4 AND parent_id=$5 AND content_hash=$6, result
             FROM nwu_submission_receipts WHERE user_id=$1 AND kind=$2 AND submission_id=$3",
        )
        .bind(self.user)
        .bind(self.kind)
        .bind(token)
        .bind(self.target)
        .bind(self.parent)
        .bind(&self.hash)
        .fetch_optional(conn)
        .await?;
        match previous {
            None => Ok(None),
            Some((true, result)) => Ok(Some(result)),
            Some((false, _)) => Err(ApiError::body(
                409,
                json!({"detail":"这次提交已经发送，请刷新后再发送新内容。"}),
            )),
        }
    }

    pub async fn save(&self, conn: &mut PgConnection, result: &Value) -> Result<()> {
        if let Some(token) = self.token {
            query("INSERT INTO nwu_submission_receipts(user_id,kind,submission_id,target_id,parent_id,content_hash,result)
                   VALUES ($1,$2,$3,$4,$5,$6,$7)")
                .bind(self.user).bind(self.kind).bind(token).bind(self.target).bind(self.parent).bind(&self.hash)
                .bind(result).execute(conn).await?;
        }
        Ok(())
    }
}
