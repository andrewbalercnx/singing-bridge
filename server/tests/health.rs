// File: server/tests/health.rs
// Purpose: Integration tests for the GET /healthz endpoint.
// Role: Verify db/blob/sidecar probes, OMR worker liveness field, shutdown 503.
// Last updated: Sprint 33 (2026-05-22) -- add omr_worker liveness guards

mod common;

use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

// ---------------------------------------------------------------------------
// Guard: healthz_no_worker_handle_field_absent
// When omr_worker_handle OnceLock is unset (test harness default),
// the healthz JSON must NOT include an "omr_worker" field.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn healthz_no_worker_handle_field_absent() {
    let mock_server = MockServer::start().await;
    // Mount /healthz and /ping on the mock sidecar.
    Mock::given(method("GET"))
        .and(path("/healthz"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "status": "ok" })))
        .mount(&mock_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/ping"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;

    let r = app.client.get(app.url("/healthz")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["status"], "ok");
    assert!(
        body.get("omr_worker").is_none(),
        "omr_worker field must be absent when OnceLock is unset: {body}"
    );

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: healthz_worker_alive
// When the handle is set and the task is still running, status is "ok"
// and the healthz response is 200 with omr_worker="ok".
// ---------------------------------------------------------------------------

#[tokio::test]
async fn healthz_worker_alive() {
    let mock_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/healthz"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "status": "ok" })))
        .mount(&mock_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/ping"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;

    // Spawn a task that stays alive (pending future) and store the handle.
    let handle = tokio::spawn(async {
        // Sleep forever — simulates a live worker.
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    });
    let _ = app.state.omr_worker_handle.set(handle);

    let r = app.client.get(app.url("/healthz")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["omr_worker"], "ok",
        "omr_worker must be 'ok' when task is alive: {body}");
    assert_eq!(body["status"], "ok");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: healthz_worker_dead
// When the handle is set and the task has finished, healthz returns 503
// and omr_worker="dead".
// ---------------------------------------------------------------------------

#[tokio::test]
async fn healthz_worker_dead() {
    let mock_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/healthz"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "status": "ok" })))
        .mount(&mock_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/ping"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;

    // Spawn a task that exits immediately — simulates a crashed worker.
    let handle = tokio::spawn(async { });
    // Wait for the task to finish.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(handle.is_finished(), "handle must be finished for this test");
    let _ = app.state.omr_worker_handle.set(handle);

    let r = app.client.get(app.url("/healthz")).send().await.unwrap();
    assert_eq!(r.status(), 503,
        "healthz must return 503 when worker is dead: {}", r.status());
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["omr_worker"], "dead",
        "omr_worker must be 'dead' when task has exited: {body}");
    assert_ne!(body["status"], "ok");

    app.shutdown().await;
}
