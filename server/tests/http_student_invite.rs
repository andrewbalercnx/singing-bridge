// File: server/tests/http_student_invite.rs
// Purpose: HTTP-level integration tests for student invitation claim flow and
//          teacher invite send route.
// Role: Proves invite issuance, atomic claim, response-security attributes,
//       all claim branches, and session revocation on mismatch.
// Last updated: Sprint 32a (2026-05-21) -- initial implementation

mod common;

use reqwest::StatusCode;
use singing_bridge_server::auth::magic_link::hash_token;
use singing_bridge_server::auth::student_invite::issue_invite;

// ---------------------------------------------------------------------------
// Auth helper named tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_issue_invite_inserts_row() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t@test.com", "room-t").await;

    let issued = issue_invite(&app.state.db, teacher_id, "s@test.com", 72 * 3600)
        .await
        .expect("issue_invite");

    let row: Option<(i64, String, i64)> = sqlx::query_as(
        "SELECT teacher_id, invited_email, expires_at FROM student_invitations WHERE id = $1",
    )
    .bind(issued.invitation_id)
    .fetch_optional(&app.state.db)
    .await
    .unwrap();

    let (tid, email, exp) = row.expect("row should exist");
    assert_eq!(tid, teacher_id);
    assert_eq!(email, "s@test.com");
    assert!(exp > time::OffsetDateTime::now_utc().unix_timestamp());
    app.shutdown().await;
}

#[tokio::test]
async fn test_invite_token_hash_not_raw_in_db() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t2@test.com", "room-t2").await;

    let issued = issue_invite(&app.state.db, teacher_id, "s2@test.com", 3600)
        .await
        .unwrap();

    let (stored_hash,): (Vec<u8>,) = sqlx::query_as(
        "SELECT token_hash FROM student_invitations WHERE id = $1",
    )
    .bind(issued.invitation_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();

    let expected_hash = hash_token(&issued.raw_token);
    assert_eq!(stored_hash, expected_hash, "stored hash should equal SHA-256(raw_token)");
    assert_ne!(stored_hash, issued.raw_token.as_bytes(), "raw token must not be stored");
    app.shutdown().await;
}

#[tokio::test]
async fn test_issue_student_session_cookie_inserts_row() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "sess@test.com", "Sess Student").await;
    let raw_cookie = common::issue_student_session(&app, student_id).await;

    let hash = singing_bridge_server::auth::cookie_hash(&raw_cookie);
    let (sid,): (i64,) = sqlx::query_as(
        "SELECT student_id FROM student_sessions WHERE cookie_hash = $1",
    )
    .bind(&hash)
    .fetch_one(&app.state.db)
    .await
    .unwrap();

    assert_eq!(sid, student_id);
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_session_cookie_hash_not_raw() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "hash@test.com", "Hash Student").await;
    let raw_cookie = common::issue_student_session(&app, student_id).await;

    let (stored_hash,): (Vec<u8>,) = sqlx::query_as(
        "SELECT cookie_hash FROM student_sessions
         WHERE student_id = $1 ORDER BY issued_at DESC LIMIT 1",
    )
    .bind(student_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();

    assert_ne!(stored_hash, raw_cookie.as_bytes(), "raw cookie must not be stored");
    assert_eq!(stored_hash, singing_bridge_server::auth::cookie_hash(&raw_cookie));
    app.shutdown().await;
}

#[tokio::test]
async fn test_mark_invitation_accepted_sets_accepted_at_and_student_id() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("ma@test.com", "room-ma").await;
    let issued = issue_invite(&app.state.db, teacher_id, "ma_s@test.com", 3600)
        .await
        .unwrap();

    let student_id = common::create_student_account(&app, "ma_s@test.com", "Mark Student").await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    singing_bridge_server::auth::student_invite::mark_invitation_accepted(
        &app.state.db,
        issued.invitation_id,
        singing_bridge_server::auth::student::StudentAccountId(student_id),
        now,
    )
    .await
    .unwrap();

    let (accepted_at, sid): (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT accepted_at, student_id FROM student_invitations WHERE id = $1",
    )
    .bind(issued.invitation_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();

    assert!(accepted_at.is_some(), "accepted_at should be set");
    assert_eq!(sid, Some(student_id));
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Consume (atomic, dual-consume, error cases)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_consume_invite_marks_consumed_at() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("c@test.com", "room-c").await;
    let raw = common::issue_student_invite(&app, teacher_id, "c_s@test.com").await;

    singing_bridge_server::auth::student_invite::consume_invite(&app.state.db, &raw)
        .await
        .expect("first consume should succeed");

    let second = singing_bridge_server::auth::student_invite::consume_invite(&app.state.db, &raw).await;
    assert!(second.is_err(), "second consume should fail");
    app.shutdown().await;
}

