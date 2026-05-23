// File: server/src/http/library.rs
// Purpose: Accompaniment library HTTP API — asset CRUD, DB-backed OMR enqueue,
//          sidecar pipeline proxy, and authenticated media token delivery.
// Role: Teacher-authenticated endpoints for library lifecycle management;
//       public GET /api/media/:token for WAV + page-image delivery.
// Exports: get_library_page, list_assets, post_asset, post_asset_multi, get_asset, delete_asset,
//          post_parts, post_midi, post_rasterise, post_variant,
//          delete_variant, get_media, recover_pending_score_renders,
//          post_retry_variant_score
// Depends: axum, sqlx, blob, sidecar, media_token, uuid, bytes, serde_json
// Invariants: All /teach/:slug/library/* routes require valid teacher session cookie.
//             All asset/variant DB queries join through teacher_id — no cross-teacher access.
//             Upload validates magic bytes: PDF (25 50 44 46), MIDI (4D 54 68 64),
//             WAV (RIFF + any 4 bytes + WAVE at bytes 8-11).
//             Stored JSON sizes: bar_coords_json ≤ 500 KB, bar_timings_json ≤ 100 KB,
//             page_blob_keys_json ≤ 10 KB.
//             GET /api/media/:token returns 404 for both unknown and expired tokens (no oracle).
//             Blob keys are never returned directly — callers receive short-lived media tokens.
//             post_variant: tempo_pct [25,300], transpose_semitones [-12,12] enforced server-side.
//             post_midi: part_indices length capped at 32.
//             score_render_status lifecycle: pending → rendering → done | failed.
//             recover_pending_score_renders re-queues stuck variants on startup.
//             post_parts: 422 when asset has no pdf_blob_key; enqueue is idempotent on queued/running; 409 on done.
// Last updated: Sprint 37 (2026-05-23) -- post_asset_multi for multi-PDF uploads; post_rasterise handles extra_pdf_blob_keys; delete_asset cleans extra PDF blobs

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Multipart, Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Json, Response},
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncRead;

use crate::auth::{resolve_teacher_from_cookie, slug::validate};
use crate::blob::BlobStore;
use crate::error::{AppError, Result};
use crate::sidecar::SynthesiseRequest;
use crate::state::AppState;

const PDF_MAGIC: [u8; 4] = [0x25, 0x50, 0x44, 0x46]; // %PDF
const MIDI_MAGIC: [u8; 4] = [0x4D, 0x54, 0x68, 0x64]; // MThd
const RIFF_MAGIC: [u8; 4] = *b"RIFF";
const WAVE_MARKER: [u8; 4] = *b"WAVE";
const ID3_MAGIC: [u8; 3] = *b"ID3"; // ID3v2 tag — present on virtually all MP3 files
const FTYP_BOX: [u8; 4] = *b"ftyp"; // MP4 ftyp box type at bytes 4–7

const BAR_COORDS_LIMIT: usize = 512 * 1024;
const BAR_TIMINGS_LIMIT: usize = 100 * 1024;
const PAGE_KEYS_LIMIT: usize = 10 * 1024;

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub(crate) struct AssetSummary {
    id: i64,
    title: String,
    has_pdf: bool,
    has_midi: bool,
    has_pages: bool,
    has_bar_data: bool,
    variant_count: i64,
    created_at: i64,
    omr_state: String,
    share_count: i64,
}

#[derive(Serialize)]
pub(crate) struct AssetDetail {
    id: i64,
    title: String,
    has_pdf: bool,
    has_midi: bool,
    has_musicxml: bool,
    parts: Vec<serde_json::Value>,
    page_tokens: Vec<String>,
    score_page_tokens: Vec<String>,
    bar_coords: serde_json::Value,
    bar_timings: serde_json::Value,
    variants: Vec<VariantView>,
    created_at: i64,
    // OMR queue fields (Sprint 33)
    omr_state: String,
    omr_error: Option<String>,
    omr_queued_at: Option<String>,
    omr_started_at: Option<String>,
    omr_finished_at: Option<String>,
    queue_position: Option<i64>,
}

struct OmrFields {
    omr_state: String,
    omr_error: Option<String>,
    omr_queued_at: Option<String>,
    omr_started_at: Option<String>,
    omr_finished_at: Option<String>,
    queue_position: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct VariantView {
    id: i64,
    label: String,
    token: String,
    tempo_pct: i32,
    transpose_semitones: i32,
    respect_repeats: bool,
    duration_s: Option<f64>,
    score_page_tokens: Vec<String>,
    score_bar_coords: serde_json::Value,
    score_render_status: String,
    created_at: i64,
}

// ---------------------------------------------------------------------------
// Library page
// ---------------------------------------------------------------------------

pub(crate) async fn get_library_page(
    State(state): State<Arc<AppState>>,
    Path((slug,)): Path<(String,)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = match crate::auth::resolve_teacher_from_cookie(&state.db, &headers).await {
        Some(id) => id,
        None => return Ok((
            StatusCode::UNAUTHORIZED,
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        ).into_response()),
    };
    let slug = validate(&slug).map_err(|_| AppError::NotFound)?;
    let (owned,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM teachers WHERE id = $1 AND slug = $2",
    )
    .bind(teacher_id)
    .bind(&slug)
    .fetch_one(&state.db)
    .await?;
    if owned == 0 {
        return Ok((
            StatusCode::FORBIDDEN,
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        ).into_response());
    }
    let html_path = state.config.static_dir.join("library.html");
    let html = tokio::fs::read_to_string(&html_path).await?;
    Ok((
        StatusCode::OK,
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
        ],
        Html(html),
    ).into_response())
}

// ---------------------------------------------------------------------------
// List assets
// ---------------------------------------------------------------------------

pub(crate) async fn list_assets(
    State(state): State<Arc<AppState>>,
    Path((slug,)): Path<(String,)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;

    let rows: Vec<(i64, String, Option<String>, Option<String>, Option<String>, Option<String>, i64, i64, String, i64)> =
        sqlx::query_as(
            "SELECT a.id, a.title, a.pdf_blob_key, a.midi_blob_key,
                    a.page_blob_keys_json, a.bar_timings_json, a.created_at,
                    COALESCE(vc.cnt, 0), a.omr_state,
                    COALESCE(sc.cnt, 0) AS share_count
             FROM accompaniments a
             LEFT JOIN (
                 SELECT accompaniment_id, COUNT(*) AS cnt
                 FROM accompaniment_variants
                 WHERE deleted_at IS NULL
                 GROUP BY accompaniment_id
             ) vc ON vc.accompaniment_id = a.id
             LEFT JOIN (
                 SELECT s.accompaniment_id, s.shared_by, COUNT(DISTINCT s.student_id) AS cnt
                 FROM accompaniment_shares s
                 INNER JOIN teacher_students ts
                     ON ts.student_id = s.student_id
                    AND ts.teacher_id = s.shared_by
                    AND ts.status = 'active'
                 GROUP BY s.accompaniment_id, s.shared_by
             ) sc ON sc.accompaniment_id = a.id AND sc.shared_by = a.teacher_id
             WHERE a.teacher_id = $1 AND a.deleted_at IS NULL
             ORDER BY a.created_at DESC",
        )
        .bind(teacher_id)
        .fetch_all(&state.db)
        .await?;

    let summaries: Vec<AssetSummary> = rows
        .into_iter()
        .map(|(id, title, pdf_key, midi_key, pages_json, timings_json, created_at, variant_count, omr_state, share_count)| {
            AssetSummary {
                id,
                title,
                has_pdf: pdf_key.is_some(),
                has_midi: midi_key.is_some(),
                has_pages: pages_json.as_deref().map(|s| s != "[]").unwrap_or(false),
                has_bar_data: timings_json.is_some(),
                variant_count,
                created_at,
                omr_state,
                share_count,
            }
        })
        .collect();

    Ok(Json(summaries).into_response())
}

