// File: server/src/http/student_invite.rs
// Purpose: Student invitation claim flow — GET shows the claim form,
//          POST processes the claim and issues a student session cookie.
// Role: Entry point for new students arriving via invitation link.
// Exports: get_invite_claim_page, post_invite_claim
// Depends: axum, auth::student, auth::student_invite, http::signup::html_escape_attr
// Invariants: All responses include Cache-Control: no-store.
//             POST route path does not contain the token (body-only, log-safe).
//             Claim page shows identical HTML for missing/expired/consumed tokens.
//             Email is resolved from DB (not client-supplied).
//             Old student session revoked on email mismatch before new cookie issued.
// Last updated: Sprint 32a (2026-05-21) -- initial implementation

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    Form,
};
use serde::Deserialize;

use crate::auth::magic_link::hash_token as hash_invite_token;
use crate::auth::student::{
    issue_student_session_cookie, resolve_student_from_cookie,
    StudentAccountId, STUDENT_SESSION_COOKIE_NAME, STUDENT_SESSION_TTL_SECS,
};
use crate::auth::student_invite::{consume_invite, mark_invitation_accepted};
use crate::auth::{cookie_hash, extract_cookie_value};
use crate::error::{AppError, Result};
use crate::http::signup::html_escape_attr;
use crate::state::AppState;

const EXPIRED_HTML: &str = concat!(
    "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
    "<title>Invitation — singing-bridge</title>",
    "<link rel=\"stylesheet\" href=\"/assets/styles.css\"></head>",
    "<body><main>",
    "<h1>Invitation expired</h1>",
    "<p>This invitation link has expired or already been used. ",
    "Ask your teacher to send a new invitation.</p>",
    "</main></body></html>",
);

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    resp
}

fn claim_html(token: &str) -> String {
    let escaped = html_escape_attr(token);
    format!(
        concat!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
            "<title>Join singing-bridge</title>",
            "<link rel=\"stylesheet\" href=\"/assets/styles.css\"></head>",
            "<body><main>",
            "<h1>You've been invited!</h1>",
            "<form method=\"POST\" action=\"/student/invite\">",
            "<input type=\"hidden\" name=\"token\" value=\"{token}\">",
            "<label for=\"display_name\">",
            "Your name (as you'd like your teacher to see you)</label>",
            "<input id=\"display_name\" name=\"display_name\" type=\"text\"",
            " maxlength=\"100\" required placeholder=\"e.g. Alice\">",
            "<button type=\"submit\">Join</button>",
            "</form></main></body></html>",
        ),
        token = escaped
    )
}

pub async fn get_invite_claim_page(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response {
    let hash = hash_invite_token(&token);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    let valid = sqlx::query_as::<_, (Option<i64>, i64)>(
        "SELECT consumed_at, expires_at FROM student_invitations WHERE token_hash = $1",
    )
    .bind(&hash)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .map(|(consumed_at, expires_at)| consumed_at.is_none() && expires_at > now)
    .unwrap_or(false);

    if !valid {
        return no_store(Html(EXPIRED_HTML).into_response());
    }

    no_store(Html(claim_html(&token)).into_response())
}

#[derive(Deserialize)]
pub struct ClaimForm {
    pub token: String,
    pub display_name: Option<String>,
}

pub async fn post_invite_claim(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<ClaimForm>,
) -> Response {
    match process_invite_claim(&state, &headers, form).await {
        Ok((_student_account_id, teacher_id, raw_cookie)) => {
            let slug: Option<(String,)> = sqlx::query_as(
                "SELECT slug FROM teachers WHERE id = $1",
            )
            .bind(teacher_id)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();

            let redirect = match slug {
                Some((s,)) => format!("/teach/{s}"),
                None => "/".to_string(),
            };

            let secure = if state.config.require_secure_cookie() { "; Secure" } else { "" };
            let cookie_header = format!(
                "{STUDENT_SESSION_COOKIE_NAME}={raw_cookie}; HttpOnly; SameSite=Lax; \
                 Path=/; Max-Age={STUDENT_SESSION_TTL_SECS}{secure}"
            );

            let mut resp = (
                StatusCode::SEE_OTHER,
                [(header::LOCATION, redirect.as_str())],
            )
                .into_response();
            if let Ok(v) = HeaderValue::from_str(&cookie_header) {
                resp.headers_mut().insert(header::SET_COOKIE, v);
            }
            no_store(resp)
        }
        Err(e) => {
            // Log internal failures (DB errors, etc.) but not token-expired/consumed paths.
            // AppError::NotFound / AppError::BadRequest → expected claim failures, no log.
            match &e {
                crate::error::AppError::NotFound | crate::error::AppError::BadRequest(_) => {}
                _ => tracing::warn!(error = %e, "process_invite_claim internal error"),
            }
            no_store(Html(EXPIRED_HTML).into_response())
        }
    }
}

/// Business logic for invite claim. Returns (student_account_id, teacher_id, raw_cookie).
async fn process_invite_claim(
    state: &AppState,
    headers: &HeaderMap,
    form: ClaimForm,
) -> Result<(StudentAccountId, i64, String)> {
    // Step 1: Consume the token atomically.
    let consumed = consume_invite(&state.db, &form.token).await?;
    let teacher_id = consumed.teacher_id;
    let invited_email = consumed.invited_email;
    let invitation_id = consumed.invitation_id;

    // Step 2: Look up existing account by invited_email — authoritative source.
    let existing: Option<(StudentAccountId,)> = sqlx::query_as(
        "SELECT id FROM student_accounts WHERE email = $1",
    )
    .bind(&invited_email)
    .fetch_optional(&state.db)
    .await?;

    let student_account_id = match existing {
        Some((sid,)) => sid,
        None => {
            let display_name = form
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::BadRequest("display_name required".into()))?;
            if display_name.chars().count() > 100 {
                return Err(AppError::BadRequest("display_name too long".into()));
            }
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let (sid,): (StudentAccountId,) = sqlx::query_as(
                "INSERT INTO student_accounts (email, display_name, created_at)
                 VALUES ($1, $2, $3) RETURNING id",
            )
            .bind(&invited_email)
            .bind(display_name)
            .bind(now)
            .fetch_one(&state.db)
            .await?;
            sid
        }
    };

    // Step 3: Session-email safety — revoke old session on mismatch.
    if let Some(existing_sid) = resolve_student_from_cookie(&state.db, headers).await {
        if existing_sid != student_account_id {
            if let Some(raw_old) = extract_cookie_value(headers, STUDENT_SESSION_COOKIE_NAME) {
                let old_hash = cookie_hash(&raw_old);
                let _ = sqlx::query("DELETE FROM student_sessions WHERE cookie_hash = $1")
                    .bind(&old_hash)
                    .execute(&state.db)
                    .await;
            }
        }
    }

    // Step 4: Upsert teacher_students relationship.
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    sqlx::query(
        "INSERT INTO teacher_students (teacher_id, student_id, invited_at, status)
         VALUES ($1, $2, $3, 'active')
         ON CONFLICT (teacher_id, student_id)
         DO UPDATE SET status = 'active', invited_at = EXCLUDED.invited_at",
    )
    .bind(teacher_id)
    .bind(student_account_id)
    .bind(now)
    .execute(&state.db)
    .await?;

    // Step 5: Mark invitation accepted.
    mark_invitation_accepted(&state.db, invitation_id, student_account_id, now).await?;

    // Step 6: Issue student session cookie.
    let raw_cookie =
        issue_student_session_cookie(&state.db, student_account_id, STUDENT_SESSION_TTL_SECS)
            .await?;

    Ok((student_account_id, teacher_id, raw_cookie))
}
