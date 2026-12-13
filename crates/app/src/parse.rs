use contracts::{ErrorCode, JobStatus};
use domain::{DocumentId, JobId, ParseRunId, ProjectId, RevisionId};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::AppError;
use crate::App;

#[derive(Debug, Clone)]
pub struct ParseTarget {
    pub project_id: ProjectId,
    pub job_id: JobId,
    pub claim: crate::job::JobClaim,
    pub document_id: DocumentId,
    pub revision_id: RevisionId,
    pub parse_run_id: ParseRunId,
    pub object_key: String,
    pub mime_type: String,
    pub file_size: i64,
}

pub struct ParsePage<'a> {
    pub page: i32,
    pub nodes: &'a [store::NodeDraft],
    pub chunks: &'a [store::ChunkDraft],
    pub evidence: &'a [store::EvidenceDraft],
    pub files_total: i64,
    pub chunks_done: i64,
}

impl ParseTarget {
    pub fn from_job(job: &store::JobRow) -> Result<Self, AppError> {
        if job.kind != "DOCUMENT_PARSE" {
            return Err(AppError::Validation("not a document parse job".into()));
        }
        let input = &job.input;
        let get_uuid = |key: &str| -> Result<Uuid, AppError> {
            input
                .get(key)
                .and_then(Value::as_str)
                .and_then(|v| v.parse::<Uuid>().ok())
                .ok_or_else(|| AppError::Validation(format!("job input に {key} がありません")))
        };
        let project = get_uuid("project_id")?;
        if project != job.project_id {
            return Err(AppError::Validation(
                "parse job project does not match claim".into(),
            ));
        }
        Ok(Self {
            project_id: ProjectId(project),
            job_id: JobId(job.id),
            claim: job.claim(),
            document_id: DocumentId(get_uuid("document_id")?),
            revision_id: RevisionId(get_uuid("revision_id")?),
            parse_run_id: ParseRunId(get_uuid("parse_run_id")?),
            object_key: input
                .get("object_key")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            mime_type: input
                .get("mime_type")
                .and_then(Value::as_str)
                .unwrap_or("application/pdf")
                .to_string(),
            file_size: input.get("file_size").and_then(Value::as_i64).unwrap_or(0),
        })
    }
}

impl App {
    pub async fn begin_parse(&self, target: &ParseTarget, _resume: bool) -> Result<(), AppError> {
        let mut tx = self.store().begin_scoped(target.project_id).await?;
        if self.store().lock_job_claim(&mut tx, target.claim).await? {
            return Err(AppError::Validation("parse cancellation requested".into()));
        }
        if !self
            .store()
            .own_parse_generation(&mut tx, target.revision_id.0, target.parse_run_id.0)
            .await?
        {
            return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
        }
        self.store()
            .update_parse_run(
                &mut tx,
                target.parse_run_id.0,
                "RUNNING",
                &json!({"page_count": 0, "chunk_count": 0}),
                None,
            )
            .await?;
        store::commit(tx).await?;
        Ok(())
    }

    pub async fn save_parse_page(
        &self,
        target: &ParseTarget,
        page: &ParsePage<'_>,
    ) -> Result<(), AppError> {
        let mut tx = self.store().begin_scoped(target.project_id).await?;
        if self.store().lock_job_claim(&mut tx, target.claim).await? {
            return Err(AppError::Validation("parse cancellation requested".into()));
        }
        let payload = json!({"nodes":page.nodes, "chunks":page.chunks, "evidence":page.evidence});
        self.store()
            .stage_parse_page(
                &mut tx,
                target.project_id.0,
                target.parse_run_id.0,
                page.page,
                &payload,
            )
            .await?;
        let progress = json!({
            "phase": "PARSE",
            "files_done": page.page,
            "files_total": page.files_total,
            "cells_done": 0,
            "cells_total": 0,
            "chunks_done": page.chunks_done,
            "done": page.page,
            "total": page.files_total,
        });
        self.store()
            .update_progress(&mut tx, target.claim, &progress, "progress")
            .await?;
        // A recovered attempt can only resume committed pages.
        self.store()
            .put_checkpoint(
                &mut tx,
                target.claim,
                page.page,
                &json!({"page": page.page, "chunks_done": page.chunks_done}),
            )
            .await?;
        store::commit(tx).await?;
        Ok(())
    }

