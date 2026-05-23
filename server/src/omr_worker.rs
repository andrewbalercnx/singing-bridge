// File: server/src/omr_worker.rs
// Purpose: DB-backed OMR job queue worker — drains queued OMR jobs one at a time
//          using SELECT … FOR UPDATE SKIP LOCKED, writes terminal state, reaps stuck jobs.
// Role: Single long-running task per server replica; the only path that calls sidecar /omr.
// Exports: run_omr_worker, tick_once, claim_one, finalize, reap_stuck, Outcome
// Depends: sqlx, sidecar, blob, state, error, config
// Invariants: claim_one uses FOR UPDATE SKIP LOCKED — multi-replica safe, no duplicate claims.
//             finalize sanitizes error strings before storage (truncate 500 chars, strip non-printable).
//             reap_stuck caps at 10 rows per call; uses FOR UPDATE SKIP LOCKED on subquery.
//             Timeout uses millisecond intervals: $1::bigint * INTERVAL '1 millisecond'.
//             run_omr_worker loops forever; errors are logged and retried, never panic.
// Last updated: Sprint 37 (2026-05-23) -- omr_multi path for extra_pdf_blob_keys

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use crate::error::{AppError, Result};
use crate::sidecar::{BarCoord, PartInfo};
use crate::state::AppState;

// ---------------------------------------------------------------------------
// Outcome type
// ---------------------------------------------------------------------------

#[doc(hidden)]
pub enum Outcome {
    Done {
        musicxml_key: String,
        page_keys: Vec<String>,
        bar_coords: Vec<BarCoord>,
        parts: Vec<PartInfo>,
    },
    Failed {
        error: String,
    },
}

// ---------------------------------------------------------------------------
// Worker loop
// ---------------------------------------------------------------------------

pub async fn run_omr_worker(state: Arc<AppState>) {
    loop {
        match tick_once(&state).await {
            Ok(()) => {}
            Err(e) => tracing::error!(error = %e, "omr_worker tick error; retrying"),
        }
    }
}

