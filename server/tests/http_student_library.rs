// File: server/tests/http_student_library.rs
// Purpose: Integration tests for student library HTTP API — upload, own library, shared library,
//          media tokens, teacher share management, and practice recordings FK constraints.
// Role: Integration test suite for student library data layer; all tests green as of Sprint 34.
// Last updated: Sprint 36 (2026-05-22) -- PATCH title tests; content-type rejection; green phase complete

mod common;

use singing_bridge_server::cleanup::run_one_cleanup_cycle;

// Minimal valid WAV: RIFF + WAVE + fmt + data chunk, 44 bytes total.
// byte_rate=44100 at [28..32], b"data" at [36..40], data_size=44100 at [40..44] → 1 second.
fn make_wav_body() -> Vec<u8> {
    let byte_rate: u32 = 44100;
    let data_size: u32 = 44100;
    let mut h = vec![0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data_size).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&44100u32.to_le_bytes());
    h[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_size.to_le_bytes());
    h
}

fn make_mp3_body() -> Vec<u8> {
    // Minimal ID3v2 header + MP3 sync bytes. Not a real MP3 but has correct magic.
    let mut buf = Vec::new();
    buf.extend_from_slice(b"ID3");
    buf.extend_from_slice(&[0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09]); // ID3v2.3, 9 bytes content
    // Fake frame (not a real ID3 frame, just padding to satisfy size)
    buf.extend_from_slice(&[0u8; 9]);
    // MP3 sync frame
    buf.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    buf
}

// -------------------------------------------------------------------------
// Migration FK tests (practice_recordings table)
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_practice_recordings_fk_student_id_required() {
    let app = common::spawn_app().await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let result = sqlx::query(
        "INSERT INTO practice_recordings (student_id, title, created_at) VALUES (99999, 'fk-test', $1)",
    )
    .bind(now)
    .execute(&app.state.db)
    .await;
    assert!(result.is_err(), "should reject invalid student_id FK");
    app.shutdown().await;
}

#[tokio::test]
async fn test_practice_recordings_fk_accompaniment_id_optional() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "fk1@test.com", "FK1").await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let result = sqlx::query(
        "INSERT INTO practice_recordings (student_id, title, accompaniment_id, created_at) VALUES ($1, 'fk-test', NULL, $2)",
    )
    .bind(student_id)
    .bind(now)
    .execute(&app.state.db)
    .await;
    assert!(result.is_ok(), "NULL accompaniment_id should be allowed: {:?}", result.err());
    app.shutdown().await;
}

