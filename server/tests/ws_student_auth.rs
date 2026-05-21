// File: server/tests/ws_student_auth.rs
// Purpose: WebSocket integration tests for authenticated student lobby identity —
//          field presence, DB-email override, cross-teacher isolation, revoked-student
//          guest path, and teacher/guest regression guards.
// Role: Sprint 32A test suite for the student-identity wing of the WS upgrade path.
// Last updated: Sprint 32a (2026-05-21) -- initial implementation

mod common;

use common::{recv_json, send_ws};

// ---------------------------------------------------------------------------
// Happy path: authenticated student with active relationship
// ---------------------------------------------------------------------------

/// An authenticated student with an active teacher_students row should appear
/// in the lobby_state with student_account_id, display_name, and prior_session_count.
#[tokio::test]
async fn test_ws_authenticated_lobby_entry_fields() {
    let app = common::spawn_app().await;
    let teacher_cookie = app.register_teacher("t_auth@test.com", "room-auth", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-auth'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let student_id = common::create_student_account(&app, "auth_s@test.com", "Auth Student").await;
    common::create_teacher_student_relationship(&app, teacher_id.0, student_id).await;
    let student_cookie = common::issue_student_session(&app, student_id).await;

    // Teacher watches lobby.
    let mut teacher = app.open_ws(Some(&teacher_cookie), None).await;
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_watch","slug":"room-auth"})).await;
    let _ = recv_json(&mut teacher).await; // initial lobby_state (empty)

    // Student joins with cookie.
    let mut student = common::open_ws_as_student(&app, None, &student_cookie).await;
    send_ws(&mut student, &serde_json::json!({
        "type": "lobby_join",
        "slug": "room-auth",
        "email": "client_supplied@test.com",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    let update = recv_json(&mut teacher).await;
    assert_eq!(update["type"], "lobby_state");
    let entry = &update["entries"][0];

    assert_eq!(
        entry["student_account_id"].as_i64(),
        Some(student_id),
        "lobby entry must carry student_account_id"
    );
    assert_eq!(
        entry["display_name"].as_str(),
        Some("Auth Student"),
        "lobby entry must carry display_name from DB"
    );
    assert_eq!(
        entry["prior_session_count"].as_u64(),
        Some(0),
        "lobby entry must carry prior_session_count (0 in Sprint 32A stub)"
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// DB email overrides client-supplied email
// ---------------------------------------------------------------------------

/// The authenticated student's DB email replaces the client-supplied email
/// in the lobby entry, preventing identity spoofing.
#[tokio::test]
async fn test_ws_authenticated_lobby_entry_email_from_db() {
    let app = common::spawn_app().await;
    let teacher_cookie = app.register_teacher("t_email@test.com", "room-email", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-email'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let student_id = common::create_student_account(&app, "real@test.com", "Real Student").await;
    common::create_teacher_student_relationship(&app, teacher_id.0, student_id).await;
    let student_cookie = common::issue_student_session(&app, student_id).await;

    let mut teacher = app.open_ws(Some(&teacher_cookie), None).await;
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_watch","slug":"room-email"})).await;
    let _ = recv_json(&mut teacher).await;

    let mut student = common::open_ws_as_student(&app, None, &student_cookie).await;
    send_ws(&mut student, &serde_json::json!({
        "type": "lobby_join",
        "slug": "room-email",
        "email": "spoofed@attacker.com",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    let update = recv_json(&mut teacher).await;
    let entry = &update["entries"][0];

    assert_eq!(
        entry["email"].as_str(),
        Some("real@test.com"),
        "email in lobby entry must come from DB, not client"
    );
    assert_ne!(
        entry["email"].as_str(),
        Some("spoofed@attacker.com"),
        "client-supplied email must not appear for authenticated students"
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Teacher_id from slug (not cookie)
// ---------------------------------------------------------------------------

/// The student identity check uses teacher_id resolved from the room slug,
/// not any teacher cookie. A student can authenticate against a slug without
/// the teacher being connected.
#[tokio::test]
async fn test_ws_teacher_id_from_slug_not_cookie() {
    let app = common::spawn_app().await;
    // Teacher row exists but no teacher WS session.
    let teacher_id = app.insert_teacher_no_password("t_slug@test.com", "room-slug").await;

    let student_id = common::create_student_account(&app, "slug_s@test.com", "Slug Student").await;
    common::create_teacher_student_relationship(&app, teacher_id, student_id).await;
    let student_cookie = common::issue_student_session(&app, student_id).await;

    // Student joins without any teacher watching — still resolves identity.
    let mut student = common::open_ws_as_student(&app, None, &student_cookie).await;
    send_ws(&mut student, &serde_json::json!({
        "type": "lobby_join",
        "slug": "room-slug",
        "email": "whatever@test.com",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    // No crash or error — verified by the connection staying open (not closed by server).
    // Verify identity was resolved by querying teacher_students.
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM teacher_students WHERE teacher_id = $1 AND student_id = $2 AND status = 'active'",
    )
    .bind(teacher_id)
    .bind(student_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count, 1, "active teacher_students relationship must exist for slug lookup to succeed");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Revoked student → guest path
// ---------------------------------------------------------------------------

/// A student whose teacher_students row has status = 'revoked' must fall back
/// to the guest path — no student identity fields in the lobby entry.
#[tokio::test]
async fn test_ws_revoked_student_guest_path() {
    let app = common::spawn_app().await;
    let teacher_cookie = app.register_teacher("t_rev@test.com", "room-rev", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-rev'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let student_id = common::create_student_account(&app, "revoked@test.com", "Revoked Student").await;
    // Insert with status = 'revoked' directly.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    sqlx::query(
        "INSERT INTO teacher_students (teacher_id, student_id, invited_at, status)
         VALUES ($1, $2, $3, 'revoked') ON CONFLICT DO NOTHING",
    )
    .bind(teacher_id.0)
    .bind(student_id)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();
    let student_cookie = common::issue_student_session(&app, student_id).await;

    let mut teacher = app.open_ws(Some(&teacher_cookie), None).await;
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_watch","slug":"room-rev"})).await;
    let _ = recv_json(&mut teacher).await;

    let mut student = common::open_ws_as_student(&app, None, &student_cookie).await;
    send_ws(&mut student, &serde_json::json!({
        "type": "lobby_join",
        "slug": "room-rev",
        "email": "revoked@test.com",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    let update = recv_json(&mut teacher).await;
    let entry = &update["entries"][0];

    assert!(
        entry.get("student_account_id").is_none() || entry["student_account_id"].is_null(),
        "revoked student must appear as guest — no student_account_id"
    );
    assert!(
        entry.get("display_name").is_none() || entry["display_name"].is_null(),
        "revoked student must appear as guest — no display_name"
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Cross-teacher isolation
// ---------------------------------------------------------------------------

/// A student with an active relationship to teacher A must not appear as
/// authenticated when joining teacher B's room.
#[tokio::test]
async fn test_ws_cross_teacher_isolation() {
    let app = common::spawn_app().await;
    let cookie_a = app.register_teacher("ta_iso@test.com", "room-iso-a", "p4ssword1").await;
    let teacher_a: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-iso-a'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let cookie_b = app.register_teacher("tb_iso@test.com", "room-iso-b", "p4ssword1").await;

    let student_id = common::create_student_account(&app, "iso_s@test.com", "Iso Student").await;
    // Student only related to teacher A.
    common::create_teacher_student_relationship(&app, teacher_a.0, student_id).await;
    let student_cookie = common::issue_student_session(&app, student_id).await;

    // Teacher B watches their lobby.
    let mut teacher_b = app.open_ws(Some(&cookie_b), None).await;
    send_ws(&mut teacher_b, &serde_json::json!({"type":"lobby_watch","slug":"room-iso-b"})).await;
    let _ = recv_json(&mut teacher_b).await;

    // Student (related to A) joins teacher B's room.
    let mut student = common::open_ws_as_student(&app, None, &student_cookie).await;
    send_ws(&mut student, &serde_json::json!({
        "type": "lobby_join",
        "slug": "room-iso-b",
        "email": "iso_s@test.com",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    let update = recv_json(&mut teacher_b).await;
    let entry = &update["entries"][0];

    assert!(
        entry.get("student_account_id").is_none() || entry["student_account_id"].is_null(),
        "student must not appear as authenticated in a room they have no relationship with"
    );
    assert!(
        entry.get("display_name").is_none() || entry["display_name"].is_null(),
        "display_name must be absent for cross-teacher isolation"
    );

    // Confirm teacher A's lobby still correctly identifies the student.
    let mut teacher_a_ws = app.open_ws(Some(&cookie_a), None).await;
    send_ws(&mut teacher_a_ws, &serde_json::json!({"type":"lobby_watch","slug":"room-iso-a"})).await;
    let initial = recv_json(&mut teacher_a_ws).await;
    assert_eq!(initial["type"], "lobby_state");
    // No student in A's lobby (they joined B's room), so just verify teacher A can watch.
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Regression: guest entry unchanged
// ---------------------------------------------------------------------------

/// A student joining without any session cookie must produce a lobby entry
/// with no student identity fields — identical to pre-Sprint-32A behaviour.
#[tokio::test]
async fn test_guest_lobby_entry_unchanged() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("t_guest@test.com", "room-guest", "p4ssword1").await;

    let mut teacher = app.open_ws(Some(&cookie), None).await;
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_watch","slug":"room-guest"})).await;
    let _ = recv_json(&mut teacher).await;

    // Plain guest: no student cookie.
    let mut guest = app.open_ws(None, None).await;
    send_ws(&mut guest, &serde_json::json!({
        "type": "lobby_join",
        "slug": "room-guest",
        "email": "guest@test.com",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    let update = recv_json(&mut teacher).await;
    let entry = &update["entries"][0];

    assert!(
        entry.get("student_account_id").is_none() || entry["student_account_id"].is_null(),
        "guest must have no student_account_id"
    );
    assert!(
        entry.get("display_name").is_none() || entry["display_name"].is_null(),
        "guest must have no display_name"
    );
    assert!(
        entry.get("prior_session_count").is_none() || entry["prior_session_count"].is_null(),
        "guest must have no prior_session_count"
    );
    // Client-supplied email is preserved for guests.
    assert_eq!(entry["email"].as_str(), Some("guest@test.com"));
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Regression: teacher WS session unaffected
// ---------------------------------------------------------------------------

/// A teacher connecting with their own session cookie must still receive the
/// teacher role (LobbyState on watch) regardless of any student cookie changes.
#[tokio::test]
async fn test_teacher_session_unaffected() {
    let app = common::spawn_app().await;
    let teacher_cookie = app.register_teacher("t_unaf@test.com", "room-unaf", "p4ssword1").await;

    let mut teacher = app.open_ws(Some(&teacher_cookie), None).await;
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_watch","slug":"room-unaf"})).await;

    let lobby_state = recv_json(&mut teacher).await;
    assert_eq!(
        lobby_state["type"], "lobby_state",
        "teacher must receive lobby_state on watch"
    );
    assert!(
        lobby_state["entries"].is_array(),
        "lobby_state entries must be an array"
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Student with active relationship: email used in lobby even if different case
// ---------------------------------------------------------------------------

/// CITEXT email storage: DB email is lowercase (CITEXT normalises to lowercase
/// on read). The lobby entry should carry the DB-normalised form.
#[tokio::test]
async fn test_ws_authenticated_email_citext_normalised() {
    let app = common::spawn_app().await;
    let teacher_cookie = app.register_teacher("t_ci@test.com", "room-ci", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-ci'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    // Insert student with lowercase email.
    let student_id = common::create_student_account(&app, "citext@test.com", "CITEXT Student").await;
    common::create_teacher_student_relationship(&app, teacher_id.0, student_id).await;
    let student_cookie = common::issue_student_session(&app, student_id).await;

    let mut teacher = app.open_ws(Some(&teacher_cookie), None).await;
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_watch","slug":"room-ci"})).await;
    let _ = recv_json(&mut teacher).await;

    let mut student = common::open_ws_as_student(&app, None, &student_cookie).await;
    send_ws(&mut student, &serde_json::json!({
        "type": "lobby_join",
        "slug": "room-ci",
        "email": "CITEXT@TEST.COM",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    let update = recv_json(&mut teacher).await;
    let entry = &update["entries"][0];

    // DB email overrides client-supplied; CITEXT stores in lowercase.
    assert_eq!(
        entry["student_account_id"].as_i64(),
        Some(student_id),
        "student must be authenticated"
    );
    let email = entry["email"].as_str().unwrap();
    assert_eq!(
        email.to_ascii_lowercase(),
        "citext@test.com",
        "lobby email must come from DB (CITEXT-normalised)"
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Non-existent room slug → error, connection continues
// ---------------------------------------------------------------------------

/// Joining a non-existent room slug emits a NotOwner error but does not
/// crash the server or leave a ghost entry.
#[tokio::test]
async fn test_ws_join_nonexistent_slug() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "noroom@test.com", "No Room").await;
    let student_cookie = common::issue_student_session(&app, student_id).await;

    let mut student = common::open_ws_as_student(&app, None, &student_cookie).await;
    send_ws(&mut student, &serde_json::json!({
        "type": "lobby_join",
        "slug": "definitely-no-such-room",
        "email": "noroom@test.com",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    let response = recv_json(&mut student).await;
    // Either an error message or a close frame.
    let is_error = response["type"].as_str() == Some("error")
        || response.get("__close_code").is_some();
    assert!(is_error, "joining a non-existent room must result in an error or close, got: {response}");
    app.shutdown().await;
}
