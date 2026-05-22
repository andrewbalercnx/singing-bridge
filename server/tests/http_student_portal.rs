// File: server/tests/http_student_portal.rs
// Purpose: HTTP integration tests for the student portal: sign-in, login link, token
//          validation/consumption, dashboard, and authenticated recording access.
// Role: Proves auth invariants, no-enumeration responses, session revocation,
//       rate limiting, email-hash fallback, and recording access control.
// Last updated: Sprint 33 (2026-05-22) -- fix ORDER BY id → attempted_at; router now at /student/login

mod common;

use reqwest::StatusCode;
use singing_bridge_server::auth::student_login::{
    check_login_rate, consume_login_token, issue_login_token,
};
use singing_bridge_server::auth::student::StudentAccountId;
use singing_bridge_server::auth::magic_link::hash_token;
use singing_bridge_server::auth::rate_limit::Limits;

// ---------------------------------------------------------------------------
// Login token helpers (unit-style via auth functions directly)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_issue_login_token_inserts_row() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "s@test.com", "Stu").await;
    let issued = issue_login_token(&app.state.db, StudentAccountId(student_id), 3600)
        .await
        .expect("issue_login_token");

    let row: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT expires_at, consumed_at FROM student_magic_links WHERE token_hash = $1",
    )
    .bind(hash_token(&issued.raw_token))
    .fetch_optional(&app.state.db)
    .await
    .unwrap();

    let (expires_at, consumed_at) = row.expect("row should exist");
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    assert!(expires_at > now, "expires_at should be in the future");
    assert!(consumed_at.is_none(), "should not be consumed yet");
    app.shutdown().await;
}

#[tokio::test]
async fn test_login_token_hash_not_raw_in_db() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "s2@test.com", "Stu2").await;
    let issued = issue_login_token(&app.state.db, StudentAccountId(student_id), 3600)
        .await
        .unwrap();

    let (stored_hash,): (Vec<u8>,) = sqlx::query_as(
        "SELECT token_hash FROM student_magic_links WHERE student_id = $1",
    )
    .bind(student_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();

    let expected = hash_token(&issued.raw_token);
    assert_eq!(stored_hash, expected, "stored hash should equal SHA-256(raw)");
    assert_ne!(
        issued.raw_token.as_bytes(),
        stored_hash.as_slice(),
        "raw token bytes must not equal stored hash bytes — raw token must not be stored directly"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_consume_login_token_ok() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "s3@test.com", "Stu3").await;
    let issued = issue_login_token(&app.state.db, StudentAccountId(student_id), 3600)
        .await
        .unwrap();

    let returned_id = consume_login_token(&app.state.db, &issued.raw_token)
        .await
        .expect("consume should succeed");
    assert_eq!(returned_id, StudentAccountId(student_id));

    // consumed_at should be set
    let (consumed_at,): (Option<i64>,) = sqlx::query_as(
        "SELECT consumed_at FROM student_magic_links WHERE token_hash = $1",
    )
    .bind(hash_token(&issued.raw_token))
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(consumed_at.is_some(), "consumed_at should be set after consume");
    app.shutdown().await;
}

#[tokio::test]
async fn test_consume_login_token_second_attempt_rejected() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "s4@test.com", "Stu4").await;
    let issued = issue_login_token(&app.state.db, StudentAccountId(student_id), 3600)
        .await
        .unwrap();

    consume_login_token(&app.state.db, &issued.raw_token).await.unwrap();
    let second = consume_login_token(&app.state.db, &issued.raw_token).await;
    assert!(second.is_err(), "second consume should fail");
    app.shutdown().await;
}

#[tokio::test]
async fn test_consume_login_token_expired_rejected() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "s5@test.com", "Stu5").await;
    // Issue with ttl = -1 so it's already expired
    let issued = issue_login_token(&app.state.db, StudentAccountId(student_id), -1)
        .await
        .unwrap();

    let result = consume_login_token(&app.state.db, &issued.raw_token).await;
    assert!(result.is_err(), "expired token should be rejected");
    app.shutdown().await;
}

