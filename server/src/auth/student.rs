// File: server/src/auth/student.rs
// Purpose: Student session cookies, student account ID newtype, and per-student
//          DB query helpers (resolve from cookie, identity fields, relationship check).
// Role: Student-auth mirror of auth/mod.rs for teacher sessions.
// Exports: StudentAccountId, STUDENT_SESSION_COOKIE_NAME, STUDENT_SESSION_TTL_SECS,
//          issue_student_session_cookie, resolve_student_from_cookie,
//          student_display_name, student_email, active_teacher_student,
//          prior_session_count
// Depends: sqlx, axum, auth::mod (cookie_hash, extract_cookie_value),
//          auth::magic_link (random_token_hex, TeacherId)
// Invariants: raw session cookie never persisted; student_sessions.cookie_hash = SHA-256(raw).
//             resolve_student_from_cookie always returns None on any error (no disclosure).
//             active_teacher_student checks teacher_students.status = 'active'.
//             prior_session_count joins session_events → students → student_accounts;
//               both se.teacher_id=$1 and s.teacher_id=$1 required to prevent cross-contamination.
// Last updated: Sprint 32c (2026-05-22) -- implement prior_session_count real query

use axum::http::HeaderMap;
use sqlx::PgPool;

use crate::auth::{cookie_hash, extract_cookie_value};
use crate::auth::magic_link::{random_token_hex, TeacherId};
use crate::error::Result;

pub const STUDENT_SESSION_COOKIE_NAME: &str = "sb_student_session";
pub const STUDENT_SESSION_TTL_SECS: i64 = 30 * 24 * 3600; // 30 days

/// Persistent student account identifier. Distinct from `ws::session_history::StudentId`
/// (which is for the per-session `students` table, not persistent accounts).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(transparent)]
pub struct StudentAccountId(pub i64);

/// INSERT a row in `student_sessions`; returns the raw cookie value the browser should carry.
pub async fn issue_student_session_cookie(
    pool: &PgPool,
    student_id: StudentAccountId,
    ttl_secs: i64,
) -> Result<String> {
    let raw = random_token_hex();
    let hash = cookie_hash(&raw);
    let issued = time::OffsetDateTime::now_utc().unix_timestamp();
    let expires = issued + ttl_secs;
    sqlx::query(
        "INSERT INTO student_sessions (cookie_hash, student_id, issued_at, expires_at)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(&hash)
    .bind(student_id)
    .bind(issued)
    .bind(expires)
    .execute(pool)
    .await?;
    Ok(raw)
}

/// Parse STUDENT_SESSION_COOKIE_NAME → SHA-256 → query student_sessions.
/// Returns None on any failure — no cookie-validity disclosure.
pub async fn resolve_student_from_cookie(
    pool: &PgPool,
    headers: &HeaderMap,
) -> Option<StudentAccountId> {
    let raw = extract_cookie_value(headers, STUDENT_SESSION_COOKIE_NAME)?;
    let hash = cookie_hash(&raw);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    match sqlx::query_as::<_, (StudentAccountId,)>(
        "SELECT student_id FROM student_sessions WHERE cookie_hash = $1 AND expires_at > $2",
    )
    .bind(&hash)
    .bind(now)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row.map(|(sid,)| sid),
        Err(e) => {
            tracing::error!(error = %e, "student_sessions lookup failed");
            None
        }
    }
}

/// SELECT display_name FROM student_accounts WHERE id = $1.
pub async fn student_display_name(
    pool: &PgPool,
    student_id: StudentAccountId,
) -> Result<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT display_name FROM student_accounts WHERE id = $1",
    )
    .bind(student_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(n,)| n))
}

/// SELECT email FROM student_accounts WHERE id = $1.
pub async fn student_email(
    pool: &PgPool,
    student_id: StudentAccountId,
) -> Result<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT email FROM student_accounts WHERE id = $1",
    )
    .bind(student_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(e,)| e))
}

/// Returns true iff a teacher_students row exists with status = 'active'.
pub async fn active_teacher_student(
    pool: &PgPool,
    teacher_id: TeacherId,
    student_id: StudentAccountId,
) -> Result<bool> {
    let (exists,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (
           SELECT 1 FROM teacher_students
           WHERE teacher_id = $1 AND student_id = $2 AND status = 'active'
         )",
    )
    .bind(teacher_id)
    .bind(student_id)
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

/// Count completed sessions between this teacher and student account.
/// Joins session_events → students (per-teacher email record) → student_accounts.
/// Both teacher_id guards required: se.teacher_id scopes events to this teacher;
/// s.teacher_id prevents cross-contamination from malformed students rows.
pub async fn prior_session_count(
    pool: &PgPool,
    teacher_id: TeacherId,
    student_id: StudentAccountId,
) -> Result<u32> {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*)
         FROM session_events se
         JOIN students s ON s.id = se.student_id
                         AND s.teacher_id = $1
         WHERE se.teacher_id = $1
           AND s.email = (SELECT email FROM student_accounts WHERE id = $2)
           AND se.ended_at IS NOT NULL",
    )
    .bind(teacher_id)
    .bind(student_id)
    .fetch_one(pool)
    .await?;
    Ok(count as u32)
}
