use chrono::{DateTime, Utc};
use domain::{DocumentId, JobId, ProjectId, RevisionId};
use serde::{Deserialize, Serialize};

use crate::doc_type::DocType;
use crate::job::{JobLinks, JobStatus};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BulkImportMode {
    #[default]
    Full,
    Incremental,
    Reindex,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BulkDuplicate {
    #[default]
    Skip,
    Fail,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct BulkImportRequest {
    /// Relative to FUMISHIRU_DATA_DIR, within imports/{project UUID}/.
    pub manifest_url: String,
    /// Use a new UUID only to intentionally run an unchanged batch again.
    #[serde(default)]
    pub retry_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub mode: BulkImportMode,
    #[serde(default)]
    pub on_duplicate: BulkDuplicate,
}

/// Owner-only maintenance. Does not revive a deleted document or rewrite history.
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct RebindImportSourceRequest {
    pub source_id: String,
    pub expected_deleted_document_id: DocumentId,
    pub replacement_document_id: DocumentId,
    pub expected_current_revision_id: RevisionId,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct BulkImportResponse {
    pub job_id: JobId,
    pub status: JobStatus,
    pub estimated_files: i64,
    pub links: JobLinks,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct UploadUrlRequest {
    pub filename: String,
    pub size_bytes: i64,
    pub mime_type: String,
    #[serde(default)]
    pub source_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct UploadUrlResponse {
    pub upload_url: String,
    pub object_key: String,
    pub expires_at: DateTime<Utc>,
    pub max_size_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RegisterDocumentRequest {
    /// Required for appending a revision: compare with the current edition seen by the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_current_revision_id: Option<RevisionId>,
    /// Absence means no pending edition. Supply its exact ID to explicitly replace it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_pending_revision_id: Option<RevisionId>,
    pub object_key: String,
    pub doc_type: DocType,
    pub title: String,
    #[serde(default)]
    pub business_domain: Option<String>,
    #[serde(default)]
    pub acl_groups: Vec<String>,
    #[serde(default)]
    pub source_revision: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PendingRevisionPolicy {
    #[default]
    Preserve,
    Discard,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct ActivateRevisionRequest {
    pub expected_current_revision_id: RevisionId,
    pub expected_pending_revision_id: Option<RevisionId>,
    #[serde(default)]
    pub pending_policy: PendingRevisionPolicy,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct BrowserImportItem {
    pub client_id: uuid::Uuid,
    pub target_document_id: Option<DocumentId>,
    #[serde(flatten)]
    pub registration: RegisterDocumentRequest,
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct BrowserImportRequest {
    /// up to five already-uploaded originals per HTTP request
    pub items: Vec<BrowserImportItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct BrowserImportResult {
    pub client_id: uuid::Uuid,
    pub document_id: Option<DocumentId>,
    pub revision_id: Option<RevisionId>,
    pub job_id: Option<JobId>,
    pub error: Option<crate::Problem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct BrowserImportResponse {
    pub items: Vec<BrowserImportResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RevisionSummary {
    pub id: RevisionId,
    pub source_revision: Option<String>,
    pub content_hash: String,
    pub status: String,
    pub acquired_at: DateTime<Utc>,
    pub parsed_at: Option<DateTime<Utc>>,
    pub file_size: i64,
    pub mime_type: String,
    pub page_count: i64,
    pub chunk_count: i64,
    pub parse_status: String,
    /// Last published extraction, independent of a running or failed reparse.
    /// No receipt means unknown, not complete.
    #[serde(default)]
    pub coverage: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DocumentDetail {
    pub id: DocumentId,
    pub project_id: ProjectId,
    pub doc_type: DocType,
    pub title: String,
    pub business_domain: Option<String>,
    pub acl_groups: Vec<String>,
    pub current_revision: Option<RevisionSummary>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct NextLinks {
    pub parse: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RevisionListResponse {
    pub items: Vec<RevisionSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RegisterRevisionResponse {
    /// Durable parse receipt when the caller requested ?parse=true.
    pub job_id: Option<JobId>,
    pub revision: RevisionSummary,
    pub next: NextLinks,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RegisterDocumentResponse {
    /// Durable parse receipt when the caller requested ?parse=true.
    pub job_id: Option<JobId>,
    pub document: DocumentDetail,
    pub next: NextLinks,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DocumentSummary {
    pub id: DocumentId,
    pub title: String,
    pub doc_type: DocType,
    pub business_domain: Option<String>,
    pub current_revision_id: Option<RevisionId>,
    pub pending_revision_id: Option<RevisionId>,
    pub pending_source_revision: Option<String>,
    pub pending_parse_status: Option<String>,
    pub sheet_count: i64,
    pub page_count: i64,
    pub chunk_count: i64,
    pub parse_status: String,
    /// Last published extraction, independent of a running or failed reparse.
    /// No receipt means unknown, not complete.
    #[serde(default)]
    pub coverage: Option<serde_json::Value>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DocumentListResponse {
    pub items: Vec<DocumentSummary>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Deserialize, utoipa::ToSchema)]
pub struct DocumentListQuery {
    pub doc_type: Option<DocType>,
    pub business_domain: Option<String>,
    pub status: Option<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
    pub include: Option<String>,
}

/// One line from an approved JSONL import. File paths never become raw object keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkManifestEntry {
    /// Optional base guard; required when replacing a pending edition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_current_revision_id: Option<RevisionId>,
    /// Absence means no pending edition. Supply its exact ID to explicitly replace it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_pending_revision_id: Option<RevisionId>,
    /// Lower/uppercase 64-digit SHA-256; required for detached staging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub path: String,
    pub doc_type: DocType,
    pub source_id: Option<String>,
    pub source_revision: Option<String>,
    pub title: Option<String>,
    pub business_domain: Option<String>,
    #[serde(default)]
    pub acl_groups: Vec<String>,
}
