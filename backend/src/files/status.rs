//! Persist the original varchar values. Unknown historic upload states remain
//! visible in history, but cannot be edited or reviewed.
use super::*;

// Use a single spelling for parsing, SQL binds, API values and event keys.
// Do not introduce PostgreSQL enum types that older binaries cannot read.
macro_rules! text_enum {
    ($name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum $name { $($variant),+ }

        impl $name {
            pub(crate) const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $value),+ }
            }
        }

        impl std::str::FromStr for $name {
            type Err = ();
            fn from_str(raw: &str) -> std::result::Result<Self, ()> {
                match raw { $($value => Ok(Self::$variant),)+ _ => Err(()) }
            }
        }
    };
}

text_enum!(UploadStatus {
    Pending => "pending",
    Publishing => "publishing",
    PublishFailed => "publish_failed",
    Approved => "approved",
    Rejected => "rejected",
});

impl UploadStatus {
    pub(super) fn editable(self) -> bool {
        matches!(self, Self::Pending | Self::Rejected)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Review {
    Reject,
    Publish,
}

impl Review {
    pub(super) fn decide(current: &str, action: &str) -> Result<Self> {
        use UploadStatus::*;
        match (current.parse(), action) {
            (Ok(Pending | PublishFailed), "reject") => Ok(Self::Reject),
            (Ok(Pending), "approve") | (Ok(PublishFailed), "retry") => Ok(Self::Publish),
            (_, "reject" | "approve" | "retry") => Err(Self::conflict()),
            _ => Err(invalid("action")),
        }
    }

    pub(super) fn conflict() -> ApiError {
        ApiError::new(
            409,
            "upload_request",
            "resource_review_conflict",
            "投稿内容或状态已更新，请刷新后重新审核",
        )
    }
}

text_enum!(UploadEvent {
    Created => "created",
    Updated => "updated",
    Approved => "approved",
    Rejected => "rejected",
    PublishFailed => "publish_failed",
});

impl UploadEvent {
    pub(super) fn is_result(self) -> bool {
        matches!(self, Self::Approved | Self::Rejected)
    }
}

text_enum!(PublishStatus {
    Pending => "pending",
    Processing => "processing",
    Retry => "retry",
    Failed => "failed",
    Succeeded => "succeeded",
});

text_enum!(NoticeStatus {
    Pending => "pending",
    Processing => "processing",
    Retry => "retry",
    Failed => "failed",
    Sent => "sent",
});

// Both queues count completed failures before the current attempt. Notice
// batches can contain different attempt counts, so the SQL decides per row.
pub(super) const MAX_RETRIES: i32 = 4;
pub(super) const READY: &str = "((status IN ('pending','retry') AND available_at<=now()) OR
    (status='processing' AND (locked_at IS NULL OR locked_at<now()-interval '15 minutes')))";
pub(crate) const CLEAN: &str = "files_deleted_at IS NULL AND
    (status='approved' OR (status='rejected' AND
     (uploaded_by_id IS NULL OR reviewed_at<=now()-interval '30 days')))";

pub(super) struct PublicationResult {
    pub job: PublishStatus,
    pub upload: UploadStatus,
    pub event: Option<UploadEvent>,
}

impl PublicationResult {
    pub(super) const SUCCESS: Self = Self {
        job: PublishStatus::Succeeded,
        upload: UploadStatus::Approved,
        event: Some(UploadEvent::Approved),
    };

    pub(super) fn failure(attempts: i32, conflict: bool, restored: bool) -> Self {
        // A leftover publication link must be recovered even after exhausting
        // the ordinary retry budget. Do not offer manual retry until then.
        if restored && (conflict || attempts >= MAX_RETRIES) {
            Self {
                job: PublishStatus::Failed,
                upload: UploadStatus::PublishFailed,
                event: Some(UploadEvent::PublishFailed),
            }
        } else {
            Self {
                job: PublishStatus::Retry,
                upload: UploadStatus::Publishing,
                event: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_matrix_preserves_conflicts_and_invalid_actions() {
        for (status, approve, retry, reject) in [
            ("pending", true, false, true),
            ("publishing", false, false, false),
            ("publish_failed", false, true, true),
            ("rejected", false, false, false),
            ("approved", false, false, false),
            ("unknown", false, false, false),
        ] {
            for (action, allowed, expected) in [
                ("approve", approve, Review::Publish),
                ("retry", retry, Review::Publish),
                ("reject", reject, Review::Reject),
            ] {
                let decision = Review::decide(status, action);
                if allowed {
                    assert_eq!(decision.unwrap(), expected);
                } else {
                    assert_eq!(decision.unwrap_err().status, StatusCode::CONFLICT);
                }
            }
            assert_eq!(
                Review::decide(status, "other").unwrap_err().status,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[test]
    fn only_final_publication_outcomes_notify() {
        for (attempts, conflict, restored, terminal) in [
            (3, false, true, false),
            (4, false, true, true),
            (0, true, true, true),
            (4, true, false, false),
            (5, false, false, false),
        ] {
            let result = PublicationResult::failure(attempts, conflict, restored);
            let values = (
                result.job.as_str(),
                result.upload.as_str(),
                result.event.map(UploadEvent::as_str),
            );
            if terminal {
                assert_eq!(values, ("failed", "publish_failed", Some("publish_failed")));
            } else {
                assert_eq!(values, ("retry", "publishing", None));
            }
        }
    }
}
