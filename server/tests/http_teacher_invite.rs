// File: server/tests/http_teacher_invite.rs
// Purpose: Integration tests for POST .../invitations/:id/resend and DELETE .../invitations/:id routes.
// Last updated: Sprint 35 (2026-05-22) -- initial implementation

mod common;

use reqwest::StatusCode;

// ---------------------------------------------------------------------------
// Local helper: insert a student_invitations row directly.
// ---------------------------------------------------------------------------

async fn insert_invitation(
    app: &common::TestApp,
    teacher_id: i64,
    email: &str,
    expires_at: i64,
) -> i64 {
    use singing_bridge_server::auth::magic_link::hash_token;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let hash = hash_token(&format!("fake-token-{teacher_id}-{email}-{expires_at}-{now}"));
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_invitations (teacher_id, invited_email, token_hash, sent_at, expires_at)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(teacher_id)
    .bind(email)
    .bind(&hash)
    .bind(now)
    .bind(expires_at)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    id
}

// ---------------------------------------------------------------------------
// POST .../invitations/:id/resend
// ---------------------------------------------------------------------------

/// Happy path: resend expires the old row and inserts a new one with a fresh token.
/// After a successful resend: old row has expires_at = 0, new row has expires_at > now,
/// and the DevMailer has written an email for the invited address.
#[tokio::test]
async fn test_resend_invitation_creates_new_row_and_expires_old() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("resend_hp@test.com", "room-resend-hp", "p4ssword1").await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-resend-hp")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let inv_id = insert_invitation(&app, teacher_id, "ri_hp@test.com", now + 3600).await;

    let resp = app
        .client
        .post(app.url(&format!("/teach/room-resend-hp/students/invitations/{inv_id}/resend")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    let new_id = body["invitation_id"].as_i64().expect("response must have invitation_id");
    assert_ne!(new_id, inv_id, "new invitation_id must differ from old");

    // Old row must have expires_at = 0.
    let (old_expires,): (i64,) =
        sqlx::query_as("SELECT expires_at FROM student_invitations WHERE id = $1")
            .bind(inv_id)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(old_expires, 0, "old row expires_at must be 0 after resend");

    // New row must have expires_at > now.
    let (new_expires,): (i64,) =
        sqlx::query_as("SELECT expires_at FROM student_invitations WHERE id = $1")
            .bind(new_id)
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert!(new_expires > now, "new row expires_at must be in the future");

    // DevMailer must have written an email for the address.
    let mail_url = common::latest_mail_by_kind(&app, "ri_hp@test.com", "student_invite").await;
    assert!(mail_url.is_some(), "DevMailer must have written a student_invite email");

    app.shutdown().await;
}

/// Resend for an invitation_id that does not exist → 404.
#[tokio::test]
async fn test_resend_invitation_returns_404_for_unknown() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("resend_404@test.com", "room-resend-404", "p4ssword1").await;

    let resp = app
        .client
        .post(app.url("/teach/room-resend-404/students/invitations/999999999/resend"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

/// Resend for an invitation that has already been accepted → 409.
#[tokio::test]
async fn test_resend_invitation_returns_409_for_accepted() {
    let app = common::spawn_app().await;
    let cookie = app
        .register_teacher("resend_acc@test.com", "room-resend-acc", "p4ssword1")
        .await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-resend-acc")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let inv_id = insert_invitation(&app, teacher_id, "ri_acc@test.com", now + 3600).await;

    // Mark as accepted.
    sqlx::query("UPDATE student_invitations SET accepted_at = $1 WHERE id = $2")
        .bind(now)
        .bind(inv_id)
        .execute(&app.state.db)
        .await
        .unwrap();

    let resp = app
        .client
        .post(app.url(&format!("/teach/room-resend-acc/students/invitations/{inv_id}/resend")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::CONFLICT);
    app.shutdown().await;
}

/// Teacher A cannot resend an invitation that belongs to Teacher B → 404.
#[tokio::test]
async fn test_resend_invitation_cross_teacher_returns_404() {
    let app = common::spawn_app().await;
    let cookie_a = app
        .register_teacher("resend_xta@test.com", "room-resend-xta", "p4ssword1")
        .await;
    let _cookie_b = app
        .register_teacher("resend_xtb@test.com", "room-resend-xtb", "p4ssword1")
        .await;
    let teacher_id_b: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-resend-xtb")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    // Invitation belongs to teacher B.
    let inv_id = insert_invitation(&app, teacher_id_b, "ri_xtb@test.com", now + 3600).await;

    // Teacher A tries to resend it via their own slug.
    let resp = app
        .client
        .post(app.url(&format!("/teach/room-resend-xta/students/invitations/{inv_id}/resend")))
        .header("cookie", format!("sb_session={cookie_a}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

/// Rate limit: after 20 invitations in the last hour, a resend returns 429.
#[tokio::test]
async fn test_resend_invitation_rate_limited_returns_429() {
    let app = common::spawn_app().await;
    let cookie = app
        .register_teacher("resend_rl@test.com", "room-resend-rl", "p4ssword1")
        .await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-resend-rl")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    // Insert 20 invitations (fills the rate-limit window) — done via SQL, not HTTP.
    for i in 0..20i64 {
        insert_invitation(&app, teacher_id, &format!("rl_bulk_{i}@test.com"), now + 3600).await;
    }

    // The target invitation to resend (a 21st attempt).
    let target_id = insert_invitation(&app, teacher_id, "rl_target@test.com", now + 3600).await;

    let resp = app
        .client
        .post(app.url(&format!("/teach/room-resend-rl/students/invitations/{target_id}/resend")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    app.shutdown().await;
}

/// 503 path: FailingMailer causes send_student_invite to error after the DB transaction commits.
/// After the 503: the old row must have expires_at = 0 AND a new row with expires_at > 0 must exist,
/// proving the transaction committed before the mailer was called.
#[tokio::test]
async fn test_resend_invitation_returns_503_on_mailer_failure() {
    let app = common::spawn_app_with(common::TestOpts {
        mailer: Some(std::sync::Arc::new(common::FailingMailer)),
        ..Default::default()
    })
    .await;

    let cookie = app
        .register_teacher("resend_503@test.com", "room-resend-503", "p4ssword1")
        .await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-resend-503")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let inv_id = insert_invitation(&app, teacher_id, "ri_503@test.com", now + 3600).await;

    let resp = app
        .client
        .post(app.url(&format!("/teach/room-resend-503/students/invitations/{inv_id}/resend")))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Transaction was committed before the mailer was called: old row must have expires_at = 0.
    let (old_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM student_invitations WHERE id = $1 AND expires_at = 0",
    )
    .bind(inv_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(
        old_count, 1,
        "old invitation row must have expires_at = 0 after failed resend"
    );

    // New row must exist with expires_at > 0.
    let (new_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM student_invitations
         WHERE teacher_id = $1 AND invited_email = $2 AND expires_at > 0 AND id != $3",
    )
    .bind(teacher_id)
    .bind("ri_503@test.com")
    .bind(inv_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(
        new_count, 1,
        "new invitation row must exist with expires_at > 0 after failed resend"
    );

    app.shutdown().await;
}

/// Resend a cancelled invitation (expires_at = 0) → 409.
/// The resend UPDATE checks `AND expires_at > 0`, so 0 rows are affected → Conflict.
#[tokio::test]
async fn test_resend_invitation_returns_409_for_cancelled() {
    let app = common::spawn_app().await;
    let cookie = app
        .register_teacher("resend_canc@test.com", "room-resend-canc", "p4ssword1")
        .await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-resend-canc")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    // Insert an invitation that is already cancelled (expires_at = 0).
    let inv_id = insert_invitation(&app, teacher_id, "ri_canc@test.com", 0).await;

    let resp = app
        .client
        .post(app.url(&format!(
            "/teach/room-resend-canc/students/invitations/{inv_id}/resend"
        )))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::CONFLICT);
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// DELETE .../invitations/:id  (cancel)
// ---------------------------------------------------------------------------

/// Happy path: cancelling a pending invitation removes it from the pending list.
#[tokio::test]
async fn test_cancel_invitation_removes_from_pending_list() {
    let app = common::spawn_app().await;
    let cookie = app
        .register_teacher("cancel_hp@test.com", "room-cancel-hp", "p4ssword1")
        .await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-cancel-hp")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let inv_id = insert_invitation(&app, teacher_id, "ci_hp@test.com", now + 3600).await;

    // Cancel the invitation.
    let del_resp = app
        .client
        .delete(app.url(&format!(
            "/teach/room-cancel-hp/students/invitations/{inv_id}"
        )))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);

    // GET students list — pending_invitations must be empty.
    let list_resp = app
        .client
        .get(app.url("/teach/room-cancel-hp/students"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let body: serde_json::Value = list_resp.json().await.unwrap();
    let pending = body["pending_invitations"].as_array().expect("pending_invitations must be array");
    assert!(pending.is_empty(), "pending_invitations must be empty after cancel");

    app.shutdown().await;
}

/// Cancel an invitation_id that does not exist → 404.
#[tokio::test]
async fn test_cancel_invitation_returns_404_for_unknown() {
    let app = common::spawn_app().await;
    let cookie = app
        .register_teacher("cancel_404@test.com", "room-cancel-404", "p4ssword1")
        .await;

    let resp = app
        .client
        .delete(app.url("/teach/room-cancel-404/students/invitations/999999999"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

/// Cancel an already-accepted invitation → 404 (WHERE accepted_at IS NULL fails to match).
#[tokio::test]
async fn test_cancel_invitation_returns_404_for_accepted() {
    let app = common::spawn_app().await;
    let cookie = app
        .register_teacher("cancel_acc@test.com", "room-cancel-acc", "p4ssword1")
        .await;
    let teacher_id: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-cancel-acc")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let inv_id = insert_invitation(&app, teacher_id, "ci_acc@test.com", now + 3600).await;

    // Mark as accepted.
    sqlx::query("UPDATE student_invitations SET accepted_at = $1 WHERE id = $2")
        .bind(now)
        .bind(inv_id)
        .execute(&app.state.db)
        .await
        .unwrap();

    let resp = app
        .client
        .delete(app.url(&format!(
            "/teach/room-cancel-acc/students/invitations/{inv_id}"
        )))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

/// Teacher A cannot cancel an invitation belonging to Teacher B → 404.
#[tokio::test]
async fn test_cancel_invitation_cross_teacher_returns_404() {
    let app = common::spawn_app().await;
    let cookie_a = app
        .register_teacher("cancel_xta@test.com", "room-cancel-xta", "p4ssword1")
        .await;
    let _cookie_b = app
        .register_teacher("cancel_xtb@test.com", "room-cancel-xtb", "p4ssword1")
        .await;
    let teacher_id_b: i64 = sqlx::query_scalar("SELECT id FROM teachers WHERE slug = $1")
        .bind("room-cancel-xtb")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    // Invitation belongs to teacher B.
    let inv_id = insert_invitation(&app, teacher_id_b, "ci_xtb@test.com", now + 3600).await;

    // Teacher A tries to cancel it via their own slug.
    let resp = app
        .client
        .delete(app.url(&format!(
            "/teach/room-cancel-xta/students/invitations/{inv_id}"
        )))
        .header("cookie", format!("sb_session={cookie_a}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}