// ---------------------------------------------------------------------------
// Upload asset (PDF, MIDI, WAV, MP3, or MP4)
// ---------------------------------------------------------------------------

enum FileKind { Pdf, Midi, Wav, Mp3, Mp4 }

impl FileKind {
    fn ext(&self) -> &'static str {
        match self { FileKind::Pdf => "pdf", FileKind::Midi => "mid", FileKind::Wav => "wav", FileKind::Mp3 => "mp3", FileKind::Mp4 => "mp4" }
    }
    fn kind_str(&self) -> &'static str {
        match self { FileKind::Pdf => "pdf", FileKind::Midi => "midi", FileKind::Wav => "wav", FileKind::Mp3 => "mp3", FileKind::Mp4 => "mp4" }
    }
}

/// Identify file type from the first 12 magic bytes and optional declared Content-Type.
/// `declared_ct`: the raw Content-Type header value (parameters are stripped internally).
/// Returns Err(ContentTypeMismatch) when declared type is a known MIME but disagrees with magic.
/// Returns Err(UnsupportedFileType) when magic bytes are not PDF, MIDI, WAV, or MP3.
fn detect_file_type(magic: &[u8; 12], declared_ct: Option<&str>) -> Result<FileKind> {
    let kind = if magic[0..4] == PDF_MAGIC {
        FileKind::Pdf
    } else if magic[0..4] == MIDI_MAGIC {
        FileKind::Midi
    } else if magic[0..4] == RIFF_MAGIC && magic[8..12] == WAVE_MARKER {
        FileKind::Wav
    } else if magic[0..3] == ID3_MAGIC
        || (magic[0] == 0xFF && matches!(magic[1], 0xFB | 0xF3 | 0xF2))
    {
        FileKind::Mp3
    } else if magic[4..8] == FTYP_BOX {
        FileKind::Mp4
    } else {
        return Err(AppError::UnsupportedFileType);
    };

    // Strip MIME parameters (e.g. "application/pdf; charset=utf-8" → "application/pdf").
    if let Some(ct) = declared_ct {
        let base = ct.split(';').next().unwrap_or(ct).trim();
        let expected = match kind {
            FileKind::Pdf => "application/pdf",
            FileKind::Midi => "audio/midi",
            FileKind::Wav => "audio/wav",
            FileKind::Mp3 => "audio/mpeg",
            FileKind::Mp4 => "video/mp4",
        };
        // Only fire ContentTypeMismatch when the declared type is itself a known type.
        let known = ["application/pdf", "audio/midi", "audio/wav", "audio/mpeg", "video/mp4"];
        if known.contains(&base) && base != expected {
            return Err(AppError::ContentTypeMismatch);
        }
    }

    Ok(kind)
}

/// Store the upload body to the blob store. The 12 magic bytes are prepended back
/// so the stored blob is byte-identical to the source.
/// Returns (blob_key, body_exceeded_limit).
/// When body_exceeded_limit is true, the stored blob is truncated at max_remaining+1 bytes.
/// Caller must delete the blob and return 413.
async fn store_asset_blob(
    blob: &dyn BlobStore,
    magic: [u8; 12],
    body_reader: impl AsyncRead + Send + Unpin + 'static,
    max_remaining: u64,
    ext: &str,
) -> Result<(String, bool)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use futures::StreamExt;
    use tokio_util::io::{ReaderStream, StreamReader};

    let bytes_seen = Arc::new(AtomicU64::new(0));
    let bytes_seen2 = Arc::clone(&bytes_seen);

    // Read max_remaining + 1 bytes to detect oversized chunked bodies without buffering.
    let probe = max_remaining + 1;
    let rest = ReaderStream::new(tokio::io::AsyncReadExt::take(body_reader, probe))
        .map(move |chunk| {
            if let Ok(ref c) = chunk {
                bytes_seen2.fetch_add(c.len() as u64, Ordering::Relaxed);
            }
            chunk
        });

    let magic_stream = futures::stream::once(futures::future::ready(
        Ok::<Bytes, std::io::Error>(Bytes::from(magic.to_vec())),
    ));
    let full: Pin<Box<dyn AsyncRead + Send>> =
        Box::pin(StreamReader::new(magic_stream.chain(rest)));

    let key = format!("{}.{ext}", uuid::Uuid::new_v4());
    blob.put(&key, full)
        .await
        .map_err(|e| AppError::Internal(e.to_string().into()))?;

    let body_exceeded = bytes_seen.load(Ordering::Relaxed) > max_remaining;
    Ok((key, body_exceeded))
}

/// Insert the accompaniment (and for WAV/MP3, the variant) row(s).
/// On any DB error the blob is deleted before returning.
/// Returns (accompaniment_id, variant_id). variant_id is Some only for WAV/MP3.
async fn db_insert_accompaniment(
    db: &sqlx::PgPool,
    blob: &dyn BlobStore,
    teacher_id: i64,
    title: &str,
    blob_key: &str,
    kind: &FileKind,
    now: i64,
) -> Result<(i64, Option<i64>)> {
    match kind {
        FileKind::Pdf | FileKind::Midi => {
            let sql = match kind {
                FileKind::Pdf => "INSERT INTO accompaniments (teacher_id, title, pdf_blob_key, created_at) VALUES ($1, $2, $3, $4) RETURNING id",
                FileKind::Midi => "INSERT INTO accompaniments (teacher_id, title, midi_blob_key, created_at) VALUES ($1, $2, $3, $4) RETURNING id",
                FileKind::Wav | FileKind::Mp3 | FileKind::Mp4 => unreachable!(),
            };
            let r: std::result::Result<(i64,), sqlx::Error> = sqlx::query_as(sql)
                .bind(teacher_id).bind(title).bind(blob_key).bind(now)
                .fetch_one(db).await;
            match r {
                Ok((id,)) => Ok((id, None)),
                Err(e) => { let _ = blob.delete(blob_key).await; Err(AppError::Sqlx(e)) }
            }
        }
        FileKind::Wav | FileKind::Mp3 | FileKind::Mp4 => {
            // Two inserts wrapped in a transaction to avoid orphan accompaniment rows.
            let mut tx = match db.begin().await {
                Ok(tx) => tx,
                Err(e) => { let _ = blob.delete(blob_key).await; return Err(AppError::Sqlx(e)); }
            };
            let acc_r: std::result::Result<(i64,), sqlx::Error> = sqlx::query_as(
                "INSERT INTO accompaniments (teacher_id, title, created_at)
                 VALUES ($1, $2, $3) RETURNING id",
            )
            .bind(teacher_id).bind(title).bind(now)
            .fetch_one(&mut *tx).await;
            let (acc_id,) = match acc_r {
                Ok(row) => row,
                Err(e) => {
                    let _ = tx.rollback().await;
                    let _ = blob.delete(blob_key).await;
                    return Err(AppError::Sqlx(e));
                }
            };
            let var_r: std::result::Result<(i64,), sqlx::Error> = sqlx::query_as(
                "INSERT INTO accompaniment_variants
                   (accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones,
                    respect_repeats, created_at)
                 VALUES ($1, $2, $3, 100, 0, 0, $4) RETURNING id",
            )
            .bind(acc_id).bind(title).bind(blob_key).bind(now)
            .fetch_one(&mut *tx).await;
            let (var_id,) = match var_r {
                Ok(row) => row,
                Err(e) => {
                    let _ = tx.rollback().await;
                    let _ = blob.delete(blob_key).await;
                    return Err(AppError::Sqlx(e));
                }
            };
            tx.commit().await.map_err(AppError::Sqlx)?;
            Ok((acc_id, Some(var_id)))
        }
    }
}

