//! Run against an empty disposable database with the repository migrations and roles.
//! Set FUMISHIRU_JOB_TEST_DATABASE_URL (scheduler) and FUMISHIRU_JOB_TEST_APP_DATABASE_URL (API).
//! Run with cargo test -p app --test worker_claim -- --ignored.

use app::{App, AppError, ParsePage, ParseTarget};
use contracts::JobStatus;
use domain::ProjectId;
use serde_json::json;
use store::{CancelOutcome, NewDocument, NewJob, NewRevision, Store, StoreError};
use uuid::Uuid;

fn assert_lost<T: std::fmt::Debug>(result: Result<T, AppError>) {
    assert!(
        matches!(
            result,
            Err(AppError::Store(StoreError::JobClaimLost { .. }))
        ),
        "{result:?}"
    );
}

#[tokio::test]
#[ignore = "requires FUMISHIRU_JOB_TEST_DATABASE_URL and an empty migrated PostgreSQL database"]
async fn stale_parse_claim_cannot_write_and_cancel_is_atomic() {
    let url = std::env::var("FUMISHIRU_JOB_TEST_DATABASE_URL").expect("disposable database URL");
    let app = App::new(Store::connect(&url).await.unwrap());
    let api_url = std::env::var("FUMISHIRU_JOB_TEST_APP_DATABASE_URL")
        .expect("API role for the same disposable database");
    let api_store = Store::connect(&api_url).await.unwrap();
    let project = ProjectId(Uuid::new_v4());
    let document = Uuid::new_v4();
    let revision = Uuid::new_v4();
    let mut tx = app.store().begin_scoped(project).await.unwrap();
    app.store()
        .insert_document(
            &mut tx,
            &NewDocument {
                id: document,
                project_id: project.0,
                doc_type: "BASIC_DESIGN".into(),
                title: "claim-fence fixture".into(),
                business_domain: None,
                acl_groups: vec![],
            },
        )
        .await
        .unwrap();
    app.store()
        .insert_revision(
            &mut tx,
            &NewRevision {
                id: revision,
                document_id: document,
                source_revision: Some("1".into()),
                content_hash: vec![0; 32],
                object_key: "claim-fence.pdf".into(),
                file_size: 1,
                mime_type: "application/pdf".into(),
                acquired_at: chrono::Utc::now(),
            },
        )
        .await
        .unwrap();
    let parse_run = app
        .store()
        .insert_parse_run(&mut tx, revision, "fixture", "1")
        .await
        .unwrap();
    let job = app.store().enqueue_job(&mut tx, &NewJob {
        project_id: project.0, kind: "DOCUMENT_PARSE".into(), idempotency_key: document.to_string(),
        input: json!({"project_id": project.0, "document_id": document, "revision_id": revision,
                      "parse_run_id": parse_run, "object_key": "claim-fence.pdf"}),
    }).await.unwrap().job;
    store::commit(tx).await.unwrap();
    let first = app.claim_next_job().await.unwrap().unwrap();
    assert_eq!(first.id, job.id);
    let mut first_target = ParseTarget::from_job(&first).unwrap();
    app.begin_parse(&mut first_target, &json!({"parser":"fixture"}))
        .await
        .unwrap();
    assert_eq!(app.requeue_stalled_jobs(-1).await.unwrap(), (1, 0));
    let second = app.claim_next_job().await.unwrap().unwrap();
    assert_eq!(second.id, first.id);
    assert_eq!(second.attempt, first.attempt + 1);

    assert_lost(app.heartbeat_job(project, first.claim()).await);
    assert_lost(
        app.heartbeat_job(ProjectId(Uuid::new_v4()), second.claim())
            .await,
    );
    assert_lost(
        app.mark_job_progress(project, first.claim(), "stale", 1, 1, 1)
            .await,
    );
    assert_lost(
        app.save_checkpoint(project, first.claim(), 9, &json!({"stale":true}))
            .await,
    );
    assert_lost(
        app.finish_job(
            project,
            first.claim(),
            JobStatus::Succeeded,
            vec![],
            json!({}),
        )
        .await,
    );
    assert_lost(
        app.begin_parse(&mut first_target, &json!({"parser":"fixture"}))
            .await,
    );
    assert_lost(app.finish_parse_success(&first_target, 9, 9).await);

    let mut target = ParseTarget::from_job(&second).unwrap();
    app.begin_parse(&mut target, &json!({"parser":"fixture"}))
        .await
        .unwrap();
    let page = ParsePage {
        page: 1,
        nodes: &[],
        chunks: &[],
        evidence: &[],
        files_total: 1,
        chunks_done: 0,
    };
    assert_lost(app.save_parse_page(&first_target, &page).await);
    app.save_parse_page(&target, &page).await.unwrap();
    let (seq, cursor) = app
        .load_checkpoint(project, second.claim())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(cursor["page"], 1);
    assert_eq!(cursor["chunks_done"], 0);
    assert_eq!(cursor["files_total"], 1);
    assert_eq!(cursor["plan_hash"].as_str().unwrap().len(), 64);
    let mut reloaded = ParseTarget::from_job(&second).unwrap();
    assert_eq!(
        app.begin_parse(&mut reloaded, &json!({"parser":"changed"}))
            .await
            .unwrap(),
        None
    );
    assert!(app.save_parse_page(&reloaded, &page).await.is_err());
    assert_eq!(
        app.begin_parse(&mut reloaded, &json!({"parser":"fixture"}))
            .await
            .unwrap(),
        Some((1, 0))
    );
    let mut tx = api_store.begin_scoped(project).await.unwrap();
    assert_eq!(
        api_store.request_job_cancel(&mut tx, job.id).await.unwrap(),
        Some(CancelOutcome::Flagged)
    );
    store::commit(tx).await.unwrap();
    // Model a cancellation arriving right before completion, not just between pages.
    app.finish_parse_success(&target, 9, 9).await.unwrap();

    let mut tx = api_store.begin_scoped(project).await.unwrap();
    let observed = api_store.find_job(&mut tx, job.id).await.unwrap().unwrap();
    assert_eq!(observed.status, "CANCELLED");
    assert_eq!(observed.progress["files_done"], 1);
    let revision_row = api_store
        .find_revision(&mut tx, revision)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revision_row.parse_status, "CANCELLED");
    assert!(revision_row.parsed_at.is_none());
    let audit = api_store.list_audit(&mut tx, project.0, 20).await.unwrap();
    assert!(audit
        .iter()
        .any(|row| row.action == "document.parse.cancelled"));
    assert!(!audit
        .iter()
        .any(|row| row.action == "document.parse.completed"));
    let events = api_store
        .events_since(&mut tx, job.id, 0, 50)
        .await
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|row| row.data["status"] == "CANCELLED")
            .count(),
        1
    );
    assert!(!events.iter().any(|row| row.data["status"] == "SUCCEEDED"));
    store::commit(tx).await.unwrap();
    assert_lost(app.finish_parse_success(&target, 9, 9).await);
    // Recovery also has to complete the parse if the dead worker never comes back.
    for cancellation in [false, true] {
        let mut tx = app.store().begin_scoped(project).await.unwrap();
        let run = app
            .store()
            .insert_parse_run(&mut tx, revision, "fixture", "2")
            .await
            .unwrap();
        let mut input = job.input.clone();
        input["parse_run_id"] = json!(run);
        let next = app
            .store()
            .enqueue_job(
                &mut tx,
                &NewJob {
                    project_id: project.0,
                    kind: "DOCUMENT_PARSE".into(),
                    idempotency_key: run.to_string(),
                    input,
                },
            )
            .await
            .unwrap()
            .job;
        store::commit(tx).await.unwrap();
        let mut worker = app.claim_next_job().await.unwrap().unwrap();
        assert_eq!(worker.id, next.id);
        if !cancellation {
            while worker.attempt < worker.max_attempts {
                assert_eq!(app.requeue_stalled_jobs(-1).await.unwrap(), (1, 0));
                worker = app.claim_next_job().await.unwrap().unwrap();
            }
        }
        app.begin_parse(
            &mut ParseTarget::from_job(&worker).unwrap(),
            &json!({"parser":"fixture"}),
        )
        .await
        .unwrap();
        if cancellation {
            let mut tx = api_store.begin_scoped(project).await.unwrap();
            assert_eq!(
                api_store
                    .request_job_cancel(&mut tx, next.id)
                    .await
                    .unwrap(),
                Some(CancelOutcome::Flagged)
            );
            store::commit(tx).await.unwrap();
        }
        assert_eq!(
            app.requeue_stalled_jobs(-1).await.unwrap(),
            (0, u64::from(!cancellation))
        );
        let expected = if cancellation { "CANCELLED" } else { "FAILED" };
        let mut tx = app.store().begin_scoped(project).await.unwrap();
        assert_eq!(
            app.store()
                .find_job(&mut tx, next.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            expected
        );
        assert_eq!(
            app.store()
                .find_revision(&mut tx, revision)
                .await
                .unwrap()
                .unwrap()
                .parse_status,
            expected
        );
        assert!(app
            .store()
            .events_since(&mut tx, next.id, 0, 50)
            .await
            .unwrap()
            .iter()
            .any(|row| row.data["status"] == expected));
        store::commit(tx).await.unwrap();
    }

    // Reuse the same empty queue: independent tests would compete for claims.
    index_build_claims(&app, &api_store, project).await;
}

