use contracts::{
    CreateIndexBuildRequest, CreateIndexBuildResponse, IndexBuildListResponse, IndexBuildSummary,
    JobLinks,
};
use domain::{JobId, Permission, ProjectId};
use serde_json::json;
use uuid::Uuid;

use crate::auth::Authenticated;
use crate::error::AppError;
use crate::App;

impl App {
    pub async fn create_index_build(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        req: CreateIndexBuildRequest,
        trace: Option<String>,
    ) -> Result<CreateIndexBuildResponse, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
        if !Permission::ProviderManage.access_for(role).can_write() {
            return Err(AppError::Forbidden("provider:manage がありません".into()));
        }

        let mut tx = self.store().begin_scoped(project).await?;
        let model = self
            .store()
            .resolve_embedding_model(&mut tx, &req.model, req.model_id)
            .await?
            .ok_or_else(|| AppError::Validation("有効な埋め込みモデルを一意に特定できません。モデル名と model_id を確認してください".into()))?;
        let build_id = self
            .store()
            .create_index_build(&mut tx, project.0, model.0)
            .await?;
        let input = json!({
            "project_id": project,
            "build_id": build_id,
            "model_id": model.0,
            "model_name": model.1,
            "revision": model.2,
        });
        let enqueued = self
            .store()
            .enqueue_job(
                &mut tx,
                &store::NewJob {
                    project_id: project.0,
                    kind: "INDEX_BUILD".into(),
                    idempotency_key: format!("index-build:{build_id}"),
                    input,
                },
            )
            .await?;
        let row = self
            .store()
            .index_build(&mut tx, build_id)
            .await?
            .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "index_build.create".into(),
                    target_type: Some("index_build".into()),
                    target_id: Some(build_id.to_string()),
                    input_digest: None,
                    result: "QUEUED".into(),
                    detail: json!({"model": model.1, "revision": model.2, "job_id": enqueued.job.id}),
                    trace_id: trace,
                },
            )
            .await?;
        store::commit(tx).await?;

        Ok(CreateIndexBuildResponse {
            build: summary(row),
            job_id: JobId(enqueued.job.id),
            links: JobLinks {
                events: format!("/api/v1/jobs/{}/events", enqueued.job.id),
            },
        })
    }

    pub async fn list_index_builds(
        &self,
        auth: &Authenticated,
        project: ProjectId,
    ) -> Result<IndexBuildListResponse, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
        if !Permission::Search.access_for(role).can_read() {
            return Err(AppError::Forbidden("knowledge:read がありません".into()));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let rows = self.store().index_builds(&mut tx, project.0).await?;
        store::commit(tx).await?;
        Ok(IndexBuildListResponse {
            items: rows.into_iter().map(summary).collect(),
        })
    }

    /// Bridge the interval between READY and activation. Callers hold
    /// lock_index_publication; a concurrent parse must use the new model after commit.
    pub(crate) async fn fill_missing_embeddings(
        &self,
        tx: &mut store::Tx<'_>,
        project: ProjectId,
        model: Uuid,
        revision: &str,
    ) -> Result<(), AppError> {
        loop {
            let batch = self
                .store()
                .chunks_pending_embedding(tx, project.0, model, 200)
                .await?;
            if batch.is_empty() {
                return Ok(());
            }
            for (chunk_id, text) in batch {
                let vector = engine_rag::embed_for_revision(&text, revision);
                self.store()
                    .upsert_embedding(tx, chunk_id, project.0, model, &vector)
                    .await?;
            }
        }
    }

    /// A completed or queued build can outlive a model configuration change.
    /// Verify and hold the model row before computing or publishing vectors.
    async fn require_build_model(
        &self,
        tx: &mut store::Tx<'_>,
        build: &store::IndexBuildRow,
    ) -> Result<(), AppError> {
        let model = self
            .store()
            .resolve_embedding_model(tx, &build.model_name, Some(build.model_id))
            .await?;
        if !model.is_some_and(|(_, _, rev)| rev == build.revision) {
            return Err(AppError::CapabilityUnsupported(
                "この索引のモデルは現在使用できません。索引一覧を再読込してください".into(),
            ));
        }
        Ok(())
    }

    pub async fn activate_index_build(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        build_id: Uuid,
        expected_active: Option<Uuid>,
        trace: Option<String>,
    ) -> Result<IndexBuildSummary, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
        if !Permission::ProviderManage.access_for(role).can_write() {
            return Err(AppError::Forbidden("provider:manage がありません".into()));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .lock_index_publication(&mut tx, project.0)
            .await?;
        let build = self
            .store()
            .index_build(&mut tx, build_id)
            .await?
            .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
        if self
            .store()
            .active_index_build_id(&mut tx, project.0)
            .await?
            != expected_active
        {
            return Err(AppError::Conflict(
                contracts::ErrorCode::ConflictRevisionSuperseded,
            ));
        }
        if build.project_id != project.0 || build.status != "READY" {
            return Err(AppError::Validation(
                "READY の索引だけを有効化できます".into(),
            ));
        }
        self.require_build_model(&mut tx, &build).await?;
        self.fill_missing_embeddings(&mut tx, project, build.model_id, &build.revision)
            .await?;
        let activated = self
            .store()
            .activate_index_build(&mut tx, project.0, build_id, expected_active)
            .await?;
        if !activated {
            return Err(AppError::Conflict(
                contracts::ErrorCode::ConflictRevisionSuperseded,
            ));
        }
        let row = self
            .store()
            .index_build(&mut tx, build_id)
            .await?
            .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "index_build.activate".into(),
                    target_type: Some("index_build".into()),
                    target_id: Some(build_id.to_string()),
                    input_digest: None,
                    result: "SUCCESS".into(),
                    detail: json!({"model": row.model_name, "revision": row.revision, "previous_build_id": expected_active}),
                    trace_id: trace,
                },
            )
            .await?;
        store::commit(tx).await?;
        Ok(summary(row))
    }

    pub(crate) async fn fail_index_build_in(
        &self,
        tx: &mut store::Tx<'_>,
        build_id: Uuid,
        message: &str,
    ) -> Result<(), AppError> {
        if let Some(row) = self.store().index_build(tx, build_id).await? {
            if row.status == "BUILDING" {
                self.store()
                    .update_index_build(
                        tx,
                        build_id,
                        "FAILED",
                        row.chunk_count,
                        Some(&json!({"message": message})),
                    )
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn build_index_batch(
        &self,
        project: ProjectId,
        claim: crate::job::JobClaim,
        build_id: Uuid,
        model_id: Uuid,
        revision: &str,
        limit: i64,
    ) -> Result<(usize, i64), AppError> {
        let mut tx = self.store().begin_scoped(project).await?;
        let build = self
            .store()
            .index_build(&mut tx, build_id)
            .await?
            .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
        if build.project_id != project.0
            || build.status != "BUILDING"
            || build.model_id != model_id
            || build.revision != revision
        {
            return Err(AppError::Validation(
                "索引の対象または状態が一致しません".into(),
            ));
        }
        self.require_build_model(&mut tx, &build).await?;
        let batch = self
            .store()
            .chunks_pending_embedding(&mut tx, project.0, model_id, limit)
            .await?;
        let processed = batch.len();
        for (chunk_id, text) in batch {
            let embedding = engine_rag::embed_for_revision(&text, revision);
            self.store()
                .upsert_embedding(&mut tx, chunk_id, project.0, model_id, &embedding)
                .await?;
        }
        let total = self
            .store()
            .embedding_count(&mut tx, project.0, model_id)
            .await?;
        // Fence the whole batch just before publication. No worker lock is held
        // while computing embeddings, so cancellation and heartbeat can progress.
        if self.store().lock_job_claim(&mut tx, claim).await? {
            return Err(AppError::Validation("索引作成を中止しました".into()));
        }
        self.store()
            .update_index_build(&mut tx, build_id, "BUILDING", total, None)
            .await?;
        let row = self
            .store()
            .index_build(&mut tx, build_id)
            .await?
            .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
        self.store().update_progress(&mut tx, claim, &json!({
            "phase": "INDEX", "files_done": total, "files_total": row.target_chunks.unwrap_or(total),
            "chunks_done": total
        }), "progress").await?;
        store::commit(tx).await?;
        Ok((processed, total))
    }

    /// Resolve late cancellation under the same lock and commit the index,
    /// terminal job state and completion event together.
    pub async fn finish_index_build(
        &self,
        project: ProjectId,
        claim: crate::job::JobClaim,
        build_id: Uuid,
        failure: Option<&str>,
    ) -> Result<(), AppError> {
        use contracts::{JobErrorItem, JobStatus};

        let mut tx = self.store().begin_scoped(project).await?;
        let cancelled = self.store().lock_job_claim(&mut tx, claim).await?;
        let (status, phase, errors) = if cancelled {
            self.fail_index_build_in(&mut tx, build_id, "cancelled by user")
                .await?;
            (JobStatus::Cancelled, "CANCELLED", vec![])
        } else if let Some(message) = failure {
            self.fail_index_build_in(&mut tx, build_id, message).await?;
            (
                JobStatus::Failed,
                "FAILED",
                vec![JobErrorItem {
                    path: None,
                    code: "INDEX_BUILD_FAILED".into(),
                    message: message.into(),
                }],
            )
        } else {
            let build = self
                .store()
                .index_build(&mut tx, build_id)
                .await?
                .ok_or(AppError::NotFound(contracts::ErrorCode::NotFound))?;
            if build.project_id != project.0 || build.status != "BUILDING" {
                return Err(AppError::Validation("作成中の索引ではありません".into()));
            }
            self.require_build_model(&mut tx, &build).await?;
            let total = self
                .store()
                .embedding_count(&mut tx, project.0, build.model_id)
                .await?;
            self.store()
                .update_index_build(&mut tx, build_id, "READY", total, None)
                .await?;
            (JobStatus::Succeeded, "DONE", vec![])
        };
        let row = self.store().index_build(&mut tx, build_id).await?;
        let total = row.as_ref().map_or(0, |b| b.chunk_count);
        let target = row.and_then(|b| b.target_chunks).unwrap_or(total);
        self.finish_claim_in(
            &mut tx,
            claim,
            status,
            errors,
            json!({
                "phase": phase, "files_done": total, "files_total": target,
                "cells_done": 0, "cells_total": 0, "chunks_done": total
            }),
        )
        .await?;
        store::commit(tx).await?;
        Ok(())
    }
}

fn summary(row: store::IndexBuildRow) -> IndexBuildSummary {
    IndexBuildSummary {
        id: row.id,
        model_id: row.model_id,
        model_name: row.model_name,
        revision: row.revision,
        status: row.status,
        chunk_count: row.chunk_count,
        started_at: row.started_at,
        finished_at: row.finished_at,
        is_active: row.is_active,
        target_chunks: row.target_chunks,
        job_id: row.job_id,
        job_status: row
            .job_status
            .as_deref()
            .and_then(contracts::JobStatus::parse),
        error_message: row.error_message,
    }
}
