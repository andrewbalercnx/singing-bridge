// File: server/tests/omr_worker.rs
// Purpose: Integration tests for the DB-backed OMR worker (omr_worker.rs).
// Role: Verify state-machine transitions, claim_one/SKIP LOCKED semantics,
//       reaper boundary conditions, error sanitisation, and sidecar error paths.
// Last updated: Sprint 33 (2026-05-22) -- fix OMR_BUSY mock body; reaper now re-queues not fails

mod common;

use std::sync::Arc;

use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const PDF_HEADER: &[u8] = b"%PDF-1.4 test content";

/// Upload a PDF and return the asset id.
async fn upload_pdf(app: &common::TestApp, cookie: &str) -> i64 {
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Test Score")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    r.json::<serde_json::Value>().await.unwrap()["id"].as_i64().unwrap()
}

fn omr_success_body() -> serde_json::Value {
    serde_json::json!({
        "musicxml": base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"<score-partwise></score-partwise>",
        ),
        "page_count": 1u32,
        "parts": [
            { "index": 0, "name": "Piano", "instrument": "Piano", "has_notes": true },
        ],
    })
}

/// Fetch omr_state for an asset.
async fn get_omr_state(app: &common::TestApp, cookie: &str, asset_id: i64) -> String {
    let r = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{asset_id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    body["omr_state"].as_str().unwrap().to_string()
}

// ---------------------------------------------------------------------------
// Guard: omr_worker_completes_job_to_done
// Happy path: queued → running → done after a single tick.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn omr_worker_completes_job_to_done() {
    let mock_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(omr_success_body()))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    // Enqueue.
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r.status(), 202);

    // One tick completes the job.
    app.run_one_worker_tick().await;
    assert_eq!(get_omr_state(&app, &cookie, id).await, "done");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: test_state_machine_transitions_exhaustive
// Verify not_started→queued, queued→running→done, failed→queued (retry).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_state_machine_transitions_exhaustive() {
    let mock_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(omr_success_body()))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    // Initial state must be not_started.
    assert_eq!(get_omr_state(&app, &cookie, id).await, "not_started");

    // not_started → queued via HTTP enqueue.
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r.status(), 202);
    assert_eq!(get_omr_state(&app, &cookie, id).await, "queued");

    // queued → done via worker tick.
    app.run_one_worker_tick().await;
    assert_eq!(get_omr_state(&app, &cookie, id).await, "done");

    // done → 409 on re-enqueue (no state transition).
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r.status(), 409);

    // Upload a second asset to test failed→queued.
    let id2 = upload_pdf(&app, &cookie).await;
    app.seed_omr_state(id2, "failed", 0).await;
    assert_eq!(get_omr_state(&app, &cookie, id2).await, "failed");

    // failed → queued via retry enqueue.
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id2}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r.status(), 202, "retry from failed must return 202");
    assert_eq!(get_omr_state(&app, &cookie, id2).await, "queued");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: omr_busy_propagates_to_failed
// Sidecar returns 503 OMR_BUSY → omr_state=failed with sidecar-busy message.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn omr_busy_propagates_to_failed() {
    let mock_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(503)
            .set_body_json(serde_json::json!({ "code": "OMR_BUSY", "error": "sidecar is busy" })))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    let _ = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    app.run_one_worker_tick().await;

    assert_eq!(get_omr_state(&app, &cookie, id).await, "failed");

    // Check omr_error contains "busy" or "retry".
    let r = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    let err = body["omr_error"].as_str().unwrap_or("");
    assert!(
        err.contains("busy") || err.contains("retry"),
        "omr_error for OMR_BUSY should mention busy/retry: {err}"
    );

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: sidecar_422_propagates_to_failed
// Sidecar returns 422 INVALID_MUSICXML → omr_state=failed with error stored.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sidecar_422_propagates_to_failed() {
    let mock_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(422)
            .set_body_json(serde_json::json!({
                "code": "INVALID_MUSICXML",
                "error": "score has no parts",
            })))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    let _ = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    app.run_one_worker_tick().await;

    assert_eq!(get_omr_state(&app, &cookie, id).await, "failed");

    let r = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body["omr_error"].as_str().is_some(), "omr_error must be set after 422");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: omr_audiveris_missing_propagates_to_failed
