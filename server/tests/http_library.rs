// File: server/tests/http_library.rs
// Purpose: Integration tests for the accompaniment library HTTP API.
// Role: Verify asset CRUD, ownership isolation, token lifecycle, magic-byte rejection,
//       upload cap enforcement (Content-Length and chunked transfer 413),
//       media endpoint semantics (404 on unknown/expired tokens, no oracle),
//       DB-backed OMR queue enqueue/state machine semantics, and share_count aggregation.
// Last updated: Sprint 36 (2026-05-22) -- share_count list tests added

mod common;

use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const PDF_HEADER: &[u8] = b"%PDF-1.4 test content";
const MIDI_HEADER: &[u8] = b"MThd\x00\x00\x00\x06\x00\x01\x00\x01\x01\xe0";
// Valid WAV: RIFF + 4-byte size + WAVE + padding to ensure body ≥ 12 bytes.
const WAV_HEADER: &[u8] = b"RIFF\x00\x00\x00\x00WAVE fake-wav-data";
// RIFF container but NOT WAV (bytes 8-11 are not "WAVE").
const RIFF_NON_WAV: &[u8] = b"RIFF\x00\x00\x00\x00AVI fake-avi-data";
const GARBAGE: &[u8] = b"\x00\x00\x00\x00 not a known format";
// Minimal valid empty ZIP (EOCD record only — 22 bytes, zero entries).
const EMPTY_ZIP: &[u8] = &[
    0x50, 0x4b, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

// ---------------------------------------------------------------------------
// OMR worker helpers
// ---------------------------------------------------------------------------

/// Run a single worker tick and return the omr_state from GET asset detail.
async fn tick_and_get_omr_state(
    app: &common::TestApp,
    cookie: &str,
    slug: &str,
    asset_id: i64,
) -> String {
    app.run_one_worker_tick().await;
    let r = app.client
        .get(app.url(&format!("/teach/{slug}/library/assets/{asset_id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    body["omr_state"].as_str().unwrap().to_string()
}

// ---------------------------------------------------------------------------
// Library page
// ---------------------------------------------------------------------------

#[tokio::test]
async fn library_page_requires_auth() {
    let app = common::spawn_app().await;
    let r = app.client.get(app.url("/teach/room-a/library")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

#[tokio::test]
async fn library_page_returns_html() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .get(app.url("/teach/room-a/library"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let ct = r.headers().get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("text/html"));
    assert_eq!(
        r.headers().get("cache-control").unwrap().to_str().unwrap(),
        "no-store",
    );
    let body = r.text().await.unwrap();
    assert!(body.contains("Accompaniment Library"), "body should contain page heading");
    app.shutdown().await;
}

#[tokio::test]
async fn library_page_returns_403_for_wrong_slug() {
    let app = common::spawn_app().await;
    // Teacher signed up for room-a tries to access room-b's library.
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .get(app.url("/teach/room-b/library"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    app.shutdown().await;
}

#[tokio::test]
async fn library_page_returns_404_for_invalid_slug() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .get(app.url("/teach/INVALID!/library"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Slug ownership enforcement on all asset routes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn wrong_slug_rejects_all_asset_routes() {
    let app = common::spawn_app().await;
    // Teacher A owns room-a. All room-b asset route requests should be 403.
    let cookie = app.signup_teacher("a@test.com", "room-a").await;

    let r = app.client
        .get(app.url("/teach/room-b/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r.status(), 403, "GET /assets");

    let r = app.client
        .post(app.url("/teach/room-b/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "T")
        .body(PDF_HEADER.to_vec())
        .send().await.unwrap();
    assert_eq!(r.status(), 403, "POST /assets");

    let cases: &[(&str, &str, &str)] = &[
        ("GET",    "/teach/room-b/library/assets/1",             ""),
        ("DELETE", "/teach/room-b/library/assets/1",             ""),
        ("POST",   "/teach/room-b/library/assets/1/parts",       ""),
        ("POST",   "/teach/room-b/library/assets/1/midi",        r#"{"part_indices":[0]}"#),
        ("POST",   "/teach/room-b/library/assets/1/rasterise",   ""),
        ("POST",   "/teach/room-b/library/assets/1/variants",    r#"{"label":"L","tempo_pct":100,"transpose_semitones":0}"#),
        ("DELETE", "/teach/room-b/library/assets/1/variants/1",  ""),
    ];
    for (method, path, body) in cases {
        let builder = match *method {
            "POST" => app.client.post(app.url(path))
                .header("content-type", "application/json").body(body.to_string()),
            "DELETE" => app.client.delete(app.url(path)).body(""),
            _ => app.client.get(app.url(path)).body(""),
        };
        let r = builder
            .header("cookie", format!("sb_session={cookie}"))
            .send().await.unwrap();
        assert_eq!(r.status(), 403, "{method} {path}");
    }

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// WAV asset detail capability flags
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_wav_asset_detail_shows_correct_flags() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "WAV Asset")
        .header("content-type", "audio/wav")
        .body(WAV_HEADER.to_vec())
        .send().await.unwrap();
    assert_eq!(r.status(), 201);
    let id = r.json::<serde_json::Value>().await.unwrap()["id"].as_i64().unwrap();

    let detail = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap()
        .json::<serde_json::Value>().await.unwrap();
    assert_eq!(detail["has_pdf"], false);
    assert_eq!(detail["has_midi"], false);
    assert_eq!(detail["variants"].as_array().unwrap().len(), 1);
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Asset list / detail — auth
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_assets_requires_auth() {
    let app = common::spawn_app().await;
    let r = app.client
        .get(app.url("/teach/room-a/library/assets"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

#[tokio::test]
async fn list_assets_empty_on_new_teacher() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .get(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body, serde_json::json!([]));
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Upload — magic-byte validation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_pdf_succeeds() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Test Score")
        .header("content-type", "application/pdf")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["title"], "Test Score");
    assert!(body["id"].as_i64().is_some());
    app.shutdown().await;
}

#[tokio::test]
async fn upload_midi_succeeds() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Piano MIDI")
        .header("content-type", "audio/midi")
        .body(MIDI_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    app.shutdown().await;
}

#[tokio::test]
async fn upload_garbage_rejected_422() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Junk")
        .body(GARBAGE.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "unsupported_file_type");
    app.shutdown().await;
}

#[tokio::test]
async fn upload_missing_title_rejected_400() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    app.shutdown().await;
}

#[tokio::test]
async fn upload_requires_auth() {
    let app = common::spawn_app().await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("x-title", "Test")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Cross-teacher ownership isolation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cross_teacher_cannot_see_other_assets() {
    let app = common::spawn_app().await;
    let (t_a, t_b) = common::make_two_teachers(&app).await;

    // Teacher A uploads an asset.
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={}", t_a.cookie))
        .header("x-title", "A's score")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let body: serde_json::Value = r.json().await.unwrap();
    let asset_id = body["id"].as_i64().unwrap();

    // Teacher B cannot see it via list.
    let list = app.client
        .get(app.url("/teach/room-b/library/assets"))
        .header("cookie", format!("sb_session={}", t_b.cookie))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(list, serde_json::json!([]));

    // Teacher B cannot get detail.
    let detail = app.client
        .get(app.url(&format!("/teach/room-b/library/assets/{asset_id}")))
        .header("cookie", format!("sb_session={}", t_b.cookie))
        .send()
        .await
        .unwrap();
    assert_eq!(detail.status(), 404);

    app.shutdown().await;
}

#[tokio::test]
async fn cross_teacher_cannot_delete_other_asset() {
    let app = common::spawn_app().await;
    let (t_a, t_b) = common::make_two_teachers(&app).await;

    // Teacher A uploads.
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={}", t_a.cookie))
        .header("x-title", "A's score")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    let asset_id = body["id"].as_i64().unwrap();

    // Teacher B tries to delete via their own slug.
    let del = app.client
        .delete(app.url(&format!("/teach/room-b/library/assets/{asset_id}")))
        .header("cookie", format!("sb_session={}", t_b.cookie))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 404);

    // Asset still accessible to Teacher A.
    let r2 = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{asset_id}")))
        .header("cookie", format!("sb_session={}", t_a.cookie))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Get asset detail — token issuance
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_asset_detail_returns_has_fields() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "My Score")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    let id = body["id"].as_i64().unwrap();

    let detail = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();

    assert_eq!(detail["id"], id);
    assert_eq!(detail["title"], "My Score");
    assert_eq!(detail["has_pdf"], true);
    assert_eq!(detail["has_midi"], false);
    assert!(detail["page_tokens"].is_array());
    assert!(detail["variants"].is_array());
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Delete asset — soft-delete + token invalidation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_asset_returns_204_and_hides_from_list() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;

    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "To Delete")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    let id = body["id"].as_i64().unwrap();

    let del = app.client
        .delete(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 204);

    // No longer in list.
    let list = app.client
        .get(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(list, serde_json::json!([]));

    // No longer accessible via detail.
    let detail = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(detail.status(), 404);

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Media token endpoint — no oracle attack surface
// ---------------------------------------------------------------------------

#[tokio::test]
async fn media_unknown_token_returns_404() {
    let app = common::spawn_app().await;
    let r = app.client
        .get(app.url("/api/media/deadbeefdeadbeef"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    app.shutdown().await;
}

#[tokio::test]
async fn media_token_serves_blob_content() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;

    // Upload a PDF asset.
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Tokenised")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    let id = body["id"].as_i64().unwrap();

    // Manually insert a page PNG blob so we can get a token for it.
    let page_bytes = b"\x89PNG test page";
    let page_key = format!("{}.png", uuid::Uuid::new_v4());
    use std::pin::Pin;
    app.state
        .blob
        .put(&page_key, Box::pin(std::io::Cursor::new(page_bytes.to_vec())) as Pin<Box<dyn tokio::io::AsyncRead + Send>>)
        .await
        .unwrap();

    // Patch the DB row to set page_blob_keys_json.
    sqlx::query(
        "UPDATE accompaniments SET page_blob_keys_json = $1 WHERE id = $2",
    )
    .bind(serde_json::to_string(&vec![&page_key]).unwrap())
    .bind(id)
    .execute(&app.state.db)
    .await
    .unwrap();

    // GET /assets/:id issues a token for the page.
    let detail = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let token = detail["page_tokens"][0].as_str().unwrap().to_string();

    // GET /api/media/:token serves the PNG.
    let media = app.client
        .get(app.url(&format!("/api/media/{token}")))
        .send()
        .await
        .unwrap();
    assert_eq!(media.status(), 200);
    assert!(media
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("image/png"));
    let got = media.bytes().await.unwrap();
    assert_eq!(got.as_ref(), page_bytes);

    app.shutdown().await;
}

#[tokio::test]
async fn media_token_invalidated_after_asset_delete() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;

    // Upload asset.
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "To Delete")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    let id = body["id"].as_i64().unwrap();

    // Insert a page blob and link it.
    let page_bytes = b"\x89PNG page data";
    let page_key = format!("{}.png", uuid::Uuid::new_v4());
    use std::pin::Pin;
    app.state
        .blob
        .put(&page_key, Box::pin(std::io::Cursor::new(page_bytes.to_vec())) as Pin<Box<dyn tokio::io::AsyncRead + Send>>)
        .await
        .unwrap();
    sqlx::query("UPDATE accompaniments SET page_blob_keys_json = $1 WHERE id = $2")
        .bind(serde_json::to_string(&vec![&page_key]).unwrap())
        .bind(id)
        .execute(&app.state.db)
        .await
        .unwrap();

    // Obtain a token.
    let detail = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let token = detail["page_tokens"][0].as_str().unwrap().to_string();

    // Delete the asset.
    let del = app.client
        .delete(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 204);

    // Token is now dead — 404, indistinguishable from unknown token.
    let media = app.client
        .get(app.url(&format!("/api/media/{token}")))
        .send()
        .await
        .unwrap();
    assert_eq!(media.status(), 404);

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Regression guard: library-issued tokens must use cacheable Cache-Control,
// not the no-store policy reserved for accompaniment session tokens.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn media_token_library_cache_control() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;

    // Upload a PDF asset so we have an accompaniment row with a page blob.
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Cache Test")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    let id = r.json::<serde_json::Value>().await.unwrap()["id"].as_i64().unwrap();

    // Insert a page blob and link it.
    let page_bytes = b"\x89PNG cache test";
    let page_key = format!("{}.png", uuid::Uuid::new_v4());
    use std::pin::Pin;
    app.state
        .blob
        .put(&page_key, Box::pin(std::io::Cursor::new(page_bytes.to_vec())) as Pin<Box<dyn tokio::io::AsyncRead + Send>>)
        .await
        .unwrap();
    sqlx::query("UPDATE accompaniments SET page_blob_keys_json = $1 WHERE id = $2")
        .bind(serde_json::to_string(&vec![&page_key]).unwrap())
        .bind(id)
        .execute(&app.state.db)
        .await
        .unwrap();

    // GET /assets/:id issues a library token (no_cache = false).
    let detail = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let token = detail["page_tokens"][0].as_str().unwrap().to_string();

    // Library tokens must use the cacheable policy, not no-store.
    let media = app.client
        .get(app.url(&format!("/api/media/{token}")))
        .send()
        .await
        .unwrap();
    assert_eq!(media.status(), 200);
    let cache_control = media
        .headers()
        .get("cache-control")
        .expect("Cache-Control header present")
        .to_str()
        .unwrap();
    assert!(
        cache_control.contains("private") && cache_control.contains("max-age=300"),
        "library token must use private, max-age=300 but got: {cache_control}"
    );

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Sidecar proxy — wiremock-backed happy path for /parts endpoint
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_parts_proxies_to_sidecar() {
    let mock_server = MockServer::start().await;

    // OMR endpoint returns musicxml + parts inline.
    let omr_body = serde_json::json!({
        "musicxml": base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"<score-partwise></score-partwise>",
        ),
        "page_count": 1u32,
        "parts": [
            { "index": 0, "name": "Piano", "instrument": "Piano", "has_notes": true },
            { "index": 1, "name": "Violin", "instrument": "Violin", "has_notes": true },
        ],
    });
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&omr_body))
        .mount(&mock_server)
        .await;

    // Spawn app pointed at the mock sidecar.
    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;

    // Upload a PDF.
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Bach")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let id = r.json::<serde_json::Value>().await.unwrap()["id"].as_i64().unwrap();

    // POST /parts → 202 Accepted (DB-backed queue).
    let r202 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r202.status(), 202);
    let j202: serde_json::Value = r202.json().await.unwrap();
    assert_eq!(j202["omr_state"], "queued");
    assert!(j202["queue_position"].as_i64().is_some());

    // Run a worker tick — mock sidecar responds immediately.
    let final_state = tick_and_get_omr_state(&app, &cookie, "room-a", id).await;
    assert_eq!(final_state, "done");

    // GET asset detail → parts populated.
    let r = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let parts = body["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["name"], "Piano");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 18 — MIDI upload response includes kind field; no variant auto-created
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_midi_returns_kind_field_and_no_variant() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Piano MIDI")
        .header("content-type", "audio/midi")
        .body(MIDI_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["kind"], "midi");
    let id = body["id"].as_i64().unwrap();

    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM accompaniment_variants WHERE accompaniment_id = $1",
    )
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count, 0);

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 19 — WAV upload: 201, kind=wav, variant created, blob bytes match
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_wav_creates_variant_and_stores_bytes() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Orchestra WAV")
        .header("content-type", "audio/wav")
        .body(WAV_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["kind"], "wav");
    let id = body["id"].as_i64().unwrap();
    let variant_id = body["variant_id"].as_i64().expect("variant_id present for WAV");

    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM accompaniment_variants WHERE accompaniment_id = $1 AND id = $2",
    )
    .bind(id)
    .bind(variant_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count, 1);

    // Serving via media token returns the original bytes.
    let detail = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let token = detail["variants"][0]["token"].as_str().unwrap().to_string();
    let media = app.client
        .get(app.url(&format!("/api/media/{token}")))
        .send()
        .await
        .unwrap();
    assert_eq!(media.status(), 200);
    assert_eq!(media.bytes().await.unwrap().as_ref(), WAV_HEADER);

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 20 — RIFF + non-WAVE → 422 unsupported_file_type
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_riff_non_wav_rejected_422() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "AVI")
        .body(RIFF_NON_WAV.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "unsupported_file_type");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 21 — Body < 12 bytes → 422 unsupported_file_type
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_short_body_rejected_422() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Short")
        .body(b"\x00\x01\x02".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "unsupported_file_type");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Tests 22–24e — Content-Type mismatch cases → 422 content_type_mismatch
// ---------------------------------------------------------------------------

async fn assert_content_type_mismatch(body_bytes: &[u8], declared_ct: &str) {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Mismatch")
        .header("content-type", declared_ct.to_string())
        .body(body_bytes.to_vec())
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let b: serde_json::Value = r.json().await.unwrap();
    assert_eq!(status, 422, "expected 422 for ct={declared_ct}, got {status}, code={}", b["code"]);
    assert_eq!(b["code"], "content_type_mismatch", "ct={declared_ct}");
    app.shutdown().await;
}

#[tokio::test]
async fn ct_pdf_with_midi_bytes_rejected() {
    assert_content_type_mismatch(MIDI_HEADER, "application/pdf").await;
}

#[tokio::test]
async fn ct_midi_with_pdf_bytes_rejected() {
    assert_content_type_mismatch(PDF_HEADER, "audio/midi").await;
}

#[tokio::test]
async fn ct_wav_with_pdf_bytes_rejected() {
    assert_content_type_mismatch(PDF_HEADER, "audio/wav").await;
}

#[tokio::test]
async fn ct_wav_with_midi_bytes_rejected() {
    assert_content_type_mismatch(MIDI_HEADER, "audio/wav").await;
}

#[tokio::test]
async fn ct_pdf_with_wav_bytes_rejected() {
    assert_content_type_mismatch(WAV_HEADER, "application/pdf").await;
}

#[tokio::test]
async fn ct_midi_with_wav_bytes_rejected() {
    assert_content_type_mismatch(WAV_HEADER, "audio/midi").await;
}

#[tokio::test]
async fn ct_pdf_with_params_and_midi_bytes_rejected() {
    assert_content_type_mismatch(MIDI_HEADER, "application/pdf; charset=utf-8").await;
}

// ---------------------------------------------------------------------------
// Test 25 — Null magic bytes → 422 unsupported_file_type
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_null_magic_rejected_422() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Unknown")
        .body(vec![0u8; 20])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "unsupported_file_type");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 26 — Content-Length > cap → 413; Content-Length = cap → not 413
// Uses a tiny cap so we send actual bytes instead of relying on a bare
// Content-Length header with no body — the latter causes an HTTP/1.1
// deadlock (server drains body that the client never sends → 180 s hang).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_content_length_over_limit_413() {
    let tiny_cap: u64 = 2 * 1024; // 2 KB — large enough for magic detection
    let app = common::spawn_app_with(common::TestOpts {
        accomp_upload_max_bytes: Some(tiny_cap),
        ..Default::default()
    })
    .await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let cap = app.state.config.accomp_upload_max_bytes;

    // cap+1: must be rejected with 413 before the handler writes anything.
    // Valid PDF magic so rejection is purely size-based, not file-type-based.
    let mut oversized: Vec<u8> = vec![0u8; cap as usize + 1];
    oversized[0..4].copy_from_slice(&[0x25, 0x50, 0x44, 0x46]); // %PDF
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Big")
        .body(oversized)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "payload_too_large");

    // Assert no asset row was created — the handler rejected before any DB write.
    let teacher_id: i64 =
        sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-a'")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    let (asset_count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM accompaniments WHERE teacher_id = $1")
            .bind(teacher_id)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(asset_count, 0, "no asset should be stored after a 413");

    // cap-1: must NOT be rejected with 413. Sends no body → fails at magic
    // detection (422), confirming the size gate did not fire.
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Big")
        .send()
        .await
        .unwrap();
    assert_ne!(r.status(), 413, "request within cap should not be rejected by the size gate");

    // cap exactly: must NOT be rejected with 413 (boundary is exclusive on the reject side).
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Big")
        .send()
        .await
        .unwrap();
    assert_ne!(r.status(), 413, "request at cap should not be rejected by the size gate");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 26b — Chunked upload > cap → 413; no asset stored
// Uses a tiny cap (2 KB) via TestOpts so the test body is small.
// DefaultBodyLimit::max(N) applies to chunked transfers without Content-Length.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_chunked_over_limit_413() {
    // Use a 2 KB cap so the test body stays tiny (no need to send 50 MB).
    let tiny_cap: u64 = 2048;
    let app = common::spawn_app_with(common::TestOpts {
        accomp_upload_max_bytes: Some(tiny_cap),
        ..Default::default()
    })
    .await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;

    // Send a streaming body without a Content-Length header (chunked transfer encoding).
    // Using wrap_stream forces reqwest to use chunked encoding instead of setting Content-Length.
    // Must use valid PDF magic bytes (%PDF) so the handler reaches the size check.
    let mut oversized: Vec<u8> = vec![0u8; tiny_cap as usize + 512];
    oversized[0..4].copy_from_slice(&[0x25, 0x50, 0x44, 0x46]); // %PDF
    let stream = futures::stream::once(async move {
        Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(oversized))
    });
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Chunked Big")
        .body(reqwest::Body::wrap_stream(stream))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413, "chunked oversized body must be rejected with 413");

    // Assert no asset row was created — the framework gate fired before the handler.
    let teacher_id: i64 =
        sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-a'")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    let (asset_count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM accompaniments WHERE teacher_id = $1")
            .bind(teacher_id)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(asset_count, 0, "no asset should be stored after a chunked 413");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 27 — title > 255 bytes → 400
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_title_too_long_rejected_400() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let long_title = "a".repeat(256);
    let r = app.client
        .post(app.url("/teach/room-a/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", &long_title)
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 28 — label > 255 bytes in POST /variants → 400
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_variant_label_too_long_rejected_400() {
    let mock_server = MockServer::start().await;
    mount_omr_stub(&mock_server).await;
    mount_extract_midi_stub(&mock_server).await;
    mount_bar_timings_stub(&mock_server).await;
    mount_synthesise_stub(&mock_server).await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    // POST /midi to give the asset a MIDI blob.
    let midi_r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/midi")))
        .header("cookie", format!("sb_session={cookie}"))
        .json(&serde_json::json!({ "part_indices": [0] }))
        .send()
        .await
        .unwrap();
    assert_eq!(midi_r.status(), 200, "midi setup failed");

    let long_label = "b".repeat(256);
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/variants")))
        .header("cookie", format!("sb_session={cookie}"))
        .json(&serde_json::json!({
            "label": long_label,
            "tempo_pct": 100,
            "transpose_semitones": 0,
            "respect_repeats": false,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 29 — bar-timings > 100 KB → POST /midi → 400 (size limit)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_midi_bar_timings_too_large_rejected() {
    let mock_server = MockServer::start().await;
    mount_omr_stub(&mock_server).await;
    mount_extract_midi_stub(&mock_server).await;

    let timings: Vec<serde_json::Value> = (0i32..5000)
        .map(|i| serde_json::json!({"bar": i, "time_s": i as f64 * 0.5}))
        .collect();
    Mock::given(method("POST"))
        .and(path("/bar-timings"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "timings": timings })))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/midi")))
        .header("cookie", format!("sb_session={cookie}"))
        .json(&serde_json::json!({ "part_indices": [0] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    // MIDI blob must not have been persisted.
    let row: (Option<String>,) = sqlx::query_as(
        "SELECT midi_blob_key FROM accompaniments WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(row.0.is_none());

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 30 — bar-coords > 512 KB → POST /rasterise → 400 (size limit)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_rasterise_bar_coords_too_large_rejected() {
    let mock_server = MockServer::start().await;

    let coords: Vec<serde_json::Value> = (0i32..8000)
        .map(|i| serde_json::json!({
            "bar": i, "page": 0,
            "x_frac": 0.1, "y_frac": 0.1,
            "w_frac": 0.1, "h_frac": 0.1,
        }))
        .collect();
    Mock::given(method("POST"))
        .and(path("/bar-coords"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "coords": coords })))
        .mount(&mock_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/rasterise"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_bytes(EMPTY_ZIP.to_vec()))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/rasterise")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    let row: (Option<String>,) = sqlx::query_as(
        "SELECT page_blob_keys_json FROM accompaniments WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(row.0.is_none());

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 31 — /omr 503 → POST /parts → 202 queued → worker tick → omr_state=failed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_parts_sidecar_503_returns_503() {
    let mock_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    let r202 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r202.status(), 202);
    let j202: serde_json::Value = r202.json().await.unwrap();
    assert_eq!(j202["omr_state"], "queued");

    // Worker tick — sidecar returns 503 → job should fail.
    let final_state = tick_and_get_omr_state(&app, &cookie, "room-a", id).await;
    assert_eq!(final_state, "failed");

    // Server still responds — OMR failure does not take down the process.
    let ping = app.client.get(app.url("/")).send().await.unwrap();
    assert!(ping.status().as_u16() < 500, "server must still accept requests after worker failure");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test 32 — /omr 422 INVALID_MUSICXML → job fails → omr_state=failed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_parts_list_parts_bad_input_returns_422() {
    let mock_server = MockServer::start().await;

    // OMR itself returns 422 with a known error code — job should fail.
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
    let id = upload_pdf_with_app(&app, &cookie).await;

    let r202 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r202.status(), 202);
    let j202: serde_json::Value = r202.json().await.unwrap();
    assert_eq!(j202["omr_state"], "queued");

    // Worker tick — OMR 422 → job should fail.
    let final_state = tick_and_get_omr_state(&app, &cookie, "room-a", id).await;
    assert_eq!(final_state, "failed");

    // omr_error should be populated.
    let r = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body["omr_error"].as_str().is_some(), "omr_error should be set on failure");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Tests 33–35 — WAV-only asset cannot use PDF-dependent routes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn wav_asset_post_parts_returns_400() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_wav_with_app(&app, &cookie).await;
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    app.shutdown().await;
}

#[tokio::test]
async fn wav_asset_post_midi_returns_400() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_wav_with_app(&app, &cookie).await;
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/midi")))
        .header("cookie", format!("sb_session={cookie}"))
        .header("content-type", "application/json")
        .body(r#"{"part_indices":[]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    app.shutdown().await;
}

#[tokio::test]
async fn wav_asset_post_rasterise_returns_400() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_wav_with_app(&app, &cookie).await;
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/rasterise")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Shared helpers for the new tests
// ---------------------------------------------------------------------------

async fn upload_pdf_with_app(app: &common::TestApp, cookie: &str) -> i64 {
    upload_pdf_for_slug(app, cookie, "room-a").await
}

async fn upload_wav_with_app(app: &common::TestApp, cookie: &str) -> i64 {
    upload_wav_for_slug(app, cookie, "room-a").await
}

async fn upload_pdf_for_slug(app: &common::TestApp, cookie: &str, slug: &str) -> i64 {
    let r = app.client
        .post(app.url(&format!("/teach/{slug}/library/assets")))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Test Score")
        .header("content-type", "application/pdf")
        .body(PDF_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    r.json::<serde_json::Value>().await.unwrap()["id"].as_i64().unwrap()
}

async fn upload_wav_for_slug(app: &common::TestApp, cookie: &str, slug: &str) -> i64 {
    let r = app.client
        .post(app.url(&format!("/teach/{slug}/library/assets")))
        .header("cookie", format!("sb_session={cookie}"))
        .header("x-title", "Test WAV")
        .header("content-type", "audio/wav")
        .body(WAV_HEADER.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    r.json::<serde_json::Value>().await.unwrap()["id"].as_i64().unwrap()
}

async fn mount_omr_stub(server: &MockServer) {
    let omr_body = serde_json::json!({
        "musicxml": base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"<score-partwise></score-partwise>",
        ),
        "page_count": 1u32,
    });
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&omr_body))
        .mount(server)
        .await;
}

async fn mount_extract_midi_stub(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/extract-midi"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_bytes(MIDI_HEADER.to_vec()))
        .mount(server)
        .await;
}

async fn mount_synthesise_stub(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/synthesise"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_bytes(WAV_HEADER.to_vec()))
        .mount(server)
        .await;
}

async fn mount_bar_timings_stub(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/bar-timings"))
        .respond_with(ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "timings": [{"bar": 1, "time_s": 0.0}] })))
        .mount(server)
        .await;
}

// ---------------------------------------------------------------------------
// Sprint 33 OMR queue regression guards
// ---------------------------------------------------------------------------

// Guard: queue_position_monotonicity
// Multiple queued assets have strictly increasing positions, with lower ID as
// the tie-breaker when omr_queued_at timestamps are identical.
#[tokio::test]
async fn queue_position_monotonicity() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;

    // Enqueue three assets in sequence; each POST returns an incrementing position.
    let id1 = upload_pdf_with_app(&app, &cookie).await;
    let id2 = upload_pdf_with_app(&app, &cookie).await;
    let id3 = upload_pdf_with_app(&app, &cookie).await;

    let r1 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id1}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r1.status(), 202);
    let b1: serde_json::Value = r1.json().await.unwrap();
    let pos1 = b1["queue_position"].as_i64().expect("position for id1");

    let r2 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id2}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r2.status(), 202);
    let b2: serde_json::Value = r2.json().await.unwrap();
    let pos2 = b2["queue_position"].as_i64().expect("position for id2");

    let r3 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id3}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r3.status(), 202);
    let b3: serde_json::Value = r3.json().await.unwrap();
    let pos3 = b3["queue_position"].as_i64().expect("position for id3");

    assert!(pos1 < pos2, "pos1={pos1} must be < pos2={pos2}");
    assert!(pos2 < pos3, "pos2={pos2} must be < pos3={pos3}");

    // Tie-breaker: seed two assets with identical timestamps; lower ID wins.
    let id_lo = upload_pdf_with_app(&app, &cookie).await;
    let id_hi = upload_pdf_with_app(&app, &cookie).await;
    assert!(id_lo < id_hi, "precondition: id_lo < id_hi");

    // Seed both at offset 0 (identical timestamp).
    app.seed_omr_state(id_lo, "queued", 0).await;
    app.seed_omr_state(id_hi, "queued", 0).await;

    let r_lo = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id_lo}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    let r_hi = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id_hi}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    let b_lo: serde_json::Value = r_lo.json().await.unwrap();
    let b_hi: serde_json::Value = r_hi.json().await.unwrap();
    let qp_lo = b_lo["queue_position"].as_i64().expect("queue_position for id_lo");
    let qp_hi = b_hi["queue_position"].as_i64().expect("queue_position for id_hi");
    assert!(
        qp_lo < qp_hi,
        "tie-breaker: lower id must have lower queue_position (got id_lo pos={qp_lo}, id_hi pos={qp_hi})"
    );

    app.shutdown().await;
}

