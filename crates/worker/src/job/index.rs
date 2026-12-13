use app::App;
use domain::ProjectId;
use serde_json::Value;
use uuid::Uuid;

pub(super) async fn process_index_build(app: &App, job: &app::JobRow) -> Result<(), app::AppError> {
    let project = ProjectId(job.project_id);
    let build_id = job
        .input
        .get("build_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| app::AppError::Validation("build_id がありません".into()))?;
    let model_id = job
        .input
        .get("model_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| app::AppError::Validation("model_id がありません".into()))?;
    let revision = job
        .input
        .get("revision")
        .and_then(Value::as_str)
        .ok_or_else(|| app::AppError::Validation("revision がありません".into()))?;

    loop {
        if app.job_cancel_requested(project, job.claim()).await? {
            return app
                .finish_index_build(project, job.claim(), build_id, Some("cancelled by user"))
                .await;
        }
        let (processed, _) = app
            .build_index_batch(project, job.claim(), build_id, model_id, revision, 200)
            .await?;
        if processed == 0 {
            break;
        }
    }
    app.finish_index_build(project, job.claim(), build_id, None)
        .await
}