#[tokio::test]
async fn test_consume_invite_concurrent_dual_consume() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("dual@test.com", "room-dual").await;
    let raw = common::issue_student_invite(&app, teacher_id, "dual_s@test.com").await;

    let db1 = app.state.db.clone();
    let db2 = app.state.db.clone();
    let raw1 = raw.clone();
    let raw2 = raw.clone();

    let (r1, r2) = tokio::join!(
        tokio::spawn(async move {
            singing_bridge_server::auth::student_invite::consume_invite(&db1, &raw1).await
        }),
        tokio::spawn(async move {
            singing_bridge_server::auth::student_invite::consume_invite(&db2, &raw2).await
        }),
    );

    let ok_count = [r1.unwrap().is_ok(), r2.unwrap().is_ok()]
        .iter()
        .filter(|&&b| b)
        .count();
    assert_eq!(ok_count, 1, "exactly one concurrent consume should succeed");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// GET claim page
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_get_invite_claim_page_valid() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("gv@test.com", "room-gv").await;
    let raw = common::issue_student_invite(&app, teacher_id, "gv_s@test.com").await;

    let resp = app
        .client
        .get(app.url(&format!("/student/invite/{raw}")))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let cc = resp.headers().get("cache-control").unwrap().to_str().unwrap();
    assert_eq!(cc, "no-store");
    let body = resp.text().await.unwrap();
    assert!(body.contains("<form"), "should contain a form");
    assert!(body.contains("action=\"/student/invite\""), "form action must be /student/invite");
    assert!(body.contains("display_name"), "should contain display_name field");
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_expired_token_generic_html() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("exp@test.com", "room-exp").await;
    // Insert an already-expired invitation directly.
    let hash = hash_token("fake-expired-token");
    let past = time::OffsetDateTime::now_utc().unix_timestamp() - 1;
    sqlx::query(
        "INSERT INTO student_invitations (teacher_id, invited_email, token_hash, sent_at, expires_at)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(teacher_id)
    .bind("exp_s@test.com")
    .bind(&hash)
    .bind(past)
    .bind(past)
    .execute(&app.state.db)
    .await
    .unwrap();

    let resp = app
        .client
        .get(app.url("/student/invite/fake-expired-token"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("<form"), "expired page must not show form");
    assert!(body.contains("expired") || body.contains("Invitation"));
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_unknown_token_generic_html() {
    let app = common::spawn_app().await;

    let resp = app
        .client
        .get(app.url("/student/invite/totally-unknown-token-xyz"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("<form"), "unknown token page must not show form");
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_invite_claim_page_consumed() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("cons@test.com", "room-cons").await;
    let raw = common::issue_student_invite(&app, teacher_id, "cons_s@test.com").await;

    // Consume it.
    singing_bridge_server::auth::student_invite::consume_invite(&app.state.db, &raw)
        .await
        .unwrap();

    let resp = app
        .client
        .get(app.url(&format!("/student/invite/{raw}")))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("<form"), "consumed token page must not show form");
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_response_cache_control_no_store() {
    let app = common::spawn_app().await;
    let _teacher_cookie = app
        .register_teacher("cc@test.com", "room-cc", "p4ssword1")
        .await;
    let teacher_id_int = app.insert_teacher_no_password("cc2@test.com", "room-cc2").await;
    let raw = common::issue_student_invite(&app, teacher_id_int, "cc_s@test.com").await;

    // GET
    let get_resp = app
        .client
        .get(app.url(&format!("/student/invite/{raw}")))
        .send()
        .await
        .unwrap();
    let cc = get_resp.headers().get("cache-control").unwrap().to_str().unwrap();
    assert_eq!(cc, "no-store", "GET must have no-store");

    // POST (new token since GET didn't consume)
    let raw2 = common::issue_student_invite(&app, teacher_id_int, "cc_s2@test.com").await;
    let post_resp = app
        .client
        .post(app.url("/student/invite"))
        .form(&[("token", raw2.as_str()), ("display_name", "CacheCheck")])
        .send()
        .await
        .unwrap();
    let cc2 = post_resp.headers().get("cache-control").unwrap().to_str().unwrap();
    assert_eq!(cc2, "no-store", "POST must have no-store");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// POST claim branches
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_claim_new_account_created() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("cn@test.com", "room-cn").await;
    let raw = common::issue_student_invite(&app, teacher_id, "new_student@test.com").await;

    let resp = app
        .client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", "New Student")])
        .send()
        .await
        .unwrap();

    assert!(
        resp.status().is_redirection() || resp.status() == StatusCode::SEE_OTHER,
        "expected redirect, got {}",
        resp.status()
    );

    let (sid,): (i64,) = sqlx::query_as(
        "SELECT id FROM student_accounts WHERE email = 'new_student@test.com'",
    )
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(sid > 0);

    // teacher_students row exists
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM teacher_students WHERE teacher_id = $1 AND student_id = $2",
    )
    .bind(teacher_id)
    .bind(sid)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count, 1);
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_existing_account_by_email() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("ex@test.com", "room-ex").await;
    let existing_sid = common::create_student_account(&app, "existing@test.com", "Existing").await;
    let raw = common::issue_student_invite(&app, teacher_id, "existing@test.com").await;

    let resp = app
        .client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str())])
        .send()
        .await
        .unwrap();

    assert!(resp.status().is_redirection());

    // No new account created
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM student_accounts WHERE email = 'existing@test.com'")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
    assert_eq!(count, 1, "should reuse existing account");

    // teacher_students row for the existing student
    let (rel_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM teacher_students WHERE teacher_id = $1 AND student_id = $2",
    )
    .bind(teacher_id)
    .bind(existing_sid)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(rel_count, 1);
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_redirects_to_teacher_room() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("redir@test.com", "room-redir").await;
    let raw = common::issue_student_invite(&app, teacher_id, "redir_s@test.com").await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let resp = client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", "Redir Student")])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let location = resp.headers().get("location").unwrap().to_str().unwrap();
    assert_eq!(location, "/teach/room-redir");
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_set_cookie_attributes() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("sca@test.com", "room-sca").await;
    let raw = common::issue_student_invite(&app, teacher_id, "sca_s@test.com").await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let resp = client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", "SCA Student")])
        .send()
        .await
        .unwrap();

    let set_cookie = resp
        .headers()
        .get("set-cookie")
        .expect("Set-Cookie must be present")
        .to_str()
        .unwrap();

    assert!(set_cookie.contains("HttpOnly"), "must be HttpOnly");
    assert!(set_cookie.contains("SameSite=Lax"), "must be SameSite=Lax");
    assert!(set_cookie.contains("Path=/"), "must have Path=/");
    assert!(set_cookie.contains("sb_student_session="), "must set student cookie");
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_already_authenticated_mismatched_email() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("mism@test.com", "room-mism").await;

    // Create two student accounts.
    let sid_a = common::create_student_account(&app, "alice@test.com", "Alice").await;
    let sid_b = common::create_student_account(&app, "bob@test.com", "Bob").await;
    let cookie_a = common::issue_student_session(&app, sid_a).await;

    // Issue invite for Bob (alice's session is in the request).
    let raw = common::issue_student_invite(&app, teacher_id, "bob@test.com").await;

    let resp = app
        .client
        .post(app.url("/student/invite"))
        .header("cookie", format!("sb_student_session={cookie_a}"))
        .form(&[("token", raw.as_str())])
        .send()
        .await
        .unwrap();

    assert!(resp.status().is_redirection());

    // Bob's account should now have a teacher_students row.
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM teacher_students WHERE teacher_id = $1 AND student_id = $2",
    )
    .bind(teacher_id)
    .bind(sid_b)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count, 1, "Bob should have teacher_students row");
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_session_revoked_on_mismatch() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("rev@test.com", "room-rev").await;

    let sid_a = common::create_student_account(&app, "rev_alice@test.com", "Alice").await;
    let _sid_b = common::create_student_account(&app, "rev_bob@test.com", "Bob").await;
    let cookie_a = common::issue_student_session(&app, sid_a).await;

    let raw = common::issue_student_invite(&app, teacher_id, "rev_bob@test.com").await;

    let _ = app
        .client
        .post(app.url("/student/invite"))
        .header("cookie", format!("sb_student_session={cookie_a}"))
        .form(&[("token", raw.as_str())])
        .send()
        .await
        .unwrap();

    // Alice's old session row should be deleted.
    let hash_a = singing_bridge_server::auth::cookie_hash(&cookie_a);
    let row: Option<(Vec<u8>,)> = sqlx::query_as(
        "SELECT cookie_hash FROM student_sessions WHERE cookie_hash = $1",
    )
    .bind(&hash_a)
    .fetch_optional(&app.state.db)
    .await
    .unwrap();

    assert!(row.is_none(), "Alice's old session row should be deleted on mismatch");
    app.shutdown().await;
}

