use std::convert::Infallible;
use std::time::Duration;

use crate::error::ApiError;
use crate::trace::TraceId;
use crate::ApiState;
use app::Authenticated;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use axum::{Extension, Json, Router};
use contracts::{ErrorCode, JobResponse};
use domain::JobId;

pub fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/jobs/{jid}", get(job).post(action))
        .route("/api/v1/jobs/{jid}/events", get(events))
        .route("/api/v1/projects/{pid}/jobs", get(history))
        .route("/api/v1/jobs/{jid}/lines", get(lines))
}

#[utoipa::path(
    post,
    path = "/api/v1/jobs/{jid}:cancel",
    params(("jid" = uuid::Uuid, Path, description = "Job ID")),
    responses(
        (status = 200, body = JobResponse),
        (status = 404, body = contracts::Problem),
        (status = 409, body = contracts::Problem)
    )
)]
pub(crate) async fn cancel(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(jid_cancel): Path<String>,
) -> Result<Json<JobResponse>, ApiError> {
    let jid = jid_cancel
        .strip_suffix(":cancel")
        .ok_or_else(|| ApiError::new(ErrorCode::ValidationSchema, &trace))?;
    let job_id = parse_job(jid, &trace)?;
    let response = state
        .app
        .cancel_job(&auth, job_id)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/jobs/{jid}",
    params(("jid" = uuid::Uuid, Path, description = "Job ID")),
    responses((status = 200, body = JobResponse), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn job(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(jid): Path<String>,
) -> Result<Json<JobResponse>, ApiError> {
    let job_id = parse_job(&jid, &trace)?;
    let response = state
        .app
        .job_for_user(&auth, job_id)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/jobs/{jid}/events",
    params(
        ("jid" = uuid::Uuid, Path, description = "Job ID"),
        ("Last-Event-ID" = Option<String>, Header, description = "Replay events after this id")
    ),
    responses((status = 200, description = "SSE: queued, progress, done or error; resume with Last-Event-ID", body = String, content_type = "text/event-stream"), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn events(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(jid): Path<String>,
    headers: HeaderMap,
) -> Result<Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let job_id = parse_job(&jid, &trace)?;
    state
        .app
        .job_for_user(&auth, job_id)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;

    let last = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let app_state = state.clone();
    let auth = auth.clone();
    let stream = async_stream::stream! {
        let mut cursor = last;
        let mut ticker = tokio::time::interval(Duration::from_millis(500));
        loop {
            ticker.tick().await;
            let job = match app_state.app.job_for_user(&auth, job_id).await {
                Ok(job) => job,
                Err(_) => break,
            };
            let events = match app_state
                .app
                .job_events_since(&auth, job_id, cursor, 100)
                .await
            {
                Ok(events) => events,
                Err(_) => break,
            };
            // 送信の直前に再確認する。失効・期限切れ・DB 障害なら配信を終了する。
            if !matches!(
                app_state.app.stream_credential_live(&auth, app_state.session.idle_seconds()).await,
                Ok(true)
            ) {
                break;
            }
            let count = events.len();
            for event in events {
                cursor = event.id;
                let data = serde_json::to_string(&event.data).unwrap_or_else(|_| "{}".into());
                yield Ok(Event::default().id(event.id.to_string()).event(event.event).data(data));
            }
            if job.status.is_terminal() && count == 0 {
                break;
            }
        }
    };

    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(20))
            .text("ping"),
    ))
}

fn parse_job(raw: &str, trace: &TraceId) -> Result<JobId, ApiError> {
    raw.parse()
        .map_err(|_| ApiError::new(ErrorCode::NotFoundJob, trace))
}

#[derive(serde::Deserialize)]
pub(crate) struct Page {
    limit: Option<i64>,
    cursor: Option<uuid::Uuid>,
    revision_id: Option<uuid::Uuid>,
    #[serde(default)]
    unresolved: bool,
    after: Option<i32>,
}

#[utoipa::path(get,path="/api/v1/projects/{pid}/jobs",
    params(("pid"=uuid::Uuid,Path),("limit"=Option<i64>,Query),("cursor"=Option<uuid::Uuid>,Query),
        ("revision_id"=Option<uuid::Uuid>,Query),("unresolved"=Option<bool>,Query)),
    responses((status=200,body=contracts::JobHistory),(status=404,body=contracts::Problem)))]
pub(crate) async fn history(
    State(state): State<ApiState>,
    scope: crate::auth::ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    axum::extract::Query(page): axum::extract::Query<Page>,
) -> Result<Json<contracts::JobHistory>, ApiError> {
    state
        .app
        .project_jobs(
            &auth,
            scope.project,
            page.cursor,
            page.limit.unwrap_or(50),
            page.unresolved,
            page.revision_id,
        )
        .await
        .map(Json)
        .map_err(|e| ApiError::from_app(e, &trace))
}

#[utoipa::path(get,path="/api/v1/jobs/{jid}/lines",
    params(("jid"=uuid::Uuid,Path),("limit"=Option<i64>,Query),("after"=Option<i32>,Query)),
    responses((status=200,body=contracts::ImportLines),(status=404,body=contracts::Problem)))]
pub(crate) async fn lines(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(jid): Path<String>,
    axum::extract::Query(page): axum::extract::Query<Page>,
) -> Result<Json<contracts::ImportLines>, ApiError> {
    state
        .app
        .import_lines(
            &auth,
            parse_job(&jid, &trace)?,
            page.after.unwrap_or(0),
            page.limit.unwrap_or(50),
        )
        .await
        .map(Json)
        .map_err(|e| ApiError::from_app(e, &trace))
}

#[utoipa::path(post,path="/api/v1/jobs/{jid}:retry",params(("jid"=uuid::Uuid,Path)),
    responses((status=202,body=JobResponse),(status=404,body=contracts::Problem),(status=409,body=contracts::Problem)))]
pub(crate) async fn retry(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(jid): Path<String>,
) -> Result<(axum::http::StatusCode, Json<JobResponse>), ApiError> {
    let id = jid
        .strip_suffix(":retry")
        .ok_or_else(|| ApiError::new(ErrorCode::ValidationSchema, &trace))?;
    let job = state
        .app
        .retry_parse_job(&auth, parse_job(id, &trace)?, Some(trace.0.clone()))
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((axum::http::StatusCode::ACCEPTED, Json(job)))
}

// Axum matches the entire final segment, including the operation suffix.
async fn action(
    state: State<ApiState>,
    trace: Extension<TraceId>,
    auth: Extension<Authenticated>,
    jid: Path<String>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if jid.0.ends_with(":retry") {
        return Ok(retry(state, trace, auth, jid).await?.into_response());
    }
    Ok(cancel(state, trace, auth, jid).await?.into_response())
}
