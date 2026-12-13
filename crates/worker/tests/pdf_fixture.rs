use std::path::Path;

#[test]
fn extracts_japanese_text_from_100_page_fixture() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/walking_skeleton_100p.pdf");
    let pages = worker::pdf::extract_pages(&path).expect("fixture must extract");
    assert_eq!(pages.len(), 100);
    // The PDF's ToUnicode map emits the Kangxi radical ⽂ (U+2F42), not 文.
    // Keep the extracted character in citations, but find it using ordinary 文.
    let original = "住所チェックの桁数と\u{2f42}字種";
    let query = "住所チェックの桁数と文字種";
    assert!(pages[36].contains(original));
    assert!(engine_rag::normalize_search(&pages[36]).contains(query));
    assert_eq!(
        engine_rag::tokenized_text(original),
        engine_rag::tokenized_text(query)
    );
    assert!(pages[36].contains("検証キー-37-顧客管理"));
    assert!(pages[0].contains("第1章"));
}
