//! SQL の複数シード・プロジェクト分離を検証。専用 DB、終了時ロールバック。
use domain::ProjectId;
use serde_json::json;
use store::{NewDocument, NodeDraft, Store};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires a migrated disposable FUMISHIRU_JOB_TEST_DATABASE_URL"]
async fn all_section_keys_are_resolved_and_body_is_not_a_label() {
    let db = Store::connect(&std::env::var("FUMISHIRU_JOB_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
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