/// POST /teach/:slug/library/assets
/// Headers: X-Title (required, ≤255 bytes), Content-Type (application/pdf, audio/midi, audio/wav)
/// Body: raw file bytes. Content-Length > 50 MB → 413 before any body read.
pub(crate) async fn post_asset(
    State(state): State<Arc<AppState>>,
    Path((slug,)): Path<(String,)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response> {
    use futures::StreamExt;
    use tokio::io::AsyncReadExt;
    use tokio_util::io::StreamReader;

    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;

    // Step 1: Parse and validate title (header only — no body read yet).
    let title = headers
        .get("x-title")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("X-Title header required".into()))?
        .to_string();
    if title.len() > 255 {
        return Err(AppError::BadRequest("title exceeds 255 bytes".into()));
    }

    let max_bytes = state.config.accomp_upload_max_bytes;

    // Step 2: Content-Length early check — reject before reading any body bytes.
    if let Some(cl) = headers.get(header::CONTENT_LENGTH) {
        if let Ok(s) = cl.to_str() {
            if let Ok(n) = s.parse::<u64>() {
                if n > max_bytes {
                    return Err(AppError::PayloadTooLarge);
                }
            }
        }
    }

    let declared_ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    // Step 3: Read exactly 12 bytes for magic detection.
    let body_stream = body
        .into_data_stream()
        .map(|r| r.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)));
    let mut body_reader = StreamReader::new(body_stream);

    let mut magic = [0u8; 12];
    body_reader
        .read_exact(&mut magic)
        .await
        .map_err(|_| AppError::UnsupportedFileType)?;

    // Step 4: Detect file type (may return ContentTypeMismatch or UnsupportedFileType).
    let kind = detect_file_type(&magic, declared_ct.as_deref())?;

    // Step 5: Store blob (magic bytes prepended back so stored file is byte-identical).
    // Detect oversized chunked bodies: store_asset_blob probes max_remaining+1 bytes.
    let (blob_key, body_exceeded) = store_asset_blob(
        state.blob.as_ref(),
        magic,
        body_reader,
        max_bytes.saturating_sub(12),
        kind.ext(),
    )
    .await?;
    if body_exceeded {
        let _ = state.blob.delete(&blob_key).await;
        return Err(AppError::PayloadTooLarge);
    }

    // Step 6: Insert DB row(s); blob is deleted on failure (inside helper).
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let (id, variant_id) =
        db_insert_accompaniment(&state.db, state.blob.as_ref(), teacher_id, &title, &blob_key, &kind, now)
            .await?;

    // Step 7: For MIDI uploads, derive MusicXML + parts in the background so the
    // track selector is available immediately when the user next expands the card.
    if let FileKind::Midi = kind {
        let state2 = Arc::clone(&state);
        let midi_blob_key = blob_key.clone();
        tokio::spawn(async move {
            let midi = match state2.blob.get_bytes(&midi_blob_key).await {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(asset_id = id, error = %e, "midi_to_musicxml: failed to read MIDI blob");
                    return;
                }
            };
            let result = match state2.sidecar.midi_to_musicxml(midi).await {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(asset_id = id, error = %e, "midi_to_musicxml: sidecar call failed");
                    return;
                }
            };
            let xml_key = format!("{}.musicxml", uuid::Uuid::new_v4());
            if let Err(e) = state2.blob.put(&xml_key, Box::pin(std::io::Cursor::new(result.musicxml.to_vec()))).await {
                tracing::warn!(asset_id = id, error = %e, "midi_to_musicxml: blob put failed");
                return;
            }
            let parts_json = serde_json::to_string(&result.parts)
                .unwrap_or_else(|_| "[]".to_string());
            if let Err(e) = sqlx::query(
                "UPDATE accompaniments SET musicxml_blob_key = $1, parts_json = $2 WHERE id = $3",
            )
            .bind(&xml_key)
            .bind(&parts_json)
            .bind(id)
            .execute(&state2.db)
            .await
            {
                tracing::warn!(asset_id = id, error = %e, "midi_to_musicxml: db update failed");
                let _ = state2.blob.delete(&xml_key).await;
            } else {
                tracing::info!(asset_id = id, "midi_to_musicxml: musicxml and parts stored");
            }
        });
    }

    // Step 8: Return uniform upload response.
    let mut resp = serde_json::json!({ "id": id, "title": title, "kind": kind.kind_str() });
    if let Some(vid) = variant_id {
        resp["variant_id"] = serde_json::json!(vid);
    }
    Ok((StatusCode::CREATED, Json(resp)).into_response())
}

// ---------------------------------------------------------------------------
// Multi-PDF upload
// ---------------------------------------------------------------------------

/// POST /teach/:slug/library/assets/multi
/// Accepts multipart/form-data with `title` (text) + `pdf_1`, `pdf_2`, ... (files).
/// All files must be PDFs. Creates a single accompaniment asset backed by multiple PDF blobs.
pub(crate) async fn post_asset_multi(
    State(state): State<Arc<AppState>>,
    Path((slug,)): Path<(String,)>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;

    let max_bytes = state.config.accomp_upload_max_bytes as usize;
    let mut title: Option<String> = None;
    let mut pdf_blobs: Vec<Bytes> = Vec::new();

    while let Some(field) = multipart.next_field().await
        .map_err(|_| AppError::BadRequest("multipart parse error".into()))?
    {
        let name = field.name().unwrap_or("").to_string();
        if name == "title" {
            let t = field.text().await.map_err(|_| AppError::BadRequest("title read error".into()))?;
            title = Some(t.trim().to_string());
        } else if name.starts_with("pdf") {
            let data = field.bytes().await.map_err(|_| AppError::PayloadTooLarge)?;
            if data.len() > max_bytes {
                return Err(AppError::PayloadTooLarge);
            }
            if data.len() < 4 || &data[..4] != &PDF_MAGIC {
                return Err(AppError::UnsupportedFileType);
            }
            pdf_blobs.push(data);
        }
    }

    let title = title.filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("title required".into()))?;
    if title.len() > 255 {
        return Err(AppError::BadRequest("title exceeds 255 bytes".into()));
    }
    if pdf_blobs.is_empty() {
        return Err(AppError::BadRequest("at least one PDF required".into()));
    }

    // Store all blobs, rolling back on failure.
    let mut blob_keys: Vec<String> = Vec::with_capacity(pdf_blobs.len());
    for blob in &pdf_blobs {
        let key = format!("{}.pdf", uuid::Uuid::new_v4());
        if let Err(e) = state.blob.put(&key, Box::pin(std::io::Cursor::new(blob.to_vec()))).await {
            for k in &blob_keys { let _ = state.blob.delete(k).await; }
            return Err(AppError::Internal(e.to_string().into()));
        }
        blob_keys.push(key);
    }

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let first_key = &blob_keys[0];
    let extra_keys = &blob_keys[1..];

    let r: std::result::Result<(i64,), sqlx::Error> = sqlx::query_as(
        "INSERT INTO accompaniments (teacher_id, title, pdf_blob_key, extra_pdf_blob_keys, created_at)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(teacher_id)
    .bind(&title)
    .bind(first_key)
    .bind(extra_keys)
    .bind(now)
    .fetch_one(&state.db)
    .await;

    let id = match r {
        Ok((id,)) => id,
        Err(e) => {
            for k in &blob_keys { let _ = state.blob.delete(k).await; }
            return Err(AppError::Sqlx(e));
        }
    };

    Ok((StatusCode::CREATED, Json(serde_json::json!({
        "id": id,
        "title": title,
        "kind": "pdf",
        "part_count": blob_keys.len(),
    }))).into_response())
}

// ---------------------------------------------------------------------------
// Get asset detail
// ---------------------------------------------------------------------------