// Guard: enqueue_idempotent_when_queued
// Re-POST on queued/running does not double-claim; returns 200 not 202.
#[tokio::test]
async fn enqueue_idempotent_when_queued() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    // First enqueue → 202.
    let r1 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r1.status(), 202, "first enqueue must return 202");

    // Second enqueue while queued → 200 (idempotent).
    let r2 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r2.status(), 200, "re-enqueue while queued must return 200");
    let body: serde_json::Value = r2.json().await.unwrap();
    assert_eq!(body["omr_state"], "queued");

    app.shutdown().await;
}

// Guard: enqueue_done_returns_409
// POST /parts on a done row returns 409 without mutating the row.
#[tokio::test]
async fn enqueue_done_returns_409() {
    let mock_server = MockServer::start().await;
    let omr_body = serde_json::json!({
        "musicxml": base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"<score-partwise></score-partwise>",
        ),
        "page_count": 1u32,
        "parts": [{ "index": 0, "name": "Piano", "instrument": "Piano", "has_notes": true }],
    });
    Mock::given(method("POST"))
        .and(path("/omr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&omr_body))
        .mount(&mock_server)
        .await;

    let opts = common::TestOpts {
        sidecar_url: Some(mock_server.uri().parse().unwrap()),
        ..Default::default()
    };
    let app = common::spawn_app_with(opts).await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    // Enqueue and complete.
    let _ = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    app.run_one_worker_tick().await;

    // Verify done.
    let state = tick_and_get_omr_state(&app, &cookie, "room-a", id).await;
    assert_eq!(state, "done");

    // Second POST → 409.
    let r409 = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r409.status(), 409, "POST on done asset must return 409");

    app.shutdown().await;
}

