use crate::office::Control;
use crate::xlsx::{ingest::WorkbookReader, IngestError};
use app::{App, ParseTarget};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use uuid::Uuid;

const ID_NAMESPACE: Uuid = Uuid::from_u128(0x6f9619ff_8b86_d011_b42d_00c04fc964ff);

const WARNING_LIMIT: usize = 32;

#[derive(Default)]
struct Coverage {
    units_without_text: usize,
    uncached_formula_count: usize,
    skipped_hidden_sheets: usize,
    unmapped_ranges: usize,
    warnings: Vec<Value>,
}

impl Coverage {
    fn warn(&mut self, code: &str, locator: Value) {
        if self.warnings.len() < WARNING_LIMIT {
            self.warnings.push(json!({"code":code,"locator":locator}));
        }
    }

    fn no_text(&mut self, locator: Value) {
        self.units_without_text += 1;
        self.warn("TEXT_NOT_EXTRACTED", locator);
    }

    fn workbook(&mut self, warnings: &[String], hidden: &[String]) {
        for warning in warnings {
            if let Some((sheet, cell)) = warning
                .strip_suffix(": NO_CACHED_VALUE")
                .and_then(|s| s.rsplit_once('!'))
            {
                self.uncached_formula_count += 1;
                self.warn("NO_CACHED_VALUE", json!({"sheet":sheet,"cell":cell}));
            }
        }
        for sheet in hidden {
            self.skipped_hidden_sheets += 1;
            self.warn("HIDDEN_SHEET_EXCLUDED", json!({"sheet":sheet}));
        }
    }

    fn worksheet(&mut self, page: &crate::xlsx::ingest::XlsxPage) {
        if page.chunks.is_empty() {
            self.no_text(json!({"sheet":page.sheet}));
            return;
        }
        let covered = page
            .chunks
            .iter()
            .filter_map(|chunk| chunk.locator["region_id"].as_str())
            .collect::<std::collections::HashSet<_>>();
        for node in page.nodes.iter().filter(|node| node.node_type == "REGION") {
            if !node.locator["region_id"]
                .as_str()
                .is_some_and(|id| covered.contains(id))
            {
                self.unmapped_ranges += 1;
                self.warn(
                    "REGION_TEXT_NOT_EXTRACTED",
                    json!({
                        "sheet":page.sheet, "range": node.locator["range"],
                    }),
                );
            }
        }
    }

    fn receipt(self, units_total: i64) -> Value {
        let count = self.units_without_text
            + self.uncached_formula_count
            + self.skipped_hidden_sheets
            + self.unmapped_ranges;
        json!({
            "units_total": units_total,
            "units_without_text": self.units_without_text,
            "uncached_formula_count": self.uncached_formula_count,
            "skipped_hidden_sheets": self.skipped_hidden_sheets,
            "unmapped_ranges": self.unmapped_ranges,
            "warnings_total": count,
            "warnings_truncated": count > self.warnings.len(),
            "warnings": self.warnings,
            "needs_review": count > 0,
        })
    }
}

const EXTRACTION_FORMAT: &str = "fumishiru-extract-v3";

async fn begin(
    app: &App,
    target: &mut ParseTarget,
    manifest: &Value,
) -> Result<Option<(i32, i64)>, app::AppError> {
    let resume = app.begin_parse(target, manifest).await?;
    if let Some((page, chunks)) = resume {
        app.mark_job_progress(
            target.project_id,
            target.claim,
            "EXTRACT",
            i64::from(page),
            0,
            chunks,
        )
        .await?;
    } else {
        app.finish_parse_failure(
            target,
            "PARSE_PLAN_CHANGED",
            "前回と解析対象・解析設定が異なります。設定を確認し、先頭から再解析してください",
        )
        .await?;
    }
    Ok(resume)
}