#[tokio::test]
async fn test_consume_login_token_concurrent_only_one_wins() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "s6@test.com", "Stu6").await;
    let issued = issue_login_token(&app.state.db, StudentAccountId(student_id), 3600)
        .await
        .unwrap();

    let pool1 = app.state.db.clone();
    let pool2 = app.state.db.clone();
    let token1 = issued.raw_token.clone();
    let token2 = issued.raw_token.clone();

    let (r1, r2) = tokio::join!(
        consume_login_token(&pool1, &token1),
        consume_login_token(&pool2, &token2),
    );

    let successes = [r1.is_ok(), r2.is_ok()].iter().filter(|&&b| b).count();
    assert_eq!(successes, 1, "exactly one concurrent consumer should win");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Rate limiting (auth function level)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_login_rate_limit_per_ip_429() {
    let app = common::spawn_app().await;
    let limits = Limits { per_email: 999, per_ip: 10, window_secs: 3600 };
    let email = "rl1@test.com";
    let ip = "1.2.3.4";

    for _ in 0..10 {
        check_login_rate(&app.state.db, email, ip, &limits).await.ok();
    }
    let result = check_login_rate(&app.state.db, email, ip, &limits).await;
    assert!(result.is_err(), "11th attempt from same IP should fail");
    app.shutdown().await;
}

#[tokio::test]
async fn test_login_rate_limit_per_email_429() {
    let app = common::spawn_app().await;
    let limits = Limits { per_email: 5, per_ip: 999, window_secs: 3600 };
    let email = "rl2@test.com";

    for i in 0..5 {
        check_login_rate(&app.state.db, email, &format!("10.0.0.{i}"), &limits).await.ok();
    }
    let result = check_login_rate(&app.state.db, email, "10.0.0.99", &limits).await;
    assert!(result.is_err(), "6th attempt for same email should fail");
    app.shutdown().await;
}

#[tokio::test]
async fn test_login_rate_different_ip_not_blocked() {
    let app = common::spawn_app().await;
    let limits = Limits { per_email: 999, per_ip: 5, window_secs: 3600 };
    let ip_a = "2.2.2.2";
    let ip_b = "3.3.3.3";
    let email = "rl3@test.com";

    for _ in 0..5 {
        check_login_rate(&app.state.db, email, ip_a, &limits).await.ok();
    }
    // ip_b should still be allowed
    let result = check_login_rate(&app.state.db, "other@test.com", ip_b, &limits).await;
    assert!(result.is_ok(), "ip_b should not be blocked by ip_a attempts");
    app.shutdown().await;
}

