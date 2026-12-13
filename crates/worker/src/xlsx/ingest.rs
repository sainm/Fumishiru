use serde_json::json;
use uuid::Uuid;

use app::{ChunkDraft, EvidenceDraft, NodeDraft};

use super::a1::CellRef;
use super::ooxml::{FigureKind, Sheet, Visibility, Workbook, XlsxError};
use super::region::{checked_plan_sheet, Region, XlsxChunk};
use super::values::{SheetCells, WorkbookValues};
use crate::office::Control;

const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
const MAX_CELLS: usize = 500_000;
const MAX_SHEETS: usize = 50;

#[derive(Debug, Clone)]
pub struct XlsxPage {
    pub index: i32,
    pub sheet: String,
    pub nodes: Vec<NodeDraft>,
    pub chunks: Vec<ChunkDraft>,
    pub evidence: Vec<EvidenceDraft>,
}

#[derive(Debug, Clone, Default)]
pub struct XlsxIngest {
    pub pages: Vec<XlsxPage>,
    pub warnings: Vec<String>,
    pub hidden_sheets: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error("暗号化されたブックです")]
    Encrypted,
    #[error("サイズまたはセル数が上限を超えています: {0}")]
    TooLarge(String),
    #[error("OOXML として壊れています: {0}")]
    Broken(String),
    #[error("取り込めるシートがありません")]
    Empty,
    #[error("ブックの抽出時間が5分を超えました")]
    Timeout,
    #[error("取込が中止されました")]
    Cancelled,
}

impl IngestError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Encrypted => "E-XLSX-002",
            Self::TooLarge(_) => "E-XLSX-003",
            Self::Broken(_) => "E-XLSX-001",
            Self::Empty => "E-XLSX-005",
            Self::Timeout => "E-XLSX-006",
            Self::Cancelled => "CANCELLED",
        }
    }

    pub fn message(&self) -> String {
        self.to_string()
    }
}

