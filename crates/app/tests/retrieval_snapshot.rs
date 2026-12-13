//! Disposable migrated PG16 only. Run with the worker_claim fixture database:
//! cargo test -p app --test retrieval_snapshot -- --ignored
use domain::ProjectId;
use serde_json::json;
use store::{ChunkDraft, NewDocument, NewRevision, SearchFilter, Store};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires FUMISHIRU_JOB_TEST_DATABASE_URL for a disposable migrated PostgreSQL"]
async fn switched_revision_and_model_are_observed_together() -> Result<(), store::StoreError> {
    let db = Store::connect(&std::env::var("FUMISHIRU_JOB_TEST_DATABASE_URL").unwrap()).await?;
    let pid = ProjectId(Uuid::new_v4());
    let doc = Uuid::new_v4();
    let mut writer = db.begin_scoped(pid).await?;
    db.insert_document(
        &mut writer,
        &NewDocument {
            id: doc,
            project_id: pid.0,
            doc_type: "BASIC_DESIGN".into(),
            title: "snapshot".into(),
            business_domain: None,
            acl_groups: vec![],
        },
    )
    .await?;
    let revision = |n: u8| NewRevision {
        id: Uuid::new_v4(),
        document_id: doc,
        source_revision: Some(n.to_string()),
        content_hash: vec![n; 32],
        object_key: format!("raw/{pid}/{n}.pdf"),
        file_size: 1,
        mime_type: "application/pdf".into(),
        acquired_at: chrono::Utc::now(),
    };
    let (a, b, c) = (revision(1), revision(2), revision(3));
    let old_model = db.active_embedding_model(&mut writer, pid.0).await?.0;
    let new_model = db
        .resolve_embedding_model(&mut writer, "local-hash-1024-v2", None)
        .await?
        .unwrap()
        .0;
    assert!(db
        .resolve_embedding_model(&mut writer, "local-hash-1024", Some(new_model))
        .await?
        .is_none());
    let chunk = |revision_id, model: &str| ChunkDraft {
        id: Uuid::new_v4(),
        project_id: pid.0,
        document_id: doc,
        revision_id,
        chunk_type: "TEXT".into(),
        ordinal: 0,
        text: "alpha".into(),
        tokenized: "alpha".into(),
        token_count: 1,
        char_count: 5,
        content_hash: engine_rag::sha256(b"alpha"),
        locator: json!({"kind":"pdf","page":1}),
        node_path: vec![],
        metadata: json!({}),
        embedding: engine_rag::embed_for_revision("alpha", model),
    };
    let (first, second) = (chunk(a.id, "1"), chunk(b.id, "2"));
    db.insert_revision(&mut writer, &a).await?;
    db.set_current_revision(&mut writer, doc, a.id).await?;
    db.insert_chunks(&mut writer, old_model, std::slice::from_ref(&first))
        .await?;
    db.mark_revision_parsed(&mut writer, a.id).await?;
    // Section-only expansion: the source has two Table children before the
    // valid Section. Neither those children nor reverse edges can consume the cap.
    let mut child = chunk(a.id, "1");
    child.ordinal = 1;
    child.locator = json!({"kind":"pdf","page":2});
    db.insert_chunks(&mut writer, old_model, std::slice::from_ref(&child))
        .await?;
    let parent = Uuid::new_v4();
    let nodes = [1, 2, 3, 4].map(|n| store::NodeDraft {
        id: if n == 1 { parent } else { Uuid::new_v4() },
        revision_id: a.id,
        parent_id: (n != 1).then_some(parent),
        node_type: if n == 1 || n == 4 { "SECTION" } else { "TABLE" }.into(),
        ordinal: n,
        locator: json!({"page":if n==4 {2} else {n}}),
        text: None,
        meta: json!({}),
    });
    db.insert_nodes(&mut writer, &nodes).await?;
    db.sync_document_nodes(&mut writer, pid.0, doc, a.id, &nodes)
        .await?;
    let filter = SearchFilter::default();
    let ids = [first.id];
    let mut query = store::ChunkRelationQuery {
        project_id: pid.0,
        chunk_ids: &ids,
        rel_types: &[],
        direction: "OUT",
        min_confidence: 1.0,
        limit: 1,
        filter: &filter,
    };
    let relations = db.section_relations(&mut writer, query.clone()).await?;
    assert_eq!(relations.len(), 1);
    assert_eq!(relations[0].dst_chunk_id, child.id);
    query.direction = "IN";
    assert!(db.section_relations(&mut writer, query).await?.is_empty());
    db.insert_revision(&mut writer, &b).await?;
    let stale = db.insert_parse_run(&mut writer, b.id, "test", "1").await?;
    db.supersede_pending_revision(&mut writer, doc).await?;
    db.insert_revision(&mut writer, &c).await?;
    db.supersede_pending_revision(&mut writer, doc).await?;
    assert!(db.reopen_unparsed_revision(&mut writer, doc, b.id).await?);
    assert!(!db.own_parse_generation(&mut writer, b.id, stale).await?);
    let fresh = db.insert_parse_run(&mut writer, b.id, "test", "1").await?;
    assert!(db.own_parse_generation(&mut writer, b.id, fresh).await?);
    store::commit(writer).await?;

    let filter = SearchFilter::default();
    let scope = |id| SearchFilter {
        revision_id: Some(id),
        ..Default::default()
    };
    let mut reader = db.begin_retrieval_snapshot(pid).await?;
    assert_eq!(
        db.search_scope_counts(&mut reader, pid.0, &scope(b.id))
            .await?,
        (1, 0, 0, 0)
    );
    assert_eq!(
        db.search_scope_counts(&mut reader, pid.0, &scope(Uuid::new_v4()))
            .await?,
        (0, 0, 0, 0)
    );
    // A predates coverage measurements. It is not a fully measured revision.
    assert_eq!(
        db.search_scope_counts(&mut reader, pid.0, &filter).await?,
        (1, 1, 0, 1)
    );
    let lexical = db
        .search_lexical(&mut reader, pid.0, "alpha", &filter, 10)
        .await?;
    assert_eq!(lexical[0].revision_id, a.id);
    // While the lexical reader remains open, commit a switch on another connection.
    let mut writer = db.begin_scoped(pid).await?;
    db.lock_index_publication(&mut writer, pid.0).await?;
    assert!(db.lock_document(&mut writer, doc).await?);
    db.activate_revision(&mut writer, doc, b.id).await?;
    db.insert_chunks(&mut writer, new_model, std::slice::from_ref(&second))
        .await?;
    db.mark_revision_parsed(&mut writer, b.id).await?;
    db.update_parse_run(
        &mut writer,
        fresh,
        "SUCCEEDED",
        &json!({"coverage": {"needs_review": true}}),
        None,
    )
    .await?;
    let build = db.create_index_build(&mut writer, pid.0, new_model).await?;
    db.update_index_build(&mut writer, build, "READY", 1, None)
        .await?;
    assert!(
        db.activate_index_build(&mut writer, pid.0, build, None)
            .await?
    );
    store::commit(writer).await?;

    assert_eq!(
        db.active_embedding_model(&mut reader, pid.0).await?.0,
        old_model
    );
    let vectors = db
        .search_vector(&mut reader, pid.0, old_model, &first.embedding, &filter, 10)
        .await?;
    assert_eq!(vectors[0].revision_id, a.id);
    let ids = [first.id, second.id];
    let graph = db.chunks_by_ids(&mut reader, pid.0, &ids, &filter).await?;
    assert_eq!(graph.len(), 1);
    assert_eq!(graph[0].revision_id, a.id);
    store::commit(reader).await?;

    let mut after = db.begin_retrieval_snapshot(pid).await?;
    assert_eq!(
        db.search_scope_counts(&mut after, pid.0, &filter).await?,
        (1, 1, 1, 0)
    );
    assert_eq!(
        db.search_scope_counts(&mut after, pid.0, &scope(a.id))
            .await?,
        (1, 1, 0, 1)
    );
    assert_eq!(
        db.active_embedding_model(&mut after, pid.0).await?.0,
        new_model
    );
    assert_eq!(
        db.chunks_by_ids(&mut after, pid.0, &ids, &filter).await?[0].revision_id,
        b.id
    );
    assert_eq!(
        db.complete_revision_model(&mut after, pid.0, a.id, Some(new_model))
            .await?,
        Some((old_model, "1".into()))
    );
    assert_eq!(
        db.complete_revision_model(&mut after, pid.0, b.id, Some(new_model))
            .await?,
        Some((new_model, "2".into()))
    );
    store::commit(after).await?;

    // Another owner still looking at an empty list, or at another build,
    // must refresh. A refused switch cannot deactivate the incumbent.
    let mut owner = db.begin_scoped(pid).await?;
    let alternative = db.create_index_build(&mut owner, pid.0, new_model).await?;
    assert!(
        !db.activate_index_build(&mut owner, pid.0, alternative, Some(build))
            .await?
    );
    db.update_index_build(&mut owner, alternative, "READY", 1, None)
        .await?;
    for stale in [None, Some(Uuid::new_v4())] {
        assert!(
            !db.activate_index_build(&mut owner, pid.0, alternative, stale)
                .await?
        );
        assert_eq!(
            db.active_index_build_id(&mut owner, pid.0).await?,
            Some(build)
        );
    }
    assert!(
        db.activate_index_build(&mut owner, pid.0, alternative, Some(build))
            .await?
    );
    assert_eq!(
        db.active_index_build_id(&mut owner, pid.0).await?,
        Some(alternative)
    );
    owner.rollback().await?;
    Ok(())
}