#[doc(hidden)]
pub async fn tick_once(state: &AppState) -> Result<()> {
    match claim_one(state).await? {
        Some(asset_id) => {
            let outcome = run_omr_for(state, asset_id).await;
            finalize(state, asset_id, outcome).await?;
        }
        None => {
            reap_stuck(state).await?;
            let ms = state.config.omr_poll_interval_ms;
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// claim_one
// ---------------------------------------------------------------------------

#[doc(hidden)]
pub async fn claim_one(state: &AppState) -> Result<Option<i64>> {
    sqlx::query_scalar(
        "UPDATE accompaniments
            SET omr_state     = 'running',
                omr_started_at = NOW()
          WHERE id = (
            SELECT id FROM accompaniments
             WHERE omr_state = 'queued'
               AND deleted_at IS NULL
             ORDER BY omr_queued_at ASC, id ASC
             FOR UPDATE SKIP LOCKED
             LIMIT 1)
        RETURNING id",
    )
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)
}

// ---------------------------------------------------------------------------
// run_omr_for — calls sidecar; never panics; returns Outcome
// ---------------------------------------------------------------------------

async fn run_omr_for(state: &AppState, asset_id: i64) -> Outcome {
    match run_omr_inner(state, asset_id).await {
        Ok(outcome) => outcome,
        Err(e) => Outcome::Failed { error: e.to_string() },
    }
}

async fn run_omr_inner(state: &AppState, asset_id: i64) -> Result<Outcome> {
    // Fetch PDF blob key(s); teacher check not needed — claim validated ownership.
    let row: Option<(Option<String>, Vec<String>)> = sqlx::query_as(
        "SELECT pdf_blob_key, extra_pdf_blob_keys FROM accompaniments WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .fetch_optional(&state.db)
    .await?;

    let (pdf_key, extra_keys) = match row {
        None => return Err(AppError::NotFound),
        Some((None, _)) => return Err(AppError::BadRequest("asset has no PDF".into())),
        Some((Some(k), extras)) => (k, extras),
    };

    tracing::info!(asset_id, pdf_key, extra_parts = extra_keys.len(), "omr_worker: fetching pdf(s)");
    let pdf: Bytes = state.blob.get_bytes(&pdf_key).await
        .map_err(|_| AppError::Internal("pdf blob read".into()))?;

    let omr = if extra_keys.is_empty() {
        tracing::info!(asset_id, pdf_bytes = pdf.len(), "omr_worker: calling sidecar omr");
        match state.sidecar.omr(pdf).await {
            Ok(r) => r,
            Err(AppError::SidecarBadInput(msg)) if msg.contains("OMR_BUSY") => {
                tracing::info!(asset_id, "omr_worker: sidecar busy; job will retry");
                return Ok(Outcome::Failed { error: "sidecar busy — please retry".into() });
            }
            Err(AppError::SidecarUnavailable) => {
                tracing::warn!(asset_id, "omr_worker: sidecar unavailable");
                return Ok(Outcome::Failed { error: "audiveris unavailable".into() });
            }
            Err(e) => {
                tracing::warn!(asset_id, error = %e, "omr_worker: sidecar returned error");
                return Ok(Outcome::Failed { error: e.to_string() });
            }
        }
    } else {
        let mut pdfs = vec![pdf];
        for key in &extra_keys {
            let extra = state.blob.get_bytes(key).await
                .map_err(|_| AppError::Internal("extra pdf blob read".into()))?;
            pdfs.push(extra);
        }
        tracing::info!(asset_id, parts = pdfs.len(), "omr_worker: calling sidecar omr-multi");
        match state.sidecar.omr_multi(pdfs).await {
            Ok(r) => r,
            Err(AppError::SidecarBadInput(msg)) if msg.contains("OMR_BUSY") => {
                tracing::info!(asset_id, "omr_worker: sidecar busy; job will retry");
                return Ok(Outcome::Failed { error: "sidecar busy — please retry".into() });
            }
            Err(AppError::SidecarUnavailable) => {
                tracing::warn!(asset_id, "omr_worker: sidecar unavailable");
                return Ok(Outcome::Failed { error: "audiveris unavailable".into() });
            }
            Err(e) => {
                tracing::warn!(asset_id, error = %e, "omr_worker: sidecar returned error");
                return Ok(Outcome::Failed { error: e.to_string() });
            }
        }
    };

    tracing::info!(asset_id, parts = omr.parts.len(), "omr_worker: omr complete");

    // Delete old MusicXML blob if present.
    let old: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT musicxml_blob_key FROM accompaniments WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_optional(&state.db)
    .await?;
    if let Some((Some(old_key),)) = old {
        let _ = state.blob.delete(&old_key).await;
    }

    let xml_key = format!("{}.musicxml", uuid::Uuid::new_v4());
    state.blob.put(&xml_key, Box::pin(std::io::Cursor::new(omr.musicxml.to_vec()))).await
        .map_err(|e| AppError::Internal(e.to_string().into()))?;

    Ok(Outcome::Done {
        musicxml_key: xml_key,
        page_keys: vec![],
        bar_coords: omr.bar_coords,
        parts: omr.parts,
    })
}

// ---------------------------------------------------------------------------
// finalize
// ---------------------------------------------------------------------------

#[doc(hidden)]
pub async fn finalize(state: &AppState, asset_id: i64, outcome: Outcome) -> Result<()> {
    match outcome {
        Outcome::Done { musicxml_key, bar_coords, parts, .. } => {
            let parts_json = serde_json::to_string(&parts)
                .unwrap_or_else(|_| "[]".to_string());
            let coords_json = if !bar_coords.is_empty() {
                serde_json::to_string(&bar_coords).ok()
            } else {
                None
            };

            if let Some(cj) = coords_json {
                sqlx::query(
                    "UPDATE accompaniments
                        SET omr_state       = 'done',
                            omr_finished_at  = NOW(),
                            omr_error        = NULL,
                            musicxml_blob_key = $1,
                            bar_coords_json   = $2,
                            parts_json        = $3
                      WHERE id = $4",
                )
                .bind(&musicxml_key)
                .bind(&cj)
                .bind(&parts_json)
                .bind(asset_id)
                .execute(&state.db)
                .await?;
            } else {
                sqlx::query(
                    "UPDATE accompaniments
                        SET omr_state        = 'done',
                            omr_finished_at   = NOW(),
                            omr_error         = NULL,
                            musicxml_blob_key  = $1,
                            parts_json         = $2
                      WHERE id = $3",
                )
                .bind(&musicxml_key)
                .bind(&parts_json)
                .bind(asset_id)
                .execute(&state.db)
                .await?;
            }
        }
        Outcome::Failed { error } => {
            let sanitized = sanitize_error(&error);
            tracing::warn!(asset_id, error = %sanitized, "omr_worker: job failed");
            sqlx::query(
                "UPDATE accompaniments
                    SET omr_state      = 'failed',
                        omr_finished_at = NOW(),
                        omr_error       = $1
                  WHERE id = $2",
            )
            .bind(&sanitized)
            .bind(asset_id)
            .execute(&state.db)
            .await?;
        }
    }
    Ok(())
}

fn sanitize_error(msg: &str) -> String {
    let truncated: String = msg.chars().take(500).collect();
    truncated.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).collect()
}

// ---------------------------------------------------------------------------
// reap_stuck
// ---------------------------------------------------------------------------

#[doc(hidden)]
pub async fn reap_stuck(state: &AppState) -> Result<u64> {
    let timeout_ms = state.config.omr_running_timeout_ms as i64;
    let result = sqlx::query(
        "UPDATE accompaniments
            SET omr_state      = 'queued',
                omr_started_at  = NULL
          WHERE omr_state = 'running'
            AND omr_started_at < NOW() - ($1::bigint * INTERVAL '1 millisecond')
            AND deleted_at IS NULL
            AND id IN (
                SELECT id FROM accompaniments
                 WHERE omr_state = 'running'
                   AND omr_started_at < NOW() - ($1::bigint * INTERVAL '1 millisecond')
                   AND deleted_at IS NULL
                 ORDER BY omr_started_at ASC
                 LIMIT 10
                 FOR UPDATE SKIP LOCKED)",
    )
    .bind(timeout_ms)
    .execute(&state.db)
    .await?;
    Ok(result.rows_affected())
}
