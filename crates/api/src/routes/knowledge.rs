use app::Authenticated;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Extension, Json, Router};
use contracts::{
    ChunkResponse, EmbeddingModelListResponse, ErrorCode, EvidenceResponse, RetokenizeResponse,
    SearchRequest, SearchResponse,
};
use domain::{ChunkId, DocumentId, EvidenceId, RevisionId};

use crate::auth::ProjectScope;
use crate::error::ApiError;
use crate::trace::TraceId;
use crate::ApiState;

pub fn router() -> Router<ApiState> {
    Router::new()
        .route(
            "/api/v1/projects/{pid}/knowledge/search",
            axum::routing::post(search),
        )
        .route(
            "/api/v1/projects/{pid}/knowledge/retokenize",
            axum::routing::post(retokenize),
        )
        .route(
            "/api/v1/projects/{pid}/embedding-models",
            get(embedding_models),
        )
        .route("/api/v1/chunks/{cid}", get(chunk))
        .route("/api/v1/evidence/{eid}", get(evidence))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/embedding-models",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses(
        (status = 200, body = EmbeddingModelListResponse),
        (status = 403, body = contracts::Problem)
    )
)]
/// 索引ビルドで選べる埋め込みモデル。UI の選択肢はここから作る。
pub(crate) async fn embedding_models(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<Json<EmbeddingModelListResponse>, ApiError> {
    let response = state
        .app
        .embedding_models(&auth, scope.project)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/knowledge/retokenize",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    responses(
        (status = 200, body = RetokenizeResponse),
        (status = 403, body = contracts::Problem)
    )
)]
/// 保存済み chunk の `tokenized` を現行 tokenizer で作り直す保守操作。
/// `fts` は生成列なので、これだけで日本語の語彙が索引に載る。
pub(crate) async fn retokenize(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
) -> Result<Json<RetokenizeResponse>, ApiError> {
    let response = state
        .app
        .retokenize_chunks(&auth, scope.project, Some(trace.0.clone()))
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/knowledge/search",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = SearchRequest,
    responses(
        (status = 200, body = SearchResponse),
        (status = 400, body = contracts::Problem),
        (status = 409, body = contracts::Problem)
    )
)]
pub(crate) async fn search(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Json(req): Json<SearchRequest>,
) -> Result<Json<SearchResponse>, ApiError> {
    let response = state
        .app
        .search(&auth, scope.project, req)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[derive(serde::Deserialize)]
pub(crate) struct ChunkQuery {
    document_id: Option<DocumentId>,
    revision_id: Option<RevisionId>,
}

impl ChunkQuery {
    fn pin(self) -> Result<Option<(DocumentId, RevisionId)>, ErrorCode> {
        match (self.document_id, self.revision_id) {
            (None, None) => Ok(None),
            (Some(doc), Some(revision)) => Ok(Some((doc, revision))),
            _ => Err(ErrorCode::ValidationSchema),
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/chunks/{cid}",
    params(
        ("cid" = uuid::Uuid, Path, description = "Chunk ID"),
        ("document_id" = Option<uuid::Uuid>, Query, description = "Pin document and revision together. Omit both to read only the current edition."),
        ("revision_id" = Option<uuid::Uuid>, Query, description = "Use the same document_id and revision_id when following neighbors.")
    ),
    responses((status = 200, body = ChunkResponse), (status = 400, body = contracts::Problem), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn chunk(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(cid): Path<String>,
    Query(query): Query<ChunkQuery>,
) -> Result<Json<ChunkResponse>, ApiError> {
    let chunk_id: ChunkId = cid
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::NotFoundChunk, &trace))?;
    let response = state
        .app
        .chunk_for_user(
            &auth,
            chunk_id,
            query.pin().map_err(|e| ApiError::new(e, &trace))?,
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/evidence/{eid}",
    params(("eid" = uuid::Uuid, Path, description = "Evidence ID")),
    responses((status = 200, body = EvidenceResponse), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn evidence(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(eid): Path<String>,
) -> Result<Json<EvidenceResponse>, ApiError> {
    let evidence_id: EvidenceId = eid
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::NotFoundEvidence, &trace))?;
    let response = state
        .app
        .evidence_for_user(&auth, evidence_id)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_requires_a_complete_pin_or_neither_field() {
        let doc = DocumentId(uuid::Uuid::new_v4());
        let rev = RevisionId(uuid::Uuid::new_v4());
        let pin = |document_id, revision_id| {
            ChunkQuery {
                document_id,
                revision_id,
            }
            .pin()
        };
        assert_eq!(pin(None, None), Ok(None));
        assert_eq!(pin(Some(doc), Some(rev)), Ok(Some((doc, rev))));
        assert_eq!(pin(Some(doc), None), Err(ErrorCode::ValidationSchema));
        assert_eq!(pin(None, Some(rev)), Err(ErrorCode::ValidationSchema));
    }
}