    /// The entire generation becomes visible together with the terminal job event.
    /// No DELETE of live chunks: manual links remain attached to stable identities.
    async fn publish_parse(
        &self,
        tx: &mut store::Tx<'_>,
        target: &ParseTarget,
        pages: i64,
        expected: i64,
    ) -> Result<(), AppError> {
        let db = self.store();
        let project = target.project_id.0;
        let document = target.document_id.0;
        let revision = target.revision_id.0;
        let run = target.parse_run_id.0;
        db.lock_index_publication(tx, project).await?;
        if !db.lock_document(tx, document).await?
            || !db.is_current_parse_generation(tx, revision, run).await?
        {
            return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
        }
        let rev = db
            .find_revision(tx, revision)
            .await?
            .ok_or_else(Self::not_found_document)?;
        let previous = db.current_revision_of(tx, document).await?;
        if rev.document_id != document || (rev.status != "PENDING" && previous != Some(revision)) {
            return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
        }
        if pages < 1 || expected < 1 {
            return Err(AppError::Validation(
                "検索できる本文がないため、公開しません".into(),
            ));
        }
        if !db.preserves_parse_identity(tx, revision, run).await? {
            return Err(AppError::Validation(
                "再解析で既存の位置が変わります。関係の対応付けを確認してください".into(),
            ));
        }
        if rev.status == "PENDING" {
            db.activate_revision(tx, document, revision).await?;
            if let Some(old) = previous {
                db.supersede_document_revision(tx, project, document, old, revision)
                    .await?;
            }
        }
        let (model, _, model_revision) = db.active_embedding_model(tx, project).await?;
        let mut count = 0;
        for page in 1..=pages {
            let mut staged = db
                .staged_parse_page(tx, run, page as i32)
                .await?
                .ok_or_else(|| {
                    AppError::Validation("解析ページが不足しています。再解析してください".into())
                })?;
            let invalid = |_| AppError::Validation("解析ページの形式が不正です".into());
            let nodes: Vec<store::NodeDraft> =
                serde_json::from_value(staged["nodes"].take()).map_err(invalid)?;
            let mut chunks: Vec<store::ChunkDraft> =
                serde_json::from_value(staged["chunks"].take()).map_err(invalid)?;
            let items: Vec<store::EvidenceDraft> =
                serde_json::from_value(staged["evidence"].take()).map_err(invalid)?;
            if nodes.iter().any(|n| n.revision_id != revision)
                || chunks.iter().any(|c| {
                    (c.project_id, c.document_id, c.revision_id) != (project, document, revision)
                })
                || items.iter().any(|e| {
                    (e.project_id, e.document_id, e.revision_id)
                        != (project, Some(document), Some(revision))
                })
            {
                return Err(AppError::Validation("解析ページの版が一致しません".into()));
            }
            for chunk in &mut chunks {
                chunk.embedding = engine_rag::embed_for_revision(&chunk.text, &model_revision);
            }
            count += chunks.len() as i64;
            db.insert_nodes(tx, &nodes).await?;
            db.sync_document_nodes(tx, project, document, revision, &nodes)
                .await?;
            db.insert_chunks(tx, model, &chunks).await?;
            for item in &items {
                db.insert_evidence(tx, item).await?;
            }
        }
        if count != expected {
            return Err(AppError::Validation("解析件数が一致しません".into()));
        }
        Ok(())
    }

    pub async fn finish_parse_success(
        &self,
        target: &ParseTarget,
        page_count: i64,
        chunk_count: i64,
    ) -> Result<(), AppError> {
        self.finish_parse(
            target,
            JobStatus::Succeeded,
            page_count,
            chunk_count,
            None,
            None,
        )
        .await
    }

