// File: server/src/auth/student_login.rs
// Purpose: Login token issuance, atomic single-use consumption, and rate limiting
//          for returning student authentication.
// Role: Back-end of the GET /student/auth (validate) + POST /student/auth (consume) flow.
// Exports: IssuedLoginToken, issue_login_token, consume_login_token, check_login_rate
// Depends: sqlx, auth::magic_link (hash_token, random_token_hex),
//          auth::student (StudentAccountId), auth::rate_limit (Limits)
// Invariants: raw tokens never persisted; token_hash = SHA-256(raw).
//             consume_login_token is atomic: UPDATE WHERE consumed_at IS NULL so
//             exactly one concurrent consumer wins.
//             check_login_rate uses INSERT-before-COUNT to tighten TOCTOU window.
//             Separate table from signup_attempts: different limits, different semantics.
// Last updated: Sprint 32b (2026-05-22) -- initial implementation

use sqlx::PgPool;

use crate::auth::magic_link::{hash_token, random_token_hex};
use crate::auth::rate_limit::Limits;
use crate::auth::student::StudentAccountId;
use crate::error::{AppError, Result};

pub struct IssuedLoginToken {
    /// Sent to the student by email only — never persisted.
    pub raw_token: String,
    pub expires_at: i64,
}

/// INSERT a new student_magic_links row. Returns the raw token for email delivery.
pub async fn issue_login_token(
    pool: &PgPool,
    student_id: StudentAccountId,
    ttl_secs: i64,
) -> Result<IssuedLoginToken> {
    let raw = random_token_hex();
    let hash = hash_token(&raw);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let expires_at = now + ttl_secs;

    sqlx::query(
        "INSERT INTO student_magic_links (token_hash, student_id, expires_at)
         VALUES ($1, $2, $3)",
    )
    .bind(&hash)
    .bind(student_id)
    .bind(expires_at)
    .execute(pool)
    .await?;

    Ok(IssuedLoginToken { raw_token: raw, expires_at })
}

/// Atomically mark a token consumed. Returns the student_id, or Err(BadRequest)
/// for unknown/expired/already-consumed tokens.
/// Response is intentionally identical for all failure cases (no oracle).
pub async fn consume_login_token(pool: &PgPool, raw: &str) -> Result<StudentAccountId> {
    let hash = hash_token(raw);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    let row: Option<(StudentAccountId,)> = sqlx::query_as(
        "UPDATE student_magic_links
         SET consumed_at = $1
         WHERE token_hash = $2 AND consumed_at IS NULL AND expires_at > $3
         RETURNING student_id",
    )
    .bind(now)
    .bind(&hash)
    .bind(now)
    .fetch_optional(pool)
    .await?;

    match row {
        Some((student_id,)) => Ok(student_id),
        None => Err(AppError::BadRequest("invalid or expired token".into())),
    }
}

/// Rate limit student login attempts per email and per IP.
/// INSERT-before-COUNT: every call observes its own attempt in the count.
pub async fn check_login_rate(
    pool: &PgPool,
    email: &str,
    peer_ip: &str,
    limits: &Limits,
) -> Result<()> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let since = now - limits.window_secs;

    let mut tx = pool.begin().await?;

    sqlx::query(
        "INSERT INTO student_login_attempts (email, peer_ip, attempted_at) VALUES ($1, $2, $3)",
    )
    .bind(email)
    .bind(peer_ip)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let (email_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM student_login_attempts WHERE email = $1 AND attempted_at > $2",
    )
    .bind(email)
    .bind(since)
    .fetch_one(&mut *tx)
    .await?;

    let (ip_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM student_login_attempts WHERE peer_ip = $1 AND attempted_at > $2",
    )
    .bind(peer_ip)
    .bind(since)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    if email_count as usize > limits.per_email || ip_count as usize > limits.per_ip {
        return Err(AppError::TooManyRequests);
    }
    Ok(())
}