#[tokio::test]
async fn test_practice_recordings_fk_student_asset_id_optional() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "fk2@test.com", "FK2").await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let result = sqlx::query(
        "INSERT INTO practice_recordings (student_id, title, student_asset_id, created_at) VALUES ($1, 'fk-test', NULL, $2)",
    )
    .bind(student_id)
    .bind(now)
    .execute(&app.state.db)
    .await;
    assert!(result.is_ok(), "NULL student_asset_id should be allowed: {:?}", result.err());
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// POST /api/student/library/upload
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_student_upload_wav_returns_201_with_duration() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "upwav@test.com", "Upwav").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "My WAV")
        .header("content-type", "audio/wav")
        .body(make_wav_body())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body["id"].as_i64().is_some());
    assert!(body["duration_s"].as_i64().is_some(), "WAV duration should be parsed");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_mp3_returns_201() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "upmp3@test.com", "Upmp3").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "My MP3")
        .header("content-type", "audio/mpeg")
        .body(make_mp3_body())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_pdf_returns_400_invalid_mime() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "uppdf@test.com", "Uppdf").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "PDF")
        .header("content-type", "application/pdf")
        .body(b"%PDF-1.4 test".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "invalid_mime");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_mp4_returns_400_invalid_mime() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "upmp4@test.com", "Upmp4").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    // MP4 magic: ftyp at bytes 4..8
    let mp4: &[u8] = b"\x00\x00\x00\x20ftypmp42\x00\x00\x00\x00mp42isom";
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "Video")
        .body(mp4.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "invalid_mime");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_midi_returns_400_invalid_mime() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "upmidi@test.com", "Upmidi").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let midi: &[u8] = b"MThd\x00\x00\x00\x06\x00\x01\x00\x01\x01\xe0";
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "MIDI")
        .body(midi.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "invalid_mime");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_too_large_returns_413() {
    // Use a very small upload cap to avoid sending real 100MB.
    let app = common::spawn_app_with(common::TestOpts {
        student_upload_max_bytes: Some(512),
        ..Default::default()
    })
    .await;
    let student_id = common::create_student_account(&app, "uplg@test.com", "Uplg").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    // Send 513 bytes of fake WAV (magic bytes at start)
    let mut body = vec![0u8; 513];
    body[0..4].copy_from_slice(b"RIFF");
    body[8..12].copy_from_slice(b"WAVE");
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "Big")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("x-title", "Test")
        .body(make_wav_body())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_magic_byte_mismatch_returns_400() {
    // Content-Type says WAV but bytes are PDF
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "mismatch@test.com", "MM").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("content-type", "audio/wav")
        .header("x-title", "Lie")
        .body(b"%PDF-1.4 test".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "invalid_mime");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_content_type_ignored() {
    // Content-Type is generic but magic bytes are valid WAV → should succeed
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "ctign@test.com", "CTIgn").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("content-type", "application/octet-stream")
        .header("x-title", "Octet")
        .body(make_wav_body())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201, "magic bytes should determine MIME, not Content-Type");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_wav_header_too_short_stores_null_duration() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "short@test.com", "Short").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    // Valid RIFF/WAVE magic but < 44 bytes → duration should be NULL
    let short_wav: &[u8] = b"RIFF\x00\x00\x00\x00WAVE";
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "Short")
        .body(short_wav.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body["duration_s"].is_null(), "short WAV header should produce null duration");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_stores_blob_and_row() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "store@test.com", "Store").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "Store Test")
        .body(make_wav_body())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let body: serde_json::Value = r.json().await.unwrap();
    let id = body["id"].as_i64().expect("response should include id");
    // Verify row in DB
    let row: Option<(i64, Option<String>, String)> = sqlx::query_as(
        "SELECT student_id, blob_key, title FROM student_assets WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&app.state.db)
    .await
    .unwrap();
    let (db_student_id, blob_key, title) = row.expect("row should exist");
    assert_eq!(db_student_id, student_id);
    assert!(blob_key.is_some(), "blob_key should be set");
    assert_eq!(title, "Store Test");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_empty_title_400() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "emptitle@test.com", "EmptyTitle").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let wav_body = make_wav_body();
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "")
        .body(wav_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "empty X-Title should return 400");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_whitespace_only_title_400() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "wstitle@test.com", "WsTitle").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let wav_body = make_wav_body();
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", "   ")
        .body(wav_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "whitespace-only X-Title should return 400");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_too_long_title_400() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "longtitle@test.com", "LongTitle").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let wav_body = make_wav_body();
    let long_title = "a".repeat(256); // 256 bytes, over the 255-byte limit
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", &long_title)
        .body(wav_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "256-byte X-Title should return 400");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_title_exactly_255_bytes_ok() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "t255@test.com", "T255").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let wav_body = make_wav_body();
    let title_255 = "a".repeat(255); // exactly at the limit
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", &title_255)
        .body(wav_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201, "255-byte X-Title should be accepted");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_upload_title_multibyte_overflow_400() {
    // "é" is 2 UTF-8 bytes; 128 × "é" = 256 bytes > 255-byte limit.
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "tmulti@test.com", "TMulti").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let wav_body = make_wav_body();
    let title_multibyte = "é".repeat(128); // 256 bytes, 128 chars
    let r = app.client
        .post(app.url("/api/student/library/upload"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("x-title", &title_multibyte)
        .body(wav_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "256-byte multibyte X-Title should return 400");
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// GET /api/student/library/own
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_student_list_own_returns_own_assets() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "list1@test.com", "L1").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .get(app.url("/api/student/library/own"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body["assets"].as_array().is_some(), "should return assets array");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_own_excludes_deleted() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "listdel@test.com", "LD").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    // Insert a deleted asset directly
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, created_at, deleted_at)
         VALUES ($1, 'deleted', 'audio/wav', 1000, $2, $2) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url("/api/student/library/own"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let assets = body["assets"].as_array().unwrap();
    assert!(
        assets.iter().all(|a| a["id"].as_i64() != Some(asset_id)),
        "deleted asset should not appear in list"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_own_cross_isolation() {
    let app = common::spawn_app().await;
    let sid_a = common::create_student_account(&app, "isoa@test.com", "IsoA").await;
    let sid_b = common::create_student_account(&app, "isob@test.com", "IsoB").await;
    let cookie_b = common::issue_student_session(&app, sid_b).await;
    // Insert asset for student A
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id_a,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, created_at)
         VALUES ($1, 'A asset', 'audio/wav', 1000, $2) RETURNING id",
    )
    .bind(sid_a)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // Student B should not see Student A's asset
    let r = app.client
        .get(app.url("/api/student/library/own"))
        .header("cookie", format!("sb_student_session={cookie_b}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let assets = body["assets"].as_array().unwrap();
    assert!(
        assets.iter().all(|a| a["id"].as_i64() != Some(asset_id_a)),
        "student B should not see student A's assets"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_own_includes_media_token() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "tok1@test.com", "Tok1").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    // Insert an asset with a blob_key
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'tokenized', 'audio/wav', 1000, 'test-blob-key', $2)",
    )
    .bind(student_id)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url("/api/student/library/own"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let assets = body["assets"].as_array().unwrap();
    let asset = assets.iter().find(|a| a["title"] == "tokenized").expect("asset should be present");
    assert!(asset["media_token"].as_str().is_some(), "should include media_token field");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_own_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .get(app.url("/api/student/library/own"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_own_omits_blob_purged_assets() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "purged@test.com", "Purged").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    // Insert an asset with blob_key = NULL (blob was purged after cleanup)
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'purged', 'audio/wav', 1000, NULL, $2) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url("/api/student/library/own"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let assets = body["assets"].as_array().unwrap();
    assert!(
        assets.iter().all(|a| a["id"].as_i64() != Some(asset_id)),
        "blob-purged asset (blob_key = NULL) should not appear in list"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_own_cache_control_no_store() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "ccown@test.com", "CCOwn").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .get(app.url("/api/student/library/own"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let cc = r.headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(cc, "no-store", "own library list must carry Cache-Control: no-store");
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// DELETE /api/student/library/own/:id
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_student_delete_own_asset_soft_deletes() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "del1@test.com", "Del1").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'to_delete', 'audio/wav', 1000, 'del-blob', $2) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .delete(app.url(&format!("/api/student/library/own/{asset_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    // Verify soft-deleted (row still exists, deleted_at set)
    let (deleted_at,): (Option<i64>,) = sqlx::query_as(
        "SELECT deleted_at FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(deleted_at.is_some(), "asset should be soft-deleted, not hard-deleted");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_delete_invalidates_media_token() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "delinv@test.com", "DelInv").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let blob_key = "del-inval-blob";
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'invalidate', 'audio/wav', 1000, $2, $3) RETURNING id",
    )
    .bind(student_id)
    .bind(blob_key)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // Issue a token for this asset
    let token_r = app.client
        .get(app.url(&format!("/api/student/library/own/{asset_id}/token")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(token_r.status(), 200);
    let token_body: serde_json::Value = token_r.json().await.unwrap();
    let token = token_body["token"].as_str().unwrap().to_string();
    // Delete the asset
    let del_r = app.client
        .delete(app.url(&format!("/api/student/library/own/{asset_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_r.status(), 204);
    // Token should no longer work
    let media_r = app.client
        .get(app.url(&format!("/api/media/{token}")))
        .send()
        .await
        .unwrap();
    assert_eq!(media_r.status(), 404, "token should be invalidated after asset deletion");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_delete_other_asset_404() {
    let app = common::spawn_app().await;
    let sid_a = common::create_student_account(&app, "dela@test.com", "DelA").await;
    let sid_b = common::create_student_account(&app, "delb@test.com", "DelB").await;
    let cookie_b = common::issue_student_session(&app, sid_b).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id_a,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'A asset', 'audio/wav', 1000, 'blob-a', $2) RETURNING id",
    )
    .bind(sid_a)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .delete(app.url(&format!("/api/student/library/own/{asset_id_a}")))
        .header("cookie", format!("sb_student_session={cookie_b}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "student B cannot delete student A's asset");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_delete_already_deleted_404() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "deldbl@test.com", "DelDbl").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at, deleted_at)
         VALUES ($1, 'already deleted', 'audio/wav', 1000, 'blob-d', $2, $2) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .delete(app.url(&format!("/api/student/library/own/{asset_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "deleting already-deleted asset should return 404");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_delete_null_blob_key_succeeds() {
    // A row whose blob_key was already nulled by cleanup must still soft-delete cleanly.
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "delnull@test.com", "DelNull").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'already purged', 'audio/wav', 1000, NULL, $2) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .delete(app.url(&format!("/api/student/library/own/{asset_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204, "deleting a blob_key=NULL asset should return 204");
    let (deleted_at,): (Option<i64>,) = sqlx::query_as(
        "SELECT deleted_at FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(deleted_at.is_some(), "row should be soft-deleted even when blob_key was NULL");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_delete_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .delete(app.url("/api/student/library/own/1"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// GET /api/student/library/own/:id/token
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_student_asset_token_owner_ok() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "tokown@test.com", "TokOwn").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'tokenize', 'audio/wav', 1000, 'tok-blob', $2) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url(&format!("/api/student/library/own/{asset_id}/token")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body["token"].as_str().is_some(), "response should include token");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_asset_token_is_usable_via_media_endpoint() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "tokusr@test.com", "TokUsr").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let blob_key = "usable-tok-blob";
    // Write a stub blob
    app.state
        .blob
        .put(blob_key, Box::pin(std::io::Cursor::new(b"fake-audio-data" as &[u8])))
        .await
        .unwrap();
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'usable', 'audio/wav', 15, $2, $3) RETURNING id",
    )
    .bind(student_id)
    .bind(blob_key)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let token_r = app.client
        .get(app.url(&format!("/api/student/library/own/{asset_id}/token")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(token_r.status(), 200);
    let token = token_r.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let media_r = app.client
        .get(app.url(&format!("/api/media/{token}")))
        .send()
        .await
        .unwrap();
    assert_eq!(media_r.status(), 200, "issued token should work against media endpoint");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_asset_token_other_student_404() {
    let app = common::spawn_app().await;
    let sid_a = common::create_student_account(&app, "toka2@test.com", "TokA2").await;
    let sid_b = common::create_student_account(&app, "tokb2@test.com", "TokB2").await;
    let cookie_b = common::issue_student_session(&app, sid_b).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'A token', 'audio/wav', 1000, 'tok-a', $2) RETURNING id",
    )
    .bind(sid_a)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url(&format!("/api/student/library/own/{asset_id}/token")))
        .header("cookie", format!("sb_student_session={cookie_b}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "student B cannot get token for student A's asset");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_asset_token_deleted_404() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "tokdel@test.com", "TokDel").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at, deleted_at)
         VALUES ($1, 'deleted', 'audio/wav', 1000, 'tok-del', $2, $2) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url(&format!("/api/student/library/own/{asset_id}/token")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "cannot get token for deleted asset");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_asset_token_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .get(app.url("/api/student/library/own/1/token"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_asset_token_ttl_five_minutes() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "tokttl@test.com", "TokTtl").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let blob_key = "ttl-blob";
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'ttl-test', 'audio/wav', 1000, $2, $3) RETURNING id",
    )
    .bind(student_id)
    .bind(blob_key)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url(&format!("/api/student/library/own/{asset_id}/token")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    let before_issue = std::time::Instant::now();
    assert_eq!(r.status(), 200);
    let token = r.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let after_issue = std::time::Instant::now();
    // Verify token maps to the correct blob_key.
    let (stored_key, _no_cache) = app.state.media_tokens.get_entry(&token)
        .expect("token should be present in store immediately after issuance");
    assert_eq!(stored_key, blob_key, "token should map to the asset blob_key");
    // Assert TTL is approximately 300 s (5 minutes).
    let expires_at = app.state.media_tokens.get_expires_at(&token)
        .expect("expires_at must be present");
    assert!(expires_at >= before_issue + std::time::Duration::from_secs(299),
        "token must expire at least 299 s after issue request began");
    assert!(expires_at <= after_issue + std::time::Duration::from_secs(301),
        "token must expire at most 301 s after issue response was received");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_asset_token_cache_control_no_store() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "ccasset@test.com", "CCAsset").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at)
         VALUES ($1, 'cc-test', 'audio/wav', 1000, 'cc-blob', $2) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url(&format!("/api/student/library/own/{asset_id}/token")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let cc = r.headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(cc, "no-store", "own asset token response must carry Cache-Control: no-store");
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// GET /api/student/library/shared
// -------------------------------------------------------------------------

async fn seed_share(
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
async fn test_student_list_shared_own_shares_only() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_shared@test.com", "room-shared").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-shared'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid_a = common::create_student_account(&app, "shara@test.com", "SharA").await;
    let sid_b = common::create_student_account(&app, "sharb@test.com", "SharB").await;
    let cookie_a = common::issue_student_session(&app, sid_a).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid_a).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid_a, fx.asset_id).await;
    // Student A should see the share
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie_a}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    assert!(!items.is_empty(), "student A should see shared accompaniment");
    // Student B is not shared → their list should be empty
    let cookie_b = common::issue_student_session(&app, sid_b).await;
    let rb = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie_b}"))
        .send()
        .await
        .unwrap();
    assert_eq!(rb.status(), 200);
    let body_b: serde_json::Value = rb.json().await.unwrap();
    let items_b = body_b["shared"].as_array().unwrap();
    assert!(items_b.is_empty(), "student B should see no accompaniments (not shared)");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_has_score_true_when_pages_present() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_hst@test.com", "room-hst").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-hst'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "hst@test.com", "HST").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let item = items.iter().find(|i| i["accompaniment_id"].as_i64() == Some(fx.asset_id))
        .expect("shared accompaniment should be present");
    assert_eq!(item["has_score"], true, "has_score should be true when page_blob_keys_json is set");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_has_score_false_when_pages_null() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_hsfn@test.com", "room-hsfn").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-hsfn'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "hsfn@test.com", "HSFN").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (acc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, created_at) VALUES ($1, 'No pages', $2) RETURNING id",
    )
    .bind(teacher_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    seed_share(&app, teacher_id, sid, acc_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let item = items.iter().find(|i| i["accompaniment_id"].as_i64() == Some(acc_id))
        .expect("shared accompaniment should be present");
    assert_eq!(item["has_score"], false, "has_score should be false when page_blob_keys_json is NULL");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_has_score_false_when_pages_empty_array() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_hsfe@test.com", "room-hsfe").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-hsfe'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "hsfe@test.com", "HSFE").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (acc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, page_blob_keys_json, created_at) VALUES ($1, 'Empty pages', '[]', $2) RETURNING id",
    )
    .bind(teacher_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    seed_share(&app, teacher_id, sid, acc_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let item = items.iter().find(|i| i["accompaniment_id"].as_i64() == Some(acc_id))
        .expect("shared accompaniment should be present");
    assert_eq!(item["has_score"], false, "has_score should be false when page_blob_keys_json = '[]'");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_includes_wav_tokens() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_wavtok@test.com", "room-wavtok").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-wavtok'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "wavtok@test.com", "WavTok").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let item = items.iter().find(|i| i["accompaniment_id"].as_i64() == Some(fx.asset_id))
        .expect("shared accompaniment should be present");
    let variants = item["variants"].as_array().expect("should have variants");
    assert!(!variants.is_empty(), "should have at least one variant");
    let first = &variants[0];
    assert!(first["variant_id"].as_i64().is_some(), "variant must include variant_id");
    assert!(first["wav_token"].as_str().is_some(), "variant must include wav_token");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_excludes_revoked_teacher_relationship() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_rev@test.com", "room-rev").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-rev'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "revoked@test.com", "Revoked").await;
    let cookie = common::issue_student_session(&app, sid).await;
    // Create relationship then revoke it
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    sqlx::query("UPDATE teacher_students SET status = 'revoked' WHERE teacher_id = $1 AND student_id = $2")
        .bind(teacher_id)
        .bind(sid)
        .execute(&app.state.db)
        .await
        .unwrap();
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    assert!(items.is_empty(), "revoked relationship should exclude shared library");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_excludes_deleted_accompaniment() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_delacc@test.com", "room-delacc").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-delacc'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "delacc@test.com", "DelAcc").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    // Soft-delete the accompaniment
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query("UPDATE accompaniments SET deleted_at = $1 WHERE id = $2")
        .bind(now)
        .bind(fx.asset_id)
        .execute(&app.state.db)
        .await
        .unwrap();
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    assert!(
        items.iter().all(|i| i["accompaniment_id"].as_i64() != Some(fx.asset_id)),
        "deleted accompaniment should not appear in shared list"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_excludes_deleted_variant() {
    // Seed two variants; soft-delete one; assert only the live variant appears.
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_dv@test.com", "room-dv").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-dv'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "delvar@test.com", "DelVar").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    // Add a second variant that will stay live
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (live_variant_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniment_variants
             (accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones, respect_repeats, created_at)
         VALUES ($1, 'Live', 'live-blob', 100, 0, 0, $2) RETURNING id",
    )
    .bind(fx.asset_id)
    .bind(now + 1)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // Soft-delete the original variant
    sqlx::query("UPDATE accompaniment_variants SET deleted_at = $1 WHERE id = $2")
        .bind(now)
        .bind(fx.variant_id)
        .execute(&app.state.db)
        .await
        .unwrap();
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let item = items.iter().find(|i| i["accompaniment_id"].as_i64() == Some(fx.asset_id))
        .expect("accompaniment should appear in shared list");
    let variants = item["variants"].as_array().unwrap();
    let variant_ids: Vec<i64> = variants.iter().filter_map(|v| v["variant_id"].as_i64()).collect();
    assert!(!variant_ids.contains(&fx.variant_id), "deleted variant must not appear in list");
    assert!(variant_ids.contains(&live_variant_id), "live variant must appear in list");
    assert_eq!(variants.len(), 1, "exactly one variant should be present");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_ordering() {
    // Shared list must be ordered by shared_at DESC.
    // We seed fx_a (lower id) with a NEWER shared_at and fx_b (higher id) with an OLDER
    // shared_at so id-DESC and shared_at-DESC orderings disagree. Only shared_at-DESC passes.
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_ord@test.com", "room-ord").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-ord'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "ordst@test.com", "OrdSt").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx_a = common::seed_accompaniment_asset(&app, teacher_id).await;
    let fx_b = common::seed_accompaniment_asset(&app, teacher_id).await;
    // fx_b has a higher asset_id (seeded second). Give fx_b an OLDER shared_at and
    // fx_a a NEWER shared_at so id-DESC would put fx_b first, but shared_at-DESC must
    // put fx_a first.
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query(
        "INSERT INTO accompaniment_shares (accompaniment_id, student_id, shared_by, shared_at)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(fx_b.asset_id)
    .bind(sid)
    .bind(teacher_id)
    .bind(now - 100) // older
    .execute(&app.state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO accompaniment_shares (accompaniment_id, student_id, shared_by, shared_at)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(fx_a.asset_id)
    .bind(sid)
    .bind(teacher_id)
    .bind(now) // newer
    .execute(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let ids: Vec<i64> = body["shared"].as_array().unwrap()
        .iter()
        .filter_map(|i| i["accompaniment_id"].as_i64())
        .collect();
    let pos_a = ids.iter().position(|&id| id == fx_a.asset_id).expect("fx_a in list");
    let pos_b = ids.iter().position(|&id| id == fx_b.asset_id).expect("fx_b in list");
    assert!(pos_a < pos_b, "fx_a (newer shared_at) must appear before fx_b (older shared_at)");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_accompaniment_zero_variants_included() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_zv@test.com", "room-zv").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-zv'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "zervar@test.com", "ZerVar").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    // Insert accompaniment with no variants
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (acc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, created_at) VALUES ($1, 'No variants', $2) RETURNING id",
    )
    .bind(teacher_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    seed_share(&app, teacher_id, sid, acc_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let item = items.iter().find(|i| i["accompaniment_id"].as_i64() == Some(acc_id))
        .expect("accompaniment with zero variants should still appear");
    let variants = item["variants"].as_array().expect("variants key should be present");
    assert_eq!(variants.len(), 0, "should have zero variants");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_variant_cap_at_20() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_cap20@test.com", "room-cap20").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-cap20'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "cap20@test.com", "Cap20").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (acc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, created_at) VALUES ($1, 'Many variants', $2) RETURNING id",
    )
    .bind(teacher_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // Insert 25 variants with distinct created_at so ORDER BY DESC is deterministic.
    // v0 (created_at=now) is oldest; v24 (created_at=now+24) is newest.
    // ORDER BY created_at DESC LIMIT 20 returns v24..v5 — the oldest 5 (v0..v4) are excluded.
    for i in 0i64..25 {
        let blob_key = format!("cap20-wav-{i}");
        app.state
            .blob
            .put(&blob_key, Box::pin(std::io::Cursor::new(b"fake" as &[u8])))
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO accompaniment_variants (accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones, respect_repeats, created_at)
             VALUES ($1, $2, $3, 100, 0, 0, $4)",
        )
        .bind(acc_id)
        .bind(format!("v{i}"))
        .bind(&blob_key)
        .bind(now + i)
        .execute(&app.state.db)
        .await
        .unwrap();
    }
    seed_share(&app, teacher_id, sid, acc_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let item = items.iter().find(|i| i["accompaniment_id"].as_i64() == Some(acc_id)).unwrap();
    let variants = item["variants"].as_array().unwrap();
    // Exactly 20 variants returned (the newest 20).
    assert_eq!(variants.len(), 20, "should return exactly 20 variants, got {}", variants.len());
    // Newest-first: v24 first, v5 last.
    assert_eq!(variants[0]["label"].as_str().unwrap(), "v24", "first variant should be newest");
    assert_eq!(variants[19]["label"].as_str().unwrap(), "v5", "last variant should be 20th newest");
    // The 5 oldest variants (v0..v4) must not appear.
    let labels: Vec<&str> = variants.iter().map(|v| v["label"].as_str().unwrap()).collect();
    for old_i in 0..5i64 {
        let lbl = format!("v{old_i}");
        assert!(!labels.contains(&lbl.as_str()), "old variant {lbl} should not appear when cap=20");
    }
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_excludes_null_wav_blob_key_variant() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_nullwav@test.com", "room-nullwav").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-nullwav'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "nullwav@test.com", "NullWav").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (acc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, created_at) VALUES ($1, 'Null wav', $2) RETURNING id",
    )
    .bind(teacher_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // Insert a variant with wav_blob_key = NULL
    let (var_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniment_variants (accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones, respect_repeats, created_at)
         VALUES ($1, 'null', NULL, 100, 0, 0, $2) RETURNING id",
    )
    .bind(acc_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    seed_share(&app, teacher_id, sid, acc_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let item = items.iter().find(|i| i["accompaniment_id"].as_i64() == Some(acc_id)).unwrap();
    let variants = item["variants"].as_array().unwrap();
    assert!(
        variants.iter().all(|v| v["variant_id"].as_i64() != Some(var_id)),
        "variant with wav_blob_key = NULL must be excluded and receive no token"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_cache_control_no_store() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "ccshared@test.com", "CCShared").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let cc = r.headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(cc, "no-store", "shared library list must carry Cache-Control: no-store");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_list_shared_accompaniment_cap_at_200() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_cap200@test.com", "room-cap200").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-cap200'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "cap200@test.com", "Cap200").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    // Insert 201 accompaniments and share them all
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    for i in 0..201 {
        let (acc_id,): (i64,) = sqlx::query_as(
            "INSERT INTO accompaniments (teacher_id, title, created_at) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(teacher_id)
        .bind(format!("Acc {i}"))
        .bind(now)
        .fetch_one(&app.state.db)
        .await
        .unwrap();
        seed_share(&app, teacher_id, sid, acc_id).await;
    }
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    assert!(items.len() <= 200, "should return at most 200 accompaniments, got {}", items.len());
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// GET /api/student/library/shared/:accompaniment_id/token
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_shared_accompaniment_token_shared_student_ok() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_stok@test.com", "room-stok").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-stok'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "stok@test.com", "STok").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{}/token?variant_id={}",
            fx.asset_id, fx.variant_id
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body["token"].as_str().is_some(), "should return a token");
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_unshared_student_404() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_unstok@test.com", "room-unstok").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-unstok'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "unstok@test.com", "UnSTok").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    // Not shared to this student
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{}/token?variant_id={}",
            fx.asset_id, fx.variant_id
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_bad_variant_404() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_badvar@test.com", "room-badvar").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-badvar'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "badvar@test.com", "BadVar").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{}/token?variant_id=99999",
            fx.asset_id
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_missing_variant_id_400() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_misvar@test.com", "room-misvar").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-misvar'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "misvar@test.com", "MisVar").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url(&format!("/api/student/library/shared/{}/token", fx.asset_id)))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "missing variant_id should return 400");
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_revoked_teacher_404() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_revtok@test.com", "room-revtok").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-revtok'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "revtok@test.com", "RevTok").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    // Revoke the relationship
    sqlx::query("UPDATE teacher_students SET status = 'revoked' WHERE teacher_id = $1 AND student_id = $2")
        .bind(teacher_id)
        .bind(sid)
        .execute(&app.state.db)
        .await
        .unwrap();
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{}/token?variant_id={}",
            fx.asset_id, fx.variant_id
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "revoked relationship should deny token access");
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_non_integer_variant_id_400() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_badvarid@test.com", "room-badvarid").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-badvarid'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "badvarid@test.com", "BadVarId").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{}/token?variant_id=abc",
            fx.asset_id
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "non-integer variant_id should return 400");
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .get(app.url("/api/student/library/shared/1/token?variant_id=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_ttl_five_minutes() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_sttl@test.com", "room-sttl").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sttl'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "sttl@test.com", "STTL").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let before_issue = std::time::Instant::now();
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{}/token?variant_id={}",
            fx.asset_id, fx.variant_id
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let token = r.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let after_issue = std::time::Instant::now();
    // Verify token maps to the variant's wav_blob_key.
    let (stored_key, _no_cache) = app.state.media_tokens.get_entry(&token)
        .expect("token should be present in store immediately after issuance");
    assert_eq!(stored_key, fx.wav_blob_key, "token should map to the variant wav_blob_key");
    // Assert TTL is approximately 300 s (5 minutes).
    let expires_at = app.state.media_tokens.get_expires_at(&token)
        .expect("expires_at must be present");
    assert!(expires_at >= before_issue + std::time::Duration::from_secs(299),
        "token must expire at least 299 s after issue request began");
    assert!(expires_at <= after_issue + std::time::Duration::from_secs(301),
        "token must expire at most 301 s after issue response was received");
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_cache_control_no_store() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_ccst@test.com", "room-ccst").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-ccst'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "ccst@test.com", "CCST").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{}/token?variant_id={}",
            fx.asset_id, fx.variant_id
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let cc = r.headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(cc, "no-store", "shared token response must carry Cache-Control: no-store");
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_deleted_variant_404() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_delvar@test.com", "room-delvar").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-delvar'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "delvar@test.com", "DelVar").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    // Soft-delete the variant
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query("UPDATE accompaniment_variants SET deleted_at = $1 WHERE id = $2")
        .bind(now)
        .bind(fx.variant_id)
        .execute(&app.state.db)
        .await
        .unwrap();
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{}/token?variant_id={}",
            fx.asset_id, fx.variant_id
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "deleted variant should not yield a token");
    app.shutdown().await;
}

#[tokio::test]
async fn test_shared_accompaniment_token_null_wav_blob_key_404() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app.signup_teacher("t_nwbk@test.com", "room-nwbk").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-nwbk'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "nwbk@test.com", "NWBK").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (acc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, created_at) VALUES ($1, 'null wav acc', $2) RETURNING id",
    )
    .bind(teacher_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let (var_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniment_variants (accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones, respect_repeats, created_at)
         VALUES ($1, 'null wav', NULL, 100, 0, 0, $2) RETURNING id",
    )
    .bind(acc_id)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    seed_share(&app, teacher_id, sid, acc_id).await;
    let r = app.client
        .get(app.url(&format!(
            "/api/student/library/shared/{acc_id}/token?variant_id={var_id}"
        )))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "variant with null wav_blob_key should return 404, not issue a token");
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// GET /teach/:slug/library/assets/:id/shares
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_teacher_list_shares_returns_students() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_lshares@test.com", "room-lshares").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-lshares'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "lshares@test.com", "LShares").await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .get(app.url(&format!("/teach/room-lshares/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let students = body["students"].as_array().unwrap();
    assert!(!students.is_empty(), "should return shared students");
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_list_shares_empty() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_lsempty@test.com", "room-lsempty").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-lsempty'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    let r = app.client
        .get(app.url(&format!("/teach/room-lsempty/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let students = body["students"].as_array().unwrap();
    assert!(students.is_empty(), "should return empty list when no shares");
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_list_shares_ordering() {
    // Share list must be ordered by student display_name ASC.
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_lsord@test.com", "room-lsord").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-lsord'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid_z = common::create_student_account(&app, "z-share@test.com", "Zoe").await;
    let sid_a = common::create_student_account(&app, "a-share@test.com", "Alice").await;
    common::create_teacher_student_relationship(&app, teacher_id, sid_z).await;
    common::create_teacher_student_relationship(&app, teacher_id, sid_a).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid_z, fx.asset_id).await;
    seed_share(&app, teacher_id, sid_a, fx.asset_id).await;
    let r = app.client
        .get(app.url(&format!("/teach/room-lsord/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let names: Vec<&str> = body["students"].as_array().unwrap()
        .iter()
        .filter_map(|s| s["display_name"].as_str())
        .collect();
    let sorted = {
        let mut s = names.clone();
        s.sort_unstable();
        s
    };
    assert_eq!(names, sorted, "shares must be listed in display_name ASC order");
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_list_shares_wrong_teacher_403() {
    let app = common::spawn_app().await;
    let _cookie_a = app.signup_teacher("t_lswronga@test.com", "room-lswronga").await;
    let _ = app.signup_teacher("t_lswrongb@test.com", "room-lswrongb").await;
    let teacher_id_a: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-lswronga'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let fx = common::seed_accompaniment_asset(&app, teacher_id_a).await;
    // Teacher B tries to list teacher A's shares
    let cookie_b = app.signup_teacher("t_lswrong2b@test.com", "room-lswrong2b").await;
    let r = app.client
        .get(app.url(&format!("/teach/room-lswrong2b/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie_b}"))
        .send()
        .await
        .unwrap();
    assert!(
        r.status() == 403 || r.status() == 404,
        "wrong teacher should get 403 or 404, got {}", r.status()
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_list_shares_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .get(app.url("/teach/room-x/library/assets/1/shares"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// POST /teach/:slug/library/assets/:id/shares
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_teacher_share_creates_rows() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_sharecr@test.com", "room-sharecr").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sharecr'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "sharecr@test.com", "ShareCr").await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    let r = app.client
        .post(app.url(&format!("/teach/room-sharecr/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie}"))
        .json(&serde_json::json!({ "student_ids": [sid] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["shared_count"], 1);
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_share_idempotent() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_shareidem@test.com", "room-shareidem").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-shareidem'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "shareidem@test.com", "ShareIdem").await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    // Share twice
    for _ in 0..2 {
        let r = app.client
            .post(app.url(&format!("/teach/room-shareidem/library/assets/{}/shares", fx.asset_id)))
            .header("cookie", format!("sb_session={cookie}"))
            .json(&serde_json::json!({ "student_ids": [sid] }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }
    // Should have exactly one row
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM accompaniment_shares WHERE accompaniment_id = $1 AND student_id = $2",
    )
    .bind(fx.asset_id)
    .bind(sid)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count, 1, "idempotent share should not create duplicate rows");
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_share_wrong_teacher_403() {
    let app = common::spawn_app().await;
    let _cookie_a = app.signup_teacher("t_sharewra@test.com", "room-sharewra").await;
    let cookie_b = app.signup_teacher("t_sharewrb@test.com", "room-sharewrb").await;
    let teacher_id_a: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sharewra'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "sharewrb@test.com", "ShareWrb").await;
    common::create_teacher_student_relationship(&app, teacher_id_a, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id_a).await;
    // Teacher B tries to share teacher A's asset
    let r = app.client
        .post(app.url(&format!("/teach/room-sharewrb/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie_b}"))
        .json(&serde_json::json!({ "student_ids": [sid] }))
        .send()
        .await
        .unwrap();
    assert!(
        r.status() == 403 || r.status() == 404,
        "wrong teacher should get 403 or 404, got {}", r.status()
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_share_skips_non_relationship_students() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_sharenr@test.com", "room-sharenr").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sharenr'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    // Student without a relationship to this teacher
    let sid = common::create_student_account(&app, "sharenr@test.com", "ShareNR").await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    let r = app.client
        .post(app.url(&format!("/teach/room-sharenr/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie}"))
        .json(&serde_json::json!({ "student_ids": [sid] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["shared_count"], 0, "non-relationship student should be silently skipped");
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_share_mixed_valid_invalid_shared_count_correct() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_sharemix@test.com", "room-sharemix").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sharemix'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid_valid = common::create_student_account(&app, "sharemixv@test.com", "ShareMixV").await;
    let sid_invalid = common::create_student_account(&app, "shareimxi@test.com", "ShareMixI").await;
    common::create_teacher_student_relationship(&app, teacher_id, sid_valid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    let r = app.client
        .post(app.url(&format!("/teach/room-sharemix/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie}"))
        .json(&serde_json::json!({ "student_ids": [sid_valid, sid_invalid] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["shared_count"], 1, "only the valid student should count");
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_share_too_many_student_ids_400() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_sharetm@test.com", "room-sharetm").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sharetm'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    // 51 student IDs exceeds the 50-cap
    let ids: Vec<i64> = (1..=51).collect();
    let r = app.client
        .post(app.url(&format!("/teach/room-sharetm/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie}"))
        .json(&serde_json::json!({ "student_ids": ids }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_share_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .post(app.url("/teach/room-x/library/assets/1/shares"))
        .json(&serde_json::json!({ "student_ids": [1] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_share_empty_student_ids_ok() {
    // POST with { "student_ids": [] } — zero shares requested → 200 with shared_count=0.
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_sharmt@test.com", "room-sharmt").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-sharmt'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    let r = app.client
        .post(app.url(&format!("/teach/room-sharmt/library/assets/{}/shares", fx.asset_id)))
        .header("cookie", format!("sb_session={cookie}"))
        .json(&serde_json::json!({ "student_ids": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["shared_count"], 0, "empty student_ids should yield shared_count=0");
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// DELETE /teach/:slug/library/assets/:id/shares/:student_id
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_teacher_unshare_removes_row() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_unshr@test.com", "room-unshr").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-unshr'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "unshr@test.com", "Unshr").await;
    common::create_teacher_student_relationship(&app, teacher_id, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    seed_share(&app, teacher_id, sid, fx.asset_id).await;
    let r = app.client
        .delete(app.url(&format!(
            "/teach/room-unshr/library/assets/{}/shares/{sid}",
            fx.asset_id
        )))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM accompaniment_shares WHERE accompaniment_id = $1 AND student_id = $2",
    )
    .bind(fx.asset_id)
    .bind(sid)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count, 0, "share row should be deleted");
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_unshare_not_found_404() {
    let app = common::spawn_app().await;
    let cookie = app.signup_teacher("t_unshrNF@test.com", "room-unshrnf").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-unshrnf'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let fx = common::seed_accompaniment_asset(&app, teacher_id).await;
    let r = app.client
        .delete(app.url(&format!(
            "/teach/room-unshrnf/library/assets/{}/shares/99999",
            fx.asset_id
        )))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "unsharing non-existent share should return 404");
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_unshare_wrong_teacher_403() {
    let app = common::spawn_app().await;
    let _cookie_a = app.signup_teacher("t_unshwra@test.com", "room-unshwra").await;
    let cookie_b = app.signup_teacher("t_unshwrb@test.com", "room-unshwrb").await;
    let teacher_id_a: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-unshwra'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "unshwrb@test.com", "UnshWrb").await;
    common::create_teacher_student_relationship(&app, teacher_id_a, sid).await;
    let fx = common::seed_accompaniment_asset(&app, teacher_id_a).await;
    seed_share(&app, teacher_id_a, sid, fx.asset_id).await;
    let r = app.client
        .delete(app.url(&format!(
            "/teach/room-unshwrb/library/assets/{}/shares/{sid}",
            fx.asset_id
        )))
        .header("cookie", format!("sb_session={cookie_b}"))
        .send()
        .await
        .unwrap();
    assert!(
        r.status() == 403 || r.status() == 404,
        "wrong teacher unshare should return 403 or 404, got {}", r.status()
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_unshare_no_auth_401() {
    let app = common::spawn_app().await;
    let r = app.client
        .delete(app.url("/teach/room-x/library/assets/1/shares/1"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// Cleanup tests (student_assets and practice_recordings)
// -------------------------------------------------------------------------

async fn insert_student_asset(
    db: &sqlx::PgPool,
    student_id: i64,
    blob_key: Option<&str>,
    deleted_at: Option<i64>,
) -> i64 {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at, deleted_at)
         VALUES ($1, 'test', 'audio/wav', 1000, $2, $3, $4) RETURNING id",
    )
    .bind(student_id)
    .bind(blob_key)
    .bind(now)
    .bind(deleted_at)
    .fetch_one(db)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn test_cleanup_purges_deleted_student_assets() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "cpurge@test.com", "CPurge").await;
    let blob_key = "cleanup-purge-blob";
    app.state
        .blob
        .put(blob_key, Box::pin(std::io::Cursor::new(b"fake" as &[u8])))
        .await
        .unwrap();
    // deleted_at older than 30 days
    let old_deleted = time::OffsetDateTime::now_utc().unix_timestamp() - 31 * 86_400;
    let asset_id = insert_student_asset(&app.state.db, student_id, Some(blob_key), Some(old_deleted)).await;
    run_one_cleanup_cycle(&app.state.db, &app.state.blob, 300).await.unwrap();
    let (blob_key_after,): (Option<String>,) = sqlx::query_as(
        "SELECT blob_key FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(blob_key_after.is_none(), "blob_key should be nulled after purge");
    app.shutdown().await;
}

#[tokio::test]
async fn test_cleanup_purges_deleted_practice_recordings() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "crecpurge@test.com", "CRecPurge").await;
    let blob_key = "cleanup-rec-blob";
    app.state
        .blob
        .put(blob_key, Box::pin(std::io::Cursor::new(b"fake" as &[u8])))
        .await
        .unwrap();
    let old_deleted = time::OffsetDateTime::now_utc().unix_timestamp() - 31 * 86_400;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (rec_id,): (i64,) = sqlx::query_as(
        "INSERT INTO practice_recordings (student_id, title, blob_key, created_at, deleted_at)
         VALUES ($1, 'cleanup-rec', $2, $3, $4) RETURNING id",
    )
    .bind(student_id)
    .bind(blob_key)
    .bind(now)
    .bind(old_deleted)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    run_one_cleanup_cycle(&app.state.db, &app.state.blob, 300).await.unwrap();
    let (blob_key_after,): (Option<String>,) = sqlx::query_as(
        "SELECT blob_key FROM practice_recordings WHERE id = $1",
    )
    .bind(rec_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(blob_key_after.is_none(), "practice_recording blob_key should be nulled after purge");
    app.shutdown().await;
}

#[tokio::test]
async fn test_cleanup_does_not_purge_within_30d_grace_period() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "cgrace@test.com", "CGrace").await;
    let blob_key = "grace-blob";
    app.state
        .blob
        .put(blob_key, Box::pin(std::io::Cursor::new(b"fake" as &[u8])))
        .await
        .unwrap();
    // deleted_at 10 days ago — within 30-day grace
    let recent_deleted = time::OffsetDateTime::now_utc().unix_timestamp() - 10 * 86_400;
    let asset_id = insert_student_asset(&app.state.db, student_id, Some(blob_key), Some(recent_deleted)).await;
    run_one_cleanup_cycle(&app.state.db, &app.state.blob, 300).await.unwrap();
    let (blob_key_after,): (Option<String>,) = sqlx::query_as(
        "SELECT blob_key FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(blob_key_after.as_deref(), Some(blob_key), "blob_key should not be purged within grace period");
    app.shutdown().await;
}

#[tokio::test]
async fn test_cleanup_does_not_purge_active_student_assets() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "cactive@test.com", "CActive").await;
    let blob_key = "active-blob";
    app.state
        .blob
        .put(blob_key, Box::pin(std::io::Cursor::new(b"fake" as &[u8])))
        .await
        .unwrap();
    let asset_id = insert_student_asset(&app.state.db, student_id, Some(blob_key), None).await;
    run_one_cleanup_cycle(&app.state.db, &app.state.blob, 300).await.unwrap();
    let (blob_key_after,): (Option<String>,) = sqlx::query_as(
        "SELECT blob_key FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(blob_key_after.as_deref(), Some(blob_key), "active asset must never be purged");
    app.shutdown().await;
}

#[tokio::test]
async fn test_cleanup_missing_blob_nulls_key() {

    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "cblob_fail@test.com", "CBlobFail").await;
    let blob_key = "fail-blob";
    // Intentionally do NOT write the blob to the store so blob.delete returns NotFound
    // (our DevBlobStore returns Ok on NotFound — simulate via a DB-only scenario)
    let old_deleted = time::OffsetDateTime::now_utc().unix_timestamp() - 31 * 86_400;
    let asset_id = insert_student_asset(&app.state.db, student_id, Some(blob_key), Some(old_deleted)).await;
    // Run cleanup — BlobStore.delete returns Ok(()) on NotFound in DevBlobStore,
    // so this tests the null-on-success path (blob already gone = OK to null key)
    run_one_cleanup_cycle(&app.state.db, &app.state.blob, 300).await.unwrap();
    let (blob_key_after,): (Option<String>,) = sqlx::query_as(
        "SELECT blob_key FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // With DevBlobStore, delete(non_existent) succeeds → key nulled
    // This test verifies the cleanup path runs correctly on missing blobs
    assert!(blob_key_after.is_none(), "blob_key should be nulled after successful (or NotFound) delete");
    app.shutdown().await;
}

#[tokio::test]
async fn test_cleanup_already_null_blob_key_skipped() {
    // Rows with blob_key IS NULL must be skipped by cleanup — idempotency guard.
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "cnull@test.com", "CNull").await;
    let old_deleted = time::OffsetDateTime::now_utc().unix_timestamp() - 31 * 86_400;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at, deleted_at)
         VALUES ($1, 'null-blob', 'audio/wav', 100, NULL, $2, $3) RETURNING id",
    )
    .bind(student_id)
    .bind(now)
    .bind(old_deleted)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // Cleanup should not panic or error on a row with blob_key IS NULL
    run_one_cleanup_cycle(&app.state.db, &app.state.blob, 300).await.unwrap();
    let (blob_key_after,): (Option<String>,) = sqlx::query_as(
        "SELECT blob_key FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(blob_key_after.is_none(), "already-null blob_key should remain null after cleanup");
    app.shutdown().await;
}

/// BlobStore that always returns Err on delete — used to verify cleanup retains blob_key on failure.
struct FailBlobStore;

#[async_trait::async_trait]
impl singing_bridge_server::blob::BlobStore for FailBlobStore {
    async fn put(
        &self,
        _key: &str,
        _data: std::pin::Pin<Box<dyn tokio::io::AsyncRead + Send>>,
    ) -> singing_bridge_server::blob::Result<u64> {
        Ok(0)
    }
    async fn get_bytes(&self, _key: &str) -> singing_bridge_server::blob::Result<bytes::Bytes> {
        Err(singing_bridge_server::blob::BlobError::NotFound)
    }
    async fn get_url(
        &self,
        _key: &str,
        _base_url: &url::Url,
    ) -> singing_bridge_server::blob::Result<url::Url> {
        Err(singing_bridge_server::blob::BlobError::NotFound)
    }
    async fn delete(&self, _key: &str) -> singing_bridge_server::blob::Result<()> {
        Err(singing_bridge_server::blob::BlobError::Io(
            std::io::Error::new(std::io::ErrorKind::Other, "simulated delete failure"),
        ))
    }
}

#[tokio::test]
async fn test_cleanup_blob_delete_error_preserves_blob_key() {
    // When blob.delete() returns Err, cleanup must NOT null blob_key so the cycle can retry.
    let fail_blob = std::sync::Arc::new(FailBlobStore) as std::sync::Arc<dyn singing_bridge_server::blob::BlobStore>;
    let app = common::spawn_app_with(common::TestOpts {
        blob: Some(fail_blob),
        ..Default::default()
    })
    .await;
    let student_id = common::create_student_account(&app, "cfail@test.com", "CFail").await;
    let blob_key = "fail-delete-blob";
    let old_deleted = time::OffsetDateTime::now_utc().unix_timestamp() - 31 * 86_400;
    let asset_id = insert_student_asset(&app.state.db, student_id, Some(blob_key), Some(old_deleted)).await;
    run_one_cleanup_cycle(&app.state.db, &app.state.blob, 300).await.unwrap();
    let (blob_key_after,): (Option<String>,) = sqlx::query_as(
        "SELECT blob_key FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(
        blob_key_after.as_deref(),
        Some(blob_key),
        "blob_key must not be nulled when blob.delete() returns Err"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_cleanup_grace_period_exact_boundary_not_purged() {
    // A row deleted 10 seconds BEFORE the grace cutoff must NOT be purged.
    // Using a 10-second margin rather than exact boundary avoids wall-clock skew
    // between test setup and cleanup execution.
    const STUDENT_BLOB_GRACE_SECS: i64 = 30 * 86_400;
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "cgraceb@test.com", "CGraceB").await;
    let blob_key = "grace-boundary-blob";
    app.state
        .blob
        .put(blob_key, Box::pin(std::io::Cursor::new(b"fake" as &[u8])))
        .await
        .unwrap();
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    // 10 seconds inside the grace period: not yet eligible for purge.
    let safe_deleted = now - STUDENT_BLOB_GRACE_SECS + 10;
    let (asset_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets (student_id, title, mime_type, file_size_bytes, blob_key, created_at, deleted_at)
         VALUES ($1, 'boundary', 'audio/wav', 100, $2, $3, $4) RETURNING id",
    )
    .bind(student_id)
    .bind(blob_key)
    .bind(now)
    .bind(safe_deleted)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    run_one_cleanup_cycle(&app.state.db, &app.state.blob, 300).await.unwrap();
    let (blob_key_after,): (Option<String>,) = sqlx::query_as(
        "SELECT blob_key FROM student_assets WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(
        blob_key_after.as_deref(),
        Some(blob_key),
        "row inside grace period should NOT be purged"
    );
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// F103 regression: malformed accompaniment_shares rows
// (shared_by != accompaniment.teacher_id) must be excluded
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_student_list_shared_malformed_share_excluded() {
    // Teacher A owns the accompaniment; teacher B inserts a share row claiming shared_by=B.
    // The shared_by=B != a.teacher_id=A predicate must exclude this malformed row.
    let app = common::spawn_app().await;
    let _ta_cookie = app.signup_teacher("ta_malform@test.com", "room-malform-a").await;
    let teacher_a: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-malform-a'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let _tb_cookie = app.signup_teacher("tb_malform@test.com", "room-malform-b").await;
    let teacher_b: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-malform-b'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "malform_s@test.com", "MalformS").await;
    let cookie = common::issue_student_session(&app, sid).await;
    // Student has active relationship with teacher B (not A).
    common::create_teacher_student_relationship(&app, teacher_b, sid).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    // Accompaniment is owned by teacher A.
    let (acc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, created_at) VALUES ($1, 'Malformed', $2) RETURNING id",
    )
    .bind(teacher_a)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // Malformed share: shared_by = teacher_b, but accompaniment belongs to teacher_a.
    sqlx::query(
        "INSERT INTO accompaniment_shares (accompaniment_id, student_id, shared_by, shared_at)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(acc_id)
    .bind(sid)
    .bind(teacher_b)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url("/api/student/library/shared"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let items = body["shared"].as_array().unwrap();
    let found = items.iter().any(|i| i["accompaniment_id"].as_i64() == Some(acc_id));
    assert!(!found, "malformed share (shared_by != owner) must not appear in shared list");
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_shared_token_malformed_share_404() {
    // Same setup: teacher B has a share row for teacher A's accompaniment. Token endpoint must 404.
    let app = common::spawn_app().await;
    let _ta_cookie = app.signup_teacher("ta_tok_mf@test.com", "room-tok-mf-a").await;
    let teacher_a: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-tok-mf-a'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let _tb_cookie = app.signup_teacher("tb_tok_mf@test.com", "room-tok-mf-b").await;
    let teacher_b: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = 'room-tok-mf-b'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let sid = common::create_student_account(&app, "mftok_s@test.com", "MFTokS").await;
    let cookie = common::issue_student_session(&app, sid).await;
    common::create_teacher_student_relationship(&app, teacher_b, sid).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (acc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, created_at) VALUES ($1, 'MFTok', $2) RETURNING id",
    )
    .bind(teacher_a)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    let blob_key = "mftok-wav";
    app.state.blob.put(blob_key, Box::pin(std::io::Cursor::new(b"fake" as &[u8]))).await.unwrap();
    let (var_id,): (i64,) = sqlx::query_as(
        "INSERT INTO accompaniment_variants (accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones, respect_repeats, created_at)
         VALUES ($1, 'v1', $2, 100, 0, 0, $3) RETURNING id",
    )
    .bind(acc_id)
    .bind(blob_key)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    // Malformed share: shared_by = teacher_b, but accompaniment belongs to teacher_a.
    sqlx::query(
        "INSERT INTO accompaniment_shares (accompaniment_id, student_id, shared_by, shared_at)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(acc_id)
    .bind(sid)
    .bind(teacher_b)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();
    let r = app.client
        .get(app.url(&format!("/api/student/library/shared/{acc_id}/token?variant_id={var_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "malformed share (shared_by != owner) token endpoint must return 404");
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// PATCH /api/student/library/own/:id/title — Sprint 36
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_patch_student_asset_title() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "patch1@test.com", "Patch1").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let asset_id = common::seed_student_asset(&app, student_id, "Original Title").await;
    let r = app.client
        .patch(app.url(&format!("/api/student/library/own/{asset_id}/title")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("content-type", "application/json")
        .body(r#"{"title":"Renamed Title"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204, "valid rename should return 204");
    // Verify the title was updated in the DB.
    let (stored_title,): (String,) =
        sqlx::query_as("SELECT title FROM student_assets WHERE id = $1")
            .bind(asset_id)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(stored_title, "Renamed Title");
    app.shutdown().await;
}

#[tokio::test]
async fn test_patch_student_asset_title_unauthenticated() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "patch2@test.com", "Patch2").await;
    let asset_id = common::seed_student_asset(&app, student_id, "Title").await;
    let r = app.client
        .patch(app.url(&format!("/api/student/library/own/{asset_id}/title")))
        .header("content-type", "application/json")
        .body(r#"{"title":"New"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "missing cookie should return 401");
    app.shutdown().await;
}

#[tokio::test]
async fn test_patch_student_asset_title_not_owner() {
    let app = common::spawn_app().await;
    let sid_a = common::create_student_account(&app, "patch3a@test.com", "Patch3A").await;
    let sid_b = common::create_student_account(&app, "patch3b@test.com", "Patch3B").await;
    let cookie_b = common::issue_student_session(&app, sid_b).await;
    let asset_id = common::seed_student_asset(&app, sid_a, "A Title").await;
    let r = app.client
        .patch(app.url(&format!("/api/student/library/own/{asset_id}/title")))
        .header("cookie", format!("sb_student_session={cookie_b}"))
        .header("content-type", "application/json")
        .body(r#"{"title":"Stolen"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404, "student B cannot rename student A's asset");
    app.shutdown().await;
}

#[tokio::test]
async fn test_patch_student_asset_title_too_long() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "patch4@test.com", "Patch4").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let asset_id = common::seed_student_asset(&app, student_id, "Short").await;
    let long_title = "a".repeat(256);
    let body = serde_json::json!({ "title": long_title }).to_string();
    let r = app.client
        .patch(app.url(&format!("/api/student/library/own/{asset_id}/title")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "256-char title should return 400");
    let resp_body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(resp_body["code"], "title_too_long");
    app.shutdown().await;
}

#[tokio::test]
async fn test_patch_student_asset_title_empty() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "patch5@test.com", "Patch5").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let asset_id = common::seed_student_asset(&app, student_id, "Has Title").await;
    let r = app.client
        .patch(app.url(&format!("/api/student/library/own/{asset_id}/title")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("content-type", "application/json")
        .body(r#"{"title":""}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "empty title should return 400");
    let resp_body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(resp_body["code"], "title_empty");
    app.shutdown().await;
}

#[tokio::test]
async fn test_patch_student_asset_title_max_length() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "patch6@test.com", "Patch6").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let asset_id = common::seed_student_asset(&app, student_id, "Short").await;
    let title_255 = "b".repeat(255);
    let body = serde_json::json!({ "title": title_255 }).to_string();
    let r = app.client
        .patch(app.url(&format!("/api/student/library/own/{asset_id}/title")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204, "exactly-255-char title should be accepted");
    let (stored,): (String,) =
        sqlx::query_as("SELECT title FROM student_assets WHERE id = $1")
            .bind(asset_id)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(stored.len(), 255, "255-char title should be stored correctly");
    app.shutdown().await;
}

#[tokio::test]
async fn test_patch_student_asset_title_wrong_content_type() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "patch7@test.com", "Patch7").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let asset_id = common::seed_student_asset(&app, student_id, "Title").await;
    let r = app.client
        .patch(app.url(&format!("/api/student/library/own/{asset_id}/title")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .header("content-type", "text/plain")
        .body("title=New")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 415, "text/plain content-type should return 415 Unsupported Media Type");
    app.shutdown().await;
}

// -------------------------------------------------------------------------
// Regression guard — Sprint 36
// -------------------------------------------------------------------------

#[tokio::test]
async fn test_student_library_own_endpoint_unaffected() {
    // GET /api/student/library/own must return the correct schema after adding the PATCH handler.
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "regown@test.com", "RegOwn").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let _asset_id = common::seed_student_asset(&app, student_id, "Regression Track").await;
    let r = app.client
        .get(app.url("/api/student/library/own"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    let assets = body["assets"].as_array().expect("should return assets array");
    assert!(!assets.is_empty(), "seeded asset should appear in list");
    let asset = &assets[0];
    assert!(asset["id"].as_i64().is_some(), "asset must have id");
    assert!(asset["title"].as_str().is_some(), "asset must have title");
    assert!(asset["mime_type"].as_str().is_some(), "asset must have mime_type");
    app.shutdown().await;
}