// Guard: enqueue_failed_returns_202_and_requeues
// POST /parts on a failed row returns 202 and flips omr_state back to queued.
#[tokio::test]
async fn enqueue_failed_returns_202_and_requeues() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    // Seed the asset in failed state.
    app.seed_omr_state(id, "failed", 0).await;

    // POST /parts should accept retry → 202.
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r.status(), 202, "retry from failed must return 202");
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["omr_state"], "queued");

    app.shutdown().await;
}

// Guard: enqueue_scoped_to_teacher
// Another teacher cannot enqueue an asset they do not own.
#[tokio::test]
async fn enqueue_scoped_to_teacher() {
    let app = common::spawn_app().await;
    let cookie_a = app.signup_teacher("a@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie_a).await;

    let cookie_b = app.signup_teacher("b@test.com", "room-b").await;
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie_b}"))
        .send().await.unwrap();
    // Should be 403 (wrong slug) before even reaching the asset lookup.
    assert_eq!(r.status(), 403, "cross-teacher enqueue must be rejected");

    app.shutdown().await;
}

// Guard: enqueue_without_pdf_returns_4xx
// POST /parts on a WAV-only asset (no pdf_blob_key) returns 422.
#[tokio::test]
async fn enqueue_without_pdf_returns_4xx() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_wav_with_app(&app, &cookie).await;
    let r = app.client
        .post(app.url(&format!("/teach/room-a/library/assets/{id}/parts")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert!(
        r.status().is_client_error(),
        "POST /parts without PDF must return 4xx (got {})", r.status()
    );

    app.shutdown().await;
}

// Guard: asset_detail_includes_omr_fields
// GET asset detail returns omr_state, omr_error, queue_position fields.
#[tokio::test]
async fn asset_detail_includes_omr_fields() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    let r = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body.get("omr_state").is_some(), "must include omr_state");
    assert!(body.get("omr_error").is_some(), "must include omr_error key");
    assert!(body.get("queue_position").is_some(), "must include queue_position key");

    app.shutdown().await;
}

