use app::Authenticated;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::Utc;
use contracts::{
    ActivateRevisionRequest, AuditListResponse, BrowserImportRequest, BrowserImportResponse,
    BrowserImportResult, BulkImportRequest, BulkImportResponse, DocumentChunkListResponse,
    DocumentChunkQuery, DocumentDetail, DocumentListQuery, DocumentListResponse, ErrorCode,
    RegisterDocumentRequest, RegisterRevisionResponse, RevisionListResponse, TreeQuery,
    TreeResponse, UploadUrlRequest, UploadUrlResponse,
};
use domain::{DocumentId, Permission, RevisionId};

use crate::auth::ProjectScope;
use crate::error::ApiError;
use crate::trace::TraceId;
use crate::ApiState;

#[derive(serde::Deserialize)]
pub(crate) struct RegistrationOptions {
    #[serde(default)]
    parse: bool,
}

pub fn project_router() -> Router<ApiState> {
    Router::new()
        .route(
            "/api/v1/projects/{pid}/documents:upload-url",
            post(create_upload_url),
        )
        .route("/api/v1/projects/{pid}/documents", post(register).get(list))
        .route(
            "/api/v1/projects/{pid}/documents:bulk-import",
            post(bulk_import),
        )
        .route(
            "/api/v1/projects/{pid}/documents:browser-import",
            post(browser_import),
        )
        .route(
            "/api/v1/projects/{pid}/documents:rebind-import-source",
            post(rebind_import_source),
        )
        .route("/api/v1/projects/{pid}/audit-logs", get(audit_logs))
}

