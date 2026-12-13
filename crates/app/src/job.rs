pub use store::job::{JobClaim, JobLane};

use contracts::{
    ErrorCode, JobErrorItem, JobEventPayload, JobLinks, JobProgress, JobResponse, JobStatus,
};
use domain::{JobId, Permission, ProjectId};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::Authenticated;
use crate::error::AppError;
use crate::App;

impl App {
    pub async fn job_for_user(
        &self,
        auth: &Authenticated,
        job_id: JobId,
    ) -> Result<JobResponse, AppError> {
        let (project, role) = self
            .scope_for_resource(auth.user_id, "job", job_id.0)
            .await?;
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(AppError::NotFound(ErrorCode::NotFoundJob));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let job = self
            .store()
            .find_job(&mut tx, job_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundJob))?;
        store::commit(tx).await?;
        Ok(job_response(&job))
    }

    pub async fn cancel_job(
        &self,
        auth: &Authenticated,
        job_id: JobId,
    ) -> Result<JobResponse, AppError> {
        let (project, role) = self
            .scope_for_resource(auth.user_id, "job", job_id.0)
            .await?;
        let mut tx = self.store().begin_scoped(project).await?;
        let job = self
            .store()
            .find_job(&mut tx, job_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundJob))?;
        let permission = if matches!(job.kind.as_str(), "INDEX_BUILD" | "GRAPH_REBUILD") {
            Permission::ProviderManage
        } else {
            Permission::DocumentIngest
        };
        if !permission.access_for(role).can_write() {
            return Err(AppError::NotFound(ErrorCode::NotFoundJob));
        }
        let outcome = self
            .store()
            .request_job_cancel(&mut tx, job_id.0)
            .await?
            .ok_or(AppError::Conflict(ErrorCode::ConflictJobTerminal))?;
        if outcome == store::CancelOutcome::Immediate && job.kind == "DOCUMENT_PARSE" {
            if let Ok(target) = crate::ParseTarget::from_job(&job) {
                // A recovered attempt can be queued *after* staging pages. No
                // worker will run again to release its ownership after cancel.
                let run_id = target.parse_run_id.0;
                self.store()
                    .discard_parse_stage(&mut tx, target.revision_id.0, run_id)
                    .await?;
                self.store()
                    .update_parse_run(
                        &mut tx,
                        run_id,
                        "CANCELLED",
                        &json!({"page_count": 0, "chunk_count": 0}),
                        None,
                    )
                    .await?;
            }
        }
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "job.cancel".into(),
                    target_type: Some("job".into()),
                    target_id: Some(job_id.0.to_string()),
                    input_digest: None,
                    result: "SUCCESS".into(),
                    detail: json!({"kind": job.kind, "outcome": format!("{outcome:?}")}),
                    trace_id: None,
                },
            )
            .await?;
        let job = self
            .store()
            .find_job(&mut tx, job_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundJob))?;
        if outcome == store::CancelOutcome::Immediate && job.kind == "INDEX_BUILD" {
            if let Some(build_id) = index_build_id(&job) {
                self.fail_index_build_in(&mut tx, build_id, "cancelled by user")
                    .await?;
            }
        }
        store::commit(tx).await?;
        Ok(job_response(&job))
    }

    pub async fn job_events_since(
        &self,
        auth: &Authenticated,
        job_id: JobId,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<JobEventPayload>, AppError> {
        let (project, role) = self
            .scope_for_resource(auth.user_id, "job", job_id.0)
            .await?;
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(AppError::NotFound(ErrorCode::NotFoundJob));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .find_job(&mut tx, job_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundJob))?;
        let events = self
            .store()
            .events_since(&mut tx, job_id.0, after_id, limit.clamp(1, 500))
            .await?;
        store::commit(tx).await?;
        Ok(events
            .into_iter()
            .map(|e| JobEventPayload {
                id: e.id,
                event: e.event,
                data: e.data,
            })
            .collect())
    }

    pub async fn job_last_event_id(
        &self,
        auth: &Authenticated,
        job_id: JobId,
    ) -> Result<i64, AppError> {
        let (project, role) = self
            .scope_for_resource(auth.user_id, "job", job_id.0)
            .await?;
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(AppError::NotFound(ErrorCode::NotFoundJob));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .find_job(&mut tx, job_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundJob))?;
        let id = self.store().last_event_id(&mut tx, job_id.0).await?;
        store::commit(tx).await?;
        Ok(id)
    }

    pub async fn claim_next_job(&self) -> Result<Option<store::JobRow>, AppError> {
        self.claim_job_in_lane(None).await
    }

    pub async fn claim_job_in_lane(
        &self,
        lane: Option<JobLane>,
    ) -> Result<Option<store::JobRow>, AppError> {
        let mut tx = self.store().begin_unscoped().await?;
        let job = self
            .store()
            .claim_job_in_lane(&mut tx, "fumishiru-worker", lane)
            .await?;
        store::commit(tx).await?;
        Ok(job)
    }

    /// 監査ログの月次パーティション維持（期限切れ DROP + 先の月の追加）。
    pub async fn maintain_audit_partitions(
        &self,
        retention_months: i32,
        ahead_months: i32,
    ) -> Result<serde_json::Value, AppError> {
        let mut tx = self.store().begin_unscoped().await?;
        let result = self
            .store()
            .maintain_audit_partitions(&mut tx, retention_months, ahead_months)
            .await?;
        store::commit(tx).await?;
        Ok(result)
    }

    pub async fn requeue_stalled_jobs(&self, stale_seconds: i64) -> Result<(u64, u64), AppError> {
        let mut tx = self.store().begin_unscoped().await?;
        let (requeued, terminal) = self.store().requeue_stalled(&mut tx, stale_seconds).await?;
        let mut failed = 0;
        for job in terminal {
            failed += u64::from(job.status == "FAILED");
            if job.kind == "INDEX_BUILD" {
                if let Some(build_id) = index_build_id(&job) {
                    self.store()
                        .scope_worker_transaction(&mut tx, ProjectId(job.project_id))
                        .await?;
                    let reason = if job.status == "CANCELLED" {
                        "cancelled by user"
                    } else {
                        "worker heartbeat lost"
                    };
                    self.fail_index_build_in(&mut tx, build_id, reason).await?;
                }
            }
            if job.kind != "DOCUMENT_PARSE" {
                continue;
            }
            match crate::ParseTarget::from_job(&job) {
                Ok(target) => {
                    self.store()
                        .scope_worker_transaction(&mut tx, target.project_id)
                        .await?;
                    self.finalize_recovered_parse(&mut tx, &target, &job)
                        .await?;
                }
                Err(error) => {
                    tracing::warn!(job_id = %job.id, %error, "stalled parse has invalid input")
                }
            }
        }
        store::commit(tx).await?;
        Ok((requeued, failed))
    }

    pub async fn mark_job_progress(
        &self,
        project: ProjectId,
        claim: JobClaim,
        phase: &str,
        files_done: i64,
        files_total: i64,
        chunks_done: i64,
    ) -> Result<i64, AppError> {
        let progress = json!({
            "phase": phase,
            "files_done": files_done,
            "files_total": files_total,
            "cells_done": 0,
            "cells_total": 0,
            "chunks_done": chunks_done,
            "done": files_done,
            "total": files_total,
        });
        let mut tx = self.store().begin_scoped(project).await?;
        let event_id = self
            .store()
            .update_progress(&mut tx, claim, &progress, "progress")
            .await?;
        store::commit(tx).await?;
        Ok(event_id)
    }

    pub async fn heartbeat_job(&self, project: ProjectId, claim: JobClaim) -> Result<(), AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().heartbeat(&mut tx, claim).await?;
        store::commit(tx).await?;
        Ok(())
    }

    pub async fn job_cancel_requested(
        &self,
        project: ProjectId,
        claim: JobClaim,
    ) -> Result<bool, AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        let flagged = self.store().lock_job_claim(&mut tx, claim).await?;
        store::commit(tx).await?;
        Ok(flagged)
    }

    pub async fn append_job_event(
        &self,
        project: ProjectId,
        claim: JobClaim,
        event: &str,
        data: Value,
    ) -> Result<i64, AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_job_claim(&mut tx, claim).await?;
        let event_id = self
            .store()
            .append_event(&mut tx, claim.id, event, &data)
            .await?;
        store::commit(tx).await?;
        Ok(event_id)
    }

    pub async fn finish_job(
        &self,
        project: ProjectId,
        claim: JobClaim,
        status: JobStatus,
        errors: Vec<JobErrorItem>,
        progress: Value,
    ) -> Result<(), AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        let progress = if matches!(status, JobStatus::Cancelled | JobStatus::Failed) {
            let mut saved = self
                .store()
                .find_job(&mut tx, claim.id)
                .await?
                .map(|j| j.progress)
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            if let (Some(previous), Some(updates)) = (saved.as_object_mut(), progress.as_object()) {
                previous.extend(updates.clone());
            }
            saved
        } else {
            progress
        };
        self.finish_claim_in(&mut tx, claim, status, errors, progress)
            .await?;
        store::commit(tx).await?;
        Ok(())
    }

    pub(crate) async fn finish_claim_in(
        &self,
        tx: &mut store::Tx<'_>,
        claim: JobClaim,
        status: JobStatus,
        errors: Vec<JobErrorItem>,
        progress: Value,
    ) -> Result<(), AppError> {
        let error_value = if errors.is_empty() {
            None
        } else {
            Some(serde_json::to_value(&errors).unwrap_or(Value::Null))
        };
        let event = if status.is_terminal() && status != JobStatus::Failed {
            "done"
        } else {
            "error"
        };
        let event_data = json!({
            "status": status.as_str(),
            "progress": progress,
            "errors": errors,
        });
        self.store()
            .finish_job(
                tx,
                claim,
                &store::JobCompletion {
                    status: status.as_str(),
                    error: error_value.as_ref(),
                    progress: &progress,
                    event,
                    event_data: &event_data,
                },
            )
            .await?;
        Ok(())
    }

    pub async fn save_checkpoint(
        &self,
        project: ProjectId,
        claim: JobClaim,
        seq: i32,
        cursor: &Value,
    ) -> Result<(), AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .put_checkpoint(&mut tx, claim, seq, cursor)
            .await?;
        store::commit(tx).await?;
        Ok(())
    }

    pub async fn load_checkpoint(
        &self,
        project: ProjectId,
        claim: JobClaim,
    ) -> Result<Option<(i32, Value)>, AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        self.store().lock_job_claim(&mut tx, claim).await?;
        let checkpoint = self.store().last_checkpoint(&mut tx, claim.id).await?;
        store::commit(tx).await?;
        Ok(checkpoint)
    }

    pub async fn append_system_audit(
        &self,
        project: ProjectId,
        action: &str,
        target_type: &str,
        target_id: &str,
        detail: Value,
    ) -> Result<(), AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "SYSTEM".into(),
                    actor_id: "fumishiru-worker".into(),
                    action: action.into(),
                    target_type: Some(target_type.into()),
                    target_id: Some(target_id.into()),
                    input_digest: None,
                    result: "SUCCESS".into(),
                    detail,
                    trace_id: None,
                },
            )
            .await?;
        store::commit(tx).await?;
        Ok(())
    }
}