#[tokio::test]
async fn test_claim_consumed_token_generic_html() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("dbl@test.com", "room-dbl").await;
    let raw = common::issue_student_invite(&app, teacher_id, "dbl_s@test.com").await;

    // First claim.
    let _ = app
        .client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", "Dbl Student")])
        .send()
        .await
        .unwrap();

    // Second claim — should get the generic expired HTML.
    let resp = app
        .client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", "Dbl Student")])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("<form"));
    app.shutdown().await;
}

#[tokio::test]
async fn test_display_name_boundary_empty_rejected() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("dn_empty@test.com", "room-dne").await;
    let raw = common::issue_student_invite(&app, teacher_id, "dn_empty_s@test.com").await;

    // POST with empty display_name and no existing account.
    let resp = app
        .client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", "")])
        .send()
        .await
        .unwrap();

    // Should get the generic error HTML (claim fails on validation).
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("Join"), "should not succeed with empty name");
    app.shutdown().await;
}

#[tokio::test]
async fn test_display_name_boundary_101_chars_rejected() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("dn101@test.com", "room-dn101").await;
    let raw = common::issue_student_invite(&app, teacher_id, "dn101_s@test.com").await;
    let long_name: String = "A".repeat(101);

    let resp = app
        .client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", long_name.as_str())])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("teach/"), "101-char name should be rejected");
    app.shutdown().await;
}

