use app::Authenticated;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use contracts::{
    CreateOntologyDraftRequest, ErrorCode, GraphEntityQuery, GraphEntitySearchResponse,
    GraphNeighborsQuery, GraphNeighborsResponse, GraphPathQuery, GraphPathResponse,
    GraphRebuildAbortResponse, GraphRebuildResponse, GraphStatsResponse, GraphSubgraphQuery,
    GraphSubgraphResponse, GraphTraceabilityQuery, OntologyEntityType, OntologyRelationType,
    OntologyResponse, OntologyVersionListResponse, PublishOntologyRequest, PublishOntologyResponse,
    TraceabilityResponse,
};
use uuid::Uuid;

use crate::auth::ProjectScope;
use crate::error::ApiError;
use crate::trace::TraceId;
use crate::ApiState;

#[derive(serde::Deserialize)]
pub(crate) struct TypeWriteQuery {
    create_only: Option<bool>,
}

fn draft_tag(headers: &axum::http::HeaderMap) -> &str {
    headers
        .get(axum::http::header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
}

pub fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/projects/{pid}/graph/ontology", get(ontology))
        .route(
            "/api/v1/projects/{pid}/graph/ontology/drafts",
            post(create_ontology_draft),
        )
        .route(
            "/api/v1/projects/{pid}/graph/ontology/draft",
            get(ontology_draft).delete(discard_ontology_draft),
        )
        .route(
            "/api/v1/projects/{pid}/graph/ontology/versions",
            get(ontology_versions),
        )
        .route(
            "/api/v1/projects/{pid}/graph/ontology/entity-types",
            axum::routing::put(upsert_entity_type),
        )
        .route(
            "/api/v1/projects/{pid}/graph/ontology/entity-types/{name}",
            axum::routing::delete(delete_entity_type),
        )
        .route(
            "/api/v1/projects/{pid}/graph/ontology/relation-types",
            axum::routing::put(upsert_relation_type),
        )
        .route(
            "/api/v1/projects/{pid}/graph/ontology/relation-types/{name}",
            axum::routing::delete(delete_relation_type),
        )
        .route(
            "/api/v1/projects/{pid}/graph/ontology/publish",
            post(publish_ontology),
        )
        .route("/api/v1/projects/{pid}/graph/entities", get(entities))
        .route(
            "/api/v1/projects/{pid}/graph/entities/{eid}/neighbors",
            get(neighbors),
        )
        .route("/api/v1/projects/{pid}/graph/subgraph", get(subgraph))
        .route("/api/v1/projects/{pid}/graph/path", get(path))
        .route(
            "/api/v1/projects/{pid}/graph/traceability/{eid}",
            get(traceability),
        )
        .route("/api/v1/projects/{pid}/graph/stats", get(stats))
        .route("/api/v1/projects/{pid}/graph/rebuild", post(rebuild))
        .route(
            "/api/v1/projects/{pid}/graph/rebuild-jobs",
            post(rebuild_job),
        )
        .route(
            "/api/v1/projects/{pid}/graph/rebuild/abort",
            post(rebuild_abort),
        )
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/ontology",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses((status = 200, body = OntologyResponse), (status = 403, body = contracts::Problem))
)]
pub(crate) async fn ontology(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<Json<OntologyResponse>, ApiError> {
    let response = state
        .app
        .graph_ontology(&auth, scope.project)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/graph/ontology/drafts",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = CreateOntologyDraftRequest,
    responses(
        (status = 200, body = OntologyResponse),
        (status = 400, body = contracts::Problem),
        (status = 403, body = contracts::Problem)
    )
)]
/// 編集用の DRAFT を作る（既にあればそれを返す）。公開版は変わらない。
/// `base_version_id` を渡すとその版から複製する（DEPRECATED も可）。
pub(crate) async fn create_ontology_draft(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    body: Option<Json<CreateOntologyDraftRequest>>,
) -> Result<Json<OntologyResponse>, ApiError> {
    let base = body.and_then(|Json(request)| request.base_version_id);
    let response = state
        .app
        .ensure_ontology_draft(&auth, scope.project, base)
        .await
        .map_err(|error| ApiError::from_app(error, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/ontology/draft",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses(
        (status = 200, body = OntologyResponse),
        (status = 404, body = contracts::Problem)
    )
)]
/// 編集中の DRAFT を読む。
pub(crate) async fn ontology_draft(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<Json<OntologyResponse>, ApiError> {
    let response = state
        .app
        .ontology_draft(&auth, scope.project)
        .await
        .map_err(|error| ApiError::from_app(error, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    delete,
    path = "/api/v1/projects/{pid}/graph/ontology/draft",
    params(("If-Match" = String, Header, description = "draft_etag（草稿の操作時は必須）"),("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses(
        (status = 409, body = contracts::Problem),
        (status = 204, description = "Discarded"),
        (status = 404, body = contracts::Problem)
    )
)]
/// 編集中の DRAFT を破棄する（公開版は変わらない）。
pub(crate) async fn discard_ontology_draft(
    State(state): State<ApiState>,
    scope: ProjectScope,
    headers: axum::http::HeaderMap,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<StatusCode, ApiError> {
    state
        .app
        .discard_ontology_draft(&auth, scope.project, draft_tag(&headers))
        .await
        .map_err(|error| ApiError::from_app(error, &trace))?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/ontology/versions",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses((status = 200, body = OntologyVersionListResponse))
)]
/// 版の一覧（DRAFT を作るときの基底選択に使う）。
pub(crate) async fn ontology_versions(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<Json<OntologyVersionListResponse>, ApiError> {
    let response = state
        .app
        .ontology_versions(&auth, scope.project)
        .await
        .map_err(|error| ApiError::from_app(error, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    put,
    path = "/api/v1/projects/{pid}/graph/ontology/entity-types",
    params(("create_only" = Option<bool>, Query, description = "true: 新規のみ、false: 既存の表示項目のみ編集、省略: 従来の追加・更新"),("If-Match" = String, Header, description = "draft_etag（草稿の操作時は必須）"),("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = OntologyEntityType,
    responses(
        (status = 409, body = contracts::Problem),
        (status = 200, body = OntologyResponse),
        (status = 400, body = contracts::Problem)
    )
)]
/// DRAFT に型を追加 / 更新する。
pub(crate) async fn upsert_entity_type(
    State(state): State<ApiState>,
    scope: ProjectScope,
    headers: axum::http::HeaderMap,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Query(mode): Query<TypeWriteQuery>,
    Json(entity_type): Json<OntologyEntityType>,
) -> Result<Json<OntologyResponse>, ApiError> {
    let response = state
        .app
        .upsert_ontology_entity_type(
            &auth,
            scope.project,
            entity_type,
            draft_tag(&headers),
            mode.create_only,
        )
        .await
        .map_err(|error| ApiError::from_app(error, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    delete,
    path = "/api/v1/projects/{pid}/graph/ontology/entity-types/{name}",
    params(("If-Match" = String, Header, description = "draft_etag（草稿の操作時は必須）"),
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("name" = String, Path, description = "Entity type name")
    ),
    responses(
        (status = 409, body = contracts::Problem),
        (status = 200, body = OntologyResponse),
        (status = 400, body = contracts::Problem),
        (status = 404, body = contracts::Problem)
    )
)]
/// DRAFT から型を削除する（参照されている型は消せない）。
pub(crate) async fn delete_entity_type(
    State(state): State<ApiState>,
    scope: ProjectScope,
    headers: axum::http::HeaderMap,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path((_pid, name)): Path<(String, String)>,
) -> Result<Json<OntologyResponse>, ApiError> {
    let response = state
        .app
        .delete_ontology_entity_type(&auth, scope.project, &name, draft_tag(&headers))
        .await
        .map_err(|error| ApiError::from_app(error, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    put,
    path = "/api/v1/projects/{pid}/graph/ontology/relation-types",
    params(("create_only" = Option<bool>, Query, description = "true: 新規のみ、false: 既存の表示項目のみ編集、省略: 従来の追加・更新"),("If-Match" = String, Header, description = "draft_etag（草稿の操作時は必須）"),("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = OntologyRelationType,
    responses(
        (status = 409, body = contracts::Problem),
        (status = 200, body = OntologyResponse),
        (status = 400, body = contracts::Problem)
    )
)]
/// DRAFT に関係型を追加 / 更新する。
pub(crate) async fn upsert_relation_type(
    State(state): State<ApiState>,
    scope: ProjectScope,
    headers: axum::http::HeaderMap,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Query(mode): Query<TypeWriteQuery>,
    Json(relation): Json<OntologyRelationType>,
) -> Result<Json<OntologyResponse>, ApiError> {
    let response = state
        .app
        .upsert_ontology_relation_type(
            &auth,
            scope.project,
            relation,
            draft_tag(&headers),
            mode.create_only,
        )
        .await
        .map_err(|error| ApiError::from_app(error, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    delete,
    path = "/api/v1/projects/{pid}/graph/ontology/relation-types/{name}",
    params(("If-Match" = String, Header, description = "draft_etag（草稿の操作時は必須）"),
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("name" = String, Path, description = "Relation type name")
    ),
    responses(
        (status = 409, body = contracts::Problem),
        (status = 200, body = OntologyResponse),
        (status = 404, body = contracts::Problem)
    )
)]
/// DRAFT から関係型を削除する。
pub(crate) async fn delete_relation_type(
    State(state): State<ApiState>,
    scope: ProjectScope,
    headers: axum::http::HeaderMap,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path((_pid, name)): Path<(String, String)>,
) -> Result<Json<OntologyResponse>, ApiError> {
    let response = state
        .app
        .delete_ontology_relation_type(&auth, scope.project, &name, draft_tag(&headers))
        .await
        .map_err(|error| ApiError::from_app(error, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/graph/ontology/publish",
    params(("If-Match" = Option<String>, Header, description = "draft_etag（草稿の操作時は必須）"),("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = PublishOntologyRequest,
    responses(
        (status = 409, body = contracts::Problem),
        (status = 200, body = PublishOntologyResponse),
        (status = 403, body = contracts::Problem)
    )
)]
pub(crate) async fn publish_ontology(
    State(state): State<ApiState>,
    scope: ProjectScope,
    headers: axum::http::HeaderMap,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Json(req): Json<PublishOntologyRequest>,
) -> Result<Json<PublishOntologyResponse>, ApiError> {
    let response = state
        .app
        .graph_publish_ontology(
            &auth,
            scope.project,
            &req.version,
            req.draft,
            draft_tag(&headers),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/entities",
    params(
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("q" = Option<String>, Query, description = "Name query"),
        ("entity_type" = Option<String>, Query, description = "Entity type"),
        ("cursor" = Option<String>, Query, description = "前の応答の next_cursor。検索条件は固定"),
        ("limit" = Option<i64>, Query, description = "Page size")
    ),
    responses((status = 200, body = GraphEntitySearchResponse))
)]
pub(crate) async fn entities(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Query(query): Query<GraphEntityQuery>,
) -> Result<Json<GraphEntitySearchResponse>, ApiError> {
    let response = state
        .app
        .graph_search(
            &auth,
            scope.project,
            query.q.as_deref().unwrap_or(""),
            query.entity_type.as_deref(),
            query.limit.unwrap_or(30),
            query.cursor.as_deref(),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/entities/{eid}/neighbors",
    params(
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("eid" = uuid::Uuid, Path, description = "Entity ID"),
        ("rel_types" = Option<String>, Query, description = "Comma separated relation types"),
        ("limit" = Option<i64>, Query, description = "Page size")
    ),
    responses((status = 200, body = GraphNeighborsResponse))
)]
pub(crate) async fn neighbors(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path((_pid, eid)): Path<(String, String)>,
    Query(query): Query<GraphNeighborsQuery>,
) -> Result<Json<GraphNeighborsResponse>, ApiError> {
    let entity = parse_uuid(&eid, &trace)?;
    let rel_types = query
        .rel_types
        .as_deref()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let response = state
        .app
        .graph_neighbors(
            &auth,
            scope.project,
            entity,
            rel_types,
            query.limit.unwrap_or(100),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/subgraph",
    params(
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("root" = uuid::Uuid, Query, description = "Root entity ID"),
        ("depth" = Option<i32>, Query, description = "Hops (1-3)"),
        ("limit" = Option<i64>, Query, description = "Node limit")
    ),
    responses((status = 200, body = GraphSubgraphResponse))
)]
pub(crate) async fn subgraph(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Query(query): Query<GraphSubgraphQuery>,
) -> Result<Json<GraphSubgraphResponse>, ApiError> {
    let response = state
        .app
        .graph_subgraph(
            &auth,
            scope.project,
            query.root,
            query.depth.unwrap_or(2),
            query.limit.unwrap_or(200),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/path",
    params(
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("src" = uuid::Uuid, Query, description = "Source entity"),
        ("dst" = uuid::Uuid, Query, description = "Destination entity"),
        ("max_depth" = Option<i32>, Query, description = "Maximum hops")
    ),
    responses((status = 200, body = GraphPathResponse), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn path(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Query(query): Query<GraphPathQuery>,
) -> Result<Json<GraphPathResponse>, ApiError> {
    let response = state
        .app
        .graph_path(
            &auth,
            scope.project,
            query.src,
            query.dst,
            query.max_depth.unwrap_or(3),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    response
        .map(Json)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, &trace).detail("経路がありません"))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/traceability/{eid}",
    params(
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("eid" = uuid::Uuid, Path, description = "Entity ID"),
        ("depth" = Option<i32>, Query, description = "Hops"),
        ("limit" = Option<i64>, Query, description = "Item limit")
    ),
    responses((status = 200, body = TraceabilityResponse))
)]
pub(crate) async fn traceability(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path((_pid, eid)): Path<(String, String)>,
    Query(query): Query<GraphTraceabilityQuery>,
) -> Result<Json<TraceabilityResponse>, ApiError> {
    let entity = parse_uuid(&eid, &trace)?;
    let response = state
        .app
        .graph_traceability(
            &auth,
            scope.project,
            entity,
            query.depth.unwrap_or(3),
            query.limit.unwrap_or(100),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/graph/stats",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses((status = 200, body = GraphStatsResponse))
)]
pub(crate) async fn stats(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<impl IntoResponse, ApiError> {
    let response = state
        .app
        .graph_stats(&auth, scope.project)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((StatusCode::OK, Json(response)))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/graph/rebuild-jobs",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses((status = 202, body = contracts::IdempotentJob), (status = 403, body = contracts::Problem), (status = 409, body = contracts::Problem))
)]
pub(crate) async fn rebuild_job(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<impl IntoResponse, ApiError> {
    let response = state
        .app
        .enqueue_graph_rebuild(&auth, scope.project, trace.0.clone())
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((StatusCode::ACCEPTED, Json(response)))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/graph/rebuild",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses((status = 200, body = GraphRebuildResponse), (status = 403, body = contracts::Problem), (status = 409, body = contracts::Problem))
)]
pub(crate) async fn rebuild(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<Json<GraphRebuildResponse>, ApiError> {
    let response = state
        .app
        .graph_rebuild(&auth, scope.project)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/graph/rebuild/abort",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses(
        (status = 200, body = GraphRebuildAbortResponse),
        (status = 403, body = contracts::Problem)
    )
)]
pub(crate) async fn rebuild_abort(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<Json<GraphRebuildAbortResponse>, ApiError> {
    let response = state
        .app
        .graph_abort_rebuild(&auth, scope.project)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

fn parse_uuid(raw: &str, trace: &TraceId) -> Result<Uuid, ApiError> {
    raw.parse()
        .map_err(|_| ApiError::new(ErrorCode::ValidationSchema, trace))
}