    /// Preserve the coverage receipt even when the document has no searchable text.
    pub async fn finish_parse_with_coverage(
        &self,
        target: &ParseTarget,
        pages: i64,
        chunks: i64,
        coverage: Value,
    ) -> Result<(), AppError> {
        let (status, failure) = if chunks == 0 {
            (
                JobStatus::Failed,
                Some((
                    "NO_SEARCHABLE_TEXT",
                    "検索できる本文がありません。原本の内容と抽出結果を確認してください",
                )),
            )
        } else {
            (JobStatus::Succeeded, None)
        };
        self.finish_parse(target, status, pages, chunks, failure, Some(coverage))
            .await
    }

    pub async fn finish_parse_failure(
        &self,
        target: &ParseTarget,
        code: &str,
        message: &str,
    ) -> Result<(), AppError> {
        self.finish_parse(target, JobStatus::Failed, 0, 0, Some((code, message)), None)
            .await
    }

    pub async fn finish_parse_cancelled(
        &self,
        target: &ParseTarget,
        page_count: i64,
        chunk_count: i64,
    ) -> Result<(), AppError> {
        self.finish_parse(
            target,
            JobStatus::Cancelled,
            page_count,
            chunk_count,
            None,
            None,
        )
        .await
    }

    async fn finish_parse(
        &self,
        target: &ParseTarget,
        requested: JobStatus,
        page_count: i64,
        chunk_count: i64,
        failure: Option<(&str, &str)>,
        coverage: Option<Value>,
    ) -> Result<(), AppError> {
        let mut tx = self.store().begin_scoped(target.project_id).await?;
        let cancelled = self.store().lock_job_claim(&mut tx, target.claim).await?
            || requested == JobStatus::Cancelled;
        let status = if cancelled {
            JobStatus::Cancelled
        } else {
            requested
        };
        let phase = match status {
            JobStatus::Succeeded => "DONE",
            JobStatus::Cancelled => "CANCELLED",
            _ => "FAILED",
        };
        // If cancellation arrived after page processing, report what was already indexed.
        let (page_count, chunk_count) = if cancelled {
            let checkpoint = self
                .store()
                .last_checkpoint(&mut tx, target.job_id.0)
                .await?;
            match checkpoint {
                Some((page, cursor)) => (
                    i64::from(page),
                    cursor
                        .get("chunks_done")
                        .and_then(Value::as_i64)
                        .unwrap_or(chunk_count),
                ),
                None => (page_count, chunk_count),
            }
        } else {
            (page_count, chunk_count)
        };
        if status == JobStatus::Succeeded {
            self.publish_parse(&mut tx, target, page_count, chunk_count)
                .await?;
        }
        let coverage = coverage.filter(|_| !cancelled);
        let errors = self
            .finish_parse_domain(
                &mut tx,
                target,
                status,
                (page_count, chunk_count),
                failure,
                coverage.as_ref(),
            )
            .await?;
        let mut progress = json!({
            "phase": phase, "files_done": page_count, "files_total": page_count,
            "cells_done": 0, "cells_total": 0, "chunks_done": chunk_count,
            "done": page_count, "total": page_count,
        });
        if let Some(receipt) = coverage {
            progress["coverage"] = receipt;
        }
        self.finish_claim_in(&mut tx, target.claim, status, errors, progress)
            .await?;
        store::commit(tx).await?;
        Ok(())
    }

