//! The public contract and the Axum routes must retire features together.
use app::App;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Duration;
use tower::ServiceExt;
use utoipa::OpenApi;

#[tokio::test]
async fn knowledge_only_http_surface() {
    let app = App::from_database_url("postgres://nobody@127.0.0.1:1/none").unwrap();
    let session = api::auth::SessionConfig::new(vec![0; 32], Duration::hours(1), false);
    let router = api::router(app, session);
    let spec = api::openapi::ApiDoc::openapi();
    let project = "/api/v1/projects/{pid}";
    let id = "00000000-0000-0000-0000-000000000000";
    let protected = [
        ("GET", "documents"),
        ("POST", "documents:bulk-import"),
        ("POST", "knowledge/search"),
        ("POST", "retrieval:query"),
        ("GET", "graph/ontology"),
    ];
    for (method, suffix) in protected {
        let path = format!("{project}/{suffix}");
        assert!(spec.paths.paths.contains_key(&path), "{path}");
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path.replace("{pid}", id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }

    for suffix in [
        "impacts",
        "change-inquiries",
        "code/repositories",
        "test/overview",
        "agents",
        "agent-runs",
        "ai/overview",
        "mcp/servers",
        "workflows",
        "approvals",
    ] {
        let path = format!("{project}/{suffix}");
        assert!(!spec.paths.paths.contains_key(&path), "{path}");
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path.replace("{pid}", id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
}
