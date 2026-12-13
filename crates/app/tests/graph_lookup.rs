//! SQL の複数シード・プロジェクト分離を検証。専用 DB、終了時ロールバック。
use contracts::GraphProjectionMode;
use domain::ProjectId;
use serde_json::json;
use store::{NewDocument, NodeDraft, Store};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires a migrated disposable FUMISHIRU_JOB_TEST_DATABASE_URL"]
async fn all_section_keys_are_resolved_and_body_is_not_a_label() {
    let db = Store::connect(&std::env::var("FUMISHIRU_JOB_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap()
        .with_projection_mode(GraphProjectionMode::Live);
    let project = ProjectId(Uuid::new_v4());
    let mut tx = db.begin_scoped(project).await.unwrap();
    let document = Uuid::new_v4();
    let revision = Uuid::new_v4();
    db.insert_document(
        &mut tx,
        &NewDocument {
            id: document,
            project_id: project.0,
            doc_type: "BASIC_DESIGN".into(),
            title: "節検索".into(),
            business_domain: None,
            acl_groups: vec![],
        },
    )
    .await
    .unwrap();
    let nodes = [1, 2, 3].map(|page| NodeDraft {
        id: Uuid::new_v4(),
        revision_id: revision,
        parent_id: None,
        node_type: "SECTION".into(),
        locator: json!({"page":page}),
        ordinal: page,
        text: Some("本文のみ".to_string()),
        meta: json!({}),
    });
    db.sync_document_nodes(&mut tx, project.0, document, revision, &nodes)
        .await
        .unwrap();
    let keys: Vec<_> = nodes.iter().map(|node| node.id.to_string()).collect();
    let matches = db
        .graph_entities_by_natural_keys(&mut tx, project.0, &["Section".to_string()], &keys)
        .await
        .unwrap();
    assert_eq!(matches.len(), 3);
    assert!(matches
        .iter()
        .any(|row| row.id == nodes[1].id && row.name == "節検索 / p.2"));
    assert!(matches.iter().all(|row| !row.name.contains("本文のみ")));
    assert!(db
        .graph_entities_by_natural_keys(&mut tx, Uuid::new_v4(), &["Section".to_string()], &keys)
        .await
        .unwrap()
        .is_empty());

    let b = Uuid::new_v4();
    db.supersede_document_revision(&mut tx, project.0, document, revision, b)
        .await
        .unwrap();
    let b_node = NodeDraft {
        id: Uuid::new_v4(),
        revision_id: b,
        parent_id: None,
        node_type: "SECTION".into(),
        locator: json!({"page":4}),
        ordinal: 4,
        text: None,
        meta: json!({}),
    };
    db.sync_document_nodes(&mut tx, project.0, document, b, &[b_node])
        .await
        .unwrap();
    db.supersede_document_revision(&mut tx, project.0, document, b, revision)
        .await
        .unwrap();
    db.sync_document_nodes(&mut tx, project.0, document, revision, &nodes)
        .await
        .unwrap();
    let events = db.claim_graph_events(&mut tx, "g3", 100).await.unwrap();
    assert_eq!(events.len(), 9);
    assert!(events.windows(2).all(|w| w[0].seq < w[1].seq));
    assert!(events[..5].iter().all(|e| !e.apply_now));
    assert!(events[5..].iter().all(|e| e.apply_now));
    assert_eq!(events[5].payload["old_revision"], json!(b));
    let mut other = db.begin_scoped(project).await.unwrap();
    assert!(!db.try_projection_lock(&mut other, project.0).await.unwrap());
    assert!(db
        .try_projection_lock(&mut other, Uuid::new_v4())
        .await
        .unwrap());
    other.rollback().await.unwrap();
    let mut children = nodes.clone();
    let root = Uuid::from_u128(u128::MAX);
    children[0].id = root;
    children[1].parent_id = Some(root);
    children[2].parent_id = Some(root);
    db.sync_document_nodes(&mut tx, project.0, document, revision, &children)
        .await
        .unwrap();
    let graph = db
        .graph_subgraph(&mut tx, project.0, root, 1, 2)
        .await
        .unwrap();
    assert_eq!(graph.nodes[0].id, root);
    assert_eq!(graph.nodes.len(), 2);
    assert_eq!(graph.edges.len(), 1);
    assert!(graph.has_more);
    let all = db
        .graph_subgraph(&mut tx, project.0, root, 1, 3)
        .await
        .unwrap();
    assert!(!all.has_more);

    // All labels tie, including similarity; the 51st entry must still be reachable.
    let repeated = (0..51)
        .map(|ordinal| NodeDraft {
            id: Uuid::new_v4(),
            revision_id: revision,
            parent_id: None,
            node_type: "REGION".into(),
            locator: json!({"kind":"xlsx","sheet":"同名","range":"A1:B2"}),
            ordinal,
            text: None,
            meta: json!({}),
        })
        .collect::<Vec<_>>();
    db.sync_document_nodes(&mut tx, project.0, document, revision, &repeated)
        .await
        .unwrap();
    let first = db
        .graph_search_entities(&mut tx, project.0, "同名", Some("Region"), 50, None)
        .await
        .unwrap();
    assert_eq!(first.len(), 50);
    let anchor = first.last().unwrap();
    let last = db
        .graph_search_entities(
            &mut tx,
            project.0,
            "同名",
            Some("Region"),
            50,
            Some((&anchor.name, anchor.id)),
        )
        .await
        .unwrap();
    assert_eq!(last.len(), 1);
    assert!(last[0].id > anchor.id);
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a migrated disposable FUMISHIRU_JOB_TEST_DATABASE_URL"]
async fn rebuild_status_cannot_cross_abort_or_roll_back_after_cutover() {
    let db = Store::connect(&std::env::var("FUMISHIRU_JOB_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let project = ProjectId(Uuid::new_v4());
    let mut tx = db.begin_scoped(project).await.unwrap();
    assert!(db.try_projection_lock(&mut tx, project.0).await.unwrap());
    let mut snapshot = db.begin_graph_snapshot(project).await.unwrap();
    assert_eq!(
        db.graph_project_counts(&mut snapshot, project.0)
            .await
            .unwrap(),
        (0, 0)
    );
    snapshot.rollback().await.unwrap();
    let build = Uuid::new_v4();
    db.create_projection_build(&mut tx, build, project.0, "shadow", 0)
        .await
        .unwrap();
    assert!(db
        .update_projection_build(&mut tx, build, "VERIFYING", 0, 0, None)
        .await
        .unwrap());
    assert!(db
        .abort_projection_build(&mut tx, project.0)
        .await
        .unwrap()
        .is_some());
    assert!(!db
        .update_projection_build(&mut tx, build, "READY", 0, 0, None)
        .await
        .unwrap());
    assert!(!db
        .update_projection_build(&mut tx, build, "FAILED", 0, 0, None)
        .await
        .unwrap());
    let build = Uuid::new_v4();
    db.create_projection_build(&mut tx, build, project.0, "shadow2", 0)
        .await
        .unwrap();
    for state in ["VERIFYING", "READY", "SWITCHED"] {
        assert!(db
            .update_projection_build(&mut tx, build, state, 0, 0, Some(0.0))
            .await
            .unwrap());
        if state != "VERIFYING" {
            assert!(db
                .abort_projection_build(&mut tx, project.0)
                .await
                .unwrap()
                .is_none());
        }
    }
    assert!(!db
        .update_projection_build(&mut tx, build, "FAILED", 0, 0, None)
        .await
        .unwrap());
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a migrated disposable FUMISHIRU_JOB_TEST_DATABASE_URL"]
async fn optional_projection_preserves_backlog_and_fences_until_verified_rebuild(
) -> Result<(), store::StoreError> {
    let off = Store::connect(&std::env::var("FUMISHIRU_JOB_TEST_DATABASE_URL").unwrap())
        .await?
        .with_projection_mode(GraphProjectionMode::Off);
    let paused = off
        .clone()
        .with_projection_mode(GraphProjectionMode::Paused);
    let live = off.clone().with_projection_mode(GraphProjectionMode::Live);
    let project = ProjectId(Uuid::new_v4());
    let pid = project.0;
    let mut tx = off.begin_scoped(project).await?;
    let doc = Uuid::new_v4();
    let rev = Uuid::new_v4();
    off.insert_document(
        &mut tx,
        &NewDocument {
            id: doc,
            project_id: pid,
            doc_type: "BASIC_DESIGN".into(),
            title: "構造の投影".into(),
            business_domain: None,
            acl_groups: vec![],
        },
    )
    .await?;
    let mut nodes = [1, 2].map(|page| NodeDraft {
        id: Uuid::new_v4(),
        revision_id: rev,
        parent_id: None,
        node_type: "SECTION".into(),
        locator: json!({"page":page}),
        ordinal: page,
        text: None,
        meta: json!({}),
    });
    nodes[1].parent_id = Some(nodes[0].id);
    off.sync_document_nodes(&mut tx, pid, doc, rev, &nodes)
        .await?;
    assert_eq!(off.graph_project_counts(&mut tx, pid).await?, (2, 1));
    assert_eq!(off.pending_event_count(&mut tx, pid).await?, 0);
    assert_eq!(off.projection_gap(&mut tx, pid).await?, Some(1));

    paused
        .sync_document_nodes(&mut tx, pid, doc, rev, &nodes)
        .await?;
    assert_eq!(paused.pending_event_count(&mut tx, pid).await?, 3);
    assert!(paused
        .claim_graph_events(&mut tx, "waiting", 10)
        .await?
        .is_empty());
    assert!(live
        .claim_graph_events(&mut tx, "fenced", 10)
        .await?
        .is_empty());
    off.sync_document_nodes(&mut tx, pid, doc, rev, &nodes)
        .await?;
    assert_eq!(off.pending_event_count(&mut tx, pid).await?, 3);
    assert_eq!(off.projection_gap(&mut tx, pid).await?, Some(2));

    let build = Uuid::new_v4();
    let head = live.graph_outbox_head_seq(&mut tx, pid).await?;
    live.create_projection_build(&mut tx, build, pid, "shadow", head)
        .await?;
    for state in ["VERIFYING", "READY", "SWITCHED"] {
        assert!(
            !live
                .acknowledge_projection_rebuild(&mut tx, pid, build, 2)
                .await?
        );
        assert!(
            live.update_projection_build(&mut tx, build, state, 2, 1, Some(0.0))
                .await?
        );
    }
    assert!(
        !live
            .acknowledge_projection_rebuild(&mut tx, pid, build, 1)
            .await?
    );
    for _ in 0..2 {
        assert!(
            live.acknowledge_projection_rebuild(&mut tx, pid, build, 2)
                .await?
        );
    }
    assert_eq!(live.projection_gap(&mut tx, pid).await?, None);
    let stale = live.claim_graph_events(&mut tx, "resume", 10).await?;
    assert_eq!(stale.len(), 3);
    for event in stale {
        assert!(!event.apply_now);
        for _ in 0..2 {
            live.mark_event_published(&mut tx, event.event_id).await?;
        }
    }
    assert_eq!(live.pending_event_count(&mut tx, pid).await?, 0);
    paused
        .sync_document_nodes(&mut tx, pid, doc, rev, &nodes)
        .await?;
    assert!(paused
        .claim_graph_events(&mut tx, "paused", 10)
        .await?
        .is_empty());
    let fresh = live.claim_graph_events(&mut tx, "live", 10).await?;
    assert_eq!(fresh.len(), 3);
    for event in fresh {
        assert!(event.apply_now);
        live.mark_event_published(&mut tx, event.event_id).await?;
    }
    off.supersede_document_revision(&mut tx, pid, doc, rev, Uuid::new_v4())
        .await?;
    assert_eq!(off.graph_project_counts(&mut tx, pid).await?, (0, 0));
    assert_eq!(off.projection_gap(&mut tx, pid).await?, Some(3));
    off.sync_document_nodes(&mut tx, pid, doc, rev, &nodes)
        .await?;
    assert_eq!(off.tombstone_document(&mut tx, pid, doc).await?, 2);
    assert_eq!(off.tombstone_document(&mut tx, pid, doc).await?, 0);
    assert_eq!(off.graph_project_counts(&mut tx, pid).await?, (0, 0));
    assert_eq!(off.projection_gap(&mut tx, pid).await?, Some(5));
    assert_eq!(off.pending_event_count(&mut tx, pid).await?, 0);
    tx.rollback().await?;
    Ok(())
}