pub(super) async fn parse(app: &App, job: &app::JobRow) -> Result<(), app::AppError> {
    let mut target = ParseTarget::from_job(job)?;
    let bytes = match app.verified_parse_object(&target).await {
        Ok(bytes) => bytes,
        Err(app::AppError::Validation(message)) => {
            return app
                .finish_parse_failure(&target, "SOURCE_MISMATCH", &message)
                .await
        }
        Err(error) => return Err(error),
    };
    let parser = if is_xlsx(&target) {
        "xlsx-native"
    } else if is_docx(&target) {
        "docx-native"
    } else if is_pptx(&target) {
        "pptx-native"
    } else {
        "in-process-pdf"
    };
    let manifest = json!({
        "revision":target.revision_id,
        "input_sha256":engine_rag::sha256_hex(&bytes),
        "parser":parser,
        "parser_version":env!("CARGO_PKG_VERSION"),
        "extraction_format":EXTRACTION_FORMAT,
        "tokenizer_version":engine_rag::TOKENIZER_VERSION
    });
    if is_xlsx(&target) {
        return process_xlsx(app, &mut target, bytes, manifest).await;
    }
    let Some((start_page, start_chunks)) = begin(app, &mut target, &manifest).await? else {
        return Ok(());
    };
    if is_docx(&target) {
        return process_docx(app, &target, bytes, start_page, start_chunks).await;
    }
    if is_pptx(&target) {
        return process_pptx(app, &target, bytes, start_page, start_chunks).await;
    }
    let control = extraction_budget();
    let _guard = CancelOnDrop(control.clone());
    let signal = control.clone();
    let Some(pages) = work(
        app,
        &target,
        &control,
        |_| "E-PDF-001",
        move || crate::pdf::extract_controlled(&bytes, &signal),
    )
    .await?
    else {
        return Ok(());
    };
    let page_count = pages.len() as i64;
    let mut coverage = Coverage::default();

    let mut chunks_done = start_chunks;
    for (index, text) in pages.into_iter().enumerate() {
        let page = (index + 1) as i32;
        if page <= start_page {
            if engine_rag::tokenize(&text).is_empty() {
                coverage.no_text(json!({"page":page}));
            }
            continue;
        }
        if app
            .job_cancel_requested(target.project_id, target.claim)
            .await?
        {
            let chunk_count = chunks_done;
            return app
                .finish_parse_cancelled(&target, (page - 1) as i64, chunk_count)
                .await;
        }
        let owner = target.clone();
        let Some((nodes, plans)) = work(
            app,
            &target,
            &control,
            |_| "E-PDF-001",
            move || {
                let nodes = page_nodes(&owner, page, &text);
                let plans =
                    engine_rag::chunk_page(owner.revision_id.0, page, &text, chunks_done as i32);
                if plans.iter().any(|plan| !text.contains(&plan.text)) {
                    return Err("本文と引用が一致しません");
                }
                Ok((nodes, plans))
            },
        )
        .await?
        else {
            return Ok(());
        };
        if plans.is_empty() {
            coverage.no_text(json!({"page":page}));
        }
        let mut chunks = Vec::with_capacity(plans.len());
        let mut evidence = Vec::with_capacity(plans.len());
        for plan in &plans {
            let locator = json!({
                "kind": "pdf",
                "page": plan.page,
                "page_end": plan.page_end,
                "char_range": plan.char_range,
                "bbox": null,
            });
            let chunk_id = plan.id;
            chunks.push(app::ChunkDraft {
                id: chunk_id,
                project_id: target.project_id.0,
                document_id: target.document_id.0,
                revision_id: target.revision_id.0,
                chunk_type: "TEXT".into(),
                ordinal: plan.ordinal,
                text: plan.text.clone(),
                tokenized: plan.tokenized.clone(),
                token_count: plan.token_count,
                char_count: plan.text.chars().count() as i32,
                content_hash: engine_rag::sha256(engine_rag::normalize_nfc(&plan.text).as_bytes()),
                locator: locator.clone(),
                node_path: vec!["DOCUMENT".into(), format!("SECTION:{page}")],
                metadata: json!({"page": page, "parser": "in-process-pdf", "tokenizer": "lindera-ipadic", "tokenizer_version": engine_rag::TOKENIZER_VERSION}),
                embedding: vec![],
            });
            evidence.push(app::EvidenceDraft {
                id: Uuid::new_v5(&ID_NAMESPACE, format!("evidence:{chunk_id}").as_bytes()),
                project_id: target.project_id.0,
                source_type: "PDF_PAGE_TEXT".into(),
                document_id: Some(target.document_id.0),
                revision_id: Some(target.revision_id.0),
                chunk_id: Some(chunk_id),
                locator,
                quote: engine_rag::normalize_nfc(&plan.text),
                quote_hash: engine_rag::quote_hash(&plan.text),
                resolution: "RESOLVED".into(),
                confidence: 1.0,
            });
        }
        chunks_done += plans.len() as i64;
        app.save_parse_page(
            &target,
            &app::ParsePage {
                page,
                nodes: &nodes,
                chunks: &chunks,
                evidence: &evidence,
                files_total: page_count,
                chunks_done,
            },
        )
        .await?;
        tracing::info!(job_id = %target.job_id, page, page_count, chunks_done, "page indexed");
        if let Ok(ms) = std::env::var("WORKER_PAGE_DELAY_MS") {
            if let Ok(ms) = ms.parse::<u64>() {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
        }
    }

    let chunk_count = chunks_done;
    app.finish_parse_with_coverage(
        &target,
        page_count,
        chunk_count,
        coverage.receipt(page_count),
    )
    .await?;
    Ok(())
}

pub(super) async fn process_bulk(app: &App, job: &app::JobRow) -> Result<(), app::AppError> {
    app.process_bulk_import(job).await
}

fn is_xlsx(target: &ParseTarget) -> bool {
    let mime = target.mime_type.to_ascii_lowercase();
    let key = target.object_key.to_ascii_lowercase();
    mime.contains("spreadsheetml")
        || mime.contains("ms-excel.sheet")
        || key.ends_with(".xlsx")
        || key.ends_with(".xlsm")
}

fn is_docx(target: &ParseTarget) -> bool {
    let mime = target.mime_type.to_ascii_lowercase();
    let key = target.object_key.to_ascii_lowercase();
    mime.contains("wordprocessingml") || key.ends_with(".docx")
}

fn is_pptx(target: &ParseTarget) -> bool {
    let mime = target.mime_type.to_ascii_lowercase();
    let key = target.object_key.to_ascii_lowercase();
    mime.contains("presentationml") || key.ends_with(".pptx")
}

struct OfficePageView<'a> {
    index: i32,
    label: &'a str,
    nodes: &'a [app::NodeDraft],
    chunks: &'a [app::ChunkDraft],
    evidence: &'a [app::EvidenceDraft],
}

