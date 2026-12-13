//! Small legacy drops are frozen inline. For hash-declared imports, the API
//! pins an immutable manifest; a worker verifies and freezes ALL originals
//! before the first registration. Frozen batches never reopen the inbox.
use super::*;
use contracts::{BulkManifestEntry, JobErrorItem};
use std::path::{Component, Path, PathBuf};
use store::job::bulk::ImportResult;

const MANIFEST_LIMIT: u64 = 16 * 1024 * 1024;
const ROW_LIMIT: usize = 100_000;

fn invalid(message: &str) -> AppError {
    AppError::Validation(message.into())
}

fn digest(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(engine_rag::sha256(bytes))
}

const INLINE_FILES: usize = 16;
const INLINE_BYTES: u64 = 16 * 1024 * 1024;

fn expected_digest(value: &str) -> Result<String, AppError> {
    let hex = value.strip_prefix("sha256:").unwrap_or(value);
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("sha256 は 64 桁の 16 進数で指定してください"));
    }
    let mut bytes = [0u8; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let offset = index * 2;
        *byte = u8::from_str_radix(&hex[offset..offset + 2], 16)
            .map_err(|_| invalid("sha256 が不正です"))?;
    }
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn relative(key: &str) -> Result<&Path, AppError> {
    let path = Path::new(key);
    if key.is_empty()
        || key.contains(['\\', ':'])
        || key.split('/').any(|p| matches!(p, "" | "." | ".."))
        || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(invalid("取込元には相対パスを指定してください"));
    }
    Ok(path)
}