pub(crate) async fn get_asset(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;
    let ttl = Duration::from_secs(state.config.media_token_ttl_secs);

    let row: Option<(i64, String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, i64, String, Option<String>, Option<time::OffsetDateTime>, Option<time::OffsetDateTime>, Option<time::OffsetDateTime>)> =
        sqlx::query_as(
            "SELECT id, title, pdf_blob_key, midi_blob_key, musicxml_blob_key,
                    page_blob_keys_json, bar_coords_json, bar_timings_json,
                    score_page_blob_keys_json, parts_json, created_at,
                    omr_state, omr_error, omr_queued_at, omr_started_at, omr_finished_at
             FROM accompaniments
             WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
        )
        .bind(asset_id)
        .bind(teacher_id)
        .fetch_optional(&state.db)
        .await?;

    let (id, title, pdf_key, midi_key, musicxml_key, pages_json, coords_json, timings_json, score_pages_json, parts_json_opt, created_at, omr_state, omr_error, omr_queued_at, omr_started_at, omr_finished_at) =
        row.ok_or(AppError::NotFound)?;

    // has_midi: true when OMR has run (musicxml available) OR a raw MIDI was uploaded.
    // has_musicxml: true only when OMR has run — required for score SVG rendering.
    let has_midi = musicxml_key.is_some() || midi_key.is_some();
    let has_musicxml = musicxml_key.is_some();

    // Deserialize cached parts list (populated after OMR).
    // If parts_json is missing but musicxml exists (asset OMR'd before migration 0012),
    // spawn a background task to lazily populate it so the next expand shows part pickers.
    let parts: Vec<serde_json::Value> = parts_json_opt
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    if parts.is_empty() {
        if let Some(ref xml_key) = musicxml_key {
            let state2 = Arc::clone(&state);
            let xml_key2 = xml_key.clone();
            tokio::spawn(async move {
                let xml_bytes = match state2.blob.get_bytes(&xml_key2).await {
                    Ok(b) => b,
                    Err(_) => return,
                };
                let part_infos = match state2.sidecar.list_parts_from_musicxml(xml_bytes).await {
                    Ok(p) => p,
                    Err(_) => return,
                };
                if let Ok(json) = serde_json::to_string(&part_infos) {
                    let _ = sqlx::query(
                        "UPDATE accompaniments SET parts_json = $1 WHERE id = $2 AND parts_json IS NULL",
                    )
                    .bind(&json)
                    .bind(id)
                    .execute(&state2.db)
                    .await;
                }
            });
        }
    }

    // Issue media tokens for page images.
    let page_keys: Vec<String> = pages_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let page_tokens: Vec<String> = page_keys
        .iter()
        .map(|k| state.media_tokens.insert(k.clone(), ttl, false))
        .collect();

    // Issue media tokens for asset-level score SVG pages (full-score view).
    let score_page_keys: Vec<String> = score_pages_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let score_page_tokens: Vec<String> = score_page_keys
        .iter()
        .map(|k| state.media_tokens.insert(k.clone(), ttl, false))
        .collect();

    // Issue media tokens for WAV variants and per-variant score pages.
    let variants_db: Vec<(i64, String, String, i32, i32, i32, Option<f64>, Option<String>, Option<String>, Option<String>, i64)> =
        sqlx::query_as(
            "SELECT id, label, wav_blob_key, tempo_pct, transpose_semitones,
                    respect_repeats, duration_s, score_page_blob_keys_json,
                    score_bar_coords_json, score_render_status, created_at
             FROM accompaniment_variants
             WHERE accompaniment_id = $1 AND deleted_at IS NULL
             ORDER BY created_at DESC",
        )
        .bind(id)
        .fetch_all(&state.db)
        .await?;

    let variants: Vec<VariantView> = variants_db
        .into_iter()
        .map(|(vid, label, wav_key, tempo_pct, transpose, repeats, duration_s, v_score_pages_json, v_bar_coords_json, v_render_status, vcreated)| {
            let token = state.media_tokens.insert(wav_key, ttl, false);
            // Issue media tokens for per-variant score SVG pages.
            let v_score_keys: Vec<String> = v_score_pages_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            let v_score_page_tokens: Vec<String> = v_score_keys
                .iter()
                .map(|k| state.media_tokens.insert(k.clone(), ttl, false))
                .collect();
            let score_bar_coords: serde_json::Value = v_bar_coords_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(serde_json::Value::Array(vec![]));
            VariantView {
                id: vid,
                label,
                token,
                tempo_pct,
                transpose_semitones: transpose,
                respect_repeats: repeats != 0,
                duration_s,
                score_page_tokens: v_score_page_tokens,
                score_bar_coords,
                score_render_status: v_render_status.unwrap_or_else(|| "pending".to_string()),
                created_at: vcreated,
            }
        })
        .collect();

    let bar_coords: serde_json::Value = coords_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(serde_json::Value::Array(vec![]));
    let bar_timings: serde_json::Value = timings_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(serde_json::Value::Array(vec![]));

    let omr_fields = map_omr_fields(
        id, &omr_state, omr_error, omr_queued_at, omr_started_at, omr_finished_at, &state.db,
    ).await?;

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(AssetDetail {
            id,
            title,
            has_pdf: pdf_key.is_some(),
            has_midi,
            has_musicxml,
            parts,
            page_tokens,
            score_page_tokens,
            bar_coords,
            bar_timings,
            variants,
            created_at,
            omr_state: omr_fields.omr_state,
            omr_error: omr_fields.omr_error,
            omr_queued_at: omr_fields.omr_queued_at,
            omr_started_at: omr_fields.omr_started_at,
            omr_finished_at: omr_fields.omr_finished_at,
            queue_position: omr_fields.queue_position,
        }),
    )
        .into_response())
}

async fn map_omr_fields(
    asset_id: i64,
    omr_state: &str,
    omr_error: Option<String>,
    omr_queued_at: Option<time::OffsetDateTime>,
    omr_started_at: Option<time::OffsetDateTime>,
    omr_finished_at: Option<time::OffsetDateTime>,
    db: &sqlx::PgPool,
) -> Result<OmrFields> {
    let fmt = |dt: Option<time::OffsetDateTime>| {
        dt.map(|t| t.format(&time::format_description::well_known::Rfc3339).unwrap_or_default())
    };
    let queue_position: Option<i64> = if omr_state == "queued" {
        queue_position(db, asset_id).await?
    } else {
        None
    };
    Ok(OmrFields {
        omr_state: omr_state.to_string(),
        omr_error,
        omr_queued_at: fmt(omr_queued_at),
        omr_started_at: fmt(omr_started_at),
        omr_finished_at: fmt(omr_finished_at),
        queue_position,
    })
}

// ---------------------------------------------------------------------------
// Delete asset (soft)
// ---------------------------------------------------------------------------

