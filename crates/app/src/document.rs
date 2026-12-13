use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use contracts::{
    ActivateRevisionRequest, BulkDuplicate, BulkImportMode, BulkImportRequest, BulkImportResponse,
    DocType, DocumentDetail, DocumentListQuery, DocumentListResponse, DocumentSummary, ErrorCode,
    JobLinks, JobStatus, NextLinks, ParseAcceptedResponse, PendingRevisionPolicy,
    RegisterDocumentRequest, RegisterDocumentResponse, RegisterRevisionResponse,
    RevisionListResponse, RevisionSummary,
};
use domain::{DocumentId, JobId, Permission, ProjectId, RevisionId};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::Authenticated;
use crate::error::AppError;
use crate::{App, MAX_UPLOAD_BYTES};

pub const PDF_MIME: &str = "application/pdf";
pub const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
pub const XLSM_MIME: &str = "application/vnd.ms-excel.sheet.macroEnabled.12";
pub const DOCX_MIME: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
pub const PPTX_MIME: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation";

/// Validate only under the document lock, after checking durable replay receipts.
/// An omitted pending ID means "there was no pending revision", never "discard any".
fn check_revision_base(
    current: Option<Uuid>,
    pending: Option<Uuid>,
    expected_current: Option<RevisionId>,
    expected_pending: Option<RevisionId>,
) -> Result<(), AppError> {
    if current.is_none()
        || expected_current.map(|id| id.0) != current
        || expected_pending.map(|id| id.0) != pending
    {
        return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
    }
    Ok(())
}

pub fn is_supported_mime(mime: &str) -> bool {
    mime.eq_ignore_ascii_case(PDF_MIME)
        || mime.eq_ignore_ascii_case(XLSX_MIME)
        || mime.eq_ignore_ascii_case(XLSM_MIME)
        || mime.eq_ignore_ascii_case(DOCX_MIME)
        || mime.eq_ignore_ascii_case(PPTX_MIME)
}