#[tokio::test]
async fn test_display_name_boundary_100_chars_ok() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("dn100@test.com", "room-dn100").await;
    let raw = common::issue_student_invite(&app, teacher_id, "dn100_s@test.com").await;
    let exact_name: String = "B".repeat(100);

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let resp = client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", exact_name.as_str())])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "100-char name should succeed");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Teacher invite handler tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_teacher_invite_happy_path() {
    let app = common::spawn_app().await;
    let teacher_cookie = app.register_teacher("ti@test.com", "room-ti", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-ti'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let resp = app
        .client
        .post(app.url("/teach/room-ti/students/invite"))
        .header("cookie", format!("sb_session={teacher_cookie}"))
        .form(&[("email", "student_ti@test.com")])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(body["invitation_id"].as_i64().is_some(), "response should have invitation_id");

    // DB row exists.
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM student_invitations WHERE teacher_id = $1",
    )
    .bind(teacher_id.0)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count, 1);
    app.shutdown().await;
}

#[tokio::test]
async fn test_teacher_invite_unauthenticated() {
    let app = common::spawn_app().await;
    let _teacher_id = app.insert_teacher_no_password("ti_unauth@test.com", "room-ti-unauth").await;

    let resp = app
        .client
        .post(app.url("/teach/room-ti-unauth/students/invite"))
        .form(&[("email", "s@test.com")])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    app.shutdown().await;
}