// The inbox is provisioned by an operator, not written by Web uploads.
// Check every existing component, including the project directory itself.
async fn approved_path(root: &Path, key: &Path) -> Result<PathBuf, AppError> {
    let mut path = root.to_path_buf();
    for part in key {
        path.push(part);
        match tokio::fs::symlink_metadata(&path).await {
            Ok(meta) if meta.is_symlink() => return Err(invalid("リンクは取込元に指定できません")),
            Ok(_) => (),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(root.join(key))
}

async fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>, AppError> {
    use tokio::io::AsyncReadExt;
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|_| invalid("取込元を読み込めません"))?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > limit {
        return Err(invalid("空ファイルまたはサイズ上限外です"));
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 != meta.len() {
        return Err(invalid("取込中にファイルが更新されました"));
    }
    Ok(bytes)
}

/// Compare normalized entries and their actual content, not just file names.
/// Exact duplicates retain the existing SKIP/FAIL semantics. REINDEX must never
/// schedule two independent attempts for the same source in a single batch.
fn validate_source_rows(rows: &[Value], mode: BulkImportMode) -> Result<(), AppError> {
    let mut sources = std::collections::HashMap::new();
    for row in rows {
        let Some(source) = row["entry"]["source_id"].as_str() else {
            continue;
        };
        let first: &Value = sources.entry(source).or_insert(row);
        if first["line"] != row["line"]
            && (mode == BulkImportMode::Reindex
                || first["entry"] != row["entry"]
                || first["hash"] != row["hash"])
        {
            return Err(invalid(&format!(
                "同じ source_id の明細が競合しています（{} 行目と {} 行目）。1 回の取込では 1 版だけを指定してください",
                first["line"], row["line"]
            )));
        }
    }
    Ok(())
}

impl App {
    pub async fn rebind_import_source(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        req: contracts::RebindImportSourceRequest,
        trace: Option<String>,
    ) -> Result<(), AppError> {
        let db = self.store();
        let mut tx = db.begin_scoped(project).await?;
        if !db.lock_rebind_owner(&mut tx, auth.user_id.0).await? {
            return Err(AppError::Forbidden(
                "再紐付けはオーナーのみ実行できます".into(),
            ));
        }
        let source = &req.source_id;
        let prior = req.expected_deleted_document_id.0;
        let target = req.replacement_document_id.0;
        if source.trim().is_empty()
            || source.len() > 512
            || source.contains('\0')
            || prior == target
        {
            return Err(invalid("取込元・削除済み文書・再登録先を確認してください"));
        }
        db.lock_import_key(&mut tx, project.0, &format!("source:{source}"))
            .await?;
        if !db.lock_document(&mut tx, target).await? {
            return Err(Self::not_found_document());
        }
        check_revision_base(
            db.current_revision_of(&mut tx, target).await?,
            db.pending_revision_of(&mut tx, target).await?,
            Some(req.expected_current_revision_id),
            None,
        )?;
        let revision = db
            .find_revision(&mut tx, req.expected_current_revision_id.0)
            .await?
            .ok_or_else(Self::not_found_document)?;
        if revision.document_id != target
            || revision.status != "CURRENT"
            || revision.parsed_at.is_none()
        {
            return Err(invalid("再登録先には解析済みの現行版が必要です"));
        }
        self.verified_revision_bytes(&revision).await?;
        if !db
            .rebind_deleted_source(&mut tx, source, prior, target)
            .await?
        {
            return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
        }
        db.append_audit(
            &mut tx,
            &store::AuditDraft {
                project_id: Some(project.0),
                actor_type: "USER".into(),
                actor_id: auth.user_id.to_string(),
                action: "document.import_source.rebind".into(),
                target_type: Some("document".into()),
                target_id: Some(target.to_string()),
                input_digest: Some(revision.content_hash),
                result: "SUCCESS".into(),
                trace_id: trace,
                detail: json!({"source_id":source, "deleted_document_id":prior,
                "replacement_document_id":target, "current_revision_id":revision.id}),
            },
        )
        .await?;
        store::commit(tx).await?;
        Ok(())
    }

    pub async fn enqueue_bulk_import(
        &self,
        auth: &Authenticated,
        project: ProjectId,
        req: BulkImportRequest,
        trace: Option<String>,
    ) -> Result<BulkImportResponse, AppError> {
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_write() {
            return Err(AppError::Forbidden("document:write がありません".into()));
        }
        let manifest = relative(&req.manifest_url)?;
        let prefix = format!("imports/{project}/");
        if !req.manifest_url.starts_with(&prefix) {
            return Err(invalid("このプロジェクトの取込領域を指定してください"));
        }
        let root = self.data_dir().canonicalize()?;
        let path = approved_path(&root, manifest).await?;
        let bytes = bounded_read(&path, MANIFEST_LIMIT).await?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| invalid("manifest は UTF-8 で保存してください"))?;
        let parent = manifest
            .parent()
            .ok_or_else(|| invalid("取込先が不正です"))?;
        let mut rows = Vec::new();
        let mut detached = None;
        let mut remaining = INLINE_BYTES;
        // The inline payload budget is 16 MiB. Keep it in memory until all
        // source identities have passed preflight, before writing any objects.
        let mut staged = Vec::new();
        let mut inline_files = 0;
        for (i, raw) in text
            .lines()
            .enumerate()
            .filter(|(_, s)| !s.trim().is_empty())
        {
            if rows.len() >= ROW_LIMIT {
                return Err(invalid("一括取込の件数が上限を超えています"));
            }
            let line = i + 1;
            let Ok(mut entry) = serde_json::from_str::<BulkManifestEntry>(raw) else {
                rows.push(json!({"line":line,"error":"マニフェストの書式が不正です"}));
                continue;
            };
            // Scope violations reject the whole request before job creation.
            let key = parent.join(relative(&entry.path)?);

            let source = entry
                .source_id
                .take()
                .unwrap_or_else(|| key.to_string_lossy().into_owned());
            if source.trim().is_empty() || source.len() > 512 || source.contains('\0') {
                return Err(invalid("source_id が不正です"));
            }
            entry.source_id = Some(source);
            let pinned = entry.sha256.is_some();
            if *detached.get_or_insert(pinned) != pinned {
                return Err(invalid("sha256 は全行で指定してください"));
            }
            if let Some(checksum) = entry.sha256.take() {
                let hash = expected_digest(&checksum)?;
                rows.push(json!({"line":line,"path":entry.path,"entry":entry,"hash":hash}));
                continue;
            }
            inline_files += 1;
            if inline_files > INLINE_FILES {
                return Err(invalid(
                    "16 件を超える場合は全行に sha256 を指定してください",
                ));
            }
            let path = approved_path(&root, &key).await?;
            if tokio::fs::metadata(&path)
                .await
                .is_ok_and(|m| m.len() > remaining)
            {
                return Err(invalid(
                    "合計 16 MiB を超える場合は全行に sha256 を指定してください",
                ));
            }
            let content = match bounded_read(&path, remaining).await {
                Ok(content) => content,
                Err(AppError::Validation(reason)) => {
                    rows.push(json!({"line":line,"path":entry.path,"entry":entry,"error":reason}));
                    continue;
                }
                Err(error) => return Err(error),
            };
            remaining -= content.len() as u64;
            let hash = digest(&content);
            let object = format!("raw/{project}/bulk/{hash}");
            staged.push((object, content));
            rows.push(json!({"line":line,"path":entry.path,"entry":entry,"hash":hash}));
        }
        let estimated_files = rows.len() as i64;
        if rows.is_empty() {
            return Err(invalid("取込対象がありません"));
        }
        validate_source_rows(&rows, req.mode)?;
        for (object, content) in staged {
            self.put_object(&object, &content).await?;
        }
        let snapshot = serde_json::to_vec(&json!({
            "project_id":project, "manifest":req.manifest_url, "manifest_hash":digest(&bytes),
            "mode":req.mode, "on_duplicate":req.on_duplicate, "rows":rows
        }))
        .map_err(|_| invalid("取込内容を確定できません"))?;
        let batch = digest(&snapshot);
        let input = if detached == Some(true) {
            let preflight_key = format!("raw/{project}/bulk/{batch}.preflight.json");
            self.put_object(&preflight_key, &snapshot).await?;
            json!({"project_id":project,"preflight_key":preflight_key,"estimated_files":estimated_files})
        } else {
            self.put_object(&format!("raw/{project}/bulk/{batch}.json"), &snapshot)
                .await?;
            json!({"project_id":project,"batch":batch,"estimated_files":estimated_files})
        };
        let key = format!("bulk:{batch}:{}", req.retry_id.unwrap_or_else(Uuid::nil));
        // Recheck membership after potentially long staging.
        let role = self
            .role_in(auth.user_id, project)
            .await?
            .ok_or(AppError::NotFound(ErrorCode::NotFoundDocument))?;
        if !Permission::DocumentIngest.access_for(role).can_write() {
            return Err(AppError::Forbidden("document:write がありません".into()));
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let queued = self
            .store()
            .enqueue_job(
                &mut tx,
                &store::NewJob {
                    project_id: project.0,
                    kind: "BULK_IMPORT".into(),
                    idempotency_key: key,
                    input,
                },
            )
            .await?;
        if queued.created {
            self.store().append_audit(&mut tx,&store::AuditDraft{
                project_id:Some(project.0),actor_type:"USER".into(),actor_id:auth.user_id.to_string(),
                action:"document.bulk_import".into(),target_type:Some("job".into()),target_id:Some(queued.job.id.to_string()),
                input_digest:Some(engine_rag::sha256(&snapshot)),result:"QUEUED".into(),
                detail:json!({"batch":batch,"estimated_files":estimated_files,"mode":req.mode,"on_duplicate":req.on_duplicate}),
                trace_id:trace,
            }).await?;
        }
        store::commit(tx).await?;
        Ok(BulkImportResponse {
            job_id: JobId(queued.job.id),
            status: JobStatus::parse(&queued.job.status).unwrap_or(JobStatus::Queued),
            estimated_files,
            links: JobLinks {
                events: format!("/api/v1/jobs/{}/events", queued.job.id),
            },
        })
    }

    pub async fn process_bulk_import(&self, job: &store::JobRow) -> Result<(), AppError> {
        let project = ProjectId(job.project_id);
        let preflight = job.input["preflight_key"].as_str();
        let prefix = format!("raw/{project}/bulk/");
        let batch = match (job.input["batch"].as_str(), preflight) {
            (Some(hash), None) => hash,
            (None, Some(path)) => path
                .strip_prefix(&prefix)
                .and_then(|s| s.strip_suffix(".preflight.json"))
                .ok_or_else(|| invalid("一括取込の受付情報が不正です"))?,
            _ => return Err(invalid("旧形式の取込は新規登録してください")),
        };
        if job.kind != "BULK_IMPORT"
            || batch.len() != 43
            || !batch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(invalid("一括取込の識別子が不正です"));
        }
        let frozen = format!("raw/{project}/bulk/{batch}.json");
        let bytes = self.read_object(preflight.unwrap_or(&frozen)).await?;
        if digest(&bytes) != batch {
            return Err(invalid("一括取込の内容が一致しません"));
        }
        let snapshot: Value =
            serde_json::from_slice(&bytes).map_err(|_| invalid("取込対象を復元できません"))?;
        if snapshot["project_id"] != json!(project) {
            return Err(invalid("取込先が一致しません"));
        }
        let mode = serde_json::from_value(snapshot["mode"].clone())
            .map_err(|_| invalid("mode が不正です"))?;
        let duplicate = serde_json::from_value(snapshot["on_duplicate"].clone())
            .map_err(|_| invalid("on_duplicate が不正です"))?;
        let rows = snapshot["rows"]
            .as_array()
            .ok_or_else(|| invalid("取込明細がありません"))?;
        // Also protect queued manifests admitted by an older server before an upgrade.
        validate_source_rows(rows, mode)?;
        if preflight.is_some() {
            let manifest = snapshot["manifest"]
                .as_str()
                .ok_or_else(|| invalid("マニフェストがありません"))?;
            if !manifest.starts_with(&format!("imports/{project}/")) {
                return Err(invalid("このプロジェクトの取込領域を指定してください"));
            }
            let parent = relative(manifest)?
                .parent()
                .ok_or_else(|| invalid("取込先が不正です"))?;
            self.freeze_drop(job, parent, rows).await?;
            self.put_object(&frozen, &bytes).await?;
            let mut tx = self.store().begin_scoped(project).await?;
            if self.store().lock_job_claim(&mut tx, job.claim()).await? {
                return Err(invalid("受付を取り消しました"));
            }
            // One durable boundary: either backup must wait for the inbox, or
            // every referenced raw object has already been verified and saved.
            self.store()
                .pin_import_batch(&mut tx, job.claim(), batch)
                .await?;
            self.store()
                .update_progress(
                    &mut tx,
                    job.claim(),
                    &json!({"phase":"FROZEN","files_done":0,"files_total":rows.len()}),
                    "progress",
                )
                .await?;
            store::commit(tx).await?;
        }
        let mut cursor = self.load_checkpoint(project,job.claim()).await?.map(|(_,v)|v)
            .unwrap_or_else(|| json!({"phase":"BULK","files_done":0,"files_total":rows.len(),"files_failed":0,"skipped_duplicate":0}));
        let done = cursor["files_done"].as_u64().unwrap_or(0) as usize;
        for (index, row) in rows.iter().enumerate().skip(done) {
            if self.job_cancel_requested(project, job.claim()).await? {
                break;
            }
            let line = row["line"]
                .as_i64()
                .ok_or_else(|| invalid("明細番号がありません"))? as i32;
            let prepared = self.prepare_line(project, row, mode).await;
            let mut tx = self.store().begin_scoped(project).await?;
            if self.store().lock_job_claim(&mut tx, job.claim()).await? {
                break;
            }
            let outcome = match prepared {
                Ok(item) => {
                    self.register_line(&mut tx, job, line, item, mode, duplicate)
                        .await
                }
                Err(err) => Err(err),
            };
            let result = match outcome {
                Ok(result) => result,
                Err(
                    err @ (AppError::Validation(_) | AppError::Conflict(_) | AppError::NotFound(_)),
                ) => {
                    // Never commit provisional domain rows after a rejected line.
                    drop(tx);
                    tx = self.store().begin_scoped(project).await?;
                    if self.store().lock_job_claim(&mut tx, job.claim()).await? {
                        break;
                    }
                    ImportResult {
                        status: "FAILED",
                        document: None,
                        revision: None,
                        child: None,
                        error: Some(
                            json!({"path":row["path"],"code":err.code().as_str(),"message":format!("line {line}: {err}")}),
                        ),
                    }
                }
                Err(err) => return Err(err),
            };
            cursor["line"] = json!(line);
            cursor["files_done"] = json!(index + 1);
            for (field, status) in [("files_failed", "FAILED"), ("skipped_duplicate", "SKIPPED")] {
                if result.status == status {
                    cursor[field] = json!(cursor[field].as_u64().unwrap_or(0) + 1);
                }
            }
            self.store()
                .record_import_line(&mut tx, job.id, line, &result)
                .await?;
            self.store()
                .put_checkpoint(&mut tx, job.claim(), line, &cursor)
                .await?;
            self.store()
                .update_progress(&mut tx, job.claim(), &cursor, "progress")
                .await?;
            store::commit(tx).await?;
            if let Ok(ms) = std::env::var("BULK_LINE_DELAY_MS")
                .unwrap_or_default()
                .parse::<u64>()
            {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
        }
        let mut tx = self.store().begin_scoped(project).await?;
        let cancelled = self.store().lock_job_claim(&mut tx, job.claim()).await?;
        let errors = self
            .store()
            .import_errors(&mut tx, job.id)
            .await?
            .into_iter()
            .map(|e| {
                serde_json::from_value::<JobErrorItem>(e)
                    .map_err(|_| invalid("取込結果の形式が不正です"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let status = if cancelled {
            JobStatus::Cancelled
        } else if errors.is_empty() {
            JobStatus::Succeeded
        } else if errors.len() == rows.len() {
            JobStatus::Failed
        } else {
            JobStatus::SucceededWithErrors
        };
        cursor["phase"] = json!(match status {
            JobStatus::Cancelled => "CANCELLED",
            JobStatus::Failed => "FAILED",
            _ => "DONE",
        });
        self.finish_claim_in(&mut tx, job.claim(), status, errors, cursor)
            .await?;
        store::commit(tx).await?;
        Ok(())
    }

    async fn freeze_drop(
        &self,
        job: &store::JobRow,
        parent: &Path,
        rows: &[Value],
    ) -> Result<(), AppError> {
        let project = ProjectId(job.project_id);
        let root = self.data_dir().canonicalize()?;
        for (n, row) in rows.iter().enumerate() {
            if n % 32 == 0 {
                self.mark_job_progress(
                    project,
                    job.claim(),
                    "PINNING",
                    n as i64,
                    rows.len() as i64,
                    0,
                )
                .await?;
            }
            if self.job_cancel_requested(project, job.claim()).await? {
                return Err(invalid("受付を取り消しました"));
            }
            if row.get("error").is_some() {
                continue;
            }
            let path = row["path"]
                .as_str()
                .ok_or_else(|| invalid("取込元がありません"))?;
            let file = approved_path(&root, &parent.join(relative(path)?)).await?;
            let content = bounded_read(&file, MAX_UPLOAD_BYTES)
                .await
                .map_err(|_| invalid(&format!("line {}: 原本を読み込めません", row["line"])))?;
            let hash = digest(&content);
            if row["hash"].as_str() != Some(hash.as_str()) {
                return Err(invalid(&format!(
                    "line {}: 原本が指定した sha256 と一致しません",
                    row["line"]
                )));
            }
            self.put_object(&format!("raw/{project}/bulk/{hash}"), &content)
                .await?;
        }
        Ok(())
    }

    async fn prepare_line(
        &self,
        project: ProjectId,
        row: &Value,
        mode: BulkImportMode,
    ) -> Result<Prepared, AppError> {
        if let Some(reason) = row["error"].as_str() {
            return Err(invalid(reason));
        }
        let entry: BulkManifestEntry =
            serde_json::from_value(row["entry"].clone()).map_err(|_| invalid("明細が不正です"))?;
        let hash = row["hash"]
            .as_str()
            .ok_or_else(|| invalid("原本のダイジェストがありません"))?;
        let key = format!("raw/{project}/bulk/{hash}");
        let content = bounded_read(&self.object_path(&key)?, MAX_UPLOAD_BYTES).await?;
        if digest(&content) != hash {
            return Err(invalid("原本と受付時のダイジェストが一致しません"));
        }
        let mime = mime_for_filename(&entry.path)?;
        let valid = if mime == PDF_MIME {
            content.starts_with(b"%PDF-")
        } else {
            content.starts_with(b"PK\x03\x04") || content.starts_with(b"PK\x05\x06")
        };
        if !valid {
            return Err(invalid("拡張子とファイルの内容が一致しません"));
        }
        if mode == BulkImportMode::Incremental
            && entry
                .source_revision
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            return Err(invalid("増分取込には source_revision が必要です"));
        }
        Ok(Prepared {
            entry,
            mime,
            key,
            hash: engine_rag::sha256(&content),
            size: content.len() as i64,
        })
    }

    async fn register_line(
        &self,
        tx: &mut store::Tx<'_>,
        job: &store::JobRow,
        line: i32,
        item: Prepared,
        mode: BulkImportMode,
        duplicate: BulkDuplicate,
    ) -> Result<ImportResult, AppError> {
        let project = job.project_id;
        let db = self.store();
        let source = item
            .entry
            .source_id
            .as_deref()
            .ok_or_else(|| invalid("source_id がありません"))?;
        // Serialize across batches, even if two drops introduce the same source at once.
        db.lock_import_key(tx, project, &format!("source:{source}"))
            .await?;
        db.lock_import_key(
            tx,
            project,
            &format!("hash:{}", URL_SAFE_NO_PAD.encode(&item.hash)),
        )
        .await?;
        let existing = db.source_document(tx, source).await?;
        if let Some(doc) = existing {
            if !db.lock_document(tx, doc).await? {
                return Err(invalid("取込元に紐付く文書は削除済みです。オーナーが再登録先を確認し、再紐付けしてから再投入してください"));
            }
        }
        let label = item
            .entry
            .source_revision
            .as_deref()
            .filter(|s| !s.trim().is_empty());
        if let Some(label) = label {
            if label.len() > 1024 || label.contains('\0') {
                return Err(invalid(
                    "source_revision は 1024 バイト以内で指定してください",
                ));
            }
            if db
                .source_revision_conflicts(tx, existing, Some(source), label, &item.hash)
                .await?
            {
                return Err(invalid("同じ source_revision の原本が異なります"));
            }
        }
        let known = db.find_revision_by_hash(tx, &item.hash).await?;
        let (document, revision) = if let Some((doc, rev)) = known {
            if existing.is_some_and(|id| id != doc) || duplicate == BulkDuplicate::Fail {
                return Err(AppError::Conflict(ErrorCode::ConflictAlreadyImported));
            }
            if let Some(label) = label {
                db.record_revision_alias(tx, doc, source, label, &item.hash)
                    .await?;
            }
            if mode != BulkImportMode::Reindex {
                return Ok(ImportResult {
                    status: "SKIPPED",
                    document: Some(doc),
                    revision: Some(rev),
                    child: None,
                    error: None,
                });
            }
            if existing.is_none() && !db.lock_document(tx, doc).await? {
                return Err(Self::not_found_document());
            }
            (doc, rev)
        } else {
            if mode == BulkImportMode::Reindex {
                return Err(invalid("再索引対象の版がありません"));
            }
            let expected = item.entry.expected_current_revision_id;
            let expected_pending = item.entry.expected_pending_revision_id;
            let doc = match existing {
                Some(id) => {
                    let doc = db
                        .find_document(tx, id)
                        .await?
                        .ok_or_else(Self::not_found_document)?;
                    let pending = db.pending_revision_of(tx, id).await?;
                    // An unguarded feed can advance an idle, unchanged source.
                    // It cannot discard a pending edition or overtake a publication
                    // (or an owner rebind) made after this batch was accepted.
                    if expected.is_some() || expected_pending.is_some() || pending.is_some() {
                        check_revision_base(
                            doc.current_revision_id,
                            pending,
                            expected,
                            expected_pending,
                        )?;
                    } else if doc.updated_at > job.created_at {
                        return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
                    }
                    if pending.is_some() {
                        db.supersede_pending_revision(tx, id).await?;
                    }
                    id
                }
                None => {
                    if expected.is_some() || expected_pending.is_some() {
                        return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
                    }
                    let id = Uuid::new_v4();
                    let title = item
                        .entry
                        .title
                        .as_deref()
                        .filter(|t| !t.trim().is_empty())
                        .or_else(|| {
                            Path::new(&item.entry.path)
                                .file_stem()
                                .and_then(|s| s.to_str())
                        })
                        .ok_or_else(|| invalid("文書名がありません"))?;
                    db.insert_document(
                        tx,
                        &store::NewDocument {
                            id,
                            project_id: project,
                            doc_type: item.entry.doc_type.as_str().to_owned(),
                            title: engine_rag::normalize_nfc(title.trim()),
                            business_domain: item.entry.business_domain,
                            acl_groups: item.entry.acl_groups,
                        },
                    )
                    .await?;
                    db.bind_import_source(tx, source, id).await?;
                    id
                }
            };
            let rev = Uuid::new_v4();
            db.insert_revision(
                tx,
                &store::NewRevision {
                    id: rev,
                    document_id: doc,
                    source_revision: item.entry.source_revision,
                    content_hash: item.hash.clone(),
                    object_key: item.key,
                    file_size: item.size,
                    mime_type: item.mime,
                    acquired_at: Utc::now(),
                },
            )
            .await?;
            if existing.is_none() {
                db.set_current_revision(tx, doc, rev).await?;
            }
            (doc, rev)
        };
        let row = db
            .find_revision(tx, revision)
            .await?
            .ok_or_else(Self::not_found_document)?;
        if row.document_id != document || !matches!(row.status.as_str(), "CURRENT" | "PENDING") {
            return Err(AppError::Conflict(ErrorCode::ConflictRevisionSuperseded));
        }
        let (parser, version) = parser_for_mime(&row.mime_type);
        let run = db.insert_parse_run(tx, revision, parser, version).await?;
        let child=db.enqueue_job(tx,&store::NewJob{
            project_id:project, kind:"DOCUMENT_PARSE".into(),idempotency_key:format!("bulk:{}:{line}:parse",job.id),
            input:json!({"project_id":project,"document_id":document,"revision_id":revision,"parse_run_id":run,
                "object_key":row.object_key,"mime_type":row.mime_type,"file_size":row.file_size,
                "parent_job":job.id,"line":line}),
        }).await?;
        if !child.created {
            return Err(AppError::Conflict(ErrorCode::ConflictIdempotencyKey));
        }
        db.append_audit(tx,&store::AuditDraft{
            project_id:Some(project),actor_type:"SYSTEM".into(),actor_id:"fumishiru-worker".into(),
            action:"document.bulk_import.registered".into(),target_type:Some("document".into()),
            target_id:Some(document.to_string()),input_digest:Some(item.hash),result:"QUEUED".into(),
            detail:json!({"batch_job_id":job.id,"source_id":source,"line":line,"job_id":child.job.id,"revision_id":revision,
                "expected_current_revision_id":item.entry.expected_current_revision_id,
                "expected_pending_revision_id":item.entry.expected_pending_revision_id}),
            trace_id:None,
        }).await?;
        Ok(ImportResult {
            status: "QUEUED",
            document: Some(document),
            revision: Some(revision),
            child: Some(child.job.id),
            error: None,
        })
    }
}

struct Prepared {
    entry: BulkManifestEntry,
    key: String,
    mime: String,
    size: i64,
    hash: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_editions_are_rejected_before_staging_but_exact_repeats_are_safe() {
        let row = json!({"line":2,"entry":{"source_id":"M1","source_revision":"r2"},"hash":"h2"});
        let mut repeat = row.clone();
        repeat["line"] = json!(9);
        let same = [row.clone(), repeat.clone()];
        assert!(validate_source_rows(&same, BulkImportMode::Incremental).is_ok());
        assert!(validate_source_rows(&same, BulkImportMode::Reindex).is_err());
        repeat["hash"] = json!("h3");
        let err =
            validate_source_rows(&[row.clone(), repeat.clone()], BulkImportMode::Full).unwrap_err();
        assert!(err.detail().contains("2 行目と 9 行目"));
        repeat["hash"] = json!("h2");
        repeat["entry"]["source_revision"] = json!("r3");
        assert!(validate_source_rows(&[row, repeat], BulkImportMode::Incremental).is_err());
    }

    #[test]
    fn detached_digest_matches_immutable_storage_keys() {
        let body = b"Fumishiru manual";
        let expected = engine_rag::sha256_hex(body);
        assert_eq!(expected_digest(&expected).unwrap(), digest(body));
        assert_eq!(
            expected_digest(&format!("sha256:{}", expected.to_uppercase())).unwrap(),
            digest(body)
        );
        assert!(expected_digest("not-a-digest").is_err());
    }
}
