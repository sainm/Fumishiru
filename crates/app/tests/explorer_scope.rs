//! Dedicated PostgreSQL 16 fixture. The test's documents and origins roll back.
use domain::ProjectId;
use serde_json::json;
use store::{ChunkDraft, NewDocument, NewRevision, NodeDraft, Store};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires a migrated disposable FUMISHIRU_JOB_TEST_DATABASE_URL"]
async fn document_explorer_pages_duplicate_ordinals_and_keeps_historical_chapters(
) -> Result<(), store::StoreError> {
    let db = Store::connect(&std::env::var("FUMISHIRU_JOB_TEST_DATABASE_URL").unwrap()).await?;
    let project = ProjectId(Uuid::new_v4());
    let document = Uuid::new_v4();
    let previous = Uuid::new_v4();
    let current = Uuid::new_v4();
    let root = Uuid::new_v4();
    let chapter_a = Uuid::new_v4();
    let chapter_b = Uuid::new_v4();
    let mut tx = db.begin_scoped(project).await?;
    db.insert_document(
        &mut tx,
        &NewDocument {
            id: document,
            project_id: project.0,
            doc_type: "BASIC_DESIGN".into(),
            title: "章の版履歴".into(),
            business_domain: None,
            acl_groups: vec![],
        },
    )
    .await?;
    for (record, id) in [(1, previous), (2, current)] {
        db.insert_revision(
            &mut tx,
            &NewRevision {
                id,
                document_id: document,
                source_revision: Some(record.to_string()),
                content_hash: vec![record; 32],
                object_key: format!("raw/{project}/{record}.docx"),
                file_size: 1,
                mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                    .into(),
                acquired_at: chrono::Utc::now(),
            },
        )
        .await?;
        if id == previous {
            db.set_current_revision(&mut tx, document, previous).await?;
        }
    }
    let loc = json!({"kind":"docx", "section_path":["同名の章"]});
    let mut nodes = vec![NodeDraft {
        id: root,
        revision_id: previous,
        parent_id: None,
        node_type: "DOCUMENT".into(),
        locator: json!({"kind":"docx"}),
        ordinal: 0,
        text: None,
        meta: json!({}),
    }];
    for (i, parent) in [(1, chapter_a), (2, chapter_b)] {
        nodes.push(NodeDraft {
            id: parent,
            revision_id: previous,
            parent_id: Some(root),
            node_type: "SECTION".into(),
            locator: loc.clone(),
            ordinal: i,
            text: None,
            meta: json!({}),
        });
        nodes.push(NodeDraft {
            id: Uuid::new_v4(),
            revision_id: previous,
            parent_id: Some(parent),
            node_type: "PARAGRAPH".into(),
            locator: json!({"kind":"docx", "section_path":["同名の章"], "paragraph":i}),
            ordinal: 0,
            text: None,
            meta: json!({}),
        });
    }
    db.insert_nodes(&mut tx, &nodes).await?;
    let mut chunks = vec![];
    for (paragraph, text) in [(1, "一章のみ"), (2, "二章のみ")] {
        chunks.push(ChunkDraft {
            id: Uuid::new_v4(),
            project_id: project.0,
            document_id: document,
            revision_id: previous,
            chunk_type: "TEXT".into(),
            ordinal: 0,
            text: text.into(),
            tokenized: text.into(),
            token_count: 1,
            char_count: 4,
            content_hash: engine_rag::sha256(text.as_bytes()),
            locator: json!({"kind":"docx", "section_path":["同名の章"], "paragraph":paragraph}),
            node_path: vec![],
            metadata: json!({}),
            embedding: engine_rag::embed(text),
        });
    }
    let model = db.active_embedding_model(&mut tx, project.0).await?.0;
    db.insert_chunks(&mut tx, model, &chunks).await?;
    db.mark_revision_parsed(&mut tx, previous).await?;
    db.activate_revision(&mut tx, document, current).await?;

    let second_chapter = db
        .document_chunks(
            &mut tx,
            project.0,
            document,
            previous,
            Some(chapter_b),
            None,
            10,
        )
        .await?;
    assert_eq!(second_chapter.len(), 1);
    assert_eq!(second_chapter[0].text, "二章のみ");
    let first = db
        .document_chunks(&mut tx, project.0, document, previous, None, None, 1)
        .await?;
    let second = db
        .document_chunks(
            &mut tx,
            project.0,
            document,
            previous,
            None,
            Some((first[0].ordinal, Some(first[0].id))),
            1,
        )
        .await?;
    assert_eq!(second.len(), 1);
    assert_ne!(first[0].id, second[0].id);
    tx.rollback().await?;
    Ok(())
}
