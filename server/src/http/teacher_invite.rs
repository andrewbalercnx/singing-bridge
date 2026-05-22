// File: server/src/http/teacher_invite.rs
// Purpose: Teacher-facing invitation routes — GET shows a minimal invite form,
//          POST validates, rate-checks, issues invite, and sends email.
//          Also: GET /teach/:slug/students list; POST /teach/:slug/students/:id/revoke;
//          POST .../invitations/:id/resend; DELETE .../invitations/:id (cancel).
// Role: HTTP surface for teacher inviting a student by email and managing relationships.
// Exports: get_invite_form, post_teacher_invite, get_teacher_students, post_revoke_student,
//          post_resend_invitation, delete_invitation,
//          StudentRow, PendingInviteRow, StudentsResponse
// Depends: axum, auth::resolve_teacher_from_cookie, auth::student_invite, auth::mailer,
//          http::teach::set_private_headers
// Invariants: All routes require a valid teacher session cookie for the slug.
//             Slug ownership validated against teachers table (id + slug match).
//             Email validation: contains '@', ≤ 254 chars.
//             Rate limit: 20 invites per teacher per hour.
//             Mailer errors return 503; invitation_id and error_kind logged; no PII logged.
//             get_teacher_students: active students capped at LIMIT 200 (UI caps at 10);
//             pending invitations capped at 20.
//             post_revoke_student: returns 404 if no active row found (no-row or already revoked).
//             EXPIRES_IMMEDIATELY (= 0): sentinel that forces a row out of pending query;
//             resend/cancel set expires_at = EXPIRES_IMMEDIATELY via bound SQL parameter.
//             Resend is atomic: UPDATE (expire old) + INSERT (new) in a single transaction.
//             Resend 503: tx commits before mail send; the new row persists until natural expiry —
//             a 503 retry produces a second pending row.
//             post_revoke_student: accompaniment_shares for the student are deleted in the same
//             transaction as the status update — revoked students lose all access immediately.
// Last updated: Sprint 36 (2026-05-22) -- resend + cancel invitation routes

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
use crate::http::teach::set_private_headers;
use crate::state::AppState;

const INVITE_RATE_LIMIT: usize = 20;
const INVITE_RATE_WINDOW_SECS: i64 = 3600;
const INVITE_TTL_SECS: i64 = 72 * 3600;
const EXPIRES_IMMEDIATELY: i64 = 0; // sentinel: past epoch forces row out of pending query

fn validate_email(email: &str) -> bool {
    email.len() <= 254 && email.len() >= 3 && email.contains('@')
}

async fn require_teacher_owns_slug(
    state: &AppState,
    headers: &HeaderMap,
    slug: &str,
) -> Result<TeacherId> {
    let teacher_id = resolve_teacher_from_cookie(&state.db, headers)
        .await
        .ok_or(AppError::Unauthorized)?;

    let (exists,): (bool,) = sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM teachers WHERE id = $1 AND slug = $2)",
    )
    .bind(teacher_id)
    .bind(slug)
    .fetch_one(&state.db)
    .await?;

    if !exists {
        return Err(AppError::Forbidden);
    }

    Ok(teacher_id)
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
    let teacher_id = require_teacher_owns_slug(&state, &headers, &slug).await?;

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

// ---------------------------------------------------------------------------
// Students list and revoke routes
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct StudentRow {
    pub student_id: i64,
    pub display_name: String,
    pub email: String,
    pub session_count: i64,
    pub last_session_at: Option<i64>,
    pub status: String,
}

#[derive(Serialize)]
pub struct PendingInviteRow {
    pub invitation_id: i64,
    pub invited_email: String,
    pub sent_at: i64,
    pub expires_at: i64,
}

#[derive(Serialize)]
pub struct StudentsResponse {
    pub students: Vec<StudentRow>,
    pub pending_invitations: Vec<PendingInviteRow>,
}

async fn query_pending_invitations(
    pool: &sqlx::PgPool,
    teacher_id: TeacherId,
) -> crate::error::Result<Vec<PendingInviteRow>> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let inv_rows: Vec<(i64, String, i64, i64)> = sqlx::query_as(
        "SELECT id, invited_email, sent_at, expires_at
         FROM student_invitations
         WHERE teacher_id = $1
           AND accepted_at IS NULL
           AND expires_at > $2
         ORDER BY sent_at DESC
         LIMIT 20",
    )
    .bind(teacher_id)
    .bind(now)
    .fetch_all(pool)
    .await?;

    Ok(inv_rows
        .into_iter()
        .map(|(id, invited_email, sent_at, expires_at)| PendingInviteRow {
            invitation_id: id,
            invited_email,
            sent_at,
            expires_at,
        })
        .collect())
}