async fn process_docx(
    app: &App,
    target: &ParseTarget,
    bytes: Vec<u8>,
    start_page: i32,
    start_chunks: i64,
) -> Result<(), app::AppError> {
    let control = extraction_budget();
    let _guard = CancelOnDrop(control.clone());
    let signal = control.clone();
    let (project, document, revision) = (
        target.project_id.0,
        target.document_id.0,
        target.revision_id.0,
    );
    let key = target.object_key.clone();
    let Some(ingest) = work(
        app,
        target,
        &control,
        crate::docx::DocxError::code,
        move || crate::docx::read_controlled(project, document, revision, &key, bytes, signal),
    )
    .await?
    else {
        return Ok(());
    };
    let pages: Vec<OfficePageView<'_>> = ingest
        .pages
        .iter()
        .map(|page| OfficePageView {
            index: page.index,
            label: &page.label,
            nodes: &page.nodes,
            chunks: &page.chunks,
            evidence: &page.evidence,
        })
        .collect();
    save_office_pages(app, target, &pages, start_page, start_chunks).await
}

async fn process_pptx(
    app: &App,
    target: &ParseTarget,
    bytes: Vec<u8>,
    start_page: i32,
    start_chunks: i64,
) -> Result<(), app::AppError> {
    let control = extraction_budget();
    let _guard = CancelOnDrop(control.clone());
    let signal = control.clone();
    let (project, document, revision) = (
        target.project_id.0,
        target.document_id.0,
        target.revision_id.0,
    );
    let key = target.object_key.clone();
    let Some(ingest) = work(
        app,
        target,
        &control,
        crate::pptx::PptxError::code,
        move || crate::pptx::read_controlled(project, document, revision, &key, bytes, signal),
    )
    .await?
    else {
        return Ok(());
    };
    let pages: Vec<OfficePageView<'_>> = ingest
        .pages
        .iter()
        .map(|page| OfficePageView {
            index: page.index,
            label: &page.label,
            nodes: &page.nodes,
            chunks: &page.chunks,
            evidence: &page.evidence,
        })
        .collect();
    save_office_pages(app, target, &pages, start_page, start_chunks).await
}