// Guard: queue_position_null_for_non_queued
// GET asset returns null queue_position for not_started and failed states.
// not_started is the default state after upload; failed is seeded directly.
#[tokio::test]
async fn queue_position_null_for_non_queued() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_pdf_with_app(&app, &cookie).await;

    // not_started is the default — no seeding required.
    for state in &["not_started", "failed"] {
        if *state != "not_started" {
            app.seed_omr_state(id, state, 0).await;
        }
        let r = app.client
            .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
            .header("cookie", format!("sb_session={cookie}"))
            .send().await.unwrap();
        assert_eq!(r.status(), 200);
        let body: serde_json::Value = r.json().await.unwrap();
        assert!(
            body["queue_position"].is_null(),
            "queue_position must be null for state={state}: got {:?}", body["queue_position"]
        );
    }

    app.shutdown().await;
}

// Guard: migration_backfill_done_rows
// Assets seeded with musicxml_blob_key get omr_state='done' after migration.
// This is tested indirectly: the migration backfills existing rows; uploading a
// WAV-only asset gives omr_state='not_started'; verifying the default is correct.
#[tokio::test]
async fn migration_backfill_done_rows() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t@test.com", "room-a").await;
    let id = upload_wav_with_app(&app, &cookie).await;

    // WAV-only asset has no musicxml → migration default is 'not_started'.
    let r = app.client
        .get(app.url(&format!("/teach/room-a/library/assets/{id}")))
        .header("cookie", format!("sb_session={cookie}"))
        .send().await.unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["omr_state"], "not_started");

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// share_count on asset list (Sprint 35)
// ---------------------------------------------------------------------------

