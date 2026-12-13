use std::time::Duration;

use app::{job::JobLane, App};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_tracing();

    let database_url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://systivra_scheduler@localhost:5432/systivra".to_owned());
    let app = App::from_database_url(&database_url)?;

    // 旧スキーマへの書き込みや誤ロールでのジョブ取得を防ぐ。
    app.store().check_scheduler().await?;

    let interval = Duration::from_secs(
        std::env::var("WORKER_TICK_SEC")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2u64)
            .max(1),
    );

    tracing::info!("fumishiru-worker starting");
    // No work stealing: a large batch may be unbounded in wall-clock time.
    // One reserved slot per lane; each handler retains its own lease heartbeat.
    let (stop, stopping) = tokio::sync::watch::channel(false);
    let mut lanes = tokio::task::JoinSet::new();
    for lane in [JobLane::Interactive, JobLane::Background] {
        lanes.spawn(worker::run_lane(
            app.clone(),
            lane,
            interval,
            stopping.clone(),
        ));
    }
    let mut ticker = tokio::time::interval(interval);
    let mut last_session_cleanup = std::time::Instant::now();
    let projection = app.store().projection_mode();
    tracing::info!(?projection, "graph projection mode");
    let project_live = projection == contracts::GraphProjectionMode::Live;
    // A slow optional projection must never delay taking the first document.
    let drift = project_live.then(|| tokio::spawn(drift_loop(app.clone())));
    let health = std::env::var_os("WORKER_HEARTBEAT_FILE")
        .map(|path| tokio::spawn(health_loop(app.clone(), path.into())));
    let projector = project_live.then(|| {
        let app = app.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                if let Err(error) = worker::project::drain(&app).await {
                    tracing::warn!(%error, "graph projector tick failed");
                }
            }
        })
    });
    // 0 は「消さない」。既定で過去を消し始めるのは危険なので opt-in。
    let audit_retention_months: i32 = std::env::var("AUDIT_RETENTION_MONTHS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let audit_partition_ahead: i32 = std::env::var("AUDIT_PARTITION_AHEAD_MONTHS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12);
    let mut last_audit_maintenance = std::time::Instant::now()
        .checked_sub(Duration::from_secs(86_400))
        .unwrap_or_else(std::time::Instant::now);
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if let Err(error) = worker::recover(&app).await {
                    tracing::error!(%error, "stalled job recovery failed");
                }
                if last_session_cleanup.elapsed() >= Duration::from_secs(3600) {
                    match app.cleanup_sessions(7).await {
                        Ok(deleted) => tracing::info!(deleted, "expired sessions cleaned"),
                        Err(error) => tracing::warn!(error = %error, "session cleanup failed"),
                    }
                    last_session_cleanup = std::time::Instant::now();
                }
                if last_audit_maintenance.elapsed() >= Duration::from_secs(86_400) {
                    match app
                        .maintain_audit_partitions(audit_retention_months, audit_partition_ahead)
                        .await
                    {
                        Ok(report) => tracing::info!(
                            %report,
                            retention_months = audit_retention_months,
                            "audit partitions maintained"
                        ),
                        Err(error) => tracing::warn!(error = %error, "audit partition maintenance failed"),
                    }
                    last_audit_maintenance = std::time::Instant::now();
                }
            }
            result = lanes.join_next() => {
                // Never keep reporting readiness when a reserved lane is dead.
                return Err(format!("worker lane stopped unexpectedly: {result:?}").into());
            }
            _ = shutdown_signal() => {
                tracing::info!("worker shutting down");
                break;
            }
        }
    }

    stop.send_replace(true);
    while let Some(result) = lanes.join_next().await {
        result?;
    }
    for task in [projector, drift, health].into_iter().flatten() {
        task.abort();
        let _ = task.await;
    }
    Ok(())
}

async fn health_loop(app: App, path: std::path::PathBuf) {
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        match tokio::time::timeout(Duration::from_secs(5), app.store().check_scheduler()).await {
            Ok(Ok(_)) => {
                if let Err(error) = tokio::fs::write(&path, b"ready").await {
                    tracing::warn!(%error, "worker readiness marker unavailable");
                }
            }
            _ => {
                let _ = tokio::fs::remove_file(&path).await;
                tracing::warn!("worker scheduler not ready");
            }
        }
    }
}

async fn drift_loop(app: App) {
    let mut tick = tokio::time::interval(Duration::from_secs(86_400));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let mut tx = match app.store().begin_unscoped().await {
            Ok(tx) => tx,
            Err(error) => {
                tracing::warn!(%error, "drift list unavailable");
                continue;
            }
        };
        let projects = app.store().list_project_ids(&mut tx).await;
        if let Err(error) = app::commit_tx(tx).await {
            tracing::warn!(%error, "drift list commit failed");
            continue;
        }
        let Ok(projects) = projects else {
            tracing::warn!("drift project list failed");
            continue;
        };
        // Serial, outside the job loop, with at most one probe using the pool.
        for id in projects {
            match tokio::time::timeout(
                Duration::from_secs(15),
                app.detect_graph_drift(domain::ProjectId(id)),
            )
            .await
            {
                Ok(Ok(view)) if view.degraded => {
                    tracing::warn!(%id, drift_rate=view.drift_rate, "graph drift detected")
                }
                Ok(Ok(_)) => tracing::info!(%id, "graph drift check ok"),
                Ok(Err(error)) => tracing::warn!(%id, %error, "graph drift check failed"),
                Err(_) => tracing::warn!(%id, "graph drift check timed out"),
            }
        }
    }
}

fn init_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,fumishiru_worker=debug"));
    fmt().with_env_filter(filter).with_target(true).init();
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