pub(crate) async fn delete_asset(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    // Collect blob keys for token invalidation before soft-deleting.
    let row: Option<(Option<String>, Vec<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT pdf_blob_key, extra_pdf_blob_keys, midi_blob_key, page_blob_keys_json
         FROM accompaniments
         WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;

    let (pdf_key, extra_pdf_keys, midi_key, pages_json) = row.ok_or(AppError::NotFound)?;

    let variant_wav_keys: Vec<(String,)> = sqlx::query_as(
        "SELECT wav_blob_key FROM accompaniment_variants
         WHERE accompaniment_id = $1 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .fetch_all(&state.db)
    .await?;

    // Soft-delete asset and all its variants.
    sqlx::query("UPDATE accompaniments SET deleted_at = $1 WHERE id = $2 AND teacher_id = $3")
        .bind(now)
        .bind(asset_id)
        .bind(teacher_id)
        .execute(&state.db)
        .await?;

    sqlx::query(
        "UPDATE accompaniment_variants SET deleted_at = $1
         WHERE accompaniment_id = $2",
    )
    .bind(now)
    .bind(asset_id)
    .execute(&state.db)
    .await?;

    // Invalidate all tokens for the deleted blobs.
    let mut all_keys: Vec<String> = Vec::new();
    if let Some(k) = pdf_key { all_keys.push(k); }
    all_keys.extend(extra_pdf_keys);
    if let Some(k) = midi_key { all_keys.push(k); }
    let page_keys: Vec<String> = pages_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    all_keys.extend(page_keys);
    all_keys.extend(variant_wav_keys.into_iter().map(|(k,)| k));
    state.media_tokens.invalidate_by_blob_keys(&all_keys);

    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Enqueue OMR (DB-backed queue — Sprint 33)
// ---------------------------------------------------------------------------

/// POST /teach/:slug/library/assets/:id/parts
/// Enqueues an OMR job. Returns 202 when newly queued, 200 when already queued/running
/// (idempotent), or 409 when already done. Asset must have a pdf_blob_key (422 otherwise).
pub(crate) async fn post_parts(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;

    // Validate PDF presence before enqueueing (422 for assets with no PDF).
    require_pdf_key(&state, asset_id, teacher_id).await?;

    // Atomic enqueue: only transitions not_started or failed → queued.
    let updated: Option<(i64,)> = sqlx::query_as(
        "UPDATE accompaniments
            SET omr_state    = 'queued',
                omr_queued_at = NOW(),
                omr_error     = NULL
          WHERE id = $1
            AND teacher_id = $2
            AND deleted_at IS NULL
            AND omr_state IN ('not_started', 'failed')
        RETURNING id",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;

    if updated.is_some() {
        // Row just enqueued — compute queue position.
        let pos = queue_position(&state.db, asset_id).await?;
        return Ok((
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "omr_state": "queued", "queue_position": pos })),
        ).into_response());
    }

    // Zero rows updated — row is already queued, running, or done (or 404).
    let row: Option<(String, Option<i64>)> = sqlx::query_as(
        "SELECT omr_state,
                CASE WHEN omr_state = 'queued' THEN (
                    SELECT COUNT(*) FROM accompaniments AS q
                     WHERE q.omr_state = 'queued'
                       AND q.deleted_at IS NULL
                       AND (q.omr_queued_at, q.id) <= (a.omr_queued_at, a.id)
                ) ELSE NULL END
           FROM accompaniments a
          WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;

    match row {
        None => Err(AppError::NotFound),
        Some((ref s, _)) if s == "done" => Ok((
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "omr_state": "done" })),
        ).into_response()),
        Some((state_str, pos)) => Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "omr_state": state_str, "queue_position": pos })),
        ).into_response()),
    }
}

async fn queue_position(db: &sqlx::PgPool, asset_id: i64) -> Result<Option<i64>> {
    let pos: Option<(Option<i64>,)> = sqlx::query_as(
        "SELECT CASE WHEN a.omr_state = 'queued' THEN (
            SELECT COUNT(*) FROM accompaniments AS q
             WHERE q.omr_state = 'queued'
               AND q.deleted_at IS NULL
               AND (q.omr_queued_at, q.id) <= (a.omr_queued_at, a.id)
         ) ELSE NULL END
           FROM accompaniments a WHERE id = $1",
    )
    .bind(asset_id)
    .fetch_optional(db)
    .await?;
    Ok(pos.and_then(|(p,)| p))
}

// ---------------------------------------------------------------------------
// Extract MIDI + compute bar timings
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct MidiRequest {
    part_indices: Vec<usize>,
}

pub(crate) async fn post_midi(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(req): Json<MidiRequest>,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;

    if req.part_indices.len() > 32 {
        return Err(AppError::BadRequest(
            "too many part_indices (max 32)".into(),
        ));
    }

    // Use cached MusicXML from a prior OMR run to avoid re-running Audiveris.
    let musicxml = get_cached_musicxml_or_rerun_omr(&state, asset_id, teacher_id).await?;

    let midi = state
        .sidecar
        .extract_midi(musicxml, &req.part_indices)
        .await?;
    let timings = state.sidecar.bar_timings(midi.clone()).await?;

    let timings_json =
        serde_json::to_string(&timings).map_err(|_| AppError::Internal("timings json".into()))?;
    if timings_json.len() > BAR_TIMINGS_LIMIT {
        return Err(AppError::BadRequest(
            "bar timings JSON exceeds 100 KB limit".into(),
        ));
    }

    // Store MIDI blob; compensate on DB failure.
    let midi_key = format!("{}.mid", uuid::Uuid::new_v4());
    state
        .blob
        .put(&midi_key, Box::pin(std::io::Cursor::new(midi.to_vec())))
        .await
        .map_err(|e| AppError::Internal(e.to_string().into()))?;

    // Invalidate any previous MIDI token (old key may change).
    let old_key: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT midi_blob_key FROM accompaniments WHERE id = $1 AND teacher_id = $2",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;
    if let Some((Some(old),)) = old_key {
        state.media_tokens.invalidate_by_blob_keys(&[old.clone()]);
        let _ = state.blob.delete(&old).await;
    }

    let part_indices_json = serde_json::to_string(&req.part_indices)
        .map_err(|_| AppError::Internal("part_indices json".into()))?;

    let update = sqlx::query(
        "UPDATE accompaniments SET midi_blob_key = $1, bar_timings_json = $2, part_indices_json = $3
         WHERE id = $4 AND teacher_id = $5 AND deleted_at IS NULL",
    )
    .bind(&midi_key)
    .bind(&timings_json)
    .bind(&part_indices_json)
    .bind(asset_id)
    .bind(teacher_id)
    .execute(&state.db)
    .await;

    if let Err(e) = update {
        let _ = state.blob.delete(&midi_key).await;
        return Err(AppError::Sqlx(e));
    }

    // Spawn background task: fetch MusicXML, render SVG pages via sidecar, store blobs.
    {
        let state2 = Arc::clone(&state);
        let part_indices = req.part_indices.clone();
        tokio::spawn(async move {
            let musicxml_bytes = match get_cached_musicxml_or_rerun_omr(&state2, asset_id, teacher_id).await {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(asset_id, error = %e, "render_score: could not get musicxml");
                    return;
                }
            };
            let result = match state2.sidecar.render_score(musicxml_bytes, &part_indices, 0).await {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(asset_id, error = %e, "render_score: sidecar call failed");
                    return;
                }
            };
            let mut score_keys: Vec<String> = Vec::with_capacity(result.pages.len());
            for (_, svg_bytes) in &result.pages {
                let k = format!("{}.svg", uuid::Uuid::new_v4());
                if let Err(e) = state2.blob.put(&k, Box::pin(std::io::Cursor::new(svg_bytes.to_vec()))).await {
                    tracing::warn!(asset_id, error = %e, "render_score: blob put failed");
                    return;
                }
                score_keys.push(k);
            }
            let score_keys_json = match serde_json::to_string(&score_keys) {
                Ok(j) => j,
                Err(_) => return,
            };
            if let Err(e) = sqlx::query(
                "UPDATE accompaniments SET score_page_blob_keys_json = $1 WHERE id = $2",
            )
            .bind(&score_keys_json)
            .bind(asset_id)
            .execute(&state2.db)
            .await
            {
                tracing::warn!(asset_id, error = %e, "render_score: db update failed");
            } else {
                tracing::info!(asset_id, pages = score_keys.len(), "render_score: score pages stored");
            }
        });
    }

    Ok((StatusCode::OK, Json(serde_json::json!({ "bar_count": timings.len() }))).into_response())
}

// ---------------------------------------------------------------------------
// Rasterise pages
// ---------------------------------------------------------------------------