async fn index_build_claims(app: &App, api_store: &Store, project: ProjectId) {
    for (outcome, expected_build, expected_job) in [
        ("success", "READY", "SUCCEEDED"),
        ("failure", "FAILED", "FAILED"),
        ("late_cancel", "FAILED", "CANCELLED"),
        ("stalled_cancel", "FAILED", "CANCELLED"),
    ] {
        let mut tx = app.store().begin_scoped(project).await.unwrap();
        let (model, _, revision) = app
            .store()
            .active_embedding_model(&mut tx, project.0)
            .await
            .unwrap();
        let build = app
            .store()
            .create_index_build(&mut tx, project.0, model)
            .await
            .unwrap();
        let job = app.store().enqueue_job(&mut tx, &NewJob {
            project_id: project.0,
            kind: "INDEX_BUILD".into(),
            idempotency_key: format!("index-build:{build}"),
            input: json!({"project_id": project.0, "build_id": build, "model_id": model, "revision": revision}),
        }).await.unwrap().job;
        store::commit(tx).await.unwrap();

        let first = app.claim_next_job().await.unwrap().unwrap();
        assert_eq!(first.id, job.id);
        assert_eq!(app.requeue_stalled_jobs(-1).await.unwrap(), (1, 0));
        let current = app.claim_next_job().await.unwrap().unwrap();
        assert_eq!(current.id, first.id);
        assert_lost(
            app.build_index_batch(project, first.claim(), build, model, &revision, 10)
                .await,
        );
        assert_lost(
            app.finish_index_build(project, first.claim(), build, Some("stale failure"))
                .await,
        );
        assert_lost(
            app.finish_index_build(project, first.claim(), build, None)
                .await,
        );

        app.build_index_batch(project, current.claim(), build, model, &revision, 10)
            .await
            .unwrap();
        if outcome.ends_with("_cancel") {
            let mut tx = api_store.begin_scoped(project).await.unwrap();
            assert_eq!(
                api_store.request_job_cancel(&mut tx, job.id).await.unwrap(),
                Some(CancelOutcome::Flagged)
            );
            store::commit(tx).await.unwrap();
        }
        if outcome == "stalled_cancel" {
            assert_eq!(app.requeue_stalled_jobs(-1).await.unwrap(), (0, 0));
            assert_lost(
                app.finish_index_build(project, current.claim(), build, None)
                    .await,
            );
        } else {
            let failure = (outcome == "failure").then_some("worker error");
            app.finish_index_build(project, current.claim(), build, failure)
                .await
                .unwrap();
        }

        let mut tx = app.store().begin_scoped(project).await.unwrap();
        let index = app
            .store()
            .index_build(&mut tx, build)
            .await
            .unwrap()
            .unwrap();
        let terminal = app
            .store()
            .find_job(&mut tx, job.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(index.status, expected_build, "{outcome}");
        assert_eq!(terminal.status, expected_job, "{outcome}");
        assert!(!index.is_active, "publication requires separate activation");
        let events = app
            .store()
            .events_since(&mut tx, job.id, 0, 50)
            .await
            .unwrap();
        assert_eq!(events.last().unwrap().data["status"], expected_job);
        store::commit(tx).await.unwrap();
    }
}
