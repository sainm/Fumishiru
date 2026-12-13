use app::{App, ParseTarget};
use serde_json::{json, Value};
use uuid::Uuid;

const ID_NAMESPACE: Uuid = Uuid::from_u128(0x6f9619ff_8b86_d011_b42d_00c04fc964ff);

const WARNING_LIMIT: usize = 32;

#[derive(Default)]
struct Coverage {
    units_without_text: usize,
    uncached_formula_count: usize,
    skipped_hidden_sheets: usize,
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

    fn workbook(&mut self, ingest: &crate::xlsx::XlsxIngest) {
        for warning in &ingest.warnings {
            if let Some((sheet, cell)) = warning
                .strip_suffix(": NO_CACHED_VALUE")
                .and_then(|s| s.rsplit_once('!'))
            {
                self.uncached_formula_count += 1;
                self.warn("NO_CACHED_VALUE", json!({"sheet":sheet,"cell":cell}));
            }
        }
        for sheet in &ingest.hidden_sheets {
            self.skipped_hidden_sheets += 1;
            self.warn("HIDDEN_SHEET_EXCLUDED", json!({"sheet":sheet}));
        }
    }

    fn receipt(self, units_total: i64) -> Value {
        let count =
            self.units_without_text + self.uncached_formula_count + self.skipped_hidden_sheets;
        json!({
            "units_total": units_total,
            "units_without_text": self.units_without_text,
            "uncached_formula_count": self.uncached_formula_count,
            "skipped_hidden_sheets": self.skipped_hidden_sheets,
            "warnings_total": count,
            "warnings_truncated": count > self.warnings.len(),
            "warnings": self.warnings,
            "needs_review": count > 0,
        })
    }
}

pub(super) async fn parse(app: &App, job: &app::JobRow) -> Result<(), app::AppError> {
    let target = ParseTarget::from_job(job)?;
    let checkpoint = app.load_checkpoint(target.project_id, target.claim).await?;
    let start_page = checkpoint
        .as_ref()
        .and_then(|(_, cursor)| cursor.get("page").and_then(Value::as_i64))
        .unwrap_or(0) as i32;
    let start_chunks = checkpoint
        .as_ref()
        .and_then(|(_, cursor)| cursor.get("chunks_done").and_then(Value::as_i64))
        .unwrap_or(0);

    app.begin_parse(&target, checkpoint.is_some()).await?;
    app.mark_job_progress(
        target.project_id,
        target.claim,
        "EXTRACT",
        0,
        0,
        start_chunks,
    )
    .await?;

    let bytes = app.verified_parse_object(&target).await?;
    if is_xlsx(&target) {
        return process_xlsx(app, &target, &bytes, start_page, start_chunks).await;
    }
    if is_docx(&target) {
        return process_docx(app, &target, &bytes, start_page, start_chunks).await;
    }
    if is_pptx(&target) {
        return process_pptx(app, &target, &bytes, start_page, start_chunks).await;
    }
    let pages =
        crate::pdf::extract_bytes(&bytes).map_err(|e| app::AppError::Validation(e.to_string()))?;
    let page_count = pages.len() as i64;
    let mut coverage = Coverage::default();

    let mut chunks_done = start_chunks;
    for (index, text) in pages.iter().enumerate() {
        let page = (index + 1) as i32;
        if page <= start_page {
            if engine_rag::tokenize(text).is_empty() {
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
        let nodes = page_nodes(&target, page, text);
        let plans = engine_rag::chunk_page(target.revision_id.0, page, text, chunks_done as i32);
        if plans.is_empty() {
            coverage.no_text(json!({"page":page}));
        }
        let mut chunks = Vec::with_capacity(plans.len());
        let mut evidence = Vec::with_capacity(plans.len());
        for plan in &plans {
            if !text.contains(&plan.text) {
                return Err(app::AppError::Validation(
                    "evidence quote is not a substring of page text".into(),
                ));
            }
            let embedding = engine_rag::embed(&plan.text);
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
                embedding,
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
    bytes: &[u8],
    start_page: i32,
    start_chunks: i64,
) -> Result<(), app::AppError> {
    let ingest = match crate::docx::read(
        target.project_id.0,
        target.document_id.0,
        target.revision_id.0,
        &target.object_key,
        bytes,
    ) {
        Ok(ingest) => ingest,
        Err(error) => {
            app.finish_parse_failure(target, error.code(), &error.message())
                .await?;
            return Ok(());
        }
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
    bytes: &[u8],
    start_page: i32,
    start_chunks: i64,
) -> Result<(), app::AppError> {
    let ingest = match crate::pptx::read(
        target.project_id.0,
        target.document_id.0,
        target.revision_id.0,
        &target.object_key,
        bytes,
    ) {
        Ok(ingest) => ingest,
        Err(error) => {
            app.finish_parse_failure(target, error.code(), &error.message())
                .await?;
            return Ok(());
        }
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

async fn process_xlsx(
    app: &App,
    target: &ParseTarget,
    bytes: &[u8],
    start_page: i32,
    start_chunks: i64,
) -> Result<(), app::AppError> {
    let include_hidden = std::env::var("XLSX_INCLUDE_HIDDEN")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let ingest = match crate::xlsx::read_xlsx(
        target.project_id.0,
        target.document_id.0,
        target.revision_id.0,
        &target.object_key,
        u64::try_from(target.file_size).unwrap_or(u64::MAX),
        bytes,
        include_hidden,
    ) {
        Ok(ingest) => ingest,
        Err(error) => {
            app.finish_parse_failure(target, error.code(), &error.message())
                .await?;
            return Ok(());
        }
    };
    let mut coverage = Coverage::default();
    coverage.workbook(&ingest);

    let total = ingest.pages.len() as i64;
    let mut chunks_done = start_chunks;
    for page in &ingest.pages {
        if page.chunks.is_empty() {
            coverage.no_text(json!({"sheet":page.sheet}));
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
                nodes: &page.nodes,
                chunks: &page.chunks,
                evidence: &page.evidence,
                files_total: total,
                chunks_done,
            },
        )
        .await?;
        tracing::info!(
            job_id = %target.job_id.0,
            sheet = %page.sheet,
            sheet_index = page.index,
            sheet_count = total,
            chunks_done,
            "sheet indexed"
        );
    }

    let chunk_count = chunks_done;
    app.finish_parse_with_coverage(target, total, chunk_count, coverage.receipt(total))
        .await?;
    Ok(())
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
        coverage.workbook(&crate::xlsx::XlsxIngest {
            warnings: vec!["入力!明細!C9: NO_CACHED_VALUE".into()],
            hidden_sheets: vec!["内部用".into()],
            ..Default::default()
        });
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
