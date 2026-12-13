use std::time::Duration;

use app::App;
use domain::ProjectId;

pub async fn run(app: &App) -> Result<(), app::AppError> {
    let stale = std::env::var("WORKER_STALE_SEC")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15_i64)
        .max(3);
    let (requeued, failed) = app.requeue_stalled_jobs(stale).await?;
    if requeued > 0 || failed > 0 {
        tracing::warn!(requeued, failed, "stalled jobs recovered");
    }
    // Give shutdown and maintenance a chance under continuous backlog.
    for _ in 0..8 {
        let Some(job) = app.claim_next_job().await? else {
            break;
        };
        tracing::info!(job_id = %job.id, kind = %job.kind, "job claimed");
        if app
            .job_cancel_requested(ProjectId(job.project_id), job.claim())
            .await?
        {
            crate::job::fail_job(app, &job, "cancelled by user").await;
            continue;
        }
        // 処理中も心拍を打つ。これが無いと `WORKER_STALE_SEC` を超える job は
        // 別 worker から「落ちた」と見なされ、同じ job が二重に走る。
        let beat_every = Duration::from_secs((stale as u64 / 3).max(1));
        let mut heartbeat = tokio::spawn({
            let app = app.clone();
            let project = ProjectId(job.project_id);
            let claim = job.claim();
            let job_id = job.id;
            async move {
                let mut ticker = tokio::time::interval(beat_every);
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    if let Err(error) = app.heartbeat_job(project, claim).await {
                        tracing::warn!(job_id = %job_id, %error, "heartbeat failed");
                        // An explicit fence rejection is permanent; a temporary DB failure
                        // does not cancel a still-owned handler.
                        if app::is_lost_job_claim(&error) {
                            break;
                        }
                    }
                }
            }
        });
        let result = tokio::select! {
            result = crate::job::process(app, &job) => result,
            _ = &mut heartbeat => {
                tracing::warn!(job_id = %job.id, attempt = job.attempt, "abandoning lost claim");
                continue;
            }
        };
        heartbeat.abort();
        if let Err(error) = result {
            tracing::error!(job_id = %job.id, error = %error, "job failed");
            if !app::is_lost_job_claim(&error) {
                crate::job::fail_job(app, &job, &error.to_string()).await;
            }
        }
    }
    Ok(())
}
