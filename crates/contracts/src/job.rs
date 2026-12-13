use chrono::{DateTime, Utc};
use domain::JobId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum JobStatus {
    Pending,
    Queued,
    Running,
    WaitingApproval,
    Succeeded,
    SucceededWithErrors,
    Failed,
    Cancelled,
    Timeout,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Queued => "QUEUED",
            Self::Running => "RUNNING",
            Self::WaitingApproval => "WAITING_APPROVAL",
            Self::Succeeded => "SUCCEEDED",
            Self::SucceededWithErrors => "SUCCEEDED_WITH_ERRORS",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
            Self::Timeout => "TIMEOUT",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "PENDING" => Self::Pending,
            "QUEUED" => Self::Queued,
            "RUNNING" => Self::Running,
            "WAITING_APPROVAL" => Self::WaitingApproval,
            "SUCCEEDED" => Self::Succeeded,
            "SUCCEEDED_WITH_ERRORS" => Self::SucceededWithErrors,
            "FAILED" => Self::Failed,
            "CANCELLED" => Self::Cancelled,
            "TIMEOUT" => Self::Timeout,
            _ => return None,
        })
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded
                | Self::SucceededWithErrors
                | Self::Failed
                | Self::Cancelled
                | Self::Timeout
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JobProgress {
    #[serde(default)]
    pub coverage: Option<serde_json::Value>,
    #[serde(default)]
    pub build_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub entities: Option<i64>,
    #[serde(default)]
    pub relationships: Option<i64>,
    pub phase: String,
    pub files_done: i64,
    pub files_total: i64,
    pub cells_done: i64,
    pub cells_total: i64,
    pub chunks_done: i64,
    #[serde(default)]
    pub files_failed: i64,
    #[serde(default)]
    pub skipped_duplicate: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JobErrorItem {
    pub path: Option<String>,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JobLinks {
    pub events: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JobResponse {
    pub job_id: JobId,
    pub kind: String,
    pub status: JobStatus,
    pub progress: JobProgress,
    pub started_at: Option<DateTime<Utc>>,
    pub eta_seconds: Option<i64>,
    pub errors: Vec<JobErrorItem>,
    pub links: JobLinks,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ParseAcceptedResponse {
    pub job_id: JobId,
    pub status: JobStatus,
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JobEventPayload {
    pub id: i64,
    pub event: String,
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct IdempotentJob {
    pub job_id: JobId,
    pub status: JobStatus,
    pub created: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct BulkCounts {
    pub parsed: i64,
    pub failed: i64,
    pub processing: i64,
    pub skipped: i64,
    pub unprocessed: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JobHistoryEntry {
    pub unresolved: bool,
    /// Registration decisions plus the latest linked parse result across all lines.
    pub bulk_counts: Option<BulkCounts>,
    #[serde(flatten)]
    pub job: JobResponse,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub document_id: Option<uuid::Uuid>,
    pub revision_id: Option<uuid::Uuid>,
    pub document_title: Option<String>,
    pub can_cancel: bool,
    pub can_retry: bool,
    /// RETRY / REPLACE_SOURCE / SPLIT_SOURCE / REINDEX / CHECK_SETTINGS / SUPERSEDED.
    pub next_action: Option<String>,
    pub retry_job_id: Option<uuid::Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct JobHistory {
    /// All matching actionable jobs, not just the visible page.
    pub unresolved_count: i64,
    pub items: Vec<JobHistoryEntry>,
    pub next_cursor: Option<uuid::Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ImportLine {
    pub line: i32,
    /// QUEUED is a registration result, not a successful parse.
    pub status: String,
    pub document_id: Option<uuid::Uuid>,
    pub revision_id: Option<uuid::Uuid>,
    pub child_job_id: Option<uuid::Uuid>,
    pub child_status: Option<String>,
    pub error: Option<JobErrorItem>,
    /// First retry, retained for backwards-compatible audit links.
    pub retry_job_id: Option<uuid::Uuid>,
    /// Current result of the last linked parse, not a mutation of registration status.
    pub effective_job_id: Option<uuid::Uuid>,
    pub effective_status: Option<String>,
    pub effective_error: Option<JobErrorItem>,
    pub attempt_count: i32,
    pub coverage: Option<serde_json::Value>,
    pub can_retry: bool,
    pub next_action: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ImportLines {
    pub items: Vec<ImportLine>,
    pub next_after: Option<i32>,
}
