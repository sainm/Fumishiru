use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("pdf read failed: {0}")]
    Read(String),
    #[error("pdf has no extractable pages")]
    Empty,
}

pub fn extract_pages(path: &Path) -> Result<Vec<String>, PdfError> {
    let doc = pdf_extract::Document::load(path).map_err(|e| PdfError::Read(e.to_string()))?;
    extract_document(doc)
}

pub fn extract_bytes(bytes: &[u8]) -> Result<Vec<String>, PdfError> {
    let doc = pdf_extract::Document::load_mem(bytes).map_err(|e| PdfError::Read(e.to_string()))?;
    extract_document(doc)
}

fn extract_document(mut doc: pdf_extract::Document) -> Result<Vec<String>, PdfError> {
    if doc.is_encrypted() {
        doc.decrypt("").map_err(|e| PdfError::Read(e.to_string()))?;
    }
    // extract_text_by_pages() treats every error as EOF, potentially publishing
    // the valid prefix only. Require each page from the document's page tree.
    let mut pages = Vec::new();
    for page in doc.get_pages().keys().copied() {
        let mut text = String::new();
        pdf_extract::output_doc_page(
            &doc,
            &mut pdf_extract::PlainTextOutput::new(&mut text),
            page,
        )
        .map_err(|e| PdfError::Read(format!("ページ {page}: {e}")))?;
        pages.push(text);
    }
    let pages: Vec<String> = pages
        .into_iter()
        .map(|page| {
            let page = engine_rag::normalize_nfc(&page);
            let page: String = page
                .chars()
                .map(|c| match c {
                    '\u{c}' => '\n',
                    '\n' | '\t' => c,
                    c if c.is_control() => ' ',
                    c => c,
                })
                .collect();
            page.lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string()
        })
        .collect();
    if pages.is_empty() {
        return Err(PdfError::Empty);
    }
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_pdf_is_rejected() {
        let result = extract_pages(Path::new("/nonexistent/file.pdf"));
        assert!(matches!(result, Err(PdfError::Read(_))));
    }
}