#[tokio::test]
async fn test_login_rate_window_boundary_not_counted() {
    let app = common::spawn_app().await;
    // Insert 5 attempts older than the window directly into the table.
    let old_ts = time::OffsetDateTime::now_utc().unix_timestamp() - 7200; // 2 hours ago
    let email = "rl4@test.com";
    for i in 0..5 {
        sqlx::query(
            "INSERT INTO student_login_attempts (email, peer_ip, attempted_at) VALUES ($1, $2, $3)",
        )
        .bind(email)
        .bind(format!("5.5.5.{i}"))
        .bind(old_ts)
        .execute(&app.state.db)
        .await
        .unwrap();
    }
    // Now make 5 fresh attempts (just under the limit of 5 per email).
    let limits = Limits { per_email: 5, per_ip: 999, window_secs: 3600 };
    for i in 0..4 {
        check_login_rate(&app.state.db, email, &format!("6.6.6.{i}"), &limits).await.ok();
    }
    // The 5th fresh attempt should still be allowed (old ones don't count).
    let result = check_login_rate(&app.state.db, email, "6.6.6.99", &limits).await;
    assert!(result.is_ok(), "attempts outside the window should not count");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// GET /student — sign-in page
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_get_student_signin_unauthenticated_returns_form() {
    let app = common::spawn_app().await;
    let resp = app.client.get(app.url("/student")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(body.contains("<form"), "should contain a form");
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_signin_cache_control() {
    let app = common::spawn_app().await;
    let resp = app.client.get(app.url("/student")).send().await.unwrap();
    let cc = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(cc.contains("no-store"), "should have Cache-Control: no-store");
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_signin_authenticated_redirects_dashboard() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "auth@test.com", "Auth").await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client
        .get(app.url("/student"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers().get("location").and_then(|v| v.to_str().ok()),
        Some("/student/dashboard")
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// POST /student/login
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_post_student_login_known_email_sends_mail() {
    let app = common::spawn_app().await;
    let email = "known@test.com";
    common::create_student_account(&app, email, "Known").await;

    let resp = app
        .client
        .post(app.url("/student/login"))
        .form(&[("email", email)])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    // DevMailer file should have a student_login entry
    let url = common::latest_mail_by_kind(&app, email, "student_login").await;
    assert!(url.is_some(), "should have sent a login email");
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_login_unknown_email_same_response() {
    let app = common::spawn_app().await;
    let known_email = "known2@test.com";
    let unknown_email = "nobody@test.com";
    common::create_student_account(&app, known_email, "Known2").await;

    let resp_known = app
        .client
        .post(app.url("/student/login"))
        .form(&[("email", known_email)])
        .send()
        .await
        .unwrap();
    let body_known = resp_known.text().await.unwrap();

    let resp_unknown = app
        .client
        .post(app.url("/student/login"))
        .form(&[("email", unknown_email)])
        .send()
        .await
        .unwrap();
    let body_unknown = resp_unknown.text().await.unwrap();

    assert_eq!(body_known, body_unknown, "response body should be identical (no enumeration)");
    // No mail for the unknown email
    let url = common::latest_mail_by_kind(&app, unknown_email, "student_login").await;
    assert!(url.is_none(), "should not send mail for unknown email");
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_login_http_429_on_ip_limit() {
    let app = common::spawn_app().await;
    // Pre-fill 10 attempts from 127.0.0.1 in the DB (our test server always uses loopback)
    for i in 0..10 {
        sqlx::query(
            "INSERT INTO student_login_attempts (email, peer_ip, attempted_at) VALUES ($1, '127.0.0.1', $2)",
        )
        .bind(format!("filler{i}@test.com"))
        .bind(time::OffsetDateTime::now_utc().unix_timestamp())
        .execute(&app.state.db)
        .await
        .unwrap();
    }
    let resp = app
        .client
        .post(app.url("/student/login"))
        .form(&[("email", "victim@test.com")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_login_invalid_email_empty_400() {
    let app = common::spawn_app().await;
    let resp = app
        .client
        .post(app.url("/student/login"))
        .form(&[("email", "")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_login_invalid_email_no_at_400() {
    let app = common::spawn_app().await;
    let resp = app
        .client
        .post(app.url("/student/login"))
        .form(&[("email", "notanemail")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_login_with_existing_session_sends_new_link() {
    let app = common::spawn_app().await;
    let email = "existing@test.com";
    let student_id = common::create_student_account(&app, email, "Existing").await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let resp = app
        .client
        .post(app.url("/student/login"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .form(&[("email", email)])
        .send()
        .await
        .unwrap();

    // Should respond with the check-email page, not a redirect
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers().get("location").is_none(),
        "should not redirect when session cookie is present"
    );
    let mail = common::latest_mail_by_kind(&app, email, "student_login").await;
    assert!(mail.is_some(), "should send a new login link regardless of existing session");
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_login_cache_control() {
    let app = common::spawn_app().await;
    let resp = app
        .client
        .post(app.url("/student/login"))
        .form(&[("email", "cc@test.com")])
        .send()
        .await
        .unwrap();
    let cc = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(cc.contains("no-store"), "should have Cache-Control: no-store");
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_login_email_url_uses_fragment() {
    // The login link emailed to the student must use a fragment (#token=), not a query
    // param (?token=), so the token is never sent to the server in any request URL.
    let app = common::spawn_app().await;
    let email = "frag@test.com";
    common::create_student_account(&app, email, "Frag").await;

    app.client
        .post(app.url("/student/login"))
        .form(&[("email", email)])
        .send()
        .await
        .unwrap();

    let url = common::latest_mail_by_kind(&app, email, "student_login")
        .await
        .expect("should have sent a login email");
    let url_str = url.as_str();
    assert!(url_str.contains("#token="), "login email URL should use fragment: {url_str}");
    assert!(!url_str.contains("?token="), "login email URL must not use query param: {url_str}");
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// GET /student/auth — static auth page; no DB work, no token validation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_get_student_auth_does_not_consume_token() {
    // GET /student/auth does no DB work — issue a real token, send it as a query
    // param (ignored by the handler), and verify it remains unconsumed and usable.
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "nc@test.com", "NC").await;
    let token = common::issue_login_token_for(&app, student_id).await;

    let resp = app
        .client
        .get(app.url(&format!("/student/auth?token={token}")))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let no_cookie = !resp.headers().contains_key("set-cookie");
    let body = resp.text().await.unwrap();
    assert!(body.contains("student-auth.js"), "GET should serve static auth page");
    assert!(no_cookie, "GET must never set a session cookie");

    let (consumed_at,): (Option<i64>,) = sqlx::query_as(
        "SELECT consumed_at FROM student_magic_links WHERE token_hash = $1",
    )
    .bind(hash_token(&token))
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(consumed_at.is_none(), "GET must not consume the login token");
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_auth_returns_auth_page_with_script() {
    // GET /student/auth always returns 200 with the auth page and student-auth.js —
    // token validation happens only at POST time. No query param, expired token,
    // unknown token, empty param, or missing param changes this behaviour.
    let app = common::spawn_app().await;
    for path in &[
        "/student/auth",
        "/student/auth?token=",
        "/student/auth?token=deadbeefdeadbeef",
    ] {
        let resp = app.client.get(app.url(path)).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "GET {path} should always return 200");
        let no_cookie = !resp.headers().contains_key("set-cookie");
        let body = resp.text().await.unwrap();
        assert!(body.contains("student-auth.js"), "GET {path} should serve auth page with script");
        assert!(no_cookie, "GET {path} must not set a cookie");
    }
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_auth_cache_control() {
    let app = common::spawn_app().await;
    let resp = app.client.get(app.url("/student/auth")).send().await.unwrap();
    let cc = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(cc.contains("no-store"));
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// POST /student/auth — consume token, revoke sessions, issue cookie
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_post_student_auth_ok() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "pa@test.com", "PA").await;
    let token = common::issue_login_token_for(&app, student_id).await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client
        .post(app.url("/student/auth"))
        .form(&[("token", &token)])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers().get("location").and_then(|v| v.to_str().ok()),
        Some("/student/dashboard")
    );
    assert!(resp.headers().contains_key("set-cookie"), "should set session cookie");

    // Token should be consumed
    let (consumed_at,): (Option<i64>,) = sqlx::query_as(
        "SELECT consumed_at FROM student_magic_links WHERE token_hash = $1",
    )
    .bind(hash_token(&token))
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert!(consumed_at.is_some(), "token should be consumed after POST");
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_auth_revokes_prior_sessions() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "pa2@test.com", "PA2").await;
    // Issue an existing session
    let old_cookie = common::issue_student_session(&app, student_id).await;
    let token = common::issue_login_token_for(&app, student_id).await;

    // Verify old session exists
    let (count_before,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM student_sessions WHERE student_id = $1",
    )
    .bind(student_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count_before, 1);

    // POST to auth
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    client
        .post(app.url("/student/auth"))
        .form(&[("token", &token)])
        .send()
        .await
        .unwrap();

    // Old session should be gone; new one should exist
    let (count_after,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM student_sessions WHERE student_id = $1",
    )
    .bind(student_id)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
    assert_eq!(count_after, 1, "should have exactly one session: the new one");

    // Old cookie should no longer work
    let resp = app
        .client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={old_cookie}"))
        .send()
        .await
        .unwrap();
    assert_ne!(resp.status(), StatusCode::OK, "old session should be revoked");
    let _ = old_cookie; // avoid unused warning
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_auth_expired_token_renders_expired_page() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "pa3@test.com", "PA3").await;
    let issued = issue_login_token(&app.state.db, StudentAccountId(student_id), -1)
        .await
        .unwrap();

    let resp = app
        .client
        .post(app.url("/student/auth"))
        .form(&[("token", &issued.raw_token)])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let no_cookie = !resp.headers().contains_key("set-cookie");
    let body = resp.text().await.unwrap();
    assert!(body.contains("expired") || body.contains("already been used"));
    assert!(no_cookie, "should not set cookie on failure");
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_auth_unknown_token_shows_expired_page() {
    let app = common::spawn_app().await;
    let fake_token = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";

    let resp = app
        .client
        .post(app.url("/student/auth"))
        .form(&[("token", fake_token)])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!resp.headers().contains_key("set-cookie"), "should not set cookie for unknown token");
    let body = resp.text().await.unwrap();
    assert!(body.contains("expired") || body.contains("already been used"), "should show expired page");
    app.shutdown().await;
}

#[tokio::test]
async fn test_post_student_auth_already_consumed_shows_expired_page() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "ac@test.com", "AC").await;
    let token = common::issue_login_token_for(&app, student_id).await;

    // First POST: consumes the token
    app.client
        .post(app.url("/student/auth"))
        .form(&[("token", &token)])
        .send()
        .await
        .unwrap();

    // Second POST: token already consumed
    let resp = app
        .client
        .post(app.url("/student/auth"))
        .form(&[("token", &token)])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!resp.headers().contains_key("set-cookie"), "should not set cookie for consumed token");
    let body = resp.text().await.unwrap();
    assert!(body.contains("expired") || body.contains("already been used"), "should show expired page");
    app.shutdown().await;
}

#[tokio::test]
async fn test_login_rate_limit_oversized_cf_connecting_ip_accepted() {
    // With trust_forwarded_for enabled, an oversized CF-Connecting-IP (> 45 chars) must
    // fall back to the socket address, not the oversized header value.
    let app = common::spawn_app_with(common::TestOpts {
        trust_forwarded_for: true,
        ..Default::default()
    })
    .await;
    let oversized_ip = "a".repeat(100); // well beyond the 45-char cap
    let email = "oversize@test.com";
    common::create_student_account(&app, email, "Oversize").await;

    let resp = app
        .client
        .post(app.url("/student/login"))
        .header("CF-Connecting-IP", &oversized_ip)
        .form(&[("email", email)])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK, "oversized CF-Connecting-IP should not crash the handler");

    // The peer_ip stored in student_login_attempts must not be the oversized header value.
    let (stored_ip,): (String,) = sqlx::query_as(
        "SELECT peer_ip FROM student_login_attempts WHERE email = $1 ORDER BY attempted_at DESC LIMIT 1",
    )
    .bind(email)
    .fetch_one(&app.state.db)
    .await
    .unwrap();

    assert_ne!(stored_ip, oversized_ip, "oversized header must not be stored as peer_ip");
    assert!(stored_ip.len() <= 45, "stored peer_ip must be ≤ 45 chars, got {} chars: {stored_ip}", stored_ip.len());
    app.shutdown().await;
}

#[tokio::test]
async fn test_login_rate_limit_cf_connecting_ip_boundary_accepted() {
    // A CF-Connecting-IP header exactly at the 45-char boundary must be used as-is.
    let app = common::spawn_app_with(common::TestOpts {
        trust_forwarded_for: true,
        ..Default::default()
    })
    .await;
    let boundary_ip = "1".repeat(45); // exactly at the cap — must be preserved
    let email = "boundary45@test.com";
    common::create_student_account(&app, email, "B45").await;

    app.client
        .post(app.url("/student/login"))
        .header("CF-Connecting-IP", &boundary_ip)
        .form(&[("email", email)])
        .send()
        .await
        .unwrap();

    let (stored_ip,): (String,) = sqlx::query_as(
        "SELECT peer_ip FROM student_login_attempts WHERE email = $1 ORDER BY attempted_at DESC LIMIT 1",
    )
    .bind(email)
    .fetch_one(&app.state.db)
    .await
    .unwrap();

    assert_eq!(stored_ip, boundary_ip, "exactly-45-char IP must be stored as-is");
}

#[tokio::test]
async fn test_login_rate_limit_cf_connecting_ip_one_over_falls_back() {
    // A CF-Connecting-IP header one char over the 45-char cap must fall back to socket IP.
    let app = common::spawn_app_with(common::TestOpts {
        trust_forwarded_for: true,
        ..Default::default()
    })
    .await;
    let over_boundary_ip = "1".repeat(46); // one over the cap — must fall back
    let email = "boundary46@test.com";
    common::create_student_account(&app, email, "B46").await;

    app.client
        .post(app.url("/student/login"))
        .header("CF-Connecting-IP", &over_boundary_ip)
        .form(&[("email", email)])
        .send()
        .await
        .unwrap();

    let (stored_ip,): (String,) = sqlx::query_as(
        "SELECT peer_ip FROM student_login_attempts WHERE email = $1 ORDER BY attempted_at DESC LIMIT 1",
    )
    .bind(email)
    .fetch_one(&app.state.db)
    .await
    .unwrap();

    assert_ne!(stored_ip, over_boundary_ip, "46-char IP must not be stored; should fall back to socket IP");
    assert!(stored_ip.len() <= 45, "fallback peer_ip must be ≤ 45 chars");
}

// ---------------------------------------------------------------------------
// GET /student/library — Sprint 36
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_student_library_page_requires_auth() {
    let app = common::spawn_app().await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client.get(app.url("/student/library")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers().get("location").and_then(|v| v.to_str().ok()),
        Some("/student"),
        "unauthenticated library request must redirect to /student"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_library_page_authenticated() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "lib1@test.com", "Lib1").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let resp = app.client
        .get(app.url("/student/library"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cc = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(cc.contains("no-store"), "library page must carry Cache-Control: no-store");
    let body = resp.text().await.unwrap();
    assert!(body.contains("student-library.js"), "library page must embed student-library.js");
    assert!(body.contains("sb-nav"), "library page must include nav bar");
    assert!(
        body.contains("aria-current=\"page\""),
        "Library tab must carry aria-current=page"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_dashboard_nav_bar_injected() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "dash1@test.com", "Dash1").await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let resp = app.client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(body.contains("sb-nav"), "dashboard must contain nav bar");
    assert!(
        body.contains("aria-current=\"page\""),
        "Home tab must carry aria-current=page on dashboard"
    );
    assert!(
        body.contains("/student/dashboard"),
        "nav bar must include Home href"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_student_dashboard_still_renders_after_nav_injection() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("tnav@test.com", "room-nav").await;
    let student_id = common::create_student_account(&app, "dash2@test.com", "Dash2").await;
    common::create_teacher_student_relationship(&app, teacher_id, student_id).await;
    let cookie = common::issue_student_session(&app, student_id).await;
    let resp = app.client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(body.contains("sb-nav"), "nav bar must be present after injection");
    assert!(
        body.contains("room-nav"),
        "teacher links section must still render after nav injection"
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// GET /student/dashboard
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_get_student_dashboard_requires_auth() {
    let app = common::spawn_app().await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client.get(app.url("/student/dashboard")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers().get("location").and_then(|v| v.to_str().ok()),
        Some("/student")
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_dashboard_shows_active_teachers() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t@test.com", "my-room").await;
    let student_id = common::create_student_account(&app, "d1@test.com", "D1").await;
    common::create_teacher_student_relationship(&app, teacher_id, student_id).await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let resp = app
        .client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let cc = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    let body = resp.text().await.unwrap();
    assert!(body.contains("my-room"), "should show teacher's room slug");
    assert!(cc.contains("no-store"));
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_dashboard_revoked_teacher_no_join() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t2@test.com", "revoked-room").await;
    let student_id = common::create_student_account(&app, "d2@test.com", "D2").await;
    common::create_teacher_student_relationship(&app, teacher_id, student_id).await;
    // Revoke the relationship
    sqlx::query("UPDATE teacher_students SET status = 'revoked' WHERE teacher_id = $1 AND student_id = $2")
        .bind(teacher_id)
        .bind(student_id)
        .execute(&app.state.db)
        .await
        .unwrap();
    let cookie = common::issue_student_session(&app, student_id).await;

    let resp = app
        .client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    let body = resp.text().await.unwrap();
    // Join link for revoked teacher should not appear
    assert!(
        !body.contains("revoked-room") || !body.contains("Join"),
        "should not show join button for revoked teacher"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_dashboard_shows_student_account_id_recordings() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t3@test.com", "room3").await;
    let student_id = common::create_student_account(&app, "d3@test.com", "D3").await;
    let recording_id = common::insert_recording_for_student(&app, teacher_id, student_id, "d3@test.com").await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let resp = app
        .client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    let body = resp.text().await.unwrap();
    assert!(
        body.contains(&format!("/student/recordings/{recording_id}")),
        "recording should appear on dashboard"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_dashboard_email_hash_fallback() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t4@test.com", "room4").await;
    let student_id = common::create_student_account(&app, "d4@test.com", "D4").await;
    // Recording with only email hash — no student_account_id
    let recording_id = common::insert_recording_email_hash_only(&app, teacher_id, "d4@test.com").await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let resp = app
        .client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    let body = resp.text().await.unwrap();
    assert!(
        body.contains(&format!("/student/recordings/{recording_id}")),
        "email-hash fallback recording should appear"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_dashboard_revoked_teacher_recordings_still_visible() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t5@test.com", "room5").await;
    let student_id = common::create_student_account(&app, "d5@test.com", "D5").await;
    common::create_teacher_student_relationship(&app, teacher_id, student_id).await;
    let recording_id = common::insert_recording_for_student(&app, teacher_id, student_id, "d5@test.com").await;
    // Revoke the relationship
    sqlx::query("UPDATE teacher_students SET status = 'revoked' WHERE teacher_id = $1 AND student_id = $2")
        .bind(teacher_id)
        .bind(student_id)
        .execute(&app.state.db)
        .await
        .unwrap();
    let cookie = common::issue_student_session(&app, student_id).await;

    let resp = app
        .client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    let body = resp.text().await.unwrap();
    assert!(
        body.contains(&format!("/student/recordings/{recording_id}")),
        "recordings from revoked teacher should still be visible"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_dashboard_empty_state() {
    let app = common::spawn_app().await;
    let student_id = common::create_student_account(&app, "empty@test.com", "Empty").await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let resp = app
        .client
        .get(app.url("/student/dashboard"))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("invitation") || body.contains("Ask your teacher"),
        "should show empty-teacher text"
    );
    assert!(
        body.contains("Recordings from your lessons"),
        "should show empty-recordings text"
    );
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// GET /student/recordings/:id
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_get_student_recording_ok() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t6@test.com", "room6").await;
    let student_id = common::create_student_account(&app, "r1@test.com", "R1").await;
    let recording_id = common::insert_recording_for_student(&app, teacher_id, student_id, "r1@test.com").await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client
        .get(app.url(&format!("/student/recordings/{recording_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::FOUND);
    let location = resp.headers().get("location").and_then(|v| v.to_str().ok());
    assert!(location.is_some(), "302 response should have Location header");
    assert!(!location.unwrap().is_empty(), "Location should be non-empty");
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_recording_email_hash_fallback_ok() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t7@test.com", "room7").await;
    let student_id = common::create_student_account(&app, "r2@test.com", "R2").await;
    // Recording with only email hash
    let recording_id = common::insert_recording_email_hash_only(&app, teacher_id, "r2@test.com").await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client
        .get(app.url(&format!("/student/recordings/{recording_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::FOUND, "email-hash fallback should work");
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_recording_other_student_404() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t8@test.com", "room8").await;
    let student_a = common::create_student_account(&app, "ra@test.com", "RA").await;
    let student_b = common::create_student_account(&app, "rb@test.com", "RB").await;
    let recording_id = common::insert_recording_for_student(&app, teacher_id, student_a, "ra@test.com").await;
    // Student B tries to access Student A's recording
    let cookie_b = common::issue_student_session(&app, student_b).await;

    let resp = app
        .client
        .get(app.url(&format!("/student/recordings/{recording_id}")))
        .header("cookie", format!("sb_student_session={cookie_b}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_recording_deleted_404() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t9@test.com", "room9").await;
    let student_id = common::create_student_account(&app, "del@test.com", "Del").await;
    let recording_id = common::insert_recording_for_student(&app, teacher_id, student_id, "del@test.com").await;
    // Soft-delete the recording
    sqlx::query("UPDATE recordings SET deleted_at = $1 WHERE id = $2")
        .bind(time::OffsetDateTime::now_utc().unix_timestamp())
        .bind(recording_id)
        .execute(&app.state.db)
        .await
        .unwrap();
    let cookie = common::issue_student_session(&app, student_id).await;

    let resp = app
        .client
        .get(app.url(&format!("/student/recordings/{recording_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_recording_no_auth_404() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t10@test.com", "room10").await;
    let student_id = common::create_student_account(&app, "noauth@test.com", "NoAuth").await;
    let recording_id = common::insert_recording_for_student(&app, teacher_id, student_id, "noauth@test.com").await;

    // No cookie
    let resp = app
        .client
        .get(app.url(&format!("/student/recordings/{recording_id}")))
        .send()
        .await
        .unwrap();

    // Should be 404, not redirect (avoids open-redirect risk)
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    app.shutdown().await;
}

#[tokio::test]
async fn test_get_student_recording_cache_control() {
    let app = common::spawn_app().await;
    let teacher_id = app.insert_teacher_no_password("t11@test.com", "room11").await;
    let student_id = common::create_student_account(&app, "cc2@test.com", "CC2").await;
    let recording_id = common::insert_recording_for_student(&app, teacher_id, student_id, "cc2@test.com").await;
    let cookie = common::issue_student_session(&app, student_id).await;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client
        .get(app.url(&format!("/student/recordings/{recording_id}")))
        .header("cookie", format!("sb_student_session={cookie}"))
        .send()
        .await
        .unwrap();

    let cc = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(cc.contains("no-store"));
    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Regression guards from 32A
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_login_email_from_db_not_input() {
    // Account inserted with mixed-case email; POST uses different case — must normalise.
    let app = common::spawn_app().await;
    common::create_student_account(&app, "alice@test.com", "Alice").await;

    let resp = app
        .client
        .post(app.url("/student/login"))
        .form(&[("email", "ALICE@TEST.COM")])
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    // Mail should be written for the normalised lowercase address
    let mail = common::latest_mail_by_kind(&app, "alice@test.com", "student_login").await;
    assert!(mail.is_some(), "login link should be sent after case normalisation");
    app.shutdown().await;
}