impl App {
    pub fn new_object_key(&self, project: ProjectId, filename: &str) -> String {
        let safe: String = filename
            .chars()
            .map(|c| {
                if c.is_alphanumeric()
                    || matches!(c, '-' | '_' | '.' | ' ' | '（' | '）' | '(' | ')')
                {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let safe = safe.trim().trim_matches('.').to_string();
        let safe = if safe.is_empty() {
            "document.pdf".to_string()
        } else {
            safe
        };
        format!("raw/{project}/{}/{safe}", Uuid::new_v4())
    }

    pub async fn put_object(&self, object_key: &str, bytes: &[u8]) -> Result<(), AppError> {
        let path = self.object_path(object_key)?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Write to a sibling, then link without replacement. Readers can never
        // register a partially written file, and retry cannot change a revision.
        let tmp = path.with_file_name(format!(".upload-{}", Uuid::new_v4()));
        let result = async {
            use tokio::io::AsyncWriteExt;
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .await?;
            file.write_all(bytes).await?;
            file.sync_all().await?;
            drop(file);
            match tokio::fs::hard_link(&tmp, &path).await {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if tokio::fs::read(&path).await? == bytes {
                        Ok(())
                    } else {
                        Err(AppError::Conflict(ErrorCode::ConflictAlreadyImported))
                    }
                }
                Err(e) => Err(e.into()),
            }
        }
        .await;
        let _ = tokio::fs::remove_file(tmp).await;
        result
    }

    pub async fn read_object(&self, object_key: &str) -> Result<Vec<u8>, AppError> {
        let path = self.object_path(object_key)?;
        Ok(tokio::fs::read(path).await?)
    }

    pub(crate) async fn verified_revision_bytes(
        &self,
        revision: &store::RevisionRow,
    ) -> Result<Vec<u8>, AppError> {
        let bytes = self.read_object(&revision.object_key).await?;
        if bytes.len() as i64 != revision.file_size
            || engine_rag::sha256(&bytes) != revision.content_hash
        {
            return Err(AppError::Validation(
                "原本と登録時のハッシュが一致しません".into(),
            ));
        }
        Ok(bytes)
    }

    pub async fn verified_parse_object(
        &self,
        target: &crate::ParseTarget,
    ) -> Result<Vec<u8>, AppError> {
        let mut tx = self.store().begin_scoped(target.project_id).await?;
        let revision = self
            .store()
            .find_revision(&mut tx, target.revision_id.0)
            .await?
            .ok_or_else(Self::not_found_document)?;
        store::commit(tx).await?;
        if revision.document_id != target.document_id.0 || revision.object_key != target.object_key
        {
            return Err(AppError::Validation("解析対象の版が一致しません".into()));
        }
        self.verified_revision_bytes(&revision).await
    }

    pub fn object_path(&self, object_key: &str) -> Result<std::path::PathBuf, AppError> {
        if object_key.contains("..") || object_key.starts_with('/') {
            return Err(AppError::Validation("object_key が不正です".into()));
        }
        Ok(self.data_dir().join(object_key))
    }

    // The signed upload key identifies a single registration attempt. Concurrent
    // retries wait here, before creating any document, revision or parse rows.
    async fn receipt_for_registration(
        &self,
        tx: &mut store::Tx<'_>,
        project: ProjectId,
        upload_key: &str,
        digest: &[u8],
    ) -> Result<Option<Value>, AppError> {
        self.store()
            .lock_import_key(tx, project.0, &format!("receipt:{upload_key}"))
            .await?;
        match self.store().registration_receipt(tx, upload_key).await? {
            Some((saved, response)) if saved == digest => Ok(Some(response)),
            Some(_) => Err(AppError::Conflict(ErrorCode::ConflictIdempotencyKey)),
            None => Ok(None),
        }
    }

    pub async fn register_document(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        req: RegisterDocumentRequest,
        parse: bool,
        trace: Option<String>,
    ) -> Result<RegisterDocumentResponse, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or_else(Self::not_found_document)?;
        if !Permission::DocumentIngest.access_for(role).can_write() {
            return Err(AppError::Forbidden("document:write がありません".into()));
        }
        if req.expected_current_revision_id.is_some() || req.expected_pending_revision_id.is_some()
        {
            return Err(AppError::Validation(
                "新規登録に改版条件は指定できません".into(),
            ));
        }
        if req.title.trim().is_empty() || req.title.chars().count() > 500 {
            return Err(AppError::Validation("title は 1〜500 文字です".into()));
        }
        let mime_type = req
            .mime_type
            .clone()
            .unwrap_or_else(|| "application/pdf".to_string());
        if !is_supported_mime(&mime_type) {
            return Err(AppError::Validation(
                "登録できるのは PDF / XLSX / DOCX / PPTX です".into(),
            ));
        }
        let prefix = format!("raw/{project}/");
        if !req.object_key.starts_with(&prefix) || req.object_key.contains("..") {
            return Err(AppError::Validation(
                "object_key がこのプロジェクトの範囲外です".into(),
            ));
        }

        let path = self.object_path(&req.object_key)?;
        let meta = tokio::fs::metadata(&path).await.map_err(|_| {
            AppError::Validation("アップロード済みのオブジェクトがありません".into())
        })?;
        if meta.len() == 0 {
            return Err(AppError::Validation("空のファイルは登録できません".into()));
        }
        if meta.len() > MAX_UPLOAD_BYTES {
            return Err(AppError::Validation(
                "ファイルサイズが上限を超えています".into(),
            ));
        }
        let bytes = tokio::fs::read(&path).await?;
        let content_hash = engine_rag::sha256(&bytes);
        if mime_type.eq_ignore_ascii_case(PDF_MIME) {
            if !bytes.starts_with(b"%PDF-") {
                return Err(AppError::Validation("PDF のシグネチャがありません".into()));
            }
        } else if !bytes.starts_with(b"PK\x03\x04") && !bytes.starts_with(b"PK\x05\x06") {
            return Err(AppError::Validation(
                "XLSX の ZIP シグネチャがありません".into(),
            ));
        }

        let document_id = DocumentId::new();
        let revision_id = RevisionId::new();
        let now = Utc::now();

        let mut tx = self.store().begin_scoped(project).await?;
        let request_digest = engine_rag::sha256(
            json!([auth.user_id, None::<DocumentId>, req])
                .to_string()
                .as_bytes(),
        );
        if parse {
            if let Some(cached) = self
                .receipt_for_registration(&mut tx, project, &req.object_key, &request_digest)
                .await?
            {
                return serde_json::from_value(cached)
                    .map_err(|_| AppError::Conflict(ErrorCode::ConflictIdempotencyKey));
            }
        }
        // Match bulk ingestion's ordering: project/hash before document.
        self.store()
            .lock_import_key(
                &mut tx,
                project.0,
                &format!("hash:{}", URL_SAFE_NO_PAD.encode(&content_hash)),
            )
            .await?;
        if let Some((existing_document, _)) = self
            .store()
            .find_revision_by_hash(&mut tx, &content_hash)
            .await?
        {
            let _ = existing_document;
            return Err(AppError::Conflict(ErrorCode::ConflictAlreadyImported));
        }

        let doc = self
            .store()
            .insert_document(
                &mut tx,
                &store::NewDocument {
                    id: document_id.0,
                    project_id: project.0,
                    doc_type: req.doc_type.as_str().to_string(),
                    title: engine_rag::normalize_nfc(req.title.trim()),
                    business_domain: req.business_domain.clone(),
                    acl_groups: req.acl_groups.clone(),
                },
            )
            .await?;

        self.store()
            .insert_revision(
                &mut tx,
                &store::NewRevision {
                    id: revision_id.0,
                    document_id: document_id.0,
                    source_revision: req.source_revision.clone(),
                    content_hash: content_hash.clone(),
                    object_key: req.object_key.clone(),
                    file_size: meta.len() as i64,
                    mime_type: mime_type.clone(),
                    acquired_at: now,
                },
            )
            .await?;
        self.store()
            .set_current_revision(&mut tx, document_id.0, revision_id.0)
            .await?;

        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "document.register".into(),
                    target_type: Some("document".into()),
                    target_id: Some(document_id.to_string()),
                    input_digest: Some(content_hash.clone()),
                    result: "SUCCESS".into(),
                    detail: json!({
                        "title": doc.title,
                        "object_key": req.object_key,
                        "size_bytes": meta.len(),
                        "mime_type": mime_type.clone(),
                        "doc_type": req.doc_type.as_str(),
                        "source_revision": req.source_revision,
                    }),
                    trace_id: trace.clone(),
                },
            )
            .await?;
        let job_id = if parse {
            Some(
                self.enqueue_parse_in(
                    &mut tx,
                    auth,
                    project,
                    (document_id, revision_id),
                    None,
                    trace,
                )
                .await?
                .job_id,
            )
        } else {
            None
        };