#[tokio::test]
async fn test_invite_form_shows_for_authenticated() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("form@test.com", "room-form", "p4ssword1").await;

    let resp = app
        .client
        .get(app.url("/teach/room-form/students/invite"))
        .header("cookie", format!("sb_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(body.contains("<form"), "form should be shown");
    app.shutdown().await;
}

#[tokio::test]
async fn test_invite_form_unauthenticated() {
    let app = common::spawn_app().await;
    let _tid = app.insert_teacher_no_password("formu@test.com", "room-formu").await;

    let resp = app
        .client
        .get(app.url("/teach/room-formu/students/invite"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    app.shutdown().await;
}

#[tokio::test]
async fn test_invite_non_owner_teacher_rejected() {
    let app = common::spawn_app().await;
    let cookie_a = app.register_teacher("noa@test.com", "room-noa", "p4ssword1").await;
    let _tid_b = app.insert_teacher_no_password("nob@test.com", "room-nob").await;

    // Teacher A tries to invite to Teacher B's room.
    let resp = app
        .client
        .post(app.url("/teach/room-nob/students/invite"))
        .header("cookie", format!("sb_session={cookie_a}"))
        .form(&[("email", "s@test.com")])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    app.shutdown().await;
}

#[tokio::test]
async fn test_invite_invalid_email_rejected() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("ie@test.com", "room-ie", "p4ssword1").await;

    let resp = app
        .client
        .post(app.url("/teach/room-ie/students/invite"))
        .header("cookie", format!("sb_session={cookie}"))
        .form(&[("email", "not-an-email")])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    app.shutdown().await;
}

#[tokio::test]
async fn test_invite_rate_limit() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("rl@test.com", "room-rl", "p4ssword1").await;
    let teacher_id: (i64,) = sqlx::query_as("SELECT id FROM teachers WHERE slug = 'room-rl'")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    // Insert 20 existing invites directly to hit the limit without actual email sends.
    for i in 0..20i64 {
        use singing_bridge_server::auth::magic_link::hash_token;
        let hash = hash_token(&format!("fake-token-rl-{i}"));
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        sqlx::query(
            "INSERT INTO student_invitations (teacher_id, invited_email, token_hash, sent_at, expires_at)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(teacher_id.0)
        .bind(format!("s{i}@test.com"))
        .bind(&hash)
        .bind(now)
        .bind(now + 3600)
        .execute(&app.state.db)
        .await
        .unwrap();
    }

    // The 21st invite via HTTP should be rate-limited.
    let resp = app
        .client
        .post(app.url("/teach/room-rl/students/invite"))
        .header("cookie", format!("sb_session={cookie}"))
        .form(&[("email", "over_limit@test.com")])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Lobby entry JSON shape
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_lobby_entry_view_json_omits_null_identity_fields() {
    use common::{recv_json, send_ws};
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("lev@test.com", "room-lev", "p4ssword1").await;

    let mut teacher = app.open_ws(Some(&cookie), None).await;
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_watch","slug":"room-lev"})).await;
    let _ = recv_json(&mut teacher).await;

    let mut student = app.open_ws(None, None).await;
    send_ws(&mut student, &serde_json::json!({
        "type": "lobby_join",
        "slug": "room-lev",
        "email": "guest@test.com",
        "browser": "Test/1",
        "device_class": "desktop"
    }))
    .await;

    let update = recv_json(&mut teacher).await;
    assert_eq!(update["type"], "lobby_state");
    let entry = &update["entries"][0];

    assert!(entry.get("student_account_id").is_none(), "guest entry must not have student_account_id");
    assert!(entry.get("display_name").is_none(), "guest entry must not have display_name");
    assert!(entry.get("prior_session_count").is_none(), "guest entry must not have prior_session_count");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// active_teacher_student — no-row case
// ---------------------------------------------------------------------------

/// active_teacher_student returns false when no teacher_students row exists.
#[tokio::test]
async fn test_active_teacher_student_no_row() {
    use singing_bridge_server::auth::student::{active_teacher_student, StudentAccountId};
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("ats@test.com", "room-ats").await;
    let student_id = common::create_student_account(&app, "ats_s@test.com", "ATS Student").await;
    // No teacher_students row inserted.
    let result = active_teacher_student(
        &app.state.db,
        teacher_id,
        StudentAccountId(student_id),
    )
    .await
    .unwrap();
    assert!(!result, "active_teacher_student must return false when no row exists");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// post_teacher_invite — non-existent slug
// ---------------------------------------------------------------------------

/// Posting an invite to a non-existent slug returns 401 (unauthenticated) or
/// 403/404. The teacher cookie must be valid for a different slug.
#[tokio::test]
async fn test_teacher_invite_nonexistent_slug() {
    let app = common::spawn_app().await;
    let cookie = app.register_teacher("tne@test.com", "room-tne", "p4ssword1").await;

    // Attempt to invite to a slug that doesn't exist.
    let resp = app
        .client
        .post(app.url("/teach/no-such-slug-xyz/students/invite"))
        .header("cookie", format!("sb_session={cookie}"))
        .form(&[("email", "s@test.com")])
        .send()
        .await
        .unwrap();

    // Should be 403 (teacher exists but slug ownership check fails) or 401.
    assert!(
        resp.status() == StatusCode::FORBIDDEN || resp.status() == StatusCode::UNAUTHORIZED,
        "non-existent slug must be 403 or 401, got {}",
        resp.status()
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// teacher_students upsert — re-activates revoked relationship
// ---------------------------------------------------------------------------

/// When a previously revoked student claims a new invitation, the
/// teacher_students row must be updated to status = 'active' (not silently
/// preserved as 'revoked' by ON CONFLICT DO NOTHING).
#[tokio::test]
async fn test_claim_reactivates_revoked_student() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("react@test.com", "room-react").await;
    let student_id = common::create_student_account(&app, "react_s@test.com", "React").await;

    // Insert a 'revoked' row first.
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query(
        "INSERT INTO teacher_students (teacher_id, student_id, invited_at, status)
         VALUES ($1, $2, $3, 'revoked')",
    )
    .bind(teacher_id)
    .bind(student_id)
    .bind(now)
    .execute(&app.state.db)
    .await
    .unwrap();

    // Issue a new invite and claim it.
    let raw = common::issue_student_invite(&app, teacher_id, "react_s@test.com").await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let resp = client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "claim should succeed");

    // Verify status is now 'active'.
    let (status,): (String,) = sqlx::query_as(
        "SELECT status FROM teacher_students WHERE teacher_id = $1 AND student_id = $2",
    )
    .bind(teacher_id)
    .bind(student_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(status, "active", "revoked student must be re-activated on claim");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// display_name validation boundary (F47)
// ---------------------------------------------------------------------------

/// Whitespace-only display_name must be rejected the same as an empty name.
#[tokio::test]
async fn test_display_name_whitespace_only_rejected() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("ws_dn@test.com", "room-ws-dn").await;
    let raw = common::issue_student_invite(&app, teacher_id, "ws_dn_s@test.com").await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // Submitting a whitespace-only display_name for a new account must not
    // create the account — the server rejects it (returns the expired/error page).
    let resp = client
        .post(app.url("/student/invite"))
        .form(&[("token", raw.as_str()), ("display_name", "   ")])
        .send()
        .await
        .unwrap();

    // The claim should fail: whitespace-only name trims to empty.
    // POST returns 200 (expired page HTML), not 303.
    assert_ne!(resp.status(), StatusCode::SEE_OTHER, "whitespace name must be rejected");

    let body = resp.text().await.unwrap();
    assert!(
        body.contains("Invitation expired") || body.contains("expired"),
        "response body should be the expired/error page, got: {body}",
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// validate_email boundary (F48)
// ---------------------------------------------------------------------------

/// Exactly 254-char email (with '@') must be accepted by validate_email.
#[tokio::test]
async fn test_invite_email_254_chars_accepted() {
    let app = common::spawn_app().await;
    let teacher_cookie = app.register_teacher("em254@test.com", "room-em254", "p4ssword1").await;

    // Build "aaa...a@b.com" where total length == 254.
    let domain = "@b.com";
    let local = "a".repeat(254 - domain.len());
    let email_254 = format!("{local}{domain}");
    assert_eq!(email_254.len(), 254);

    let client = reqwest::Client::builder().build().unwrap();

    let resp = client
        .post(app.url("/teach/room-em254/students/invite"))
        .header("cookie", format!("sb_session={teacher_cookie}"))
        .form(&[("email", email_254.as_str())])
        .send()
        .await
        .unwrap();

    // DevMailer always succeeds, so 200 means the email passed validate_email.
    assert!(
        resp.status().is_success(),
        "254-char email should pass validate_email, got {}",
        resp.status()
    );
    app.shutdown().await;
}

/// A 255-char email must be rejected with 400 by the invite route.
#[tokio::test]
async fn test_invite_email_255_chars_rejected() {
    let app = common::spawn_app().await;
    let teacher_cookie = app.register_teacher("em255@test.com", "room-em255", "p4ssword1").await;

    let domain = "@b.com";
    let local = "a".repeat(255 - domain.len());
    let email_255 = format!("{local}{domain}");
    assert_eq!(email_255.len(), 255);

    let client = reqwest::Client::builder().build().unwrap();

    let resp = client
        .post(app.url("/teach/room-em255/students/invite"))
        .header("cookie", format!("sb_session={teacher_cookie}"))
        .form(&[("email", email_255.as_str())])
        .send()
        .await
        .unwrap();

    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "255-char email must be rejected, got {}",
        resp.status()
    );
    app.shutdown().await;
}