pub(crate) async fn post_rasterise(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;

    let row: Option<(Option<String>, Vec<String>, Option<String>)> = sqlx::query_as(
        "SELECT pdf_blob_key, extra_pdf_blob_keys, bar_coords_json
         FROM accompaniments
         WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;
    let (pdf_key_opt, extra_keys, existing_coords_json) = row.ok_or(AppError::NotFound)?;
    let pdf_key = pdf_key_opt.ok_or_else(|| AppError::BadRequest("asset has no PDF".into()))?;

    let all_pdf_keys: Vec<String> = std::iter::once(pdf_key)
        .chain(extra_keys)
        .collect();

    // Rasterise all PDFs in order; bar_coords from OMR are reused when available.
    let (coords_json, pages) = if all_pdf_keys.len() == 1 {
        let pdf = state.blob.get_bytes(&all_pdf_keys[0]).await
            .map_err(|_| AppError::Internal("pdf blob read".into()))?;
        if let Some(cj) = existing_coords_json {
            let pages = state.sidecar.rasterise(pdf, 150).await?;
            (cj, pages)
        } else {
            let (coords_result, pages_result) = tokio::join!(
                state.sidecar.bar_coords(pdf.clone()),
                state.sidecar.rasterise(pdf, 150),
            );
            let coords = coords_result?;
            let pages = pages_result?;
            let cj = serde_json::to_string(&coords)
                .map_err(|_| AppError::Internal("coords json".into()))?;
            if cj.len() > BAR_COORDS_LIMIT {
                return Err(AppError::BadRequest("bar coords JSON exceeds 500 KB limit".into()));
            }
            (cj, pages)
        }
    } else {
        // Multi-PDF: bar_coords must already exist from omr-multi.
        let cj = existing_coords_json.ok_or_else(||
            AppError::BadRequest("multi-PDF asset requires OMR before rasterise".into())
        )?;
        let mut all_pages: Vec<(String, Bytes)> = Vec::new();
        for key in &all_pdf_keys {
            let pdf = state.blob.get_bytes(key).await
                .map_err(|_| AppError::Internal("pdf blob read".into()))?;
            let pages = state.sidecar.rasterise(pdf, 150).await?;
            all_pages.extend(pages);
        }
        // Re-sequence filenames (each /rasterise call returns page_0001.png etc.)
        let all_pages: Vec<(String, Bytes)> = all_pages.into_iter().enumerate()
            .map(|(i, (_, b))| (format!("page_{:04}.png", i + 1), b))
            .collect();
        (cj, all_pages)
    };

    // Store page image blobs, collecting their keys.
    let mut page_keys: Vec<String> = Vec::with_capacity(pages.len());
    for (_, page_bytes) in &pages {
        let k = format!("{}.png", uuid::Uuid::new_v4());
        state
            .blob
            .put(&k, Box::pin(std::io::Cursor::new(page_bytes.to_vec())))
            .await
            .map_err(|e| AppError::Internal(e.to_string().into()))?;
        page_keys.push(k);
    }

    let page_keys_json = serde_json::to_string(&page_keys)
        .map_err(|_| AppError::Internal("page keys json".into()))?;
    if page_keys_json.len() > PAGE_KEYS_LIMIT {
        for k in &page_keys {
            let _ = state.blob.delete(k).await;
        }
        return Err(AppError::BadRequest(
            "page blob keys JSON exceeds 10 KB limit".into(),
        ));
    }

    // Invalidate old page tokens and delete old page blobs.
    let old_pages: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT page_blob_keys_json FROM accompaniments WHERE id = $1 AND teacher_id = $2",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;
    if let Some((Some(old_json),)) = old_pages {
        let old_keys: Vec<String> = serde_json::from_str(&old_json).unwrap_or_default();
        state.media_tokens.invalidate_by_blob_keys(&old_keys);
        for k in old_keys {
            let _ = state.blob.delete(&k).await;
        }
    }

    sqlx::query(
        "UPDATE accompaniments SET page_blob_keys_json = $1, bar_coords_json = $2
         WHERE id = $3 AND teacher_id = $4 AND deleted_at IS NULL",
    )
    .bind(&page_keys_json)
    .bind(&coords_json)
    .bind(asset_id)
    .bind(teacher_id)
    .execute(&state.db)
    .await?;

    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "page_count": pages.len() })),
    )
        .into_response())
}

// ---------------------------------------------------------------------------
// Create WAV variant
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct VariantRequest {
    label: String,
    tempo_pct: i32,
    transpose_semitones: i32,
    #[serde(default)]
    respect_repeats: bool,
    /// Optional part selection for per-variant MIDI extraction.
    /// When provided (and musicxml is available), fresh MIDI is extracted for this
    /// specific part combination rather than using the asset-level MIDI.
    part_indices: Option<Vec<usize>>,
}

pub(crate) async fn post_variant(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(req): Json<VariantRequest>,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;

    if req.label.trim().is_empty() {
        return Err(AppError::BadRequest("label must not be empty".into()));
    }
    if req.label.len() > 255 {
        return Err(AppError::BadRequest("label exceeds 255 bytes".into()));
    }
    if req.tempo_pct < 25 || req.tempo_pct > 300 {
        return Err(AppError::BadRequest(
            "tempo_pct must be between 25 and 300".into(),
        ));
    }
    if req.transpose_semitones < -12 || req.transpose_semitones > 12 {
        return Err(AppError::BadRequest(
            "transpose_semitones must be between -12 and 12".into(),
        ));
    }

    // Determine whether to use per-variant MIDI extraction (via musicxml) or fall back
    // to the asset-level pre-extracted MIDI blob.
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT musicxml_blob_key, midi_blob_key FROM accompaniments
         WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;
    let (musicxml_key_opt, asset_midi_key_opt) = row.ok_or(AppError::NotFound)?;

    // Decide which MIDI path to take.
    // Use per-variant extraction when part_indices is given AND musicxml is available.
    let use_per_variant = req.part_indices.is_some() && musicxml_key_opt.is_some();

    let (midi, variant_midi_key, variant_timings_json, variant_part_indices_json) = if use_per_variant {
        let part_indices = req.part_indices.as_deref().unwrap_or(&[]);
        let musicxml = get_cached_musicxml_or_rerun_omr(&state, asset_id, teacher_id).await?;
        let midi = state
            .sidecar
            .extract_midi(musicxml, part_indices)
            .await?;
        let timings = state.sidecar.bar_timings(midi.clone()).await?;
        let timings_json = serde_json::to_string(&timings)
            .map_err(|_| AppError::Internal("timings json".into()))?;
        let part_indices_json = serde_json::to_string(part_indices)
            .map_err(|_| AppError::Internal("part_indices json".into()))?;
        // Store the per-variant MIDI blob.
        let midi_key = format!("{}.mid", uuid::Uuid::new_v4());
        state
            .blob
            .put(&midi_key, Box::pin(std::io::Cursor::new(midi.to_vec())))
            .await
            .map_err(|e| AppError::Internal(e.to_string().into()))?;
        (midi, Some(midi_key), Some(timings_json), Some(part_indices_json))
    } else {
        // Fall back to asset-level MIDI.
        let midi_key = asset_midi_key_opt
            .ok_or_else(|| AppError::BadRequest("asset has no MIDI — run /midi first".into()))?;
        let midi = state
            .blob
            .get_bytes(&midi_key)
            .await
            .map_err(|_| AppError::Internal("midi blob read".into()))?;
        (midi, None, None, None)
    };

    let wav = state
        .sidecar
        .synthesise(SynthesiseRequest {
            midi,
            tempo_pct: req.tempo_pct,
            transpose_semitones: req.transpose_semitones,
            respect_repeats: req.respect_repeats,
        })
        .await?;

    let wav_key = format!("{}.wav", uuid::Uuid::new_v4());
    state
        .blob
        .put(&wav_key, Box::pin(std::io::Cursor::new(wav.to_vec())))
        .await
        .map_err(|e| AppError::Internal(e.to_string().into()))?;

    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let insert: std::result::Result<(i64,), sqlx::Error> = sqlx::query_as(
        "INSERT INTO accompaniment_variants
           (accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones,
            respect_repeats, midi_blob_key, bar_timings_json, part_indices_json,
            score_render_status, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'pending', $10) RETURNING id",
    )
    .bind(asset_id)
    .bind(&req.label)
    .bind(&wav_key)
    .bind(req.tempo_pct)
    .bind(req.transpose_semitones)
    .bind(if req.respect_repeats { 1i32 } else { 0i32 })
    .bind(&variant_midi_key)
    .bind(&variant_timings_json)
    .bind(&variant_part_indices_json)
    .bind(now)
    .fetch_one(&state.db)
    .await;

    let (vid,) = match insert {
        Ok(row) => row,
        Err(e) => {
            let _ = state.blob.delete(&wav_key).await;
            if let Some(ref mk) = variant_midi_key {
                let _ = state.blob.delete(mk).await;
            }
            return Err(AppError::Sqlx(e));
        }
    };

    // Spawn background task: render per-variant score SVG pages whenever musicxml is available.
    // This covers both the per-variant path (part_indices provided) and the asset-MIDI fallback
    // (no part_indices — renders all parts with the requested transpose).
    if musicxml_key_opt.is_some() {
        let part_indices = req.part_indices.clone().unwrap_or_default();
        spawn_variant_score_render(Arc::clone(&state), asset_id, teacher_id, vid, part_indices, req.transpose_semitones);
    }

    let ttl = Duration::from_secs(state.config.media_token_ttl_secs);
    let wav_token = state.media_tokens.insert(wav_key, ttl, false);

    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "id": vid, "label": req.label, "token": wav_token })),
    )
        .into_response())
}