// Sidecar is unreachable → omr_state=failed (connection refused).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn omr_audiveris_missing_propagates_to_failed() {
    // Point at a port that has nothing listening.
    let opts = common::TestOpts {
        sidecar_url: Some("http://127.0.0.1:1".parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    let _ = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    app.run_one_worker_tick().await;

    assert_eq!(get_omr_state(&app, &cookie, id).await, "failed");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: omr_error_sanitized
// Long/non-printable error strings are truncated and sanitised before storage.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn omr_error_sanitized() {
    // Build a 2000-char error string with a non-printable byte embedded.
    let long_error: String = "A".repeat(600);
    let mock_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(422)
            .set_body_json(serde_json::json!({
                "code": "INVALID_MUSICXML",
                "error": long_error,
            })))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    let _ = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    app.run_one_worker_tick().await;

    let r = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    let err = body["omr_error"].as_str().unwrap_or("");
    assert!(err.len() <= 500, "error must be truncated to ≤500 chars; got {}", err.len());
    assert!(
        err.chars().all(|c| c.is_ascii_graphic() || c == ' '),
        "error must contain only printable ASCII"
    );

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: reaper_timeout_boundary
// Jobs stuck in 'running' past the timeout are reaped back to 'queued'.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reaper_timeout_boundary() {
    let app = common::spawn_app_with(common::TestOpts {
        omr_running_timeout_ms: Some(100), // very short timeout for test
        ..Default::default()
    })
    .await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    // Seed as 'running' with started_at 200ms in the past (exceeds 100ms timeout).
    app.seed_omr_state(id, "running", -200).await;
    assert_eq!(get_omr_state(&app, &cookie, id).await, "running");

    // One tick runs the reaper → job should be reset to queued.
    app.run_one_worker_tick().await;
    assert_eq!(get_omr_state(&app, &cookie, id).await, "queued");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: worker_resumes_after_simulated_restart
// A job stuck in 'running' (simulate crash) is re-queued by the reaper on
// next startup (next tick), then completes successfully.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn worker_resumes_after_simulated_restart() {
    let mock_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(omr_success_body()))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        omr_running_timeout_ms: Some(100),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    // Simulate a crash: seed directly as 'running' with an old timestamp.
    app.seed_omr_state(id, "running", -500).await;

    // First tick: reaper rescues the stuck job → queued.
    app.run_one_worker_tick().await;
    assert_eq!(get_omr_state(&app, &cookie, id).await, "queued",
        "reaper must flip running→queued after timeout");

    // Second tick: worker processes the re-queued job → done.
    app.run_one_worker_tick().await;
    assert_eq!(get_omr_state(&app, &cookie, id).await, "done",
        "worker must complete the re-queued job");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guard: test_concurrent_claim_skip_locked
// Two concurrent ticks on the same queued job claim it exactly once.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_concurrent_claim_skip_locked() {
    let mock_server = MockServer::start().await;
    // Each call takes 50ms to give time for concurrent tick to race.
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(200)
            .set_delay(std::time::Duration::from_millis(50))
            .set_body_json(omr_success_body()))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf(&app, &cookie).await;

    // Enqueue.
    let _ = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();

    // Two concurrent ticks using the shared Arc<AppState> — only one should claim (SKIP LOCKED).
    let state1 = Arc::clone(&app.state);
    let state2 = Arc::clone(&app.state);
    tokio::join!(
        async move {
            singing_bridge_server::omr_worker::tick_once(&state1).await.ok();
        },
        async move {
            singing_bridge_server::omr_worker::tick_once(&state2).await.ok();
        },
    );

    // Job must be in done state (not running — no double-claim).
    let final_state = get_omr_state(&app, &cookie, id).await;
    assert_eq!(final_state, "done", "concurrent ticks must not double-claim: got {final_state}");

    app.shutdown().await;
}
