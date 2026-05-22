// File: server/src/cleanup.rs
// Purpose: Background cleanup for soft-deleted recordings and stale gate/login attempt rows.
// Role: Periodically purges blobs whose grace period has elapsed; prunes old
//       recording_gate_attempts, login_attempts, and student_login_attempts rows;
//       sets blob_key=NULL on successful delete.
// Exports: run_one_cleanup_cycle, cleanup_loop, BLOB_GRACE_SECS, STUDENT_BLOB_GRACE_SECS
// Depends: sqlx, blob, tokio_util::sync::CancellationToken
// Invariants: Uses time::OffsetDateTime::now_utc().unix_timestamp() for timestamps.
//             blob_key set to NULL only after successful BlobStore::delete.
//             Gate attempts pruned per gate_attempt_ttl_secs passed at call time.
//             cleanup_loop exits cleanly on CancellationToken cancellation.
// Last updated: Sprint 34 (2026-05-22) -- student_assets and practice_recordings cleanup

use std::sync::Arc;

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::blob::BlobStore;
use crate::ws::session_history;

/// Grace period in seconds before a soft-deleted recording's blob is purged.
pub const BLOB_GRACE_SECS: i64 = 86_400;
/// Grace period in seconds before a soft-deleted student asset or practice recording is purged.
pub const STUDENT_BLOB_GRACE_SECS: i64 = 30 * 86_400;
/// How often the loop wakes up (seconds).
const LOOP_INTERVAL_SECS: u64 = 300;

/// Purge soft-deleted rows from `table` whose blob grace period has elapsed.
/// For each matching row, deletes the blob then nulls blob_key.
/// If blob.delete() fails, retains blob_key for the next cycle (retry semantics).
/// Returns the number of rows successfully purged.
///
/// # Arguments
/// - `table`: static table name — no user input enters the query.
async fn purge_soft_deleted_table(
    db: &PgPool,
    blob: &Arc<dyn BlobStore>,
    table: &'static str,
    cutoff: i64,
) -> usize {
    // table is a &'static str — no user input enters the query.
    let sql = format!(
        "SELECT id, blob_key FROM {table}
         WHERE deleted_at IS NOT NULL
           AND deleted_at < $1
           AND blob_key IS NOT NULL"
    );
    let rows: Vec<(i64, String)> = match sqlx::query_as(&sql)
        .bind(cutoff)
        .fetch_all(db)
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(table, error = %e, "cleanup: failed to query soft-deleted rows");
            return 0;
        }
    };

    let mut purged = 0usize;
    for (id, key) in rows {
        match blob.delete(&key).await {
            Ok(()) => {
                let update_sql = format!("UPDATE {table} SET blob_key = NULL WHERE id = $1");
                if let Err(e) = sqlx::query(&update_sql).bind(id).execute(db).await {
                    tracing::warn!(table, id, error = %e, "cleanup: failed to null blob_key after delete");
                } else {
                    purged += 1;
                }
            }
            Err(e) => {
                tracing::warn!(table, id, error = %e, "cleanup: BlobStore::delete failed; retaining blob_key");
            }
        }
    }
    purged
}

pub async fn run_one_cleanup_cycle(
    db: &PgPool,
    blob: &Arc<dyn BlobStore>,
    gate_attempt_ttl_secs: i64,
) -> crate::error::Result<usize> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let cutoff = now - BLOB_GRACE_SECS;
    let student_cutoff = now - STUDENT_BLOB_GRACE_SECS;

    // Purge soft-deleted session recordings (1-day grace).
    let mut purged = 0usize;
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, blob_key FROM recordings
         WHERE deleted_at IS NOT NULL
           AND deleted_at < $1
           AND blob_key IS NOT NULL",
    )
    .bind(cutoff)
    .fetch_all(db)
    .await
    .map_err(|e| crate::error::AppError::Internal(e.to_string().into()))?;

    for (id, key) in rows {
        match blob.delete(&key).await {
            Ok(()) => {
                if let Err(e) = sqlx::query(
                    "UPDATE recordings SET blob_key = NULL WHERE id = $1",
                )
                .bind(id)
                .execute(db)
                .await
                {
                    tracing::warn!(recording_id = id, error = %e, "cleanup: failed to null blob_key after delete");
                } else {
                    purged += 1;
                }
            }
            Err(e) => {
                tracing::warn!(recording_id = id, error = %e, "cleanup: BlobStore::delete failed; retaining blob_key");
            }
        }
    }

    // Purge soft-deleted student assets and practice recordings (30-day grace).
    purged += purge_soft_deleted_table(db, blob, "student_assets", student_cutoff).await;
    purged += purge_soft_deleted_table(db, blob, "practice_recordings", student_cutoff).await;

    // Prune stale gate attempts (TTL from config to match the rate-limit window).
    let gate_cutoff = now - gate_attempt_ttl_secs;
    if let Err(e) = sqlx::query(
        "DELETE FROM recording_gate_attempts WHERE attempted_at < $1",
    )
    .bind(gate_cutoff)
    .execute(db)
    .await
    {
        tracing::warn!(error = %e, "cleanup: failed to prune recording_gate_attempts");
    }

    // Prune login attempts older than 24 h.
    let login_cutoff = now - 86400;
    if let Err(e) = sqlx::query("DELETE FROM login_attempts WHERE attempted_at < $1")
        .bind(login_cutoff)
        .execute(db)
        .await
    {
        tracing::warn!(error = %e, "cleanup: failed to prune login_attempts");
    }

    // Prune student login attempts older than 24 h.
    if let Err(e) = sqlx::query("DELETE FROM student_login_attempts WHERE attempted_at < $1")
        .bind(login_cutoff)
        .execute(db)
        .await
    {
        tracing::warn!(error = %e, "cleanup: failed to prune student_login_attempts");
    }

    // Soft-archive old session events.
    if let Err(e) = session_history::archive_old_events(db).await {
        tracing::warn!(error = %e, "cleanup: failed to archive session_events");
    }

    Ok(purged)
}

pub async fn cleanup_loop(
    db: PgPool,
    blob: Arc<dyn BlobStore>,
    gate_attempt_ttl_secs: i64,
    shutdown: CancellationToken,
) {
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(std::time::Duration::from_secs(LOOP_INTERVAL_SECS)) => {
                match run_one_cleanup_cycle(&db, &blob, gate_attempt_ttl_secs).await {
                    Ok(n) => tracing::debug!(purged = n, "cleanup cycle complete"),
                    Err(e) => tracing::warn!(error = %e, "cleanup cycle error"),
                }
            }
        }
    }
}
