// File: server/src/http/teacher_shares.rs
// Purpose: Teacher share management endpoints — list, create, and delete student shares.
// Role: GET /teach/:slug/library/assets/:id/shares,
//       POST /teach/:slug/library/assets/:id/shares,
//       DELETE /teach/:slug/library/assets/:id/shares/:student_id
// Exports: list_shares, post_shares, delete_share
// Depends: axum, sqlx, AppState, library::require_slug_owner
// Invariants: All routes require valid teacher session cookie and slug ownership.
//             Accompaniment must belong to the authenticated teacher.
//             POST: student_ids capped at 50; only active teacher_students relationships accepted.
//             DELETE: returns 404 when no row exists (no oracle for whether student exists).
// Last updated: Sprint 34 (2026-05-22) -- initial implementation

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde::{Deserialize, Serialize};

use crate::auth::resolve_teacher_from_cookie;
use crate::error::{AppError, Result};
use crate::http::library::require_slug_owner;
use crate::state::AppState;

// ---------------------------------------------------------------------------
// GET /teach/:slug/library/assets/:id/shares
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct SharedStudent {
    id: i64,
    email: String,
    display_name: String,
}

pub(crate) async fn list_shares(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_teacher_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;
    require_asset_owner(&state, teacher_id, asset_id).await?;

    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT sa.id, sa.email, sa.display_name
         FROM accompaniment_shares s
         JOIN student_accounts sa ON sa.id = s.student_id
         WHERE s.accompaniment_id = $1 AND s.shared_by = $2
         ORDER BY sa.display_name ASC",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_all(&state.db)
    .await?;

    let students: Vec<SharedStudent> = rows
        .into_iter()
        .map(|(id, email, display_name)| SharedStudent { id, email, display_name })
        .collect();

    Ok(Json(serde_json::json!({ "students": students })).into_response())
}

// ---------------------------------------------------------------------------
// POST /teach/:slug/library/assets/:id/shares
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct PostSharesBody {
    student_ids: Vec<i64>,
}

pub(crate) async fn post_shares(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(body): Json<PostSharesBody>,
) -> Result<Response> {
    let teacher_id = require_teacher_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;
    require_asset_owner(&state, teacher_id, asset_id).await?;

    if body.student_ids.len() > 50 {
        return Err(AppError::BadRequest("student_ids exceeds maximum of 50".into()));
    }

    if body.student_ids.is_empty() {
        return Ok(Json(serde_json::json!({ "shared_count": 0 })).into_response());
    }

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let mut shared_count = 0i64;

    for student_id in &body.student_ids {
        // Only share with students who have an active relationship with this teacher.
        let active: Option<(i64,)> = sqlx::query_as(
            "SELECT student_id FROM teacher_students
             WHERE teacher_id = $1 AND student_id = $2 AND status = 'active'",
        )
        .bind(teacher_id)
        .bind(student_id)
        .fetch_optional(&state.db)
        .await?;

        if active.is_none() {
            continue;
        }

        let result = sqlx::query(
            "INSERT INTO accompaniment_shares (accompaniment_id, student_id, shared_by, shared_at)
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(asset_id)
        .bind(student_id)
        .bind(teacher_id)
        .bind(now)
        .execute(&state.db)
        .await?;

        shared_count += result.rows_affected() as i64;
    }

    Ok(Json(serde_json::json!({ "shared_count": shared_count })).into_response())
}

// ---------------------------------------------------------------------------
// DELETE /teach/:slug/library/assets/:id/shares/:student_id
// ---------------------------------------------------------------------------

pub(crate) async fn delete_share(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id, student_id)): Path<(String, i64, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_teacher_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;
    require_asset_owner(&state, teacher_id, asset_id).await?;

    let result = sqlx::query(
        "DELETE FROM accompaniment_shares
         WHERE accompaniment_id = $1 AND student_id = $2 AND shared_by = $3",
    )
    .bind(asset_id)
    .bind(student_id)
    .bind(teacher_id)
    .execute(&state.db)
    .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }

    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Auth helpers
// ---------------------------------------------------------------------------

async fn require_teacher_auth(state: &AppState, headers: &HeaderMap) -> Result<i64> {
    resolve_teacher_from_cookie(&state.db, headers)
        .await
        .ok_or(AppError::Unauthorized)
}

async fn require_asset_owner(state: &AppState, teacher_id: i64, asset_id: i64) -> Result<()> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM accompaniments WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;
    row.map(|_| ()).ok_or(AppError::NotFound)
}