impl From<XlsxError> for IngestError {
    fn from(value: XlsxError) -> Self {
        match value {
            XlsxError::Zip(message) => Self::Broken(message),
            XlsxError::Limit(message) => Self::TooLarge(message.into()),
            XlsxError::Timeout => Self::Timeout,
            XlsxError::Cancelled => Self::Cancelled,
            other => Self::Broken(other.to_string()),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn read(
    project_id: Uuid,
    document_id: Uuid,
    revision_id: Uuid,
    object_key: &str,
    file_size: u64,
    bytes: &[u8],
    include_hidden: bool,
) -> Result<XlsxIngest, IngestError> {
    // Compatibility helper for callers that explicitly need all output.
    // The production worker consumes WorkbookReader one sheet at a time.
    let mut reader = WorkbookReader::open(
        file_size,
        bytes.to_vec(),
        include_hidden,
        Control::default(),
    )?;
    let mut ingest = XlsxIngest {
        hidden_sheets: reader.hidden_sheets.clone(),
        ..Default::default()
    };
    for _ in 0..reader.total() {
        let (mut page, warnings) =
            reader.next_page(project_id, document_id, revision_id, object_key)?;
        for chunk in &mut page.chunks {
            chunk.embedding = engine_rag::embed(&chunk.text);
        }
        ingest.pages.push(page);
        ingest.warnings.extend(warnings);
    }
    Ok(ingest)
}

pub(crate) struct WorkbookReader {
    workbook: Workbook,
    imported: Vec<Sheet>,
    values: Option<WorkbookValues>,
    index: usize,
    ordinal: i32,
    total_cells: usize,
    pub(crate) hidden_sheets: Vec<String>,
    pub(crate) sheet_plan: serde_json::Value,
}

impl WorkbookReader {
    pub(crate) fn open(
        file_size: u64,
        bytes: Vec<u8>,
        include_hidden: bool,
        control: Control,
    ) -> Result<Self, IngestError> {
        if bytes.len() as u64 > MAX_FILE_BYTES || file_size > MAX_FILE_BYTES {
            return Err(IngestError::TooLarge(format!(
                "{} bytes > {MAX_FILE_BYTES}",
                file_size
            )));
        }
        if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
            return Err(IngestError::Encrypted);
        }

        let workbook = Workbook {
            package: crate::office::open_owned(bytes, control)?,
        };
        let sheets = workbook.sheets()?;
        if sheets.is_empty() {
            return Err(IngestError::Empty);
        }
        if sheets.len() > MAX_SHEETS {
            return Err(IngestError::TooLarge(format!(
                "{} sheets > {MAX_SHEETS}",
                sheets.len()
            )));
        }

        let hidden_sheets: Vec<String> = sheets
            .iter()
            .filter(|s| !include_hidden && s.visibility != Visibility::Visible)
            .map(|s| s.name.clone())
            .collect();
        let sheet_plan = serde_json::json!({
            "include_hidden":include_hidden,
            "ordered_sheets":sheets.iter().map(|sheet|serde_json::json!({
                "name":sheet.name,"part":sheet.part,"visibility":format!("{:?}",sheet.visibility),
                "included":include_hidden || sheet.visibility==Visibility::Visible
            })).collect::<Vec<_>>()
        });
        let imported: Vec<Sheet> = sheets
            .into_iter()
            .filter(|s| include_hidden || s.visibility == Visibility::Visible)
            .collect();
        if imported.is_empty() {
            return Err(IngestError::Empty);
        }

        Ok(Self {
            workbook,
            imported,
            values: None,
            index: 0,
            ordinal: 0,
            total_cells: 0,
            hidden_sheets,
            sheet_plan,
        })
    }

    pub(crate) fn total(&self) -> usize {
        self.imported.len()
    }

    pub(crate) fn next_page(
        &mut self,
        project_id: Uuid,
        document_id: Uuid,
        revision_id: Uuid,
        object_key: &str,
    ) -> Result<(XlsxPage, Vec<String>), IngestError> {
        let sheet_index = self.index;
        let index = (sheet_index + 1) as i32;
        let sheet = self
            .imported
            .get(sheet_index)
            .ok_or(IngestError::Empty)?
            .clone();
        let workbook = &self.workbook;
        let control = &workbook.package.control;
        control.check()?;
        if self.values.is_none() {
            self.values = Some(workbook.value_index()?);
        }
        let values = self.values.as_ref().ok_or(IngestError::Empty)?;
        let root = workbook.xml(&sheet.part)?;
        let cells = workbook.cells_from(&sheet, &root, values, MAX_CELLS - self.total_cells)?;
        let merged = workbook.merged_from(&root)?;
        let figures = workbook.figures_from(&sheet, &root)?;
        drop(root);
        self.total_cells += cells.len();
        if self.total_cells > MAX_CELLS
            || merged
                .iter()
                .map(|m| u64::from(m.cell_count()))
                .sum::<u64>()
                > MAX_CELLS as u64
            || merged.iter().any(|m| {
                u64::from(m.anchor.row) + u64::from(m.rows) > 1_048_576
                    || u64::from(m.anchor.col) + u64::from(m.cols) > 16_384
            })
        {
            return Err(IngestError::TooLarge(
                "セル数または結合範囲が上限を超えています".into(),
            ));
        }
        control.check()?;
        let plan = checked_plan_sheet(
            &sheet,
            &cells,
            &merged,
            &values.styles,
            self.ordinal,
            control,
        )?;
        control.check()?;
        self.ordinal += plan.chunks.len() as i32;
        let document_node_id_value = document_node_id(revision_id);
        let sheet_node = sheet_node_id(revision_id, &sheet);
        let mut nodes = Vec::new();
        if sheet_index == 0 {
            nodes.push(document_node(revision_id, object_key));
        }
        nodes.push(NodeDraft {
            id: sheet_node,
            revision_id,
            parent_id: Some(document_node_id_value),
            node_type: "SHEET".into(),
            locator: json!({"kind": "xlsx", "sheet": sheet.name}),
            ordinal: index,
            text: None,
            meta: json!({"sheet_index": sheet_index, "visible": sheet.visibility == Visibility::Visible}),
        });

        for (region_index, region) in plan.regions.iter().enumerate() {
            nodes.push(region_node(
                revision_id,
                &sheet,
                sheet_node,
                region,
                region_index,
            ));
        }
        for (figure_index, figure) in figures.iter().enumerate() {
            let anchor = figure.anchor.to_a1();
            let locator = json!({
                "kind": "xlsx",
                "sheet": sheet.name,
                "anchor_cell": anchor,
                "to_cell": figure.to.map(|to| to.to_a1()),
                "offset": {"row": figure.anchor.row, "col": figure.anchor.col},
            });
            nodes.push(NodeDraft {
                id: Uuid::new_v5(
                    &project_id,
                    format!(
                        "figure:{revision_id}:{}:{anchor}:{:?}:{figure_index}",
                        sheet.name, figure.kind
                    )
                    .as_bytes(),
                ),
                revision_id,
                parent_id: Some(sheet_node),
                node_type: "FIGURE".into(),
                locator,
                ordinal: (plan.regions.len() + figure_index) as i32,
                text: None,
                meta: json!({
                    "figure_kind": match figure.kind {
                        FigureKind::Picture => "PICTURE",
                        FigureKind::Shape => "SHAPE",
                        FigureKind::Chart => "CHART",
                    },
                    "media_sha256": figure.media.as_ref().map(|m| m.sha256.clone()),
                    "media_bytes": figure.media.as_ref().map(|m| m.bytes),
                }),
            });
        }

        let mut chunks = Vec::with_capacity(plan.chunks.len());
        let mut evidence = Vec::with_capacity(plan.chunks.len());
        for chunk in &plan.chunks {
            control.check()?;
            let (draft, items) =
                drafts_for_chunk(project_id, document_id, revision_id, &sheet, &cells, chunk);
            chunks.push(draft);
            evidence.extend(items);
        }

        self.index += 1;
        Ok((
            XlsxPage {
                index,
                sheet: sheet.name,
                nodes,
                chunks,
                evidence,
            },
            cells.warnings().to_owned(),
        ))
    }
}

fn document_node_id(revision_id: Uuid) -> Uuid {
    Uuid::new_v5(
        &Uuid::from_u128(0x6f9619ff_8b86_d011_b42d_00c04fc964ff),
        format!("document:{revision_id}").as_bytes(),
    )
}

fn document_node(revision_id: Uuid, object_key: &str) -> NodeDraft {
    NodeDraft {
        id: document_node_id(revision_id),
        revision_id,
        parent_id: None,
        node_type: "DOCUMENT".into(),
        locator: json!({"kind": "xlsx"}),
        ordinal: 0,
        text: None,
        meta: json!({"filename": object_key, "parser": "xlsx-native"}),
    }
}

fn sheet_node_id(revision_id: Uuid, sheet: &Sheet) -> Uuid {
    Uuid::new_v5(
        &revision_id,
        format!("sheet:{}:{}", sheet.name, sheet.part).as_bytes(),
    )
}

fn region_node(
    revision_id: Uuid,
    sheet: &Sheet,
    parent_id: Uuid,
    region: &Region,
    ordinal: usize,
) -> NodeDraft {
    NodeDraft {
        id: Uuid::new_v5(
            &revision_id,
            format!("region:{}:{}", sheet.name, region.id).as_bytes(),
        ),
        revision_id,
        parent_id: Some(parent_id),
        node_type: "REGION".into(),
        locator: json!({
            "kind": "xlsx",
            "sheet": sheet.name,
            "range": region.range_a1(),
            "region_id": region.id,
        }),
        ordinal: ordinal as i32,
        text: None,
        meta: json!({"header_row": region.header_row.map(|r| r + 1)}),
    }
}

fn drafts_for_chunk(
    project_id: Uuid,
    document_id: Uuid,
    revision_id: Uuid,
    sheet: &Sheet,
    cells: &SheetCells,
    chunk: &XlsxChunk,
) -> (ChunkDraft, Vec<EvidenceDraft>) {
    let normalized = engine_rag::normalize_nfc(&chunk.text);
    let hash = engine_rag::sha256(normalized.as_bytes());
    let range = chunk
        .locator
        .get("range")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let chunk_id = Uuid::new_v5(
        &project_id,
        format!(
            "{revision_id}:{}:{range}:{}",
            sheet.name,
            hex_prefix(&hash, 8)
        )
        .as_bytes(),
    );
    let tokenized = engine_rag::tokenized_text(&chunk.text);
    let token_count = chunk.token_count;
    let temporal_sources: Vec<_> =
        chunk
            .row_texts
            .iter()
            .flat_map(|(row, _)| {
                cells.temporal_sources.range((*row,chunk.col_start)..=(*row,chunk.col_end))
            .map(|(&(r,c), source)| json!({"cell":CellRef::new(r,c).to_a1(),"source":source}))
            })
            .collect();
    let draft = ChunkDraft {
        id: chunk_id,
        project_id,
        document_id,
        revision_id,
        chunk_type: chunk.chunk_type.clone(),
        ordinal: chunk.ordinal,
        text: chunk.text.clone(),
        tokenized,
        token_count,
        char_count: chunk.char_count,
        content_hash: hash,
        locator: chunk.locator.clone(),
        node_path: chunk.node_path.clone(),
        metadata: json!({
            "sheet": sheet.name,
            "region_id": chunk.region_id,
            "rows": [chunk.row_start + 1, chunk.row_end + 1],
            "parser": "xlsx-native",
            "parser_version": env!("CARGO_PKG_VERSION"),
            "tokenizer": "lindera-ipadic",
            "tokenizer_version": engine_rag::TOKENIZER_VERSION,
            "cells": cells.len(),
            "temporal_sources": temporal_sources,
        }),
        // Staging doesn't need a throwaway vector; publication embeds using
        // the project's currently selected model.
        embedding: vec![],
    };
    // Preserve cell boundaries, including blank columns. Never quote generated
    // keys, carried-forward headings or separators from the search rendering.
    let source_rows = chunk
        .row_texts
        .iter()
        .map(|(row, _)| {
            let text = (chunk.col_start..=chunk.col_end)
                .map(|col| {
                    cells
                        .get(*row, col)
                        .and_then(|cell| super::values::display_value(&cell.value))
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join("\t");
            (*row, text)
        })
        .collect::<Vec<_>>();
    let source = source_rows
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let evidence = EvidenceDraft {
        id: Uuid::new_v5(&project_id, format!("evidence:{chunk_id}").as_bytes()),
        project_id,
        source_type: "XLSX_REGION_TEXT".into(),
        document_id: Some(document_id),
        revision_id: Some(revision_id),
        chunk_id: Some(chunk_id),
        locator: chunk.locator.clone(),
        quote: engine_rag::normalize_nfc(&source),
        quote_hash: engine_rag::quote_hash(&source),
        resolution: "RESOLVED".into(),
        confidence: 1.0,
    };
    let mut items = vec![evidence];
    for (row, row_text) in &source_rows {
        let row_quote = engine_rag::normalize_nfc(row_text);
        if row_quote.trim().is_empty() {
            continue;
        }
        let start = CellRef::new(*row, chunk.col_start);
        let end = CellRef::new(*row, chunk.col_end);
        items.push(EvidenceDraft {
            id: Uuid::new_v5(
                &project_id,
                format!("evidence:{chunk_id}:row:{row}").as_bytes(),
            ),
            project_id,
            source_type: "XLSX_ROW".into(),
            document_id: Some(document_id),
            revision_id: Some(revision_id),
            chunk_id: Some(chunk_id),
            locator: json!({
                "kind": "xlsx",
                "sheet": sheet.name,
                "range": format!("{}:{}", start.to_a1(), end.to_a1()),
                "row": row + 1,
                "region_id": chunk.region_id,
                "parent_range": chunk.locator.get("range"),
            }),
            quote: row_quote,
            quote_hash: engine_rag::quote_hash(row_text),
            resolution: "RESOLVED".into(),
            confidence: 1.0,
        });
    }
    (draft, items)
}

fn hex_prefix(bytes: &[u8], len: usize) -> String {
    let mut out = String::with_capacity(len * 2);
    for byte in bytes.iter().take(len) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::write::SimpleFileOptions;

    use super::*;

    fn fixture(hidden: bool) -> Vec<u8> {
        let state = if hidden { r#" state="hidden""# } else { "" };
        let parts: Vec<(String, Vec<u8>)> = vec![
            (
                "[Content_Types].xml".into(),
                br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#.to_vec(),
            ),
            (
                "xl/workbook.xml".into(),
                format!(r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="画面項目定義" sheetId="1"{state} r:id="rId1"/></sheets></workbook>"#).into_bytes(),
            ),
            (
                "xl/_rels/workbook.xml.rels".into(),
                br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="sharedStrings" Target="sharedStrings.xml"/></Relationships>"#.to_vec(),
            ),
            (
                "xl/sharedStrings.xml".into(),
                r#"<?xml version="1.0"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>項目名</t></si><si><t>入力形式</t></si><si><t>住所</t></si><si><t>全角20文字以内</t></si></sst>"#.as_bytes().to_vec(),
            ),
            (
                "xl/worksheets/sheet1.xml".into(),
                r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2" t="s"><v>3</v></c></row><row r="3"><c r="A3" t="s"><v>2</v></c><c r="B3" t="s"><v>3</v></c></row></sheetData></worksheet>"#.as_bytes().to_vec(),
            ),
        ];

        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            for (name, data) in parts {
                zw.start_file(name, opts).unwrap();
                zw.write_all(&data).unwrap();
            }
            zw.finish().unwrap();
        }
        buf.into_inner()
    }

    fn ids() -> (Uuid, Uuid, Uuid) {
        (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3))
    }

    fn ordered_workbook(count: usize) -> Vec<u8> {
        let base = fixture(false);
        let mut zip = zip::ZipArchive::new(Cursor::new(base)).unwrap();
        let read_part = |archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>, name: &str| {
            use std::io::Read;
            let mut data = vec![];
            archive
                .by_name(name)
                .unwrap()
                .read_to_end(&mut data)
                .unwrap();
            data
        };
        let source = read_part(&mut zip, "xl/worksheets/sheet1.xml");
        let shared = read_part(&mut zip, "xl/sharedStrings.xml");
        let mut buf = Cursor::new(Vec::new());
        let mut output = zip::ZipWriter::new(&mut buf);
        let mut sheets = String::new();
        let mut rels = String::new();
        let opts = SimpleFileOptions::default();
        for index in 1..=count {
            let state = if index == 2 { r#" state="hidden""# } else { "" };
            sheets.push_str(&format!(
                r#"<sheet name="表{index}" sheetId="{index}"{state} r:id="s{index}"/>"#
            ));
            rels.push_str(&format!(r#"<Relationship Id="s{index}" Type="worksheet" Target="worksheets/sheet{index}.xml"/>"#));
            output
                .start_file(format!("xl/worksheets/sheet{index}.xml"), opts)
                .unwrap();
            output.write_all(&source).unwrap();
        }
        output.start_file("xl/workbook.xml", opts).unwrap();
        write!(output,r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheets}</sheets></workbook>"#).unwrap();
        output
            .start_file("xl/_rels/workbook.xml.rels", opts)
            .unwrap();
        write!(output, "<Relationships>{rels}</Relationships>").unwrap();
        output.start_file("xl/sharedStrings.xml", opts).unwrap();
        output.write_all(&shared).unwrap();
        output.finish().unwrap();
        buf.into_inner()
    }

    #[test]
    fn ordered_workbook_resume_plan_and_cooperative_stop() {
        use std::time::{Duration, Instant};
        let source = ordered_workbook(50);
        let size = source.len() as u64;
        let signal = Control {
            deadline: Some(Instant::now() + Duration::from_secs(300)),
            ..Default::default()
        };
        let mut reader = WorkbookReader::open(size, source.clone(), true, signal.clone()).unwrap();
        let mut filtered =
            WorkbookReader::open(size, source.clone(), false, signal.clone()).unwrap();
        assert_eq!(reader.total(), 50);
        assert_eq!(filtered.total(), 49);
        assert_ne!(reader.sheet_plan, filtered.sheet_plan);
        assert_eq!(reader.sheet_plan["ordered_sheets"][1]["included"], true);
        assert_eq!(filtered.sheet_plan["ordered_sheets"][1]["included"], false);
        let (project, document, revision) = ids();
        for n in 1..=50 {
            let (page, _) = reader
                .next_page(project, document, revision, "many.xlsx")
                .unwrap();
            assert_eq!(page.index, n);
            assert_eq!(page.sheet, format!("表{n}"));
            assert_eq!(page.chunks[0].ordinal, n - 1);
            assert!(page.chunks[0].embedding.is_empty());
            assert!(page.evidence[0].quote.contains("住所"));
        }
        assert_eq!(
            filtered
                .next_page(project, document, revision, "many.xlsx")
                .unwrap()
                .0
                .sheet,
            "表1"
        );
        assert_eq!(
            filtered
                .next_page(project, document, revision, "many.xlsx")
                .unwrap()
                .0
                .sheet,
            "表3"
        );
        signal
            .stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            filtered.next_page(project, document, revision, "many.xlsx"),
            Err(IngestError::Cancelled)
        ));
        let expired = Control {
            deadline: Some(Instant::now()),
            ..Default::default()
        };
        assert!(matches!(
            WorkbookReader::open(size, source, false, expired),
            Err(IngestError::Timeout)
        ));
    }

    #[test]
    fn builds_pages_nodes_chunks_and_evidence() {
        let (project, document, revision) = ids();
        let bytes = fixture(false);
        let ingest = read(
            project,
            document,
            revision,
            "design/screen.xlsx",
            bytes.len() as u64,
            &bytes,
            false,
        )
        .unwrap();

        assert_eq!(ingest.pages.len(), 1);
        let page = &ingest.pages[0];
        assert_eq!(page.index, 1);
        assert_eq!(page.sheet, "画面項目定義");
        assert_eq!(page.chunks.len(), 1);
        assert_eq!(page.evidence.len(), 3);
        assert!(page
            .evidence
            .iter()
            .any(|item| item.source_type == "XLSX_ROW"));
        assert!(page.nodes.iter().any(|n| n.node_type == "DOCUMENT"));
        assert!(page.nodes.iter().any(|n| n.node_type == "SHEET"));
        assert!(page.nodes.iter().any(|n| n.node_type == "REGION"));
        assert_eq!(page.chunks[0].chunk_type, "SHEET_REGION");
        assert_eq!(page.chunks[0].locator["kind"], "xlsx");
        assert!(page.chunks[0].text.contains("項目名: 住所"));
        assert!(!page.evidence[0].quote.contains("項目名:"));
        assert!(page.evidence[0].quote.contains("住所"));
        assert_eq!(page.evidence[0].locator, page.chunks[0].locator);
        assert_eq!(
            page.evidence[0].quote_hash,
            engine_rag::quote_hash(&page.evidence[0].quote)
        );
        assert_eq!(
            page.evidence[0].quote,
            page.evidence[1..]
                .iter()
                .map(|e| e.quote.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(!page.chunks[0].tokenized.is_empty());
        assert_eq!(page.chunks[0].embedding.len(), 1024);
    }

    #[test]
    fn chunk_ids_are_deterministic() {
        let (project, document, revision) = ids();
        let bytes = fixture(false);
        let first = read(
            project,
            document,
            revision,
            "a.xlsx",
            bytes.len() as u64,
            &bytes,
            false,
        )
        .unwrap();
        let second = read(
            project,
            document,
            revision,
            "a.xlsx",
            bytes.len() as u64,
            &bytes,
            false,
        )
        .unwrap();
        assert_eq!(first.pages[0].chunks[0].id, second.pages[0].chunks[0].id);
    }

    #[test]
    fn skips_hidden_sheets_by_default() {
        let (project, document, revision) = ids();
        let bytes = fixture(true);
        let err = read(
            project,
            document,
            revision,
            "a.xlsx",
            bytes.len() as u64,
            &bytes,
            false,
        )
        .unwrap_err();
        assert!(matches!(err, IngestError::Empty));

        let ingest = read(
            project,
            document,
            revision,
            "a.xlsx",
            bytes.len() as u64,
            &bytes,
            true,
        )
        .unwrap();
        assert_eq!(ingest.pages.len(), 1);
    }

    #[test]
    fn rejects_encrypted_ole_container() {
        let (project, document, revision) = ids();
        let err = read(
            project,
            document,
            revision,
            "a.xlsx",
            16,
            &[0xD0, 0xCF, 0x11, 0xE0, 0, 0, 0, 0],
            false,
        )
        .unwrap_err();
        assert!(matches!(err, IngestError::Encrypted));
        assert_eq!(err.code(), "E-XLSX-002");
    }

    #[test]
    fn rejects_oversized_files() {
        let (project, document, revision) = ids();
        let err = read(
            project,
            document,
            revision,
            "a.xlsx",
            MAX_FILE_BYTES + 1,
            b"",
            false,
        )
        .unwrap_err();
        assert!(matches!(err, IngestError::TooLarge(_)));
        assert_eq!(err.code(), "E-XLSX-003");
    }
}
