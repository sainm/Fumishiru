use app::{App, ParseTarget};
use contracts::{JobErrorItem, JobStatus};
use domain::ProjectId;
use serde_json::{json, Value};
use uuid::Uuid;

mod document;
mod index;

pub use crate::scheduler::run;

pub(crate) async fn process(app: &App, job: &app::JobRow) -> Result<(), app::AppError> {
    if job.kind == "GRAPH_REBUILD" {
        return app.process_graph_rebuild(job).await;
    }
    if job.kind == "BULK_IMPORT" {
        return document::process_bulk(app, job).await;
    }
    if job.kind == "INDEX_BUILD" {
        return index::process_index_build(app, job).await;
    }
    if job.kind != "DOCUMENT_PARSE" {
        return Err(app::AppError::Validation(format!(
            "unsupported job kind: {}",
            job.kind
        )));
    }
    document::parse(app, job).await
}

pub(crate) async fn fail_job(app: &App, job: &app::JobRow, message: &str) {
    let cancelled = match app
        .job_cancel_requested(ProjectId(job.project_id), job.claim())
        .await
    {
        Ok(cancelled) => cancelled,
        Err(error) => {
            tracing::warn!(job_id = %job.id, %error, "cannot finalize an unowned job");
            return;
        }
    };
    if job.kind == "INDEX_BUILD" {
        if let Some(build_id) = job
            .input
            .get("build_id")
            .and_then(Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok())
        {
            if let Err(error) = app
                .finish_index_build(
                    ProjectId(job.project_id),
                    job.claim(),
                    build_id,
                    Some(message),
                )
                .await
            {
                tracing::warn!(job_id = %job.id, %error, "index finalization failed");
            }
            return;
        }
    }
    if let Ok(target) = ParseTarget::from_job(job) {
        if cancelled {
            let _ = app.finish_parse_cancelled(&target, 0, 0).await;
        } else {
            let _ = app
                .finish_parse_failure(&target, "E-PARSE-001", message)
                .await;
        }
        return;
    }
    let (status, errors, phase) = if cancelled {
        (JobStatus::Cancelled, Vec::new(), "CANCELLED")
    } else {
        (
            JobStatus::Failed,
            vec![JobErrorItem {
                path: None,
                code: "JOB_FAILED".into(),
                message: message.into(),
            }],
            "FAILED",
        )
    };
    let _ = app
        .finish_job(
            ProjectId(job.project_id),
            job.claim(),
            status,
            errors,
            json!({"phase":phase}),
        )
        .await;
}