    /// Terminal queue recovery has already updated the locked row, but has not
    /// committed. Finish domain state and audit in that same database transaction.
    pub(crate) async fn finalize_recovered_parse(
        &self,
        tx: &mut store::Tx<'_>,
        target: &ParseTarget,
        job: &store::JobRow,
    ) -> Result<(), AppError> {
        let (status, failure) = if job.status == "CANCELLED" {
            (JobStatus::Cancelled, None)
        } else {
            (
                JobStatus::Failed,
                Some(("WORKER_HEARTBEAT_LOST", "parse worker attempts exhausted")),
            )
        };
        let (page, chunks) = self
            .store()
            .last_checkpoint(tx, target.job_id.0)
            .await?
            .map(|(page, cursor)| {
                (
                    i64::from(page),
                    cursor
                        .get("chunks_done")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                )
            })
            .unwrap_or_default();
        self.finish_parse_domain(tx, target, status, (page, chunks), failure, None)
            .await?;
        Ok(())
    }

    async fn finish_parse_domain(
        &self,
        tx: &mut store::Tx<'_>,
        target: &ParseTarget,
        status: JobStatus,
        (page_count, chunk_count): (i64, i64),
        failure: Option<(&str, &str)>,
        coverage: Option<&Value>,
    ) -> Result<Vec<contracts::JobErrorItem>, AppError> {
        // The claim lock makes cancellation and completion mutually exclusive.
        // Job, parse run, revision, and evidence status cannot disagree at commit.
        let action = match status {
            JobStatus::Succeeded => "document.parse.completed",
            JobStatus::Cancelled => "document.parse.cancelled",
            _ => "document.parse.failed",
        };
        let failure = if status == JobStatus::Failed {
            failure
        } else {
            None
        };
        let errors: Vec<_> = failure
            .into_iter()
            .map(|(code, message)| contracts::JobErrorItem {
                path: Some(target.object_key.clone()),
                code: code.into(),
                message: message.into(),
            })
            .collect();
        let error = (!errors.is_empty()).then(|| json!(errors));
        self.store()
            .discard_parse_stage(tx, target.revision_id.0, target.parse_run_id.0)
            .await?;
        let mut stats = json!({"page_count": page_count, "chunk_count": chunk_count});
        if let Some(receipt) = coverage {
            stats["coverage"] = receipt.clone();
        }
        self.store()
            .update_parse_run(
                tx,
                target.parse_run_id.0,
                status.as_str(),
                &stats,
                error.as_ref(),
            )
            .await?;
        if status == JobStatus::Succeeded {
            self.store()
                .mark_revision_parsed(tx, target.revision_id.0)
                .await?;
        }
        self.store().append_audit(tx, &store::AuditDraft {
            project_id: Some(target.project_id.0),
            actor_type: "SYSTEM".into(),
            actor_id: "fumishiru-worker".into(),
            action: action.into(),
            target_type: Some("document".into()),
            target_id: Some(target.document_id.to_string()),
            input_digest: None,
            result: if status == JobStatus::Succeeded { "SUCCESS".into() } else { status.as_str().into() },
            detail: json!({
                "revision_id": target.revision_id, "parse_run_id": target.parse_run_id,
                "page_count": page_count, "chunk_count": chunk_count,
                "code": failure.map(|(code, _)| code), "message": failure.map(|(_, message)| message),
            }),
            trace_id: None,
        }).await?;
        Ok(errors)
    }

    pub async fn audit_parse_rejected(&self, job: &store::JobRow, message: &str) {
        if let Ok(project) = Self::job_project(job) {
            let _ = self
                .append_system_audit(
                    project,
                    "document.parse.rejected",
                    "job",
                    &job.id.to_string(),
                    json!({"message": message}),
                )
                .await;
        }
    }

    pub fn job_project(job: &store::JobRow) -> Result<ProjectId, AppError> {
        Ok(ProjectId(job.project_id))
    }

    pub fn not_found_document() -> AppError {
        AppError::NotFound(ErrorCode::NotFoundDocument)
    }
}

pub async fn chunk_count(app: &App, target: &ParseTarget) -> Result<i64, AppError> {
    let mut tx = app.store().begin_scoped(target.project_id).await?;
    let count = app
        .store()
        .inserted_chunk_count(&mut tx, target.revision_id.0)
        .await?;
    store::commit(tx).await?;
    Ok(count)
}