fn index_build_id(job: &store::JobRow) -> Option<Uuid> {
    job.input.get("build_id")?.as_str()?.parse().ok()
}

pub fn job_response(job: &store::JobRow) -> JobResponse {
    JobResponse {
        job_id: JobId(job.id),
        kind: job.kind.clone(),
        status: JobStatus::parse(&job.status).unwrap_or(JobStatus::Queued),
        progress: progress_from_value(&job.progress),
        started_at: job.started_at,
        eta_seconds: None,
        errors: errors_from_value(job.error.as_ref()),
        links: JobLinks {
            events: format!("/api/v1/jobs/{}/events", job.id),
        },
    }
}

pub fn progress_from_value(value: &Value) -> JobProgress {
    let phase = value
        .get("phase")
        .and_then(Value::as_str)
        .unwrap_or("QUEUED")
        .to_string();
    let files_done = value
        .get("files_done")
        .and_then(Value::as_i64)
        .or_else(|| value.get("done").and_then(Value::as_i64))
        .unwrap_or(0);
    let files_total = value
        .get("files_total")
        .and_then(Value::as_i64)
        .or_else(|| value.get("total").and_then(Value::as_i64))
        .unwrap_or(0);
    JobProgress {
        coverage: value.get("coverage").cloned(),
        build_id: value
            .get("build_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok()),
        entities: value.get("entities").and_then(Value::as_i64),
        relationships: value.get("relationships").and_then(Value::as_i64),
        phase,
        files_done,
        files_total,
        files_failed: value
            .get("files_failed")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        skipped_duplicate: value
            .get("skipped_duplicate")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        cells_done: value.get("cells_done").and_then(Value::as_i64).unwrap_or(0),
        cells_total: value
            .get("cells_total")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        chunks_done: value
            .get("chunks_done")
            .and_then(Value::as_i64)
            .unwrap_or(0),
    }
}

fn errors_from_value(value: Option<&Value>) -> Vec<JobErrorItem> {
    let Some(value) = value else {
        return Vec::new();
    };
    if let Some(code) = value.get("code").and_then(Value::as_str) {
        return vec![JobErrorItem {
            path: None,
            code: code.to_owned(),
            message: value
                .get("message")
                .or_else(|| value.get("detail"))
                .and_then(Value::as_str)
                .unwrap_or(code)
                .to_owned(),
        }];
    }
    serde_json::from_value::<Vec<JobErrorItem>>(value.clone()).unwrap_or_default()
}

/// One policy for the history, bulk row and retry API. The old generic
/// E-PARSE-001 included temporary infrastructure failures as well as bad files;
/// don't classify a historical failure as deterministic from its prose.
fn parse_action(status: &str, current: bool, error: Option<&JobErrorItem>) -> Option<String> {
    if !matches!(status, "FAILED" | "TIMEOUT" | "CANCELLED") {
        return None;
    }
    let action = if !current {
        "SUPERSEDED"
    } else if status != "FAILED" {
        "RETRY"
    } else {
        match error.map(|e| e.code.as_str()) {
            Some("E-XLSX-003") => "SPLIT_SOURCE",
            Some("E-XLSX-005" | "PARSE_PLAN_CHANGED" | "SOURCE_MISMATCH") => "CHECK_SETTINGS",
            Some(
                "E-XLSX-001"
                | "E-XLSX-002"
                | "E-DOCX-001"
                | "E-PPTX-001"
                | "E-DOCX-002"
                | "E-PPTX-002"
                | "E-PDF-001"
                | "NO_SEARCHABLE_TEXT"
                | "PARSE_IDENTITY_CHANGED",
            ) => "REPLACE_SOURCE",
            _ => "RETRY",
        }
    };
    Some(action.into())
}

impl App {
    pub async fn project_jobs(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        cursor: Option<Uuid>,
        limit: i64,
        unresolved: bool,
        revision_id: Option<Uuid>,
    ) -> Result<contracts::JobHistory, AppError> {
        let missing = || AppError::NotFound(ErrorCode::NotFoundJob);
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or_else(missing)?;
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(missing());
        }
        let limit = limit.clamp(1, 100);
        let mut tx = self.store().begin_scoped(project).await?;
        let (unresolved_count, rows) = self
            .store()
            .job_history(&mut tx, cursor, limit + 1, unresolved, revision_id)
            .await?;
        store::commit(tx).await?;
        let next_cursor = if rows.len() > limit as usize {
            Some(rows[limit as usize - 1].job.id)
        } else {
            None
        };
        let items = rows
            .into_iter()
            .take(limit as usize)
            .map(|row| {
                let job = row.job;
                let writable = match job.kind.as_str() {
                    "INDEX_BUILD" | "GRAPH_REBUILD" => Permission::ProviderManage,
                    _ => Permission::DocumentIngest,
                }
                .writable_by(role);
                let id = |k: &str| job.input[k].as_str().and_then(|s| s.parse::<Uuid>().ok());
                let response = job_response(&job);
                let next_action = if job.kind == "DOCUMENT_PARSE" && row.retry_job_id.is_none() {
                    parse_action(&job.status, row.retryable, response.errors.first())
                } else {
                    None
                };
                contracts::JobHistoryEntry {
                    unresolved: row.unresolved,
                    bulk_counts: row.bulk_counts,
                    job: response,
                    created_at: job.created_at,
                    finished_at: job.finished_at,
                    document_id: row.title.as_ref().and_then(|_| id("document_id")),
                    revision_id: row.title.as_ref().and_then(|_| id("revision_id")),
                    document_title: row.title,
                    can_cancel: writable
                        && matches!(job.status.as_str(), "QUEUED" | "PENDING" | "RUNNING"),
                    can_retry: writable && next_action.as_deref() == Some("RETRY"),
                    next_action,
                    retry_job_id: row.retry_job_id,
                }
            })
            .collect();
        Ok(contracts::JobHistory {
            items,
            next_cursor,
            unresolved_count,
        })
    }

    pub async fn import_lines(
        &self,
        auth: &Authenticated,
        job: JobId,
        after: i32,
        limit: i64,
    ) -> Result<contracts::ImportLines, AppError> {
        let (project, role) = self.scope_for_resource(auth.user_id, "job", job.0).await?;
        let mut tx = self.store().begin_scoped(project).await?;
        if !Permission::DocumentIngest.access_for(role).can_read()
            || !self
                .store()
                .find_job(&mut tx, job.0)
                .await?
                .is_some_and(|j| j.kind == "BULK_IMPORT")
        {
            return Err(AppError::NotFound(ErrorCode::NotFoundJob));
        }
        let limit = limit.clamp(1, 100);
        let rows = self
            .store()
            .import_lines(&mut tx, job.0, after.max(0), limit + 1)
            .await?;
        store::commit(tx).await?;
        let next_after = if rows.len() > limit as usize {
            Some(rows[limit as usize - 1].line)
        } else {
            None
        };
        let items =
            rows.into_iter()
                .take(limit as usize)
                .map(|r| {
                    let effective_error = errors_from_value(r.effective_error.as_ref())
                        .into_iter()
                        .next();
                    let next_action = r.effective_status.as_deref().and_then(|status| {
                        parse_action(status, r.retryable, effective_error.as_ref())
                    });
                    contracts::ImportLine {
                        line: r.line,
                        status: r.status,
                        document_id: r.document_id,
                        revision_id: r.revision_id,
                        child_job_id: r.child_job_id,
                        child_status: r.child_status,
                        error: errors_from_value(r.error.as_ref()).into_iter().next(),
                        retry_job_id: r.retry_job_id,
                        effective_job_id: r.effective_job_id,
                        effective_status: r.effective_status,
                        effective_error,
                        attempt_count: r.attempt_count,
                        coverage: r.coverage,
                        can_retry: Permission::DocumentIngest.writable_by(role)
                            && next_action.as_deref() == Some("RETRY"),
                        next_action,
                    }
                })
                .collect();
        Ok(contracts::ImportLines { items, next_after })
    }

    pub async fn retry_parse_job(
        &self,
        auth: &Authenticated,
        job: JobId,
        trace: Option<String>,
    ) -> Result<JobResponse, AppError> {
        let (project, role) = self.scope_for_resource(auth.user_id, "job", job.0).await?;
        let missing = || AppError::NotFound(ErrorCode::NotFoundJob);
        if !Permission::DocumentIngest.writable_by(role) {
            return Err(missing());
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let prior = self
            .store()
            .find_job(&mut tx, job.0)
            .await?
            .ok_or_else(missing)?;
        if prior.kind != "DOCUMENT_PARSE"
            || !matches!(prior.status.as_str(), "FAILED" | "CANCELLED" | "TIMEOUT")
        {
            return Err(AppError::Conflict(ErrorCode::ConflictJobTerminal));
        }
        let target = crate::ParseTarget::from_job(&prior)?;
        if target.project_id != project
            || !self
                .store()
                .lock_document(&mut tx, target.document_id.0)
                .await?
            || !self
                .store()
                .retryable_run(&mut tx, target.parse_run_id.0, target.revision_id.0)
                .await?
        {
            return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
        }
        let retry_key = format!("retry:{}", job.0);
        let errors = errors_from_value(prior.error.as_ref());
        if parse_action(&prior.status, true, errors.first()).as_deref() != Some("RETRY")
            && self
                .store()
                .find_job_by_idempotency(&mut tx, project.0, &retry_key)
                .await?
                .is_none()
        {
            return Err(AppError::Validation(
                "同じ原本の再試行では解消できません。取込履歴の対処方法を確認してください".into(),
            ));
        }
        let accepted = self
            .enqueue_parse_in(
                &mut tx,
                auth,
                project,
                (target.document_id, target.revision_id),
                Some(retry_key),
                trace,
            )
            .await?;
        let fresh = self
            .store()
            .find_job(&mut tx, accepted.job_id.0)
            .await?
            .ok_or_else(missing)?;
        store::commit(tx).await?;
        Ok(job_response(&fresh))
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn same_input_retry_is_reserved_for_recoverable_failures() {
        for (code, expected) in [
            ("E-XLSX-003", "SPLIT_SOURCE"),
            ("E-XLSX-002", "REPLACE_SOURCE"),
            ("E-DOCX-002", "REPLACE_SOURCE"),
            ("E-PDF-001", "REPLACE_SOURCE"),
            ("NO_SEARCHABLE_TEXT", "REPLACE_SOURCE"),
            ("PARSE_PLAN_CHANGED", "CHECK_SETTINGS"),
            ("WORKER_HEARTBEAT_LOST", "RETRY"),
            ("E-PARSE-001", "RETRY"),
        ] {
            let error = JobErrorItem {
                code: code.into(),
                message: String::new(),
                path: None,
            };
            assert_eq!(
                parse_action("FAILED", true, Some(&error)).as_deref(),
                Some(expected)
            );
            assert_eq!(
                parse_action("FAILED", false, Some(&error)).as_deref(),
                Some("SUPERSEDED")
            );
            assert_eq!(parse_action("SUCCEEDED", true, Some(&error)), None);
        }
        for status in ["CANCELLED", "TIMEOUT"] {
            assert_eq!(parse_action(status, true, None).as_deref(), Some("RETRY"));
        }
    }
}