// ---------------------------------------------------------------------------
// Retry variant score render
// ---------------------------------------------------------------------------

/// POST /teach/:slug/assets/:asset_id/variants/:variant_id/render-score
/// Re-queues a failed or stuck score render for the given variant.
/// Returns 200 {"status":"done"} if already done, or 202 {"status":"queued"}.
pub(crate) async fn post_retry_variant_score(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id, variant_id)): Path<(String, i64, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;

    // Verify the variant belongs to this teacher's asset.
    let row: Option<(Option<String>, Option<String>, Option<String>, i32)> = sqlx::query_as(
        "SELECT v.score_render_status, v.part_indices_json, v.score_page_blob_keys_json, v.transpose_semitones
         FROM accompaniment_variants v
         JOIN accompaniments a ON a.id = v.accompaniment_id
         WHERE v.id = $1 AND v.accompaniment_id = $2 AND a.teacher_id = $3
           AND v.deleted_at IS NULL AND a.deleted_at IS NULL",
    )
    .bind(variant_id)
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;

    let (render_status_opt, part_indices_json_opt, score_pages_opt, transpose_semitones) = row.ok_or(AppError::NotFound)?;
    let render_status = render_status_opt.as_deref().unwrap_or("pending");

    // If already done, return immediately.
    if render_status == "done" && score_pages_opt.as_deref().map(|s| s != "[]").unwrap_or(false) {
        return Ok((StatusCode::OK, Json(serde_json::json!({"status": "done"}))).into_response());
    }

    // Reset to pending and re-spawn.
    sqlx::query(
        "UPDATE accompaniment_variants SET score_render_status = 'pending' WHERE id = $1",
    )
    .bind(variant_id)
    .execute(&state.db)
    .await?;

    let part_indices: Vec<usize> = part_indices_json_opt
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    spawn_variant_score_render(Arc::clone(&state), asset_id, teacher_id, variant_id, part_indices, transpose_semitones);

    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({"status": "queued"}))).into_response())
}

// ---------------------------------------------------------------------------
// Delete variant (soft)
// ---------------------------------------------------------------------------