/// GET /teach/:slug/students — list active students and pending invitations.
pub async fn get_teacher_students(
    State(state): State<Arc<AppState>>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_teacher_owns_slug(&state, &headers, &slug).await?;

    // Active students: aggregate query — no N+1.
    let rows: Vec<(i64, String, String, String, i64, Option<i64>)> = sqlx::query_as(
        "SELECT
           sa.id            AS student_id,
           sa.display_name,
           sa.email,
           ts.status,
           COUNT(se.id) FILTER (WHERE se.ended_at IS NOT NULL) AS session_count,
           MAX(se.ended_at)                                     AS last_session_at
         FROM teacher_students ts
         JOIN  student_accounts sa ON sa.id   = ts.student_id
         LEFT JOIN students      s  ON s.email = sa.email AND s.teacher_id = $1
         LEFT JOIN session_events se ON se.student_id = s.id AND se.teacher_id = $1
         WHERE ts.teacher_id = $1 AND ts.status = 'active'
         GROUP BY sa.id, sa.display_name, sa.email, ts.status
         ORDER BY sa.display_name
         LIMIT 200",
    )
    .bind(teacher_id)
    .fetch_all(&state.db)
    .await?;

    let students: Vec<StudentRow> = rows
        .into_iter()
        .map(|(student_id, display_name, email, status, session_count, last_session_at)| {
            StudentRow { student_id, display_name, email, session_count, last_session_at, status }
        })
        .collect();

    let pending_invitations = query_pending_invitations(&state.db, teacher_id).await?;

    let body = StudentsResponse { students, pending_invitations };
    let mut resp = Json(body).into_response();
    set_private_headers(resp.headers_mut());
    Ok(resp)
}

/// POST /teach/:slug/students/invitations/:id/resend — expire old invite, issue new token.
pub async fn post_resend_invitation(
    State(state): State<Arc<AppState>>,
    Path((slug, inv_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_teacher_owns_slug(&state, &headers, &slug).await?;

    // Fetch the old invitation (must belong to this teacher and be unaccepted).
    let row: Option<(String, Option<i64>)> = sqlx::query_as(
        "SELECT invited_email, accepted_at FROM student_invitations
         WHERE id = $1 AND teacher_id = $2",
    )
    .bind(inv_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;

    let (old_email, accepted_at) = row.ok_or(AppError::NotFound)?;
    if accepted_at.is_some() {
        return Err(AppError::Conflict("invitation already accepted".into()));
    }

    check_invite_rate(&state.db, teacher_id, INVITE_RATE_LIMIT, INVITE_RATE_WINDOW_SECS).await?;

    // Atomic: expire old row and insert new row on the same connection.
    let mut tx = state.db.begin().await?;
    let result = sqlx::query(
        "UPDATE student_invitations SET expires_at = $1
         WHERE id = $2 AND teacher_id = $3 AND accepted_at IS NULL AND expires_at > 0",
    )
    .bind(EXPIRES_IMMEDIATELY)
    .bind(inv_id)
    .bind(teacher_id)
    .execute(&mut *tx)
    .await?;

    if result.rows_affected() == 0 {
        tx.rollback().await?;
        return Err(AppError::Conflict("invitation already accepted or expired".into()));
    }

    let issued = issue_invite(&mut *tx, teacher_id, &old_email, INVITE_TTL_SECS).await?;
    tx.commit().await?;

    let claim_url = state
        .config
        .base_url
        .join(&format!("/student/invite/{}", issued.raw_token))
        .map_err(|_| AppError::Internal("could not build claim URL".into()))?;

    if let Err(e) = state.mailer.send_student_invite(&old_email, &claim_url).await {
        tracing::warn!(invitation_id = %issued.invitation_id, error_kind = %e, "send_student_invite failed on resend");
        return Err(AppError::ServiceUnavailable);
    }

    Ok((StatusCode::OK, Json(InviteOk { invitation_id: issued.invitation_id })).into_response())
}

/// DELETE /teach/:slug/students/invitations/:id — cancel a pending invitation.
pub async fn delete_invitation(
    State(state): State<Arc<AppState>>,
    Path((slug, inv_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_teacher_owns_slug(&state, &headers, &slug).await?;

    let result = sqlx::query(
        "UPDATE student_invitations SET expires_at = $1
         WHERE id = $2 AND teacher_id = $3 AND accepted_at IS NULL",
    )
    .bind(EXPIRES_IMMEDIATELY)
    .bind(inv_id)
    .bind(teacher_id)
    .execute(&state.db)
    .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }

    Ok((StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response())
}

/// POST /teach/:slug/students/:student_id/revoke — revoke active student relationship.
pub async fn post_revoke_student(
    State(state): State<Arc<AppState>>,
    Path((slug, student_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_teacher_owns_slug(&state, &headers, &slug).await?;

    let mut tx = state.db.begin().await?;

    let result = sqlx::query(
        "UPDATE teacher_students SET status = 'revoked'
         WHERE teacher_id = $1 AND student_id = $2 AND status = 'active'",
    )
    .bind(teacher_id)
    .bind(student_id)
    .execute(&mut *tx)
    .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }

    sqlx::query(
        "DELETE FROM accompaniment_shares
         WHERE shared_by = $1 AND student_id = $2",
    )
    .bind(teacher_id)
    .bind(student_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok((StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response())
}