        let detail = DocumentDetail {
            id: document_id,
            project_id: project,
            doc_type: req.doc_type,
            title: doc.title,
            business_domain: doc.business_domain,
            acl_groups: doc.acl_groups,
            current_revision: Some(RevisionSummary {
                id: revision_id,
                source_revision: req.source_revision,
                content_hash: engine_rag::hash_to_sha256(&content_hash),
                status: "CURRENT".into(),
                acquired_at: now,
                parsed_at: None,
                file_size: meta.len() as i64,
                mime_type,
                page_count: 0,
                chunk_count: 0,
                parse_status: "NOT_PARSED".into(),
                coverage: None,
            }),
            created_at: doc.created_at,
            updated_at: doc.updated_at,
        };

        let response = RegisterDocumentResponse {
            job_id,
            next: NextLinks {
                parse: format!("/api/v1/documents/{document_id}/revisions/{revision_id}:parse"),
            },
            document: detail,
        };
        if let Some(job) = job_id {
            self.store()
                .save_registration_receipt(
                    &mut tx,
                    &req.object_key,
                    &request_digest,
                    document_id.0,
                    job.0,
                    json!(response),
                )
                .await?;
        }
        store::commit(tx).await?;
        Ok(response)
    }

    fn revision_summary(row: &store::RevisionRow) -> RevisionSummary {
        RevisionSummary {
            id: RevisionId(row.id),
            source_revision: row.source_revision.clone(),
            content_hash: engine_rag::hash_to_sha256(&row.content_hash),
            status: row.status.clone(),
            acquired_at: row.acquired_at,
            parsed_at: row.parsed_at,
            file_size: row.file_size,
            mime_type: row.mime_type.clone(),
            page_count: row.page_count,
            chunk_count: row.chunk_count,
            parse_status: row.parse_status.clone(),
            coverage: row.coverage.clone(),
        }
    }

    pub async fn register_revision(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        document_id: DocumentId,
        req: RegisterDocumentRequest,
        parse: bool,
        trace: Option<String>,
    ) -> Result<RegisterRevisionResponse, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_write() {
            return Err(AppError::Forbidden("document:write がありません".into()));
        }
        let mime_type = req
            .mime_type
            .clone()
            .unwrap_or_else(|| PDF_MIME.to_string());
        if !is_supported_mime(&mime_type) {
            return Err(AppError::Validation(
                "登録できるのは PDF / XLSX / DOCX / PPTX です".into(),
            ));
        }
        let prefix = format!("raw/{project}/");
        if !req.object_key.starts_with(&prefix) || req.object_key.contains("..") {
            return Err(AppError::Validation(
                "object_key がこのプロジェクトの範囲外です".into(),
            ));
        }
        let path = self.object_path(&req.object_key)?;
        let meta = tokio::fs::metadata(&path).await.map_err(|_| {
            AppError::Validation("アップロード済みのオブジェクトがありません".into())
        })?;
        if meta.len() == 0 {
            return Err(AppError::Validation("空のファイルは登録できません".into()));
        }
        if meta.len() > MAX_UPLOAD_BYTES {
            return Err(AppError::Validation(
                "ファイルサイズが上限を超えています".into(),
            ));
        }
        let bytes = tokio::fs::read(&path).await?;
        let content_hash = engine_rag::sha256(&bytes);
        if mime_type.eq_ignore_ascii_case(PDF_MIME) {
            if !bytes.starts_with(b"%PDF-") {
                return Err(AppError::Validation("PDF のシグネチャがありません".into()));
            }
        } else if !bytes.starts_with(b"PK\x03\x04") && !bytes.starts_with(b"PK\x05\x06") {
            return Err(AppError::Validation(
                "XLSX の ZIP シグネチャがありません".into(),
            ));
        }

        let revision_id = RevisionId::new();
        let now = Utc::now();
        let mut tx = self.store().begin_scoped(project).await?;
        let request_digest = engine_rag::sha256(
            json!([auth.user_id, Some(document_id), req])
                .to_string()
                .as_bytes(),
        );
        if parse {
            if let Some(cached) = self
                .receipt_for_registration(&mut tx, project, &req.object_key, &request_digest)
                .await?
            {
                return serde_json::from_value(cached)
                    .map_err(|_| AppError::Conflict(ErrorCode::ConflictIdempotencyKey));
            }
        }
        // Match bulk ingestion's ordering: project/hash before document.
        self.store()
            .lock_import_key(
                &mut tx,
                project.0,
                &format!("hash:{}", URL_SAFE_NO_PAD.encode(&content_hash)),
            )
            .await?;
        if !self.store().lock_document(&mut tx, document_id.0).await? {
            return Err(Self::not_found_document());
        }
        let doc = self
            .store()
            .find_document(&mut tx, document_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if doc.project_id != project.0 {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        let pending = self
            .store()
            .pending_revision_of(&mut tx, document_id.0)
            .await?;
        check_revision_base(
            doc.current_revision_id,
            pending,
            req.expected_current_revision_id,
            req.expected_pending_revision_id,
        )?;
        if let Some(label) = req
            .source_revision
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            if self
                .store()
                .source_revision_conflicts(&mut tx, Some(document_id.0), None, label, &content_hash)
                .await?
            {
                return Err(AppError::Validation(
                    "同じ source_revision の原本が異なります".into(),
                ));
            }
        }
        if let Some((existing_document, existing_revision)) = self
            .store()
            .find_revision_by_hash(&mut tx, &content_hash)
            .await?
        {
            let mut old = self
                .store()
                .find_revision(&mut tx, existing_revision)
                .await?
                .ok_or_else(Self::not_found_document)?;
            if existing_document != document_id.0
                || old.status != "SUPERSEDED"
                || old.parsed_at.is_some()
                || !old.mime_type.eq_ignore_ascii_case(&mime_type)
            {
                return Err(AppError::Conflict(ErrorCode::ConflictAlreadyImported));
            }
            // This is a retry of an immutable version, not a new source label or object.
            self.verified_revision_bytes(&old).await?;
            self.store()
                .supersede_pending_revision(&mut tx, document_id.0)
                .await?;
            if !self
                .store()
                .reopen_unparsed_revision(&mut tx, document_id.0, existing_revision)
                .await?
            {
                return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
            }
            self.store().append_audit(&mut tx, &store::AuditDraft {
                project_id: Some(project.0), actor_type: "USER".into(),
                actor_id: auth.user_id.to_string(), action: "document.revision.reopen".into(),
                target_type: Some("document".into()), target_id: Some(document_id.to_string()),
                input_digest: Some(content_hash), result: "SUCCESS".into(),
                detail: json!({"revision_id":existing_revision, "source_revision":old.source_revision,
                    "base_revision_id":doc.current_revision_id, "replaced_pending_revision_id":pending}),
                trace_id: trace.clone(),
            }).await?;
            let job_id = if parse {
                Some(
                    self.enqueue_parse_in(
                        &mut tx,
                        auth,
                        project,
                        (document_id, RevisionId(existing_revision)),
                        None,
                        trace,
                    )
                    .await?
                    .job_id,
                )
            } else {
                None
            };
            old.status = "PENDING".into();
            old.parse_status = "NOT_PARSED".into();
            let response = RegisterRevisionResponse {
                job_id,
                revision: Self::revision_summary(&old),
                next: NextLinks {
                    parse: format!(
                        "/api/v1/documents/{document_id}/revisions/{existing_revision}:parse"
                    ),
                },
            };
            if let Some(job) = job_id {
                self.store()
                    .save_registration_receipt(
                        &mut tx,
                        &req.object_key,
                        &request_digest,
                        document_id.0,
                        job.0,
                        json!(response),
                    )
                    .await?;
            }
            store::commit(tx).await?;
            return Ok(response);
        }
        self.store()
            .supersede_pending_revision(&mut tx, document_id.0)
            .await?;
        self.store()
            .insert_revision(
                &mut tx,
                &store::NewRevision {
                    id: revision_id.0,
                    document_id: document_id.0,
                    source_revision: req.source_revision.clone(),
                    content_hash: content_hash.clone(),
                    object_key: req.object_key.clone(),
                    file_size: meta.len() as i64,
                    mime_type: mime_type.clone(),
                    acquired_at: now,
                },
            )
            .await?;
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "document.revision.register".into(),
                    target_type: Some("document".into()),
                    target_id: Some(document_id.to_string()),
                    input_digest: Some(content_hash.clone()),
                    result: "SUCCESS".into(),
                    detail: json!({
                        "revision_id": revision_id.to_string(),
                        "base_revision_id": doc.current_revision_id,
                        "replaced_pending_revision_id": pending,
                        "source_revision": req.source_revision,
                        "object_key": req.object_key,
                        "mime_type": mime_type,
                    }),
                    trace_id: trace.clone(),
                },
            )
            .await?;
        let job_id = if parse {
            Some(
                self.enqueue_parse_in(
                    &mut tx,
                    auth,
                    project,
                    (document_id, revision_id),
                    None,
                    trace,
                )
                .await?
                .job_id,
            )
        } else {
            None
        };

        let response = RegisterRevisionResponse {
            job_id,
            revision: RevisionSummary {
                id: revision_id,
                source_revision: req.source_revision,
                content_hash: engine_rag::hash_to_sha256(&content_hash),
                status: "PENDING".into(),
                acquired_at: now,
                parsed_at: None,
                file_size: meta.len() as i64,
                mime_type,
                page_count: 0,
                chunk_count: 0,
                parse_status: "NOT_PARSED".into(),
                coverage: None,
            },
            next: NextLinks {
                parse: format!("/api/v1/documents/{document_id}/revisions/{revision_id}:parse"),
            },
        };
        if let Some(job) = job_id {
            self.store()
                .save_registration_receipt(
                    &mut tx,
                    &req.object_key,
                    &request_digest,
                    document_id.0,
                    job.0,
                    json!(response),
                )
                .await?;
        }
        store::commit(tx).await?;
        Ok(response)
    }

    pub async fn list_document_revisions(
        &self,
        auth: &Authenticated,
        document_id: DocumentId,
    ) -> Result<RevisionListResponse, AppError> {
        let project = self
            .project_for(auth.user_id, "document", document_id.0)
            .await?;
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let doc = self
            .store()
            .find_document(&mut tx, document_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if doc.project_id != project.0 {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        let rows = self.store().list_revisions(&mut tx, document_id.0).await?;
        store::commit(tx).await?;
        Ok(RevisionListResponse {
            items: rows.iter().map(Self::revision_summary).collect(),
        })
    }

    pub async fn document_revision_content(
        &self,
        auth: &Authenticated,
        document_id: DocumentId,
        revision_id: RevisionId,
    ) -> Result<(Vec<u8>, String), AppError> {
        let project = self
            .project_for(auth.user_id, "document", document_id.0)
            .await?;
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let revision = self
            .store()
            .find_revision(&mut tx, revision_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        store::commit(tx).await?;
        if revision.document_id != document_id.0 {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        let bytes = self.verified_revision_bytes(&revision).await?;
        Ok((bytes, revision.mime_type))
    }

    pub async fn activate_document_revision(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        document_id: DocumentId,
        revision_id: RevisionId,
        request: Option<ActivateRevisionRequest>,
        trace: Option<String>,
    ) -> Result<RevisionListResponse, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_write() {
            return Err(AppError::Forbidden("document:write がありません".into()));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        self.store()
            .lock_index_publication(&mut tx, project.0)
            .await?;
        if !self.store().lock_document(&mut tx, document_id.0).await? {
            return Err(Self::not_found_document());
        }
        let doc = self
            .store()
            .find_document(&mut tx, document_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if doc.project_id != project.0 {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        let revision = self
            .store()
            .find_revision(&mut tx, revision_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if revision.document_id != document_id.0 {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        if revision.parsed_at.is_none() || revision.status == "PENDING" {
            return Err(AppError::Validation("未解析の版は有効化できません".into()));
        }
        let previous = doc.current_revision_id;
        let pending = self
            .store()
            .pending_revision_of(&mut tx, document_id.0)
            .await?;
        let preserve_pending = if let Some(request) = &request {
            check_revision_base(
                previous,
                pending,
                Some(request.expected_current_revision_id),
                request.expected_pending_revision_id,
            )?;
            request.pending_policy != PendingRevisionPolicy::Discard
        } else {
            true
        };
        if previous == Some(revision_id.0) {
            let rows = self.store().list_revisions(&mut tx, document_id.0).await?;
            store::commit(tx).await?;
            return Ok(RevisionListResponse {
                items: rows.iter().map(Self::revision_summary).collect(),
            });
        }
        self.verified_revision_bytes(&revision).await?;
        self.store()
            .switch_revision(&mut tx, document_id.0, revision_id.0, preserve_pending)
            .await?;
        let (model, _, model_rev) = self
            .store()
            .active_embedding_model(&mut tx, project.0)
            .await?;
        self.fill_missing_embeddings(&mut tx, project, model, &model_rev)
            .await?;
        if let Some(previous) = previous {
            if previous != revision_id.0 {
                self.store()
                    .supersede_document_revision(
                        &mut tx,
                        project.0,
                        document_id.0,
                        previous,
                        revision_id.0,
                    )
                    .await?;
            }
        }
        let drafts = self
            .store()
            .document_node_drafts(&mut tx, revision_id.0)
            .await?;
        if !drafts.is_empty() {
            self.store()
                .sync_document_nodes(&mut tx, project.0, document_id.0, revision_id.0, &drafts)
                .await?;
        }
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "document.revision.activate".into(),
                    target_type: Some("document".into()),
                    target_id: Some(document_id.to_string()),
                    input_digest: None,
                    result: "SUCCESS".into(),
                    detail: json!({
                        "from": previous.map(|id| id.to_string()),
                        "to": revision_id.to_string(),
                        "pending_preserved": preserve_pending,
                        "pending_revision_id": pending,
                    }),
                    trace_id: trace,
                },
            )
            .await?;
        let rows = self.store().list_revisions(&mut tx, document_id.0).await?;
        store::commit(tx).await?;
        Ok(RevisionListResponse {
            items: rows.iter().map(Self::revision_summary).collect(),
        })
    }

    pub async fn list_documents(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        query: DocumentListQuery,
    ) -> Result<DocumentListResponse, AppError> {
        let role = match self.role_in(auth.user_id, project).await? {
            Some(role) => role,
            None => return Err(AppError::NotFound(ErrorCode::NotFoundDocument)),
        };
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(AppError::Forbidden("document:read がありません".into()));
        }

        let limit = query.limit.unwrap_or(50).clamp(1, 100);
        let (cursor_created_at, cursor_id) = match &query.cursor {
            Some(cursor) => decode_cursor(cursor)?,
            None => (None, None),
        };
        let filter = store::DocumentFilter {
            doc_type: query.doc_type.map(|d| d.as_str().to_string()),
            business_domain: query.business_domain,
            parse_status: query.status,
            query: query.q,
            cursor_created_at,
            cursor_id,
        };

        let mut tx = self.store().begin_scoped(project).await?;
        let mut rows = self
            .store()
            .list_documents(&mut tx, &filter, limit + 1)
            .await?;
        store::commit(tx).await?;

        let has_more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        let next_cursor = if has_more {
            rows.last()
                .map(|row| encode_cursor(row.updated_at, row.id))
                .transpose()?
        } else {
            None
        };

        Ok(DocumentListResponse {
            items: rows
                .into_iter()
                .map(|r| DocumentSummary {
                    id: DocumentId(r.id),
                    title: r.title,
                    doc_type: parse_doc_type(&r.doc_type),
                    business_domain: r.business_domain,
                    current_revision_id: r.current_revision_id.map(RevisionId),
                    pending_revision_id: r.pending_revision_id.map(RevisionId),
                    pending_source_revision: r.pending_source_revision,
                    pending_parse_status: r.pending_parse_status,
                    sheet_count: 0,
                    page_count: r.page_count,
                    chunk_count: r.chunk_count,
                    parse_status: r.parse_status,
                    coverage: r.coverage,
                    updated_at: r.updated_at,
                })
                .collect(),
            next_cursor,
            has_more,
        })
    }

    pub async fn document_detail(
        &self,
        auth: &Authenticated,
        document_id: DocumentId,
    ) -> Result<DocumentDetail, AppError> {
        let project = self
            .project_for(auth.user_id, "document", document_id.0)
            .await?;
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }

        let mut tx = self.store().begin_retrieval_snapshot(project).await?;
        let doc = self
            .store()
            .find_document(&mut tx, document_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        let revision = self
            .store()
            .find_current_revision(&mut tx, document_id.0)
            .await?;
        store::commit(tx).await?;

        Ok(DocumentDetail {
            id: DocumentId(doc.id),
            project_id: ProjectId(doc.project_id),
            doc_type: parse_doc_type(&doc.doc_type),
            title: doc.title,
            business_domain: doc.business_domain,
            acl_groups: doc.acl_groups,
            current_revision: revision.map(|r| RevisionSummary {
                id: RevisionId(r.id),
                source_revision: r.source_revision,
                content_hash: engine_rag::hash_to_sha256(&r.content_hash),
                status: r.status,
                acquired_at: r.acquired_at,
                parsed_at: r.parsed_at,
                file_size: r.file_size,
                mime_type: r.mime_type,
                page_count: r.page_count,
                chunk_count: r.chunk_count,
                parse_status: r.parse_status,
                coverage: r.coverage,
            }),
            created_at: doc.created_at,
            updated_at: doc.updated_at,
        })
    }

    pub async fn document_content(
        &self,
        auth: &Authenticated,
        document_id: DocumentId,
    ) -> Result<(Vec<u8>, String), AppError> {
        let project = self
            .project_for(auth.user_id, "document", document_id.0)
            .await?;
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_read() {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let revision = self
            .store()
            .find_current_revision(&mut tx, document_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        store::commit(tx).await?;
        let bytes = self.verified_revision_bytes(&revision).await?;
        Ok((bytes, revision.mime_type))
    }

    pub async fn delete_document(
        &self,
        auth: &Authenticated,
        document_id: DocumentId,
        trace: Option<String>,
    ) -> Result<(), AppError> {
        let project = self
            .project_for(auth.user_id, "document", document_id.0)
            .await?;
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_write() {
            return Err(AppError::Forbidden("document:write がありません".into()));
        }

        let mut tx = self.store().begin_scoped(project).await?;
        if !self.store().logical_delete(&mut tx, document_id.0).await? {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }
        self.store()
            .tombstone_document(&mut tx, project.0, document_id.0)
            .await?;
        self.store()
            .append_audit(
                &mut tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "document.delete".into(),
                    target_type: Some("document".into()),
                    target_id: Some(document_id.to_string()),
                    input_digest: None,
                    result: "SUCCESS".into(),
                    detail: json!({"mode": "logical"}),
                    trace_id: trace,
                },
            )
            .await?;
        store::commit(tx).await?;
        Ok(())
    }

    pub async fn enqueue_parse(
        &self,
        auth: &Authenticated,
        document_id: DocumentId,
        revision_id: RevisionId,
        idempotency_key: Option<String>,
        trace: Option<String>,
    ) -> Result<ParseAcceptedResponse, AppError> {
        let project = self
            .project_for(auth.user_id, "document", document_id.0)
            .await?;
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_write() {
            return Err(AppError::Forbidden("document:write がありません".into()));
        }

        if idempotency_key.as_deref().is_some_and(|k| {
            ["retry:", "bulk:", "index-build:", "graph-rebuild:"]
                .iter()
                .any(|p| k.starts_with(p))
        }) {
            return Err(AppError::Conflict(ErrorCode::ConflictIdempotencyKey));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let response = self
            .enqueue_parse_in(
                &mut tx,
                auth,
                project,
                (document_id, revision_id),
                idempotency_key,
                trace,
            )
            .await?;
        store::commit(tx).await?;
        Ok(response)
    }

    pub(crate) async fn enqueue_parse_in(
        &self,
        tx: &mut store::Tx<'_>,
        auth: &Authenticated,
        project: ProjectId,
        (document_id, revision_id): (DocumentId, RevisionId),
        idempotency_key: Option<String>,
        trace: Option<String>,
    ) -> Result<ParseAcceptedResponse, AppError> {
        if !self.store().lock_document(tx, document_id.0).await? {
            return Err(Self::not_found_document());
        }
        let doc = self
            .store()
            .find_document(tx, document_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        let revision = self
            .store()
            .find_revision(tx, revision_id.0)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if revision.document_id != document_id.0 {
            return Err(AppError::NotFound(ErrorCode::NotFoundDocument));
        }

        if !matches!(revision.status.as_str(), "CURRENT" | "PENDING") {
            return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
        }
        let epoch = self.store().parse_epoch(tx, revision_id.0).await?;
        let key = idempotency_key.unwrap_or_else(|| {
            if epoch == 0 {
                format!("parse:{}", revision_id.0)
            } else {
                format!("parse:{}:{epoch}", revision_id.0)
            }
        });
        if key.trim().is_empty() || key.len() > 256 {
            return Err(AppError::Validation(
                "Idempotency-Key は 1～256 バイトで指定してください".into(),
            ));
        }
        // Serialize the same key even across documents before creating any run.
        self.store()
            .lock_import_key(tx, project.0, &format!("parse:{key}"))
            .await?;
        let fingerprint = URL_SAFE_NO_PAD.encode(engine_rag::sha256(
            format!(
                "DOCUMENT_PARSE:{document_id}:{revision_id}:{epoch}:{}",
                URL_SAFE_NO_PAD.encode(&revision.content_hash)
            )
            .as_bytes(),
        ));

        if let Some(existing) = self
            .store()
            .find_job_by_idempotency(tx, project.0, &key)
            .await?
        {
            let same_target = existing.kind == "DOCUMENT_PARSE"
                && existing.input["document_id"] == json!(document_id)
                && existing.input["revision_id"] == json!(revision_id)
                && match existing.input.get("request_hash") {
                    Some(prior) => prior == &json!(fingerprint),
                    None => {
                        epoch == 0 && existing.input["object_key"] == json!(revision.object_key)
                    }
                };
            if !same_target {
                return Err(AppError::Conflict(ErrorCode::ConflictIdempotencyKey));
            }

            return Ok(ParseAcceptedResponse {
                job_id: domain::JobId(existing.id),
                status: JobStatus::parse(&existing.status).unwrap_or(JobStatus::Queued),
                mode: "FULL".into(),
            });
        }

        let parser = if revision.mime_type.eq_ignore_ascii_case(XLSX_MIME)
            || revision.mime_type.eq_ignore_ascii_case(XLSM_MIME)
        {
            "xlsx-native"
        } else if revision.mime_type.eq_ignore_ascii_case(DOCX_MIME) {
            "docx-native"
        } else if revision.mime_type.eq_ignore_ascii_case(PPTX_MIME) {
            "pptx-native"
        } else {
            "in-process-pdf"
        };
        let parse_run_id = self
            .store()
            .insert_parse_run(tx, revision_id.0, parser, "0.1.0")
            .await?;
        let input = json!({
            "project_id": project,
            "request_hash": fingerprint,
            "document_id": document_id,
            "revision_id": revision_id,
            "parse_run_id": parse_run_id,
            "object_key": revision.object_key,
            "mime_type": revision.mime_type,
            "file_size": revision.file_size,
        });
        let enqueued = self
            .store()
            .enqueue_job(
                tx,
                &store::NewJob {
                    project_id: project.0,
                    kind: "DOCUMENT_PARSE".into(),
                    idempotency_key: key,
                    input,
                },
            )
            .await?;

        if !enqueued.created {
            // Roll back the provisional run if a different producer won.
            return Err(AppError::Conflict(ErrorCode::ConflictIdempotencyKey));
        }
        self.store()
            .append_audit(
                tx,
                &store::AuditDraft {
                    project_id: Some(project.0),
                    actor_type: "USER".into(),
                    actor_id: auth.user_id.to_string(),
                    action: "document.parse".into(),
                    target_type: Some("document".into()),
                    target_id: Some(document_id.to_string()),
                    input_digest: Some(revision.content_hash),
                    result: "QUEUED".into(),
                    detail: json!({
                        "title": doc.title,
                        "revision_id": revision_id,
                        "parse_run_id": parse_run_id,
                        "job_id": enqueued.job.id,
                    }),
                    trace_id: trace,
                },
            )
            .await?;

        Ok(ParseAcceptedResponse {
            job_id: domain::JobId(enqueued.job.id),
            status: JobStatus::parse(&enqueued.job.status).unwrap_or(JobStatus::Queued),
            mode: "FULL".into(),
        })
    }
}

mod bulk;

fn mime_for_filename(filename: &str) -> Result<String, AppError> {
    let lower = filename.to_ascii_lowercase();
    let mime = if lower.ends_with(".pdf") {
        PDF_MIME
    } else if lower.ends_with(".xlsx") {
        XLSX_MIME
    } else if lower.ends_with(".xlsm") {
        XLSM_MIME
    } else if lower.ends_with(".docx") {
        DOCX_MIME
    } else if lower.ends_with(".pptx") {
        PPTX_MIME
    } else {
        return Err(AppError::Validation(
            "PDF / XLSX / DOCX / PPTX のみ取り込めます".into(),
        ));
    };
    Ok(mime.to_string())
}

fn parser_for_mime(mime: &str) -> (&'static str, &'static str) {
    if mime.eq_ignore_ascii_case(XLSX_MIME) || mime.eq_ignore_ascii_case(XLSM_MIME) {
        ("xlsx-native", "0.1.0")
    } else if mime.eq_ignore_ascii_case(DOCX_MIME) {
        ("docx-native", "0.1.0")
    } else if mime.eq_ignore_ascii_case(PPTX_MIME) {
        ("pptx-native", "0.1.0")
    } else {
        ("in-process-pdf", "0.1.0")
    }
}

pub(crate) fn parse_doc_type(value: &str) -> DocType {
    DocType::ALL
        .into_iter()
        .find(|d| d.as_str() == value)
        .unwrap_or(DocType::Other)
}

fn encode_cursor(created_at: DateTime<Utc>, id: Uuid) -> Result<String, AppError> {
    let raw = json!({"t": created_at.to_rfc3339(), "id": id.to_string()}).to_string();
    Ok(URL_SAFE_NO_PAD.encode(raw))
}

fn decode_cursor(cursor: &str) -> Result<(Option<DateTime<Utc>>, Option<Uuid>), AppError> {
    let raw = URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| AppError::Validation("cursor が不正です".into()))?;
    let value: Value = serde_json::from_slice(&raw)
        .map_err(|_| AppError::Validation("cursor が不正です".into()))?;
    let time = value
        .get("t")
        .and_then(Value::as_str)
        .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        .map(|v| v.with_timezone(&Utc))
        .ok_or_else(|| AppError::Validation("cursor が不正です".into()))?;
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<Uuid>().ok())
        .ok_or_else(|| AppError::Validation("cursor が不正です".into()))?;
    Ok((Some(time), Some(id)))
}

#[cfg(test)]
mod immutable_object_tests {
    use super::*;
    #[tokio::test]
    async fn identical_retry_is_safe_and_overwrite_is_refused() {
        let root = std::env::temp_dir().join(format!("fumishiru-immutable-{}", Uuid::new_v4()));
        let app = App::from_database_url("postgres://localhost/unused")
            .unwrap()
            .with_data_dir(&root);
        let key = "raw/fixture/doc.pdf";
        app.put_object(key, b"first").await.unwrap();
        app.put_object(key, b"first").await.unwrap();
        assert!(matches!(
            app.put_object(key, b"different").await,
            Err(AppError::Conflict(_))
        ));
        assert_eq!(app.read_object(key).await.unwrap(), b"first");
        let mut row = store::RevisionRow {
            id: Uuid::new_v4(),
            document_id: Uuid::new_v4(),
            source_revision: None,
            content_hash: engine_rag::sha256(b"first"),
            object_key: key.into(),
            file_size: 5,
            mime_type: PDF_MIME.into(),
            status: "CURRENT".into(),
            parser: None,
            parser_version: None,
            acquired_at: Utc::now(),
            parsed_at: None,
            page_count: 0,
            chunk_count: 0,
            parse_status: "NOT_PARSED".into(),
            coverage: None,
        };
        assert_eq!(app.verified_revision_bytes(&row).await.unwrap(), b"first");
        row.content_hash = engine_rag::sha256(b"other");
        assert!(matches!(
            app.verified_revision_bytes(&row).await,
            Err(AppError::Validation(_))
        ));
        tokio::fs::remove_dir_all(root).await.unwrap();
    }
}

#[cfg(test)]
mod revision_base_tests {
    use super::*;

    #[test]
    fn append_requires_both_observed_ids_and_never_blindly_replaces_pending() {
        let current = RevisionId::new();
        let pending = RevisionId::new();
        let other = RevisionId::new();
        assert!(check_revision_base(Some(current.0), None, Some(current), None).is_ok());
        assert!(check_revision_base(
            Some(current.0),
            Some(pending.0),
            Some(current),
            Some(pending)
        )
        .is_ok());
        for (current_seen, pending_seen) in [
            (None, None),
            (Some(current), None),
            (Some(other), Some(pending)),
            (Some(current), Some(other)),
        ] {
            assert!(matches!(
                check_revision_base(Some(current.0), Some(pending.0), current_seen, pending_seen),
                Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded))
            ));
        }
        assert!(check_revision_base(Some(pending.0), None, Some(current), None).is_err());
        assert!(check_revision_base(Some(current.0), None, None, None).is_err());
    }
}
