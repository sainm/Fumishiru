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

    let mut now = chunks[0].clone();
    now.id = Uuid::new_v4();
    now.revision_id = current;
    now.metadata = json!({"parser":"docx-current", "parser_version":"5.1"});
    db.insert_chunks(&mut tx, model, std::slice::from_ref(&now))
        .await?;
    assert!(db
        .find_chunk(&mut tx, project.0, now.id, Some((document, current)))
        .await?
        .is_none());
    db.mark_revision_parsed(&mut tx, current).await?;
    let live = db
        .find_chunk(&mut tx, project.0, now.id, None)
        .await?
        .unwrap();
    assert_eq!(live.revision_id, current);
    assert_eq!(live.parser, "docx-current");
    assert_eq!(live.parser_version, "5.1");
    assert_eq!(
        db.neighbor_chunks(&mut tx, project.0, &live).await?,
        (vec![], vec![])
    );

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
    // Both rows have ordinal zero. A pinned old chapter remains navigable in
    // the same order as the list, with no neighbor from the current edition.
    let pin = Some((document, previous));
    let a = db
        .find_chunk(&mut tx, project.0, first[0].id, pin)
        .await?
        .unwrap();
    let b = db
        .find_chunk(&mut tx, project.0, second[0].id, pin)
        .await?
        .unwrap();
    assert_eq!(
        db.neighbor_chunks(&mut tx, project.0, &a).await?,
        (vec![], vec![b.id])
    );
    assert_eq!(
        db.neighbor_chunks(&mut tx, project.0, &b).await?,
        (vec![a.id], vec![])
    );
    for invalid in [
        None,
        Some((document, current)),
        Some((Uuid::new_v4(), previous)),
    ] {
        assert!(db
            .find_chunk(&mut tx, project.0, a.id, invalid)
            .await?
            .is_none());
    }
    assert!(db
        .find_chunk(&mut tx, Uuid::new_v4(), a.id, pin)
        .await?
        .is_none());
    assert!(db.logical_delete(&mut tx, document).await?);
    assert!(db
        .find_chunk(&mut tx, project.0, a.id, pin)
        .await?
        .is_none());
    assert!(db
        .find_chunk(&mut tx, project.0, now.id, None)
        .await?
        .is_none());
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a migrated disposable FUMISHIRU_JOB_TEST_DATABASE_URL"]
async fn slide_scope_and_immutable_evidence_survive_reparse() -> Result<(), store::StoreError> {
    let db = Store::connect(&std::env::var("FUMISHIRU_JOB_TEST_DATABASE_URL").unwrap()).await?;
    let project = ProjectId(Uuid::new_v4());
    let document = Uuid::new_v4();
    let revision = Uuid::new_v4();
    let mut tx = db.begin_scoped(project).await?;
    db.insert_document(
        &mut tx,
        &NewDocument {
            id: document,
            project_id: project.0,
            doc_type: "BASIC_DESIGN".into(),
            title: "スライドの参照".into(),
            business_domain: None,
            acl_groups: vec![],
        },
    )
    .await?;
    let first = NewRevision {
        id: revision,
        document_id: document,
        source_revision: Some("1".into()),
        content_hash: vec![1; 32],
        object_key: format!("raw/{project}/1.pptx"),
        file_size: 1,
        mime_type: "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            .into(),
        acquired_at: chrono::Utc::now(),
    };
    db.insert_revision(&mut tx, &first).await?;
    db.set_current_revision(&mut tx, document, revision).await?;
    let mut nodes = vec![];
    let mut chunks = vec![];
    for slide in 1..=2 {
        let section_id = Uuid::new_v4();
        nodes.push(NodeDraft {
            id: section_id,
            revision_id: revision,
            parent_id: None,
            node_type: "SECTION".into(),
            locator: json!({"kind":"pptx","slide":slide}),
            ordinal: slide,
            text: None,
            meta: json!({}),
        });
        nodes.push(NodeDraft {
            id: Uuid::new_v4(),
            revision_id: revision,
            parent_id: Some(section_id),
            node_type: "PARAGRAPH".into(),
            locator: json!({"kind":"pptx","slide":slide,"shape_id":"3"}),
            ordinal: 0,
            text: None,
            meta: json!({}),
        });
        let text = format!("手続き{slide}");
        chunks.push(ChunkDraft {
            id: Uuid::new_v4(),
            project_id: project.0,
            document_id: document,
            revision_id: revision,
            chunk_type: "TEXT".into(),
            ordinal: slide,
            text: text.clone(),
            tokenized: text.clone(),
            token_count: 1,
            char_count: 4,
            content_hash: engine_rag::sha256(text.as_bytes()),
            locator: json!({"kind":"pptx","slide":slide,"shape_ids":["3"]}),
            node_path: vec![format!("SLIDE:{slide}")],
            metadata: json!({}),
            embedding: engine_rag::embed(&text),
        });
    }
    let mut table = chunks[1].clone();
    table.id = Uuid::new_v4();
    table.ordinal = 3;
    table.chunk_type = "TABLE".into();
    table.locator = json!({"kind":"pptx","slide":2,"table":1});
    chunks.push(table);
    db.insert_nodes(&mut tx, &nodes).await?;
    let model = db.active_embedding_model(&mut tx, project.0).await?.0;
    db.insert_chunks(&mut tx, model, &chunks).await?;
    for (index, expected) in [(0, vec![0]), (1, vec![0]), (2, vec![1, 2]), (3, vec![1])] {
        let selected = db
            .document_chunks(
                &mut tx,
                project.0,
                document,
                revision,
                Some(nodes[index].id),
                None,
                10,
            )
            .await?;
        assert_eq!(
            selected.iter().map(|c| c.id).collect::<Vec<_>>(),
            expected
                .into_iter()
                .map(|i: usize| chunks[i].id)
                .collect::<Vec<_>>()
        );
    }
    let parents = db
        .chunk_sections(&mut tx, project.0, &[chunks[0].id, chunks[2].id])
        .await?;
    assert_eq!(parents.len(), 2);
    assert!(parents
        .iter()
        .any(|p| p.chunk_id == chunks[0].id && p.node_id == nodes[0].id));
    assert!(parents
        .iter()
        .any(|p| p.chunk_id == chunks[2].id && p.node_id == nodes[2].id));

    let source = store::EvidenceDraft {
        id: Uuid::new_v4(),
        project_id: project.0,
        document_id: Some(document),
        revision_id: Some(revision),
        source_type: "PPTX_SLIDE_TEXT".into(),
        chunk_id: Some(chunks[0].id),
        locator: chunks[0].locator.clone(),
        quote: "手続き1".into(),
        quote_hash: engine_rag::quote_hash("手続き1"),
        resolution: "RESOLVED".into(),
        confidence: 1.0,
    };
    db.insert_evidence(&mut tx, &source).await?;
    db.insert_evidence(&mut tx, &source).await?;
    db.mark_revision_parsed(&mut tx, revision).await?;
    let run = db
        .insert_parse_run(&mut tx, revision, "pptx-native", "0.1.0")
        .await?;
    let mut changed = source.clone();
    changed.quote = "別の文章".into();
    changed.quote_hash = engine_rag::quote_hash(&changed.quote);
    let mut invalid_digest = source.clone();
    invalid_digest.quote_hash = vec![0; 32];
    let mut other_chunk = source.clone();
    other_chunk.chunk_id = Some(chunks[1].id);
    for (item, ok) in [
        (&source, true),
        (&changed, false),
        (&invalid_digest, false),
        (&other_chunk, false),
    ] {
        let page = json!({"nodes":nodes,"chunks":chunks,"evidence":[item]});
        db.stage_parse_page(&mut tx, project.0, run, 1, &page)
            .await?;
        assert_eq!(
            db.preserves_parse_identity(&mut tx, revision, run).await?,
            ok
        );
    }
    assert!(db.insert_evidence(&mut tx, &changed).await.is_err());
    assert_eq!(
        db.find_evidence(&mut tx, project.0, source.id)
            .await?
            .unwrap()
            .quote,
        source.quote
    );
    let xlsm = NewRevision {
        id: Uuid::new_v4(),
        object_key: format!("raw/{project}/2.xlsm"),
        content_hash: vec![2; 32],
        source_revision: Some("2".into()),
        mime_type: "application/vnd.ms-excel.sheet.macroEnabled.12".into(),
        ..first
    };
    db.insert_revision(&mut tx, &xlsm).await?;
    assert_eq!(
        db.find_revision(&mut tx, xlsm.id)
            .await?
            .unwrap()
            .parser
            .as_deref(),
        Some("xlsx-native")
    );
    tx.rollback().await?;
    Ok(())
}
