use std::time::Duration;

use app::App;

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
            .unwrap_or(2),
    );

    tracing::info!("fumishiru-worker starting");
    let mut ticker = tokio::time::interval(interval);
    let mut last_session_cleanup = std::time::Instant::now();
    let mut last_drift_check = std::time::Instant::now()
        .checked_sub(Duration::from_secs(86_400))
        .unwrap_or_else(std::time::Instant::now);
    let neo4j_disabled = std::env::var("NEO4J_DISABLED").ok().as_deref() == Some("1");
    let projector = (!neo4j_disabled).then(|| {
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
                if !neo4j_disabled && last_drift_check.elapsed() >= Duration::from_secs(86_400) {
                    match app.store().begin_unscoped().await {
                        Ok(mut tx) => {
                            let projects = app.store().list_project_ids(&mut tx).await;
                            if let Err(error) = app::commit_tx(tx).await {
                                tracing::warn!(%error, "drift list commit failed");
                            }
                            if let Ok(projects) = projects {
                                for id in projects {
                                    match app.detect_graph_drift(domain::ProjectId(id)).await {
                                        Ok(view) if view.degraded => tracing::warn!(
                                            %id,
                                            drift_rate = view.drift_rate,
                                            pg_nodes = view.pg_nodes,
                                            neo4j_nodes = view.neo4j_nodes,
                                            "graph drift detected"
                                        ),
                                        Ok(view) => tracing::info!(
                                            %id,
                                            drift_rate = view.drift_rate,
                                            "graph drift check ok"
                                        ),
                                        Err(error) => tracing::warn!(
                                            %id,
                                            %error,
                                            "graph drift check failed"
                                        ),
                                    }
                                }
                            } else if let Err(error) = projects {
                                tracing::warn!(%error, "drift project list failed");
                            }
                        }
                        Err(error) => tracing::warn!(%error, "drift check tx failed"),
                    }
                    last_drift_check = std::time::Instant::now();
                }
                if let Err(error) = worker::run(&app).await {
                    tracing::error!(error = %error, "worker tick failed");
                }
            }
            _ = shutdown_signal() => {
                tracing::info!("worker shutting down");
                break;
            }
        }
    }

    if let Some(projector) = projector {
        projector.abort();
        let _ = projector.await;
    }
    Ok(())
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