pub(crate) async fn delete_variant(
    State(state): State<Arc<AppState>>,
    Path((slug, asset_id, variant_id)): Path<(String, i64, i64)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    require_slug_owner(&state, teacher_id, &slug).await?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    // Confirm asset ownership, then find variant.
    let variant_row: Option<(String,)> = sqlx::query_as(
        "SELECT v.wav_blob_key
         FROM accompaniment_variants v
         JOIN accompaniments a ON a.id = v.accompaniment_id
         WHERE v.id = $1 AND v.accompaniment_id = $2 AND a.teacher_id = $3
           AND v.deleted_at IS NULL AND a.deleted_at IS NULL",
    )
    .bind(variant_id)
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;

    let (wav_key,) = variant_row.ok_or(AppError::NotFound)?;

    sqlx::query(
        "UPDATE accompaniment_variants SET deleted_at = $1
         WHERE id = $2 AND accompaniment_id = $3",
    )
    .bind(now)
    .bind(variant_id)
    .bind(asset_id)
    .execute(&state.db)
    .await?;

    state.media_tokens.invalidate_by_blob_keys(&[wav_key]);

    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Media token delivery
// ---------------------------------------------------------------------------

pub(crate) async fn get_media(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    let (blob_key, no_cache) = state
        .media_tokens
        .get_entry(&token)
        .ok_or(AppError::NotFound)?;

    let data: Bytes = state
        .blob
        .get_bytes(&blob_key)
        .await
        .map_err(|_| AppError::NotFound)?;

    let content_type = mime_for_key(&blob_key);
    let cache_control: &'static str = if no_cache { "no-store" } else { "private, max-age=300" };
    let total = data.len();

    // Parse an optional Range header. Mobile Safari (and other clients) require
    // Range support to seek audio before playback starts.
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("bytes="))
        .and_then(|s| {
            let mut parts = s.splitn(2, '-');
            let start: usize = parts.next()?.parse().ok()?;
            let end: usize = parts
                .next()
                .and_then(|e| if e.is_empty() { None } else { e.parse().ok() })
                .unwrap_or(total.saturating_sub(1));
            if start <= end && end < total { Some((start, end)) } else { None }
        });

    match range {
        Some((start, end)) => {
            let content_range =
                format!("bytes {start}-{end}/{total}");
            let slice = data.slice(start..=end);
            Ok((
                StatusCode::PARTIAL_CONTENT,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
                    (header::CACHE_CONTROL, HeaderValue::from_static(cache_control)),
                    (header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
                    (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
                    (
                        header::CONTENT_RANGE,
                        HeaderValue::from_str(&content_range).unwrap(),
                    ),
                ],
                Body::from(slice),
            )
                .into_response())
        }
        None => {
            // Return 416 if there was a Range header but we couldn't parse it
            // (malformed or out-of-bounds). No Range header → full 200 response.
            if headers.contains_key(header::RANGE) {
                return Ok((
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(
                        header::CONTENT_RANGE,
                        HeaderValue::from_str(&format!("bytes */{total}")).unwrap(),
                    )],
                    Body::empty(),
                )
                    .into_response());
            }
            Ok((
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
                    (header::CACHE_CONTROL, HeaderValue::from_static(cache_control)),
                    (header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
                    (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
                ],
                Body::from(data),
            )
                .into_response())
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub(crate) async fn require_auth(state: &AppState, headers: &HeaderMap) -> Result<i64> {
    resolve_teacher_from_cookie(&state.db, headers)
        .await
        .ok_or(AppError::Unauthorized)
}

pub(crate) async fn require_slug_owner(state: &AppState, teacher_id: i64, raw_slug: &str) -> Result<()> {
    let slug = validate(raw_slug).map_err(|_| AppError::NotFound)?;
    let (owned,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM teachers WHERE id = $1 AND slug = $2",
    )
    .bind(teacher_id)
    .bind(&slug)
    .fetch_one(&state.db)
    .await?;
    if owned == 0 {
        return Err(AppError::Forbidden);
    }
    Ok(())
}

async fn require_pdf_key(state: &AppState, asset_id: i64, teacher_id: i64) -> Result<String> {
    let row: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT pdf_blob_key FROM accompaniments
         WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;

    match row {
        None => Err(AppError::NotFound),
        Some((None,)) => Err(AppError::BadRequest("asset has no PDF".into())),
        Some((Some(k),)) => Ok(k),
    }
}

/// Returns (pdf_blob_key, Option<bar_coords_json>) for post_rasterise.
async fn require_pdf_key_and_coords(
    state: &AppState,
    asset_id: i64,
    teacher_id: i64,
) -> Result<(String, Option<String>)> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT pdf_blob_key, bar_coords_json FROM accompaniments
         WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;
    match row {
        None => Err(AppError::NotFound),
        Some((None, _)) => Err(AppError::BadRequest("asset has no PDF".into())),
        Some((Some(k), coords)) => Ok((k, coords)),
    }
}

/// Returns cached MusicXML bytes from blob if available, otherwise re-runs OMR on the PDF.
async fn get_cached_musicxml_or_rerun_omr(
    state: &AppState,
    asset_id: i64,
    teacher_id: i64,
) -> Result<bytes::Bytes> {
    let row: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT musicxml_blob_key, pdf_blob_key, midi_blob_key FROM accompaniments
         WHERE id = $1 AND teacher_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(teacher_id)
    .fetch_optional(&state.db)
    .await?;

    match row {
        None => Err(AppError::NotFound),
        Some((Some(xml_key), _, _)) => {
            match state.blob.get_bytes(&xml_key).await {
                Ok(b) => Ok(b),
                Err(crate::blob::BlobError::NotFound) => {
                    // Blob gone (e.g. pre-Sprint-22 upload) — fall back to OMR.
                    tracing::warn!(asset_id, "musicxml blob missing, re-running OMR");
                    rerun_omr_from_pdf(state, asset_id, teacher_id).await
                }
                Err(e) => Err(AppError::Internal(e.to_string().into())),
            }
        }
        Some((None, Some(_), _)) => {
            // PDF present but OMR not yet run (or predates Sprint 23).
            rerun_omr_from_pdf(state, asset_id, teacher_id).await
        }
        Some((None, None, Some(midi_key))) => {
            // MIDI-only asset: background conversion not yet stored. Convert on the fly
            // and cache the result so subsequent calls are instant.
            let midi = state.blob.get_bytes(&midi_key)
                .await
                .map_err(|_| AppError::Internal("midi blob read".into()))?;
            let result = state.sidecar.midi_to_musicxml(midi).await?;
            let xml_key = format!("{}.musicxml", uuid::Uuid::new_v4());
            if state.blob.put(&xml_key, Box::pin(std::io::Cursor::new(result.musicxml.to_vec()))).await.is_ok() {
                let parts_json = serde_json::to_string(&result.parts)
                    .unwrap_or_else(|_| "[]".to_string());
                let _ = sqlx::query(
                    "UPDATE accompaniments SET musicxml_blob_key = $1, parts_json = $2 WHERE id = $3",
                )
                .bind(&xml_key)
                .bind(&parts_json)
                .bind(asset_id)
                .execute(&state.db)
                .await;
            }
            Ok(result.musicxml)
        }
        Some((None, None, None)) => Err(AppError::BadRequest("asset has no PDF or MIDI".into())),
    }
}

async fn rerun_omr_from_pdf(
    state: &AppState,
    asset_id: i64,
    teacher_id: i64,
) -> Result<bytes::Bytes> {
    let pdf_key = require_pdf_key(state, asset_id, teacher_id).await?;
    let pdf = state
        .blob
        .get_bytes(&pdf_key)
        .await
        .map_err(|_| AppError::Internal("pdf blob read".into()))?;
    let omr = state.sidecar.omr(pdf).await?;
    Ok(omr.musicxml)
}

fn mime_for_key(key: &str) -> &'static str {
    if key.ends_with(".wav") {
        "audio/wav"
    } else if key.ends_with(".mp3") {
        "audio/mpeg"
    } else if key.ends_with(".mp4") {
        "video/mp4"
    } else if key.ends_with(".png") {
        "image/png"
    } else if key.ends_with(".mid") {
        "audio/midi"
    } else if key.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "application/octet-stream"
    }
}

// ---------------------------------------------------------------------------
// Background score render — shared spawn helper
// ---------------------------------------------------------------------------

/// Spawns a background task to render per-variant score SVG pages.
/// Used by both post_variant and post_retry_variant_score / recover_pending_score_renders.
fn spawn_variant_score_render(
    state: Arc<AppState>,
    asset_id: i64,
    teacher_id: i64,
    vid: i64,
    part_indices: Vec<usize>,
    transpose_semitones: i32,
) {
    tokio::spawn(async move {
        let _ = sqlx::query(
            "UPDATE accompaniment_variants SET score_render_status = 'rendering' WHERE id = $1",
        )
        .bind(vid)
        .execute(&state.db)
        .await;

        let musicxml_bytes = match get_cached_musicxml_or_rerun_omr(&state, asset_id, teacher_id).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(asset_id, variant_id = vid, error = %e, "variant render_score: could not get musicxml");
                let _ = sqlx::query(
                    "UPDATE accompaniment_variants SET score_render_status = 'failed' WHERE id = $1",
                )
                .bind(vid)
                .execute(&state.db)
                .await;
                return;
            }
        };
        let result = match state.sidecar.render_score(musicxml_bytes, &part_indices, transpose_semitones).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(asset_id, variant_id = vid, error = %e, "variant render_score: sidecar call failed");
                let _ = sqlx::query(
                    "UPDATE accompaniment_variants SET score_render_status = 'failed' WHERE id = $1",
                )
                .bind(vid)
                .execute(&state.db)
                .await;
                return;
            }
        };
        let mut score_keys: Vec<String> = Vec::with_capacity(result.pages.len());
        for (_, svg_bytes) in &result.pages {
            let k = format!("{}.svg", uuid::Uuid::new_v4());
            if let Err(e) = state.blob.put(&k, Box::pin(std::io::Cursor::new(svg_bytes.to_vec()))).await {
                tracing::warn!(asset_id, variant_id = vid, error = %e, "variant render_score: blob put failed");
                let _ = sqlx::query(
                    "UPDATE accompaniment_variants SET score_render_status = 'failed' WHERE id = $1",
                )
                .bind(vid)
                .execute(&state.db)
                .await;
                return;
            }
            score_keys.push(k);
        }
        let score_keys_json = match serde_json::to_string(&score_keys) { Ok(j) => j, Err(_) => return };
        let coords_json = serde_json::to_string(&result.bar_coords).unwrap_or_else(|_| "[]".to_string());
        if let Err(e) = sqlx::query(
            "UPDATE accompaniment_variants
             SET score_page_blob_keys_json = $1, score_bar_coords_json = $2,
                 score_render_status = 'done'
             WHERE id = $3",
        )
        .bind(&score_keys_json)
        .bind(&coords_json)
        .bind(vid)
        .execute(&state.db)
        .await
        {
            tracing::warn!(asset_id, variant_id = vid, error = %e, "variant render_score: db update failed");
        } else {
            tracing::info!(asset_id, variant_id = vid, pages = score_keys.len(), "variant render_score: score pages stored");
        }
    });
}

// ---------------------------------------------------------------------------
// Startup recovery
// ---------------------------------------------------------------------------

/// Re-queues any variant score renders that were interrupted by a server restart.
/// Called at startup, before the HTTP server begins accepting requests.
pub async fn recover_pending_score_renders(state: Arc<AppState>) {
    let rows: Vec<(i64, Option<String>, i64, i64, i32)> = match sqlx::query_as(
        "SELECT v.id, v.part_indices_json, a.teacher_id, a.id as asset_id, v.transpose_semitones
         FROM accompaniment_variants v
         JOIN accompaniments a ON a.id = v.accompaniment_id
         WHERE v.score_render_status IN ('pending', 'rendering')
           AND v.score_page_blob_keys_json IS NULL
           AND v.part_indices_json IS NOT NULL
           AND v.deleted_at IS NULL
           AND a.deleted_at IS NULL
           AND a.musicxml_blob_key IS NOT NULL",
    )
    .fetch_all(&state.db)
    .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(error = %e, "startup recovery: failed to query stuck score renders");
            return;
        }
    };

    let n = rows.len();
    if n > 0 {
        tracing::info!(count = n, "startup recovery: re-queuing variant score renders");
    }

    for (variant_id, part_indices_json, teacher_id, asset_id, transpose_semitones) in rows {
        let part_indices: Vec<usize> = part_indices_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        spawn_variant_score_render(Arc::clone(&state), asset_id, teacher_id, variant_id, part_indices, transpose_semitones);
    }
}