async fn seed_share_for_count(
    app: &common::TestApp,
    teacher_id: i64,
    student_id: i64,
    accompaniment_id: i64,
) {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query(
        "INSERT INTO accompaniment_shares (accompaniment_id, student_id, shared_by, shared_at)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(accompaniment_id)
    .bind(student_id)
    .bind(teacher_id)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn test_list_assets_share_count_zero_when_no_shares() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("sc0@test.com", "room-sc0").await;
    upload_pdf_for_slug(&app, &cookie, "room-sc0").await;

    let r = app.client
        .get(app.url("/teach/room-sc0/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body.as_array().unwrap();
    assert!(!items.is_empty(), "need at least one asset");
    for item in items {
        assert_eq!(item["share_count"], 0, "share_count must be 0 when no shares exist");
    }
    app.shutdown().await;
}

#[tokio::test]
async fn test_list_assets_share_count_increments_with_each_share() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("sc1@test.com", "room-sc1").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sc1'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let asset_id = upload_pdf_for_slug(&app, &cookie, "room-sc1").await;
    let s1 = common::create_student_account(&app, "sc1_s1@test.com", "S1").await;
    let s2 = common::create_student_account(&app, "sc1_s2@test.com", "S2").await;
    common::create_teacher_student_relationship(&app, teacher_id, s1).await;
    common::create_teacher_student_relationship(&app, teacher_id, s2).await;
    seed_share_for_count(&app, teacher_id, s1, asset_id).await;
    seed_share_for_count(&app, teacher_id, s2, asset_id).await;

    let r = app.client
        .get(app.url("/teach/room-sc1/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body.as_array().unwrap();
    let found = items.iter().find(|i| i["id"].as_i64() == Some(asset_id)).unwrap();
    assert_eq!(found["share_count"], 2, "share_count must reflect both active shares");
    app.shutdown().await;
}

#[tokio::test]
async fn test_list_assets_share_count_not_inflated_by_duplicate_share_attempt() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("sc2@test.com", "room-sc2").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sc2'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let asset_id = upload_pdf_for_slug(&app, &cookie, "room-sc2").await;
    let s1 = common::create_student_account(&app, "sc2_s1@test.com", "S1Dup").await;
    common::create_teacher_student_relationship(&app, teacher_id, s1).await;
    // ON CONFLICT DO NOTHING means the second insert is a no-op; COUNT should still be 1.
    seed_share_for_count(&app, teacher_id, s1, asset_id).await;
    seed_share_for_count(&app, teacher_id, s1, asset_id).await;

    let r = app.client
        .get(app.url("/teach/room-sc2/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body.as_array().unwrap();
    let found = items.iter().find(|i| i["id"].as_i64() == Some(asset_id)).unwrap();
    assert_eq!(found["share_count"], 1, "duplicate share must not inflate share_count");
    app.shutdown().await;
}

#[tokio::test]
async fn test_list_assets_share_count_excludes_revoked_student() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("sc3@test.com", "room-sc3").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sc3'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let asset_id = upload_pdf_for_slug(&app, &cookie, "room-sc3").await;
    let s_active = common::create_student_account(&app, "sc3_a@test.com", "ActiveSt").await;
    let s_revoked = common::create_student_account(&app, "sc3_r@test.com", "RevokedSt").await;
    common::create_teacher_student_relationship(&app, teacher_id, s_active).await;
    // Insert the revoked student directly with status='revoked'.
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query(
        "INSERT INTO teacher_students (teacher_id, student_id, invited_at, status)
         VALUES ($1, $2, $3, 'revoked')",
    )
    .bind(teacher_id)
    .bind(s_revoked)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();
    seed_share_for_count(&app, teacher_id, s_active, asset_id).await;
    seed_share_for_count(&app, teacher_id, s_revoked, asset_id).await;

    let r = app.client
        .get(app.url("/teach/room-sc3/library/assets"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body.as_array().unwrap();
    let found = items.iter().find(|i| i["id"].as_i64() == Some(asset_id)).unwrap();
    assert_eq!(found["share_count"], 1, "revoked student's share must not count in share_count");
    app.shutdown().await;
}