pub fn resource_router() -> Router<ApiState> {
    Router::new()
        .route(
            "/api/v1/documents/{did}",
            get(detail).delete(delete_document),
        )
        .route("/api/v1/documents/{did}/content", get(content))
        .route(
            "/api/v1/documents/{did}/revisions",
            get(list_document_revisions),
        )
        .route(
            "/api/v1/documents/{did}/revisions/{rid}/content",
            get(revision_content),
        )
        .route(
            "/api/v1/projects/{pid}/documents/{did}/revisions",
            post(register_revision),
        )
        .route(
            "/api/v1/projects/{pid}/documents/{did}/revisions/{rid_activate}",
            post(activate_revision),
        )
        .route("/api/v1/documents/{did}/tree", get(tree))
        .route("/api/v1/documents/{did}/chunks", get(chunks))
        .route("/api/v1/documents/{did}/revisions/{rid_parse}", post(parse))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/documents:upload-url",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = UploadUrlRequest,
    responses(
        (status = 201, body = UploadUrlResponse),
        (status = 400, body = contracts::Problem),
        (status = 403, body = contracts::Problem)
    )
)]
pub(crate) async fn create_upload_url(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Json(req): Json<UploadUrlRequest>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(scope.role, &trace)?;
    if req.filename.trim().is_empty() {
        return Err(
            ApiError::new(ErrorCode::ValidationSchema, &trace).detail("filename は必須です")
        );
    }
    if req.size_bytes < 1 || req.size_bytes as u64 > app::MAX_UPLOAD_BYTES {
        return Err(ApiError::new(ErrorCode::ValidationSchema, &trace)
            .detail("size_bytes が上限を超えています"));
    }
    if !app::document::is_supported_mime(&req.mime_type) {
        return Err(ApiError::new(ErrorCode::ValidationSchema, &trace)
            .detail("PDF / XLSX / DOCX / PPTX のいずれかを指定してください"));
    }

    let object_key = crate::upload::new_object_key(scope.project, &req.filename);
    let (token, expires_at) = state.upload.issue(
        scope.project,
        &object_key,
        app::MAX_UPLOAD_BYTES as i64,
        Utc::now(),
    );

    Ok((
        StatusCode::CREATED,
        Json(UploadUrlResponse {
            upload_url: state.upload.upload_url(&token),
            object_key,
            expires_at,
            max_size_bytes: app::MAX_UPLOAD_BYTES as i64,
        }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/documents/{did}/revisions",
    params(("parse" = Option<bool>, Query, description = "Queue parsing in the registration transaction"),
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("did" = uuid::Uuid, Path, description = "Document ID")
    ),
    request_body = RegisterDocumentRequest,
    responses(
        (status = 201, body = RegisterRevisionResponse),
        (status = 400, body = contracts::Problem),
        (status = 403, body = contracts::Problem),
        (status = 404, body = contracts::Problem),
        (status = 409, body = contracts::Problem)
    )
)]
pub(crate) async fn register_revision(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path((_pid, did)): Path<(String, String)>,
    Query(opts): Query<RegistrationOptions>,
    Json(req): Json<RegisterDocumentRequest>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(scope.role, &trace)?;
    let document = parse_document(&did, &trace)?;
    let response = state
        .app
        .register_revision(
            &auth,
            scope.project,
            document,
            req,
            opts.parse,
            Some(trace.0.clone()),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((StatusCode::CREATED, Json(response)))
}

#[utoipa::path(
    get,
    path = "/api/v1/documents/{did}/revisions",
    params(("did" = uuid::Uuid, Path, description = "Document ID")),
    responses(
        (status = 200, body = RevisionListResponse),
        (status = 404, body = contracts::Problem)
    )
)]
pub(crate) async fn list_document_revisions(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(did): Path<String>,
) -> Result<Json<RevisionListResponse>, ApiError> {
    let document = parse_document(&did, &trace)?;
    let response = state
        .app
        .list_document_revisions(&auth, document)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/documents/{did}/revisions/{rid}/content",
    params(
        ("did" = uuid::Uuid, Path, description = "Document ID"),
        ("rid" = uuid::Uuid, Path, description = "Revision ID")
    ),
    responses((status = 200, description = "Original bytes with the stored media type", content(
        (inline(crate::openapi::Binary) = "application/pdf"),
        (inline(crate::openapi::Binary) = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        (inline(crate::openapi::Binary) = "application/vnd.ms-excel.sheet.macroEnabled.12"),
        (inline(crate::openapi::Binary) = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        (inline(crate::openapi::Binary) = "application/vnd.openxmlformats-officedocument.presentationml.presentation")
    )), (status = 400, body = contracts::Problem), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn revision_content(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path((did, rid)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let document = parse_document(&did, &trace)?;
    let revision: RevisionId = rid
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::ValidationSchema, &trace))?;
    let (bytes, mime_type) = state
        .app
        .document_revision_content(&auth, document, revision)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, mime_type),
            (
                axum::http::header::CACHE_CONTROL,
                "private, no-store".to_string(),
            ),
        ],
        bytes,
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/documents:browser-import",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = BrowserImportRequest,
    responses((status = 200, body = BrowserImportResponse),
              (status = 400, body = contracts::Problem), (status = 403, body = contracts::Problem))
)]
pub(crate) async fn browser_import(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Json(request): Json<BrowserImportRequest>,
) -> Result<Json<BrowserImportResponse>, ApiError> {
    require_write(scope.role, &trace)?;
    let mut clients = std::collections::HashSet::new();
    if request.items.is_empty()
        || request.items.len() > 5
        || request
            .items
            .iter()
            .any(|row| !clients.insert(row.client_id))
    {
        return Err(ApiError::new(ErrorCode::ValidationSchema, &trace)
            .detail("取込は 1〜5 件で行い、client_id を重複させないでください"));
    }
    let mut editions = std::collections::HashSet::new();
    if request.items.iter().any(|row| {
        row.target_document_id
            .is_some_and(|document| !editions.insert(document))
    }) {
        return Err(ApiError::new(ErrorCode::ValidationSchema, &trace)
            .detail("同じ文書を一回の取込で二度改版することはできません"));
    }
    let mut items = Vec::with_capacity(request.items.len());
    for row in request.items {
        let activity = Some(trace.0.clone());
        // Independent results intentionally use the same immutable uploads,
        // per-original receipts and parse jobs as individual registration.
        let accepted = if let Some(target) = row.target_document_id {
            state
                .app
                .register_revision(
                    &auth,
                    scope.project,
                    target,
                    row.registration,
                    true,
                    activity,
                )
                .await
                .map(|result| (target, Some(result.revision.id), result.job_id))
        } else {
            state
                .app
                .register_document(&auth, scope.project, row.registration, true, activity)
                .await
                .map(|result| {
                    (
                        result.document.id,
                        result.document.current_revision.map(|rev| rev.id),
                        result.job_id,
                    )
                })
        };
        let mut item = BrowserImportResult {
            client_id: row.client_id,
            document_id: None,
            revision_id: None,
            job_id: None,
            error: None,
        };
        match accepted {
            Ok((document_id, revision_id, job_id)) => {
                item.document_id = Some(document_id);
                item.revision_id = revision_id;
                item.job_id = job_id;
            }
            Err(cause) => {
                let code = cause.code();
                let error = if code.status() >= 500 {
                    tracing::warn!(trace_id = %trace.0, client_id = %row.client_id, ?code,
                        "browser intake row could not be processed");
                    ApiError::new(code, &trace)
                } else {
                    ApiError::from_app(cause, &trace)
                };
                item.error = Some(error.into_problem());
            }
        }
        items.push(item);
    }
    Ok(Json(BrowserImportResponse { items }))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/documents/{did}/revisions/{rid_activate}",
    params(
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("did" = uuid::Uuid, Path, description = "Document ID"),
        ("rid_activate" = String, Path, description = "Revision ID + ':activate'")
    ),
    request_body = Option<ActivateRevisionRequest>,
    responses(
        (status = 200, body = RevisionListResponse),
        (status = 409, body = contracts::Problem),
        (status = 403, body = contracts::Problem),
        (status = 404, body = contracts::Problem)
    )
)]
pub(crate) async fn activate_revision(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path((_pid, did, rid_activate)): Path<(String, String, String)>,
    request: Option<Json<ActivateRevisionRequest>>,
) -> Result<Json<RevisionListResponse>, ApiError> {
    require_write(scope.role, &trace)?;
    let document = parse_document(&did, &trace)?;
    let raw = rid_activate
        .strip_suffix(":activate")
        .unwrap_or(&rid_activate);
    let revision: RevisionId = raw
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::ValidationSchema, &trace))?;
    let response = state
        .app
        .activate_document_revision(
            &auth,
            scope.project,
            document,
            revision,
            request.map(|Json(request)| request),
            Some(trace.0.clone()),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

/// Rebind an explicitly identified deleted source to a verified current document.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/documents:rebind-import-source",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = contracts::RebindImportSourceRequest,
    responses(
        (status = 204, description = "Rebound and audited"),
        (status = 400, body = contracts::Problem),
        (status = 403, body = contracts::Problem),
        (status = 404, body = contracts::Problem),
        (status = 409, body = contracts::Problem)
    )
)]
pub(crate) async fn rebind_import_source(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Json(req): Json<contracts::RebindImportSourceRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .app
        .rebind_import_source(&auth, scope.project, req, Some(trace.0.clone()))
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/documents:bulk-import",
    params(("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = BulkImportRequest,
    responses(
        (status = 202, body = BulkImportResponse),
        (status = 400, body = contracts::Problem),
        (status = 403, body = contracts::Problem)
    )
)]
pub(crate) async fn bulk_import(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Json(req): Json<BulkImportRequest>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(scope.role, &trace)?;
    let response = state
        .app
        .enqueue_bulk_import(&auth, scope.project, req, Some(trace.0.clone()))
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((StatusCode::ACCEPTED, Json(response)))
}

#[utoipa::path(
    post,
    path = "/api/v1/projects/{pid}/documents",
    params(("parse" = Option<bool>, Query, description = "Queue parsing in the registration transaction"),("pid" = uuid::Uuid, Path, description = "Project ID")),
    request_body = RegisterDocumentRequest,
    responses(
        (status = 201, body = contracts::RegisterDocumentResponse),
        (status = 400, body = contracts::Problem),
        (status = 409, body = contracts::Problem)
    )
)]
pub(crate) async fn register(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Query(opts): Query<RegistrationOptions>,
    Json(req): Json<RegisterDocumentRequest>,
) -> Result<impl IntoResponse, ApiError> {
    require_write(scope.role, &trace)?;
    let response = state
        .app
        .register_document(&auth, scope.project, req, opts.parse, Some(trace.0.clone()))
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((StatusCode::CREATED, Json(response)))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/documents",
    params(
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("doc_type" = Option<String>, Query, description = "Document type"),
        ("business_domain" = Option<String>, Query, description = "Business domain"),
        ("status" = Option<String>, Query, description = "Parse status"),
        ("q" = Option<String>, Query, description = "Title filter"),
        ("limit" = Option<i64>, Query, description = "Page size, max 100"),
        ("cursor" = Option<String>, Query, description = "Opaque cursor")
    ),
    responses((status = 200, body = DocumentListResponse))
)]
pub(crate) async fn list(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Query(query): Query<DocumentListQuery>,
) -> Result<Json<DocumentListResponse>, ApiError> {
    let response = state
        .app
        .list_documents(&auth, scope.project, query)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/documents/{did}",
    params(("did" = uuid::Uuid, Path, description = "Document ID")),
    responses((status = 200, body = DocumentDetail), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn detail(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(did): Path<String>,
) -> Result<Json<DocumentDetail>, ApiError> {
    let document = parse_document(&did, &trace)?;
    let response = state
        .app
        .document_detail(&auth, document)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/documents/{did}/content",
    params(("did" = uuid::Uuid, Path, description = "Document ID")),
    responses((status = 200, description = "Original bytes with the stored media type", content(
        (inline(crate::openapi::Binary) = "application/pdf"),
        (inline(crate::openapi::Binary) = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        (inline(crate::openapi::Binary) = "application/vnd.ms-excel.sheet.macroEnabled.12"),
        (inline(crate::openapi::Binary) = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        (inline(crate::openapi::Binary) = "application/vnd.openxmlformats-officedocument.presentationml.presentation")
    )), (status = 400, body = contracts::Problem), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn content(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(did): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let document = parse_document(&did, &trace)?;
    let (bytes, mime_type) = state
        .app
        .document_content(&auth, document)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, mime_type),
            (
                axum::http::header::CACHE_CONTROL,
                "private, no-store".to_string(),
            ),
        ],
        bytes,
    ))
}

#[utoipa::path(
    delete,
    path = "/api/v1/documents/{did}",
    params(("did" = uuid::Uuid, Path, description = "Document ID")),
    responses((status = 204), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn delete_document(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(did): Path<String>,
) -> Result<StatusCode, ApiError> {
    let document = parse_document(&did, &trace)?;
    state
        .app
        .delete_document(&auth, document, Some(trace.0.clone()))
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/v1/documents/{did}/tree",
    params(
        ("did" = uuid::Uuid, Path, description = "Document ID"),
        ("revision_id" = Option<uuid::Uuid>, Query, description = "Revision ID"),
        ("parent" = Option<String>, Query, description = "Parent node ID or ROOT"),
        ("limit" = Option<i64>, Query, description = "Page size"),
        ("cursor" = Option<String>, Query, description = "Opaque cursor")
    ),
    responses((status = 200, body = TreeResponse), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn tree(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(did): Path<String>,
    Query(query): Query<TreeQuery>,
) -> Result<Json<TreeResponse>, ApiError> {
    let document = parse_document(&did, &trace)?;
    let response = state
        .app
        .document_tree(&auth, document, query)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/documents/{did}/chunks",
    params(
        ("did" = uuid::Uuid, Path, description = "Document ID"),
        ("revision_id" = Option<uuid::Uuid>, Query, description = "Revision ID"),
        ("node_id" = Option<uuid::Uuid>, Query, description = "Document-tree node and its descendants within this revision"),
        ("limit" = Option<i64>, Query, description = "Page size"),
        ("cursor" = Option<String>, Query, description = "Opaque cursor")
    ),
    responses((status = 200, body = DocumentChunkListResponse), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn chunks(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path(did): Path<String>,
    Query(query): Query<DocumentChunkQuery>,
) -> Result<Json<DocumentChunkListResponse>, ApiError> {
    let document = parse_document(&did, &trace)?;
    let response = state
        .app
        .document_chunks(&auth, document, query)
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[utoipa::path(
    post,
    path = "/api/v1/documents/{did}/revisions/{rid}:parse",
    params(
        ("did" = uuid::Uuid, Path, description = "Document ID"),
        ("rid" = uuid::Uuid, Path, description = "Revision ID"),
        ("Idempotency-Key" = Option<String>, Header, description = "Idempotency key")
    ),
    responses((status = 202, body = contracts::ParseAcceptedResponse), (status = 409, body = contracts::Problem), (status = 404, body = contracts::Problem))
)]
pub(crate) async fn parse(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Path((did, rid_parse)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let document = parse_document(&did, &trace)?;
    let rid = rid_parse
        .strip_suffix(":parse")
        .ok_or_else(|| ApiError::new(ErrorCode::ValidationSchema, &trace))?;
    let revision: RevisionId = rid
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::NotFoundDocument, &trace))?;
    let idempotency_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let response = state
        .app
        .enqueue_parse(
            &auth,
            document,
            revision,
            idempotency_key,
            Some(trace.0.clone()),
        )
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok((StatusCode::ACCEPTED, Json(response)))
}

#[utoipa::path(
    get,
    path = "/api/v1/projects/{pid}/audit-logs",
    params(
        ("pid" = uuid::Uuid, Path, description = "Project ID"),
        ("limit" = Option<i64>, Query, description = "Page size, max 200")
    ),
    responses((status = 200, body = AuditListResponse), (status = 403, body = contracts::Problem))
)]
pub(crate) async fn audit_logs(
    State(state): State<ApiState>,
    scope: ProjectScope,
    Extension(trace): Extension<TraceId>,
    Extension(auth): Extension<Authenticated>,
    Query(query): Query<AuditQuery>,
) -> Result<Json<AuditListResponse>, ApiError> {
    let response = state
        .app
        .audit_logs(&auth, scope.project, query.limit.unwrap_or(50))
        .await
        .map_err(|e| ApiError::from_app(e, &trace))?;
    Ok(Json(response))
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct AuditQuery {
    limit: Option<i64>,
}

fn require_write(role: domain::Role, trace: &TraceId) -> Result<(), ApiError> {
    if Permission::DocumentIngest.writable_by(role) {
        Ok(())
    } else {
        Err(ApiError::new(ErrorCode::ForbiddenProjectScope, trace)
            .detail("document:write がありません"))
    }
}

fn parse_document(raw: &str, trace: &TraceId) -> Result<DocumentId, ApiError> {
    raw.parse()
        .map_err(|_| ApiError::new(ErrorCode::NotFoundDocument, trace))
}
