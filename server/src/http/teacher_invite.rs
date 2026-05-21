// File: server/src/http/teacher_invite.rs
// Purpose: Teacher-facing invitation routes — GET shows a minimal invite form,
//          POST validates, rate-checks, issues invite, and sends email.
// Role: HTTP surface for teacher inviting a student by email.
// Exports: get_invite_form, post_teacher_invite
// Depends: axum, auth::resolve_teacher_from_cookie, auth::student_invite, auth::mailer
// Invariants: Both routes require a valid teacher session cookie for the slug.
//             Slug ownership validated against teachers table (id + slug match).
//             Email validation: contains '@', ≤ 254 chars.
//             Rate limit: 20 invites per teacher per hour.
//             Mailer errors return 503; raw token/URL not logged on mailer failure.
// Last updated: Sprint 32a (2026-05-21) -- initial implementation

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Json, Response},
    Form,
};
use serde::{Deserialize, Serialize};
use crate::auth::{magic_link::TeacherId, resolve_teacher_from_cookie};
use crate::auth::student_invite::{check_invite_rate, issue_invite};
use crate::error::{AppError, Result};
use crate::state::AppState;

const INVITE_RATE_LIMIT: usize = 20;
const INVITE_RATE_WINDOW_SECS: i64 = 3600;
const INVITE_TTL_SECS: i64 = 72 * 3600;

fn validate_email(email: &str) -> bool {
    email.len() <= 254 && email.len() >= 3 && email.contains('@')
}

async fn require_teacher_owns_slug(
    state: &AppState,
    headers: &HeaderMap,
    slug: &str,
) -> Result<(TeacherId, String)> {
    let teacher_id = resolve_teacher_from_cookie(&state.db, headers)
        .await
        .ok_or(AppError::Unauthorized)?;

    let owned: Option<(i64,)> = sqlx::query_as(
        "SELECT COUNT(*) FROM teachers WHERE id = $1 AND slug = $2",
    )
    .bind(teacher_id)
    .bind(slug)
    .fetch_one(&state.db)
    .await
    .map(|row: (i64,)| if row.0 > 0 { Some(row) } else { None })?;

    if owned.is_none() {
        return Err(AppError::Forbidden);
    }

    Ok((teacher_id, slug.to_string()))
}

pub async fn get_invite_form(
    State(state): State<Arc<AppState>>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    require_teacher_owns_slug(&state, &headers, &slug).await?;
    let html = format!(
        concat!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
            "<title>Invite student — singing-bridge</title>",
            "<link rel=\"stylesheet\" href=\"/assets/styles.css\"></head>",
            "<body><main>",
            "<h1>Invite a student</h1>",
            "<form method=\"POST\" action=\"/teach/{slug}/students/invite\">",
            "<label for=\"email\">Student email address</label>",
            "<input id=\"email\" name=\"email\" type=\"email\" required>",
            "<button type=\"submit\">Send invitation</button>",
            "</form></main></body></html>",
        ),
        slug = slug
    );
    Ok(Html(html).into_response())
}

#[derive(Deserialize)]
pub struct InviteForm {
    pub email: String,
}

#[derive(Serialize)]
pub struct InviteOk {
    pub invitation_id: i64,
}

pub async fn post_teacher_invite(
    State(state): State<Arc<AppState>>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    Form(form): Form<InviteForm>,
) -> Result<Response> {
    let (teacher_id, _) = require_teacher_owns_slug(&state, &headers, &slug).await?;

    if !validate_email(&form.email) {
        return Err(AppError::BadRequest("invalid email address".into()));
    }

    check_invite_rate(&state.db, teacher_id, INVITE_RATE_LIMIT, INVITE_RATE_WINDOW_SECS).await?;

    let issued = issue_invite(&state.db, teacher_id, &form.email, INVITE_TTL_SECS).await?;

    let claim_url = state
        .config
        .base_url
        .join(&format!("/student/invite/{}", issued.raw_token))
        .map_err(|_| AppError::Internal("could not build claim URL".into()))?;

    if let Err(e) = state.mailer.send_student_invite(&form.email, &claim_url).await {
        // Log the error kind only — not the raw token or claim URL.
        tracing::warn!(error_kind = %e, to = %form.email, "send_student_invite failed");
        return Err(AppError::ServiceUnavailable);
    }

    Ok((StatusCode::OK, Json(InviteOk { invitation_id: issued.invitation_id })).into_response())
}
