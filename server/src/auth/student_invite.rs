// File: server/src/auth/student_invite.rs
// Purpose: Invite token issuance and atomic single-use consumption for
//          student_invitations table. Rate-limit check for teacher send rate.
// Role: Back-end of the teacher-invite → student-claim flow.
// Exports: IssuedInvite, ConsumedInvite, issue_invite, consume_invite,
//          mark_invitation_accepted, check_invite_rate
// Depends: sqlx, auth::magic_link (hash_token, random_token_hex, TeacherId),
//          auth::student (StudentAccountId)
// Invariants: raw tokens never persisted; token_hash = SHA-256(raw).
//             consume_invite is atomic: UPDATE WHERE consumed_at IS NULL so
//             exactly one concurrent consumer wins.
//             check_invite_rate counts committed rows — soft guard; a soft
//             race at the boundary is acceptable.
//             issue_invite accepts any sqlx Executor (PgPool or transaction
//             connection) so callers can include it in a broader transaction.
// Last updated: Sprint 36 (2026-05-22) -- generalise issue_invite to accept sqlx::Executor

use sqlx::PgPool;

use crate::auth::magic_link::{hash_token, random_token_hex, TeacherId};
use crate::auth::student::StudentAccountId;
use crate::error::{AppError, Result};

pub struct IssuedInvite {
    /// Sent to the student by email only — never persisted.
    pub raw_token: String,
    pub expires_at: i64,
    pub invitation_id: i64,
}

pub struct ConsumedInvite {
    pub invitation_id: i64,
    pub teacher_id: TeacherId,
    pub invited_email: String,
}

/// INSERT a new student_invitations row. Returns the raw token to send by email.
/// Accepts any sqlx Executor so callers can pass `&state.db` (PgPool) or
/// `&mut *tx` (transaction connection) to include the INSERT in a transaction.
pub async fn issue_invite<'c, E>(
    executor: E,
    teacher_id: TeacherId,
    invited_email: &str,
    ttl_secs: i64,
) -> Result<IssuedInvite>
where
    E: sqlx::Executor<'c, Database = sqlx::Postgres>,
{
    let raw = random_token_hex();
    let hash = hash_token(&raw);
    let sent_at = time::OffsetDateTime::now_utc().unix_timestamp();
    let expires_at = sent_at + ttl_secs;

    let (invitation_id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_invitations
           (teacher_id, invited_email, token_hash, sent_at, expires_at)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING id",
    )
    .bind(teacher_id)
    .bind(invited_email)
    .bind(&hash)
    .bind(sent_at)
    .bind(expires_at)
    .fetch_one(executor)
    .await?;

    Ok(IssuedInvite { raw_token: raw, expires_at, invitation_id })
}

/// Atomically mark a token consumed. Returns the invitation details, or
/// Err(BadRequest) for unknown/expired/already-consumed tokens.
/// Response is intentionally identical for all failure cases (no oracle).
pub async fn consume_invite(pool: &PgPool, raw: &str) -> Result<ConsumedInvite> {
    let hash = hash_token(raw);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    let row: Option<(i64, TeacherId, String)> = sqlx::query_as(
        "UPDATE student_invitations
         SET consumed_at = $1
         WHERE token_hash = $2 AND consumed_at IS NULL AND expires_at > $3
         RETURNING id, teacher_id, invited_email",
    )
    .bind(now)
    .bind(&hash)
    .bind(now)
    .fetch_optional(pool)
    .await?;

    match row {
        Some((invitation_id, teacher_id, invited_email)) => Ok(ConsumedInvite {
            invitation_id,
            teacher_id,
            invited_email,
        }),
        None => Err(AppError::BadRequest("invalid or expired invitation".into())),
    }
}

/// Link a student account to the invitation after claim is complete.
pub async fn mark_invitation_accepted(
    pool: &PgPool,
    invitation_id: i64,
    student_id: StudentAccountId,
    now: i64,
) -> Result<()> {
    sqlx::query(
        "UPDATE student_invitations
         SET accepted_at = $1, student_id = $2
         WHERE id = $3",
    )
    .bind(now)
    .bind(student_id)
    .bind(invitation_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Soft rate limit: count invitations sent by this teacher in the last `window_secs`.
/// Returns Err(TooManyRequests) if count >= limit.
pub async fn check_invite_rate(
    pool: &PgPool,
    teacher_id: TeacherId,
    limit: usize,
    window_secs: i64,
) -> Result<()> {
    let cutoff = time::OffsetDateTime::now_utc().unix_timestamp() - window_secs;
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM student_invitations WHERE teacher_id = $1 AND sent_at > $2",
    )
    .bind(teacher_id)
    .bind(cutoff)
    .fetch_one(pool)
    .await?;
    if count as usize >= limit {
        return Err(AppError::TooManyRequests);
    }
    Ok(())
}
