// File: server/tests/http_students.rs
// Purpose: HTTP-level integration tests for GET /teach/:slug/students and
//          POST /teach/:slug/students/:id/revoke routes.
// Role: Proves active-student listing, session count aggregation, pending
//       invitation filtering, revoke auth/isolation, and error paths.
// Last updated: Sprint 32C (2026-05-22) -- initial implementation

mod common;

use reqwest::StatusCode;

// ---------------------------------------------------------------------------
// GET /teach/:slug/students — active students
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_students_returns_active_student_with_session_count() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("gs@test.com", "room-gs", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-gs'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let student_id = common::create_student_account(&app, "gs_s@test.com", "Alice Chen").await;
    common::create_teacher_student_relationship(&app, teacher_id.0, student_id).await;

    // Insert 3 completed session events (via make_session_event).
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    app.make_session_event(teacher_id.0, "gs_s@test.com", now - 300, Some(now - 200)).await;
    app.make_session_event(teacher_id.0, "gs_s@test.com", now - 200, Some(now - 100)).await;
    app.make_session_event(teacher_id.0, "gs_s@test.com", now - 100, Some(now - 50)).await;

    let resp = app
        .client
        .get(app.url("/teach/room-gs/students"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    let students = body["students"].as_array().unwrap();
    assert_eq!(students.len(), 1, "should have 1 active student");
    assert_eq!(students[0]["display_name"], "Alice Chen");
    assert_eq!(students[0]["session_count"], 3);
    assert_eq!(students[0]["status"], "active");
    // last_session_at must be Some — the most recent session ended at now-50.
    assert!(students[0]["last_session_at"].as_i64().is_some(), "last_session_at must be present when sessions exist");
    app.shutdown().await;
}

#[tokio::test]
async fn get_students_excludes_revoked_student() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("er@test.com", "room-er", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-er'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let student_id = common::create_student_account(&app, "er_s@test.com", "Bob Revoked").await;

    // Insert as revoked.
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query(
        "INSERT INTO teacher_students (teacher_id, student_id, invited_at, status)
         VALUES ($1, $2, $3, 'revoked')",
    )
    .bind(teacher_id.0)
    .bind(student_id)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();

    let resp = app
        .client
        .get(app.url("/teach/room-er/students"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    let students = body["students"].as_array().unwrap();
    assert_eq!(students.len(), 0, "revoked student must not appear in active list");
    app.shutdown().await;
}

#[tokio::test]
async fn get_students_returns_pending_invitation() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("pi@test.com", "room-pi", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-pi'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    use singing_bridge_server::auth::magic_link::hash_token;
    let hash = hash_token("fake-token-pi-1");
    sqlx::query(
        "INSERT INTO student_invitations (teacher_id, invited_email, token_hash, sent_at, expires_at)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(teacher_id.0)
    .bind("pi_s@test.com")
    .bind(&hash)
    .bind(now)
    .bind(now + 3600)
    .execute(&app.state.db)
    .await
    .unwrap();

    let resp = app
        .client
        .get(app.url("/teach/room-pi/students"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    let pending = body["pending_invitations"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "should have 1 pending invitation");
    assert_eq!(pending[0]["invited_email"], "pi_s@test.com");
    app.shutdown().await;
}

#[tokio::test]
async fn get_students_excludes_expired_invitation() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("ei@test.com", "room-ei", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-ei'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    use singing_bridge_server::auth::magic_link::hash_token;
    let hash = hash_token("fake-token-ei-1");
    // expires_at < now → expired
    sqlx::query(
        "INSERT INTO student_invitations (teacher_id, invited_email, token_hash, sent_at, expires_at)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(teacher_id.0)
    .bind("ei_s@test.com")
    .bind(&hash)
    .bind(now - 7200)
    .bind(now - 3600)
    .execute(&app.state.db)
    .await
    .unwrap();

    let resp = app
        .client
        .get(app.url("/teach/room-ei/students"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    let pending = body["pending_invitations"].as_array().unwrap();
    assert_eq!(pending.len(), 0, "expired invitation must not appear in pending");
    app.shutdown().await;
}

#[tokio::test]
async fn get_students_unauthenticated() {
    let app = common::spawn_app().await;
    let _tid = app.insert_teacher_no_password("unauth_gs@test.com", "room-unauth-gs").await;

    let resp = app
        .client
        .get(app.url("/teach/room-unauth-gs/students"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    app.shutdown().await;
}

#[tokio::test]
async fn get_students_wrong_slug() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("ws_gs@test.com", "room-ws-gs", "p4ssword1").await;
    let _other_tid = app.insert_teacher_no_password("other_gs@test.com", "room-other-gs").await;

    // Authenticated as room-ws-gs but asking for room-other-gs.
    let resp = app
        .client
        .get(app.url("/teach/room-other-gs/students"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert!(
        resp.status() == StatusCode::FORBIDDEN || resp.status() == StatusCode::NOT_FOUND,
        "wrong slug must return 403 or 404, got {}",
        resp.status()
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// POST /teach/:slug/students/:id/revoke
// ---------------------------------------------------------------------------

#[tokio::test]
async fn revoke_student_success() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("rv@test.com", "room-rv", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-rv'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let student_id = common::create_student_account(&app, "rv_s@test.com", "Revoke Me").await;
    common::create_teacher_student_relationship(&app, teacher_id.0, student_id).await;

    // Revoke.
    let resp = app
        .client
        .post(app.url(&format!("/teach/room-rv/students/{student_id}/revoke")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);

    // Subsequent GET should not include this student.
    let list_resp = app
        .client
        .get(app.url("/teach/room-rv/students"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    let list: serde_json::Value = list_resp.json().await.unwrap();
    let students = list["students"].as_array().unwrap();
    assert_eq!(students.len(), 0, "revoked student must not appear in list");
    app.shutdown().await;
}

#[tokio::test]
async fn revoke_student_not_in_relationship() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("rn@test.com", "room-rn", "p4ssword1").await;
    let student_id = common::create_student_account(&app, "rn_s@test.com", "Not Related").await;
    // No teacher_students row inserted.

    let resp = app
        .client
        .post(app.url(&format!("/teach/room-rn/students/{student_id}/revoke")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

#[tokio::test]
async fn revoke_student_cross_teacher() {
    let app = common::spawn_app().await;
    let cookie_a = app.register_teacher("cta@test.com", "room-cta", "p4ssword1").await;
    let teacher_b_id = app.insert_teacher_no_password("ctb@test.com", "room-ctb").await;
    let student_id = common::create_student_account(&app, "ct_s@test.com", "Cross Student").await;
    // Student belongs to teacher B.
    common::create_teacher_student_relationship(&app, teacher_b_id, student_id).await;

    // Teacher A tries to revoke Teacher B's student via Teacher A's room.
    let resp = app
        .client
        .post(app.url(&format!("/teach/room-cta/students/{student_id}/revoke")))
        .header("cookie", format!("sb_session={cookie_a}"))
        .send()
        .await
        .unwrap();

    // Teacher A owns room-cta but student_id is in room-ctb — UPDATE rows_affected = 0.
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

#[tokio::test]
async fn revoke_student_already_revoked() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("ar@test.com", "room-ar", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-ar'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let student_id = common::create_student_account(&app, "ar_s@test.com", "Already Revoked").await;

    // Insert as revoked.
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query(
        "INSERT INTO teacher_students (teacher_id, student_id, invited_at, status)
         VALUES ($1, $2, $3, 'revoked')",
    )
    .bind(teacher_id.0)
    .bind(student_id)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();

    let resp = app
        .client
        .post(app.url(&format!("/teach/room-ar/students/{student_id}/revoke")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

#[tokio::test]
async fn revoke_student_unauthenticated() {
    let app = common::spawn_app().await;
    let _tid = app.insert_teacher_no_password("unauth_rv@test.com", "room-unauth-rv").await;

    let resp = app
        .client
        .post(app.url("/teach/room-unauth-rv/students/999/revoke"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    app.shutdown().await;
}

#[tokio::test]
async fn get_students_open_session_excluded_from_count() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("oe@test.com", "room-oe", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-oe'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    let student_id = common::create_student_account(&app, "oe_s@test.com", "Open Session Student").await;
    common::create_teacher_student_relationship(&app, teacher_id.0, student_id).await;

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    // One completed session (ended_at set).
    app.make_session_event(teacher_id.0, "oe_s@test.com", now - 300, Some(now - 200)).await;
    // One open session (ended_at IS NULL — still in progress).
    app.make_session_event(teacher_id.0, "oe_s@test.com", now - 100, None).await;

    let resp = app
        .client
        .get(app.url("/teach/room-oe/students"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    let students = body["students"].as_array().unwrap();
    assert_eq!(students.len(), 1);
    assert_eq!(students[0]["session_count"], 1, "open session must not be counted in session_count");
    app.shutdown().await;
}