async fn save_office_pages(
    app: &App,
    target: &ParseTarget,
    pages: &[OfficePageView<'_>],
    start_page: i32,
    start_chunks: i64,
) -> Result<(), app::AppError> {
    let total = pages.len() as i64;
    let mut chunks_done = start_chunks;
    let mut coverage = Coverage::default();
    for page in pages {
        if page.chunks.is_empty() {
            let location = if is_pptx(target) {
                json!({"slide":page.index})
            } else {
                json!({"section":page.index})
            };
            coverage.no_text(location);
        }
        if page.index <= start_page {
            continue;
        }
        if app
            .job_cancel_requested(target.project_id, target.claim)
            .await?
        {
            let chunk_count = chunks_done;
            return app
                .finish_parse_cancelled(target, (page.index - 1) as i64, chunk_count)
                .await;
        }
        chunks_done += page.chunks.len() as i64;
        app.save_parse_page(
            target,
            &app::ParsePage {
                page: page.index,
                nodes: page.nodes,
                chunks: page.chunks,
                evidence: page.evidence,
                files_total: total,
                chunks_done,
            },
        )
        .await?;
        tracing::info!(
            job_id = %target.job_id.0,
            section = page.label,
            page_index = page.index,
            page_count = total,
            chunks_done,
            "document section indexed"
        );
    }
    let chunk_count = chunks_done;
    app.finish_parse_with_coverage(target, total, chunk_count, coverage.receipt(total))
        .await?;
    Ok(())
}

// Dropping the async future (e.g. a lost claim) must also stop the current
// blocking step. The blocking thread never writes to the database.
struct CancelOnDrop(Control);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

fn extraction_budget() -> Control {
    Control {
        deadline: Some(Instant::now() + Duration::from_secs(300)),
        ..Default::default()
    }
}

// Heavy decoders run outside Tokio's reactor. A stop is cooperative: the
// owner waits for its blocking step to exit before releasing the worker slot.
async fn work<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
    app: &App,
    target: &ParseTarget,
    control: &Control,
    code: fn(&E) -> &'static str,
    step: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<Option<T>, app::AppError> {
    let mut task = tokio::task::spawn_blocking(step);
    let outcome = loop {
        tokio::select! {
            result=&mut task=>break result,
            _=tokio::time::sleep(Duration::from_millis(250))=>{
                if app.job_cancel_requested(target.project_id,target.claim).await? {
                    control.stop.store(true,Ordering::Relaxed);
                    let _=task.await;
                    app.finish_parse_cancelled(target,0,0).await?;
                    return Ok(None);
                }
            }
        }
    };
    if control
        .deadline
        .is_some_and(|deadline| Instant::now() >= deadline)
    {
        let timeout = if is_xlsx(target) {
            "E-XLSX-006"
        } else {
            "E-PARSE-TIMEOUT"
        };
        app.finish_parse_failure(
            target,
            timeout,
            "抽出時間が5分を超えました。原本の分割を検討してください",
        )
        .await?;
        return Ok(None);
    }
    match outcome {
        Ok(Ok(value)) => Ok(Some(value)),
        Ok(Err(error)) => {
            app.finish_parse_failure(target, code(&error), &error.to_string())
                .await?;
            Ok(None)
        }
        Err(error) => Err(app::AppError::Validation(format!(
            "文書ワーカーの処理が中断されました: {error}"
        ))),
    }
}

async fn process_xlsx(
    app: &App,
    target: &mut ParseTarget,
    bytes: Vec<u8>,
    mut manifest: Value,
) -> Result<(), app::AppError> {
    let include_hidden = std::env::var("XLSX_INCLUDE_HIDDEN")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let control = extraction_budget();
    let _guard = CancelOnDrop(control.clone());
    let file_size = u64::try_from(target.file_size).unwrap_or(u64::MAX);
    let signal = control.clone();
    let Some(mut reader) = work(app, target, &control, IngestError::code, move || {
        WorkbookReader::open(file_size, bytes, include_hidden, signal)
    })
    .await?
    else {
        return Ok(());
    };
    manifest["workbook"] = reader.sheet_plan.clone();
    let Some((start_page, start_chunks)) = begin(app, target, &manifest).await? else {
        return Ok(());
    };
    let mut coverage = Coverage::default();
    coverage.workbook(&[], &reader.hidden_sheets);
    let total = reader.total() as i64;
    let mut chunks_done = 0;
    let (project, document, revision) = (
        target.project_id.0,
        target.document_id.0,
        target.revision_id.0,
    );
    for _ in 0..total {
        if app
            .job_cancel_requested(target.project_id, target.claim)
            .await?
        {
            return app.finish_parse_cancelled(target, 0, 0).await;
        }
        let name = target.object_key.clone();
        let Some((next, (page, warnings))) =
            work(app, target, &control, IngestError::code, move || {
                let result = reader.next_page(project, document, revision, &name)?;
                Ok((reader, result))
            })
            .await?
        else {
            return Ok(());
        };
        reader = next;
        coverage.workbook(&warnings, &[]);
        coverage.worksheet(&page);
        chunks_done += page.chunks.len() as i64;
        if page.index <= start_page {
            // Recompute coverage and ordinals only. Never replace previously staged pages.
            if page.index == start_page && chunks_done != start_chunks {
                return app
                    .finish_parse_failure(
                        target,
                        "PARSE_PLAN_CHANGED",
                        "中断位置の抽出件数が一致しません。先頭から再解析してください",
                    )
                    .await;
            }
            continue;
        }
        app.save_parse_page(
            target,
            &app::ParsePage {
                page: page.index,
                nodes: &page.nodes,
                chunks: &page.chunks,
                evidence: &page.evidence,
                files_total: total,
                chunks_done,
            },
        )
        .await?;
        tracing::info!(job_id=%target.job_id.0,sheet=%page.sheet,sheet_index=page.index,sheet_count=total,chunks_done,"sheet staged");
    }
    drop(reader);
    app.finish_parse_with_coverage(target, total, chunks_done, coverage.receipt(total))
        .await
}

fn page_nodes(target: &ParseTarget, page: i32, text: &str) -> Vec<app::NodeDraft> {
    let document_node = Uuid::new_v5(
        &ID_NAMESPACE,
        format!("document:{}", target.revision_id).as_bytes(),
    );
    let section_node = Uuid::new_v5(
        &ID_NAMESPACE,
        format!("section:{}:{page}", target.revision_id).as_bytes(),
    );
    let mut nodes = Vec::new();
    if page == 1 {
        nodes.push(app::NodeDraft {
            id: document_node,
            revision_id: target.revision_id.0,
            parent_id: None,
            node_type: "DOCUMENT".into(),
            locator: json!({"kind": "pdf"}),
            ordinal: 0,
            text: None,
            meta: json!({"filename": target.object_key}),
        });
    }
    nodes.push(app::NodeDraft {
        id: section_node,
        revision_id: target.revision_id.0,
        parent_id: Some(document_node),
        node_type: "SECTION".into(),
        locator: json!({"kind": "pdf", "page": page}),
        ordinal: page,
        text: Some(text.to_string()),
        meta: json!({"page": page}),
    });

    let mut paragraph_ordinal = 0;
    let mut offset = 0usize;
    for paragraph in text.split("\n\n") {
        let trimmed = paragraph.trim();
        if !trimmed.is_empty() {
            let start = text[offset..]
                .find(trimmed)
                .map(|v| v + offset)
                .unwrap_or(offset);
            nodes.push(app::NodeDraft {
                id: Uuid::new_v5(
                    &ID_NAMESPACE,
                    format!(
                        "paragraph:{}:{page}:{paragraph_ordinal}",
                        target.revision_id
                    )
                    .as_bytes(),
                ),
                revision_id: target.revision_id.0,
                parent_id: Some(section_node),
                node_type: "PARAGRAPH".into(),
                locator: json!({
                    "kind": "pdf",
                    "page": page,
                    "char_range": [start, start + trimmed.len()],
                }),
                ordinal: paragraph_ordinal,
                text: Some(engine_rag::normalize_nfc(trimmed)),
                meta: json!({"page": page}),
            });
            paragraph_ordinal += 1;
        }
        offset += paragraph.len() + 2;
    }
    nodes
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn warning_sample_is_bounded_without_losing_totals_or_positions() {
        let mut coverage = Coverage::default();
        coverage.workbook(
            &["入力!明細!C9: NO_CACHED_VALUE".into()],
            &["内部用".into()],
        );
        for i in 1..=40 {
            coverage.no_text(json!({"sheet":format!("表{i}")}));
        }
        let receipt = coverage.receipt(41);
        assert_eq!(
            receipt["warnings"][0]["locator"],
            json!({"sheet":"入力!明細","cell":"C9"})
        );
        assert_eq!(receipt["units_without_text"], 40);
        assert_eq!(receipt["warnings_total"], 42);
        assert_eq!(receipt["warnings"].as_array().unwrap().len(), WARNING_LIMIT);
        assert_eq!(receipt["warnings_truncated"], true);
        assert_eq!(receipt["needs_review"], true);
        assert_eq!(Coverage::default().receipt(2)["needs_review"], false);
    }
}
