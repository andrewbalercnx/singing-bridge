// File: server/src/http/student_library.rs
// Purpose: Student personal library endpoints — upload, list, delete, title rename, media token.
// Role: POST /api/student/library/upload, GET /DELETE /api/student/library/own/:id,
//       PATCH /api/student/library/own/:id/title,
//       GET /api/student/library/own/:id/token, GET /api/student/library/shared,
//       GET /api/student/library/shared/:accompaniment_id/token
// Exports: post_student_upload, list_student_own, delete_student_own,
//          patch_student_asset_title,
//          get_student_own_token, list_student_shared, get_student_shared_token,
//          detect_audio_magic, parse_wav_duration, parse_mp3_duration
// Depends: axum, sqlx, AppState, MediaTokenStore, student auth
// Invariants: All endpoints require valid sb_student_session cookie.
//             Content-Type header is ignored for upload; magic bytes are the sole arbiter.
//             PATCH /api/student/library/own/:id/title accepts application/json only.
//             Media tokens issued with 300s TTL and no-cache flag set.
//             list_student_own: max 200 assets; rows with null blob_key excluded.
//             list_student_shared: max 200 accompaniments, 20 variants each (newest DESC).
//             shared_by must match accompaniment.teacher_id; variants with null wav_blob_key excluded.
// Last updated: Sprint 36 (2026-05-22) -- patch_student_asset_title; put_blob helper

use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde::{Deserialize, Serialize};

use crate::auth::student::{resolve_student_from_cookie, StudentAccountId};
use crate::blob::BlobStore;
use crate::error::{AppError, Result};
use crate::state::AppState;

const STUDENT_TOKEN_TTL: Duration = Duration::from_secs(300);

// ---------------------------------------------------------------------------
// Audio magic-byte detection
// ---------------------------------------------------------------------------

/// Detect audio magic bytes. Returns `Some("audio/wav")` or `Some("audio/mpeg")`.
/// Returns `None` for any other content (PDF, MIDI, MP4, etc.).
/// Content-Type header is ignored — magic bytes are the sole arbiter.
pub(crate) fn detect_audio_magic(buf: &[u8]) -> Option<&'static str> {
    if buf.len() >= 12 && &buf[0..4] == b"RIFF" && &buf[8..12] == b"WAVE" {
        return Some("audio/wav");
    }
    if buf.len() >= 3 && &buf[0..3] == b"ID3" {
        return Some("audio/mpeg");
    }
    if buf.len() >= 2 && buf[0] == 0xFF && matches!(buf[1], 0xFB | 0xF3 | 0xF2) {
        return Some("audio/mpeg");
    }
    None
}

// ---------------------------------------------------------------------------
// WAV duration parsing
// ---------------------------------------------------------------------------

/// Parse WAV PCM duration from a 44-byte header.
/// Reads byte_rate at [28..32], verifies b"data" at [36..40], reads data_size at [40..44].
/// Returns Some(data_size / byte_rate) if all checks pass, else None.
pub(crate) fn parse_wav_duration(header_bytes: &[u8]) -> Option<i32> {
    if header_bytes.len() < 44 {
        return None;
    }
    if &header_bytes[36..40] != b"data" {
        return None;
    }
    let byte_rate = u32::from_le_bytes(header_bytes[28..32].try_into().ok()?) as i64;
    let data_size = u32::from_le_bytes(header_bytes[40..44].try_into().ok()?) as i64;
    if byte_rate == 0 {
        return None;
    }
    Some((data_size / byte_rate) as i32)
}

// ---------------------------------------------------------------------------
// MP3 duration parsing
// ---------------------------------------------------------------------------

/// MPEG1 Layer3 bitrate table (kbps) indexed by bits [7:4] of frame header byte 2.
/// Index 0 = free bitrate (unsupported), 15 = bad.
const MPEG1_L3_BITRATES_KBPS: [u32; 16] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
];

/// Parse MP3 duration from the full upload body.
/// Scans for TLEN ID3v2 frame (ms → s); if absent, estimates from first audio frame bitrate.
/// Returns None on any parse failure.
pub(crate) fn parse_mp3_duration(buf: &[u8]) -> Option<i32> {
    // Try TLEN in ID3v2 header.
    if buf.len() >= 10 && &buf[0..3] == b"ID3" {
        if let Some(ms) = parse_id3v2_tlen(buf) {
            let secs = (ms / 1000).min(i32::MAX as u64);
            return Some(secs as i32);
        }
    }
    // Fallback: find first audio sync frame and estimate from bitrate.
    estimate_mp3_duration_from_bitrate(buf)
}

fn parse_id3v2_tlen(buf: &[u8]) -> Option<u64> {
    // Tag size is syncsafe integer in bytes [6..10].
    let tag_size = syncsafe_to_u32(&buf[6..10])?;
    let tag_end = 10 + tag_size as usize;
    if buf.len() < tag_end {
        return None;
    }
    let frames = &buf[10..tag_end];
    let mut pos = 0usize;
    while pos + 10 <= frames.len() {
        let frame_id = &frames[pos..pos + 4];
        let frame_size = u32::from_be_bytes(frames[pos + 4..pos + 8].try_into().ok()?) as usize;
        pos += 10;
        if pos + frame_size > frames.len() {
            break;
        }
        if frame_id == b"TLEN" && frame_size >= 1 {
            // Byte 0 is text encoding (0 = Latin-1). Skip it.
            let text = &frames[pos + 1..pos + frame_size];
            let s = std::str::from_utf8(text).ok()?;
            let ms: u64 = s.trim_end_matches('\0').parse().ok()?;
            return Some(ms);
        }
        pos += frame_size;
    }
    None
}

fn syncsafe_to_u32(b: &[u8]) -> Option<u32> {
    if b.len() < 4 {
        return None;
    }
    Some(
        ((b[0] as u32) << 21)
            | ((b[1] as u32) << 14)
            | ((b[2] as u32) << 7)
            | (b[3] as u32),
    )
}

fn estimate_mp3_duration_from_bitrate(buf: &[u8]) -> Option<i32> {
    // Find first MPEG sync frame (0xFF F*/E*/FA-FF FB-FD FE FF are MPEG).
    for i in 0..buf.len().saturating_sub(3) {
        if buf[i] == 0xFF && matches!(buf[i + 1], 0xFB | 0xF3 | 0xF2) {
            let bitrate_idx = (buf[i + 2] >> 4) as usize;
            let bitrate_kbps = MPEG1_L3_BITRATES_KBPS.get(bitrate_idx).copied()?;
            if bitrate_kbps == 0 {
                return None;
            }
            let bitrate_bps = bitrate_kbps * 1000;
            let duration_s = (buf.len() as u64 * 8) / bitrate_bps as u64;
            return Some(duration_s.min(i32::MAX as u64) as i32);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// POST /api/student/library/upload
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub(crate) struct UploadResponse {
    id: i64,
    title: String,
    mime_type: String,
    file_size_bytes: i64,
    duration_s: Option<i32>,
    created_at: i64,
}

/// Write `body` to `blob` under `key`. Returns Err on storage failure.
/// Callers that insert a DB row afterward must delete `key` on DB failure
/// to avoid orphaned blobs; cleanup is the caller's responsibility.
async fn put_blob(blob: &dyn BlobStore, key: &str, body: Bytes) -> Result<()> {
    blob.put(key, Box::pin(std::io::Cursor::new(body.to_vec())))
        .await
        .map(|_| ())
        .map_err(|e| AppError::Internal(e.to_string().into()))
}

fn extract_upload_title(headers: &HeaderMap) -> Result<String> {
    let title = headers
        .get("x-title")
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .unwrap_or("Untitled")
        .trim()
        .to_string();
    if title.is_empty() {
        return Err(AppError::BadRequest("X-Title must not be empty or whitespace-only".into()));
    }
    if title.len() > 255 {
        return Err(AppError::BadRequest("X-Title exceeds 255-byte limit".into()));
    }
    Ok(title)
}

pub(crate) async fn post_student_upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let student_id = require_student_auth(&state, &headers).await?;
    let mime_type = detect_audio_magic(&body).ok_or(AppError::InvalidMime)?;
    let file_size = body.len() as i64;
    let duration_s = match mime_type {
        "audio/wav" => parse_wav_duration(&body),
        "audio/mpeg" => parse_mp3_duration(&body),
        _ => None,
    };
    let ext = if mime_type == "audio/wav" { "wav" } else { "mp3" };
    let blob_key = format!("{}.{ext}", uuid::Uuid::new_v4());
    let title = extract_upload_title(&headers)?;
    put_blob(&*state.blob, &blob_key, body).await?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let insert_result = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO student_assets \
         (student_id, title, mime_type, file_size_bytes, duration_s, blob_key, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(student_id.0)
    .bind(&title)
    .bind(mime_type)
    .bind(file_size)
    .bind(duration_s)
    .bind(&blob_key)
    .bind(now)
    .fetch_one(&state.db)
    .await;
    let (id,) = match insert_result {
        Ok(row) => row,
        Err(e) => {
            if let Err(be) = state.blob.delete(&blob_key).await {
                tracing::warn!(blob_key, error = %be, "failed to clean orphaned blob after DB insert failure");
            }
            return Err(e.into());
        }
    };
    Ok((
        StatusCode::CREATED,
        Json(UploadResponse {
            id,
            title,
            mime_type: mime_type.to_string(),
            file_size_bytes: file_size,
            duration_s,
            created_at: now,
        }),
    ).into_response())
}

// ---------------------------------------------------------------------------
// PATCH /api/student/library/own/:id/title
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct PatchTitleBody {
    title: String,
}

pub(crate) async fn patch_student_asset_title(
    State(state): State<Arc<AppState>>,
    Path((asset_id,)): Path<(i64,)>,
    headers: HeaderMap,
    Json(body): Json<PatchTitleBody>,
) -> Result<Response> {
    let student_id = require_student_auth(&state, &headers).await?;
    let title = body.title.trim().to_string();
    if title.is_empty() {
        return Err(AppError::TitleEmpty);
    }
    if title.len() > 255 {
        return Err(AppError::TitleTooLong);
    }
    let result = sqlx::query(
        "UPDATE student_assets SET title = $1
         WHERE id = $2 AND student_id = $3 AND deleted_at IS NULL",
    )
    .bind(&title)
    .bind(asset_id)
    .bind(student_id.0)
    .execute(&state.db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// GET /api/student/library/own
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct OwnAsset {
    id: i64,
    title: String,
    mime_type: String,
    file_size_bytes: i64,
    duration_s: Option<i32>,
    created_at: i64,
    media_token: String,
}

pub(crate) async fn list_student_own(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response> {
    let student_id = require_student_auth(&state, &headers).await?;

    let rows: Vec<(i64, String, String, i64, Option<i32>, i64, Option<String>)> =
        sqlx::query_as(
            "SELECT id, title, mime_type, file_size_bytes, duration_s, created_at, blob_key
             FROM student_assets
             WHERE student_id = $1 AND deleted_at IS NULL
             ORDER BY created_at DESC
             LIMIT 200",
        )
        .bind(student_id.0)
        .fetch_all(&state.db)
        .await?;

    let assets: Vec<OwnAsset> = rows
        .into_iter()
        .filter_map(|(id, title, mime_type, file_size_bytes, duration_s, created_at, blob_key_opt)| {
            let key = blob_key_opt?;
            let media_token = state.media_tokens.insert(key, STUDENT_TOKEN_TTL, true);
            Some(OwnAsset { id, title, mime_type, file_size_bytes, duration_s, created_at, media_token })
        })
        .collect();

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(serde_json::json!({ "assets": assets })),
    ).into_response())
}

// ---------------------------------------------------------------------------
// DELETE /api/student/library/own/:id
// ---------------------------------------------------------------------------

pub(crate) async fn delete_student_own(
    State(state): State<Arc<AppState>>,
    Path((asset_id,)): Path<(i64,)>,
    headers: HeaderMap,
) -> Result<Response> {
    let student_id = require_student_auth(&state, &headers).await?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    let row: Option<(Option<String>,)> = sqlx::query_as(
        "UPDATE student_assets SET deleted_at = $1
         WHERE id = $2 AND student_id = $3 AND deleted_at IS NULL
         RETURNING blob_key",
    )
    .bind(now)
    .bind(asset_id)
    .bind(student_id.0)
    .fetch_optional(&state.db)
    .await?;

    let (blob_key_opt,) = row.ok_or(AppError::NotFound)?;
    if let Some(key) = blob_key_opt {
        state.media_tokens.invalidate_by_blob_keys(&[key]);
    }

    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// GET /api/student/library/own/:id/token
// ---------------------------------------------------------------------------

pub(crate) async fn get_student_own_token(
    State(state): State<Arc<AppState>>,
    Path((asset_id,)): Path<(i64,)>,
    headers: HeaderMap,
) -> Result<Response> {
    let student_id = require_student_auth(&state, &headers).await?;

    let row: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT blob_key FROM student_assets
         WHERE id = $1 AND student_id = $2 AND deleted_at IS NULL",
    )
    .bind(asset_id)
    .bind(student_id.0)
    .fetch_optional(&state.db)
    .await?;

    let (blob_key_opt,) = row.ok_or(AppError::NotFound)?;
    let blob_key = blob_key_opt.ok_or(AppError::NotFound)?;

    let token = state.media_tokens.insert(blob_key, STUDENT_TOKEN_TTL, true);

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(serde_json::json!({ "token": token })),
    ).into_response())
}

// ---------------------------------------------------------------------------
// GET /api/student/library/shared
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct SharedVariant {
    variant_id: i64,
    label: String,
    tempo_pct: i32,
    wav_token: String,
}

#[derive(Serialize)]
struct SharedAccompaniment {
    accompaniment_id: i64,
    title: String,
    teacher_email: String,
    has_score: bool,
    shared_at: i64,
    variants: Vec<SharedVariant>,
}

pub(crate) async fn list_student_shared(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response> {
    let student_id = require_student_auth(&state, &headers).await?;

    // Fetch up to 200 accompaniments shared to this student via active teacher relationships.
    // shared_by must match accompaniment.teacher_id to guard against malformed share rows.
    // Ordered by shared_at DESC so most-recently shared items appear first.
    // Worst-case: 200 accompaniments × 20 variants = 4000 tokens issued per call (LRU eviction by design).
    let acc_rows: Vec<(i64, String, Option<String>, String, i64)> = sqlx::query_as(
        "SELECT a.id, a.title, a.page_blob_keys_json, t.email, s.shared_at
         FROM accompaniment_shares s
         JOIN accompaniments a ON a.id = s.accompaniment_id
         JOIN teacher_students ts ON ts.teacher_id = s.shared_by
                                 AND ts.student_id = s.student_id
         JOIN teachers t ON t.id = s.shared_by
         WHERE s.student_id = $1
           AND a.deleted_at IS NULL
           AND ts.status = 'active'
           AND s.shared_by = a.teacher_id
         ORDER BY s.shared_at DESC
         LIMIT 200",
    )
    .bind(student_id.0)
    .fetch_all(&state.db)
    .await?;

    let mut shared: Vec<SharedAccompaniment> = Vec::with_capacity(acc_rows.len());

    for (acc_id, title, pages_json, teacher_email, shared_at) in acc_rows {
        let has_score = pages_json
            .as_deref()
            .map(|s| {
                serde_json::from_str::<serde_json::Value>(s)
                    .map(|v| !v.as_array().map(|a| a.is_empty()).unwrap_or(true))
                    .unwrap_or(false)
            })
            .unwrap_or(false);

        let variants = fetch_shared_variants(&state, acc_id).await?;

        shared.push(SharedAccompaniment {
            accompaniment_id: acc_id,
            title,
            teacher_email,
            has_score,
            shared_at,
            variants,
        });
    }

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(serde_json::json!({ "shared": shared })),
    ).into_response())
}

/// Fetch up to 20 variants for a given accompaniment, newest first.
/// Variants with null wav_blob_key are excluded.
async fn fetch_shared_variants(state: &AppState, acc_id: i64) -> Result<Vec<SharedVariant>> {
    let rows: Vec<(i64, Option<String>, String, i32)> = sqlx::query_as(
        "SELECT id, wav_blob_key, label, tempo_pct
         FROM accompaniment_variants
         WHERE accompaniment_id = $1
           AND deleted_at IS NULL
           AND wav_blob_key IS NOT NULL
         ORDER BY created_at DESC
         LIMIT 20",
    )
    .bind(acc_id)
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(id, wav_blob_key_opt, label, tempo_pct)| {
            let wav_blob_key = wav_blob_key_opt?;
            let wav_token = state.media_tokens.insert(wav_blob_key, STUDENT_TOKEN_TTL, true);
            Some(SharedVariant { variant_id: id, label, tempo_pct, wav_token })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// GET /api/student/library/shared/:accompaniment_id/token?variant_id=N
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct SharedTokenQuery {
    variant_id: i64,
}

pub(crate) async fn get_student_shared_token(
    State(state): State<Arc<AppState>>,
    Path((accompaniment_id,)): Path<(i64,)>,
    Query(q): Query<SharedTokenQuery>,
    headers: HeaderMap,
) -> Result<Response> {
    let student_id = require_student_auth(&state, &headers).await?;

    // Verify the student has an active share for this accompaniment and it is not deleted.
    // shared_by must match accompaniment.teacher_id to guard against malformed share rows.
    let share: Option<(i64,)> = sqlx::query_as(
        "SELECT s.accompaniment_id
         FROM accompaniment_shares s
         JOIN teacher_students ts ON ts.teacher_id = s.shared_by
                                 AND ts.student_id = s.student_id
         JOIN accompaniments a ON a.id = s.accompaniment_id
         WHERE s.accompaniment_id = $1
           AND s.student_id = $2
           AND ts.status = 'active'
           AND a.deleted_at IS NULL
           AND s.shared_by = a.teacher_id",
    )
    .bind(accompaniment_id)
    .bind(student_id.0)
    .fetch_optional(&state.db)
    .await?;

    if share.is_none() {
        return Err(AppError::NotFound);
    }

    // Verify the variant belongs to this accompaniment, has a wav_blob_key, and is not deleted.
    let row: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT wav_blob_key FROM accompaniment_variants
         WHERE id = $1
           AND accompaniment_id = $2
           AND wav_blob_key IS NOT NULL
           AND deleted_at IS NULL",
    )
    .bind(q.variant_id)
    .bind(accompaniment_id)
    .fetch_optional(&state.db)
    .await?;

    let (wav_blob_key_opt,) = row.ok_or(AppError::NotFound)?;
    let wav_blob_key = wav_blob_key_opt.ok_or(AppError::NotFound)?;

    let token = state.media_tokens.insert(wav_blob_key, STUDENT_TOKEN_TTL, true);

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(serde_json::json!({ "token": token })),
    ).into_response())
}

// ---------------------------------------------------------------------------
// Auth helper
// ---------------------------------------------------------------------------

async fn require_student_auth(state: &AppState, headers: &HeaderMap) -> Result<StudentAccountId> {
    resolve_student_from_cookie(&state.db, headers)
        .await
        .ok_or(AppError::Unauthorized)
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -------------------------------------------------------------------------
    // detect_audio_magic unit tests
    // -------------------------------------------------------------------------

    #[test]
    fn test_detect_magic_wav_riff_wave() {
        let mut buf = vec![0u8; 16];
        buf[0..4].copy_from_slice(b"RIFF");
        buf[4..8].copy_from_slice(&100u32.to_le_bytes());
        buf[8..12].copy_from_slice(b"WAVE");
        assert_eq!(detect_audio_magic(&buf), Some("audio/wav"));
    }

    #[test]
    fn test_detect_magic_mp3_sync_ff_fb() {
        let buf = &[0xFF, 0xFB, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(detect_audio_magic(buf), Some("audio/mpeg"));
    }

    #[test]
    fn test_detect_magic_mp3_sync_ff_f3() {
        let buf = &[0xFF, 0xF3, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(detect_audio_magic(buf), Some("audio/mpeg"));
    }

    #[test]
    fn test_detect_magic_mp3_sync_ff_f2() {
        let buf = &[0xFF, 0xF2, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(detect_audio_magic(buf), Some("audio/mpeg"));
    }

    #[test]
    fn test_detect_magic_mp3_id3_tag() {
        let mut buf = vec![0u8; 16];
        buf[0..3].copy_from_slice(b"ID3");
        buf[3] = 0x03;
        assert_eq!(detect_audio_magic(&buf), Some("audio/mpeg"));
    }

    #[test]
    fn test_detect_magic_riff_non_wave_returns_none() {
        // RIFF container but not WAV (AVI)
        let mut buf = vec![0u8; 12];
        buf[0..4].copy_from_slice(b"RIFF");
        buf[8..12].copy_from_slice(b"AVI ");
        assert_eq!(detect_audio_magic(&buf), None);
    }

    #[test]
    fn test_detect_magic_pdf_returns_none() {
        let buf = b"%PDF-1.4 test content";
        assert_eq!(detect_audio_magic(buf), None);
    }

    #[test]
    fn test_detect_magic_empty_returns_none() {
        assert_eq!(detect_audio_magic(&[]), None);
    }

    #[test]
    fn test_detect_magic_riff_too_short_returns_none() {
        // Only "RIFF" without the WAVE identifier
        assert_eq!(detect_audio_magic(b"RIFF"), None);
    }

    // -------------------------------------------------------------------------
    // parse_wav_duration unit tests
    // -------------------------------------------------------------------------

    fn make_wav_header(byte_rate: u32, data_size: u32) -> Vec<u8> {
        let mut h = vec![0u8; 44];
        h[0..4].copy_from_slice(b"RIFF");
        let file_size = 36u32 + data_size;
        h[4..8].copy_from_slice(&file_size.to_le_bytes());
        h[8..12].copy_from_slice(b"WAVE");
        h[12..16].copy_from_slice(b"fmt ");
        h[16..20].copy_from_slice(&16u32.to_le_bytes());
        h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
        h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
        h[24..28].copy_from_slice(&44100u32.to_le_bytes());
        h[28..32].copy_from_slice(&byte_rate.to_le_bytes());
        h[32..34].copy_from_slice(&2u16.to_le_bytes());
        h[34..36].copy_from_slice(&16u16.to_le_bytes());
        h[36..40].copy_from_slice(b"data");
        h[40..44].copy_from_slice(&data_size.to_le_bytes());
        h
    }

    #[test]
    fn test_parse_wav_duration_standard_pcm() {
        // 10 seconds at 44100 bytes/sec = 441000 bytes of data
        let byte_rate = 44100u32;
        let data_size = 441000u32;
        let header = make_wav_header(byte_rate, data_size);
        assert_eq!(parse_wav_duration(&header), Some(10));
    }

    #[test]
    fn test_parse_wav_duration_byte_rate_zero_returns_none() {
        let header = make_wav_header(0, 44100);
        assert_eq!(parse_wav_duration(&header), None);
    }

    #[test]
    fn test_parse_wav_duration_header_too_short_returns_none() {
        let short = vec![0u8; 20]; // less than 44 bytes
        assert_eq!(parse_wav_duration(&short), None);
    }

    #[test]
    fn test_parse_wav_duration_extra_chunk_before_data_returns_none() {
        // bytes [36..40] = b"LIST" instead of b"data"
        let mut header = make_wav_header(44100, 441000);
        header[36..40].copy_from_slice(b"LIST");
        assert_eq!(parse_wav_duration(&header), None);
    }

    // -------------------------------------------------------------------------
    // parse_mp3_duration unit tests
    // -------------------------------------------------------------------------

    fn make_id3v2_with_tlen(duration_ms: u32) -> Vec<u8> {
        // Build minimal ID3v2.3 tag with a single TLEN frame
        let tlen_str = duration_ms.to_string();
        // Frame: 4-byte ID + 4-byte size (BE u32) + 2-byte flags + 1-byte encoding + data
        let frame_data: Vec<u8> = std::iter::once(0u8) // encoding: Latin-1
            .chain(tlen_str.bytes())
            .collect();
        let frame_size = frame_data.len() as u32;
        let frame_total = 4 + 4 + 2 + frame_data.len(); // ID + size + flags + data

        // ID3v2 tag size is syncsafe: 4 bytes, 7 bits each
        let tag_content_size = frame_total;
        let syncsafe = |n: usize| -> [u8; 4] {
            [
                ((n >> 21) & 0x7F) as u8,
                ((n >> 14) & 0x7F) as u8,
                ((n >> 7) & 0x7F) as u8,
                (n & 0x7F) as u8,
            ]
        };

        let mut buf = Vec::new();
        buf.extend_from_slice(b"ID3");
        buf.push(0x03); // version 2.3
        buf.push(0x00); // revision
        buf.push(0x00); // flags
        buf.extend_from_slice(&syncsafe(tag_content_size));
        // TLEN frame
        buf.extend_from_slice(b"TLEN");
        buf.extend_from_slice(&frame_size.to_be_bytes());
        buf.push(0x00); // flags high
        buf.push(0x00); // flags low
        buf.extend_from_slice(&frame_data);
        buf
    }

    #[test]
    fn test_parse_mp3_duration_tlen_frame_success() {
        // 30 seconds = 30000 ms
        let buf = make_id3v2_with_tlen(30_000);
        assert_eq!(parse_mp3_duration(&buf), Some(30));
    }

    #[test]
    fn test_parse_mp3_duration_fallback_from_bitrate() {
        // No ID3 tag; plain MP3 frame header: FF FB 90 00
        // 0xFB = MPEG1 Layer3; 0x90 => bitrate index 9 = 128kbps = 128_000 bps
        // duration_s = buf.len() * 8 / 128_000 = 128_000 * 8 / 128_000 = 8 seconds
        let mut buf = vec![0u8; 128_000];
        buf[0] = 0xFF;
        buf[1] = 0xFB;
        buf[2] = 0x90; // bitrate index 9 = 128kbps, 44100Hz
        buf[3] = 0x00;
        assert_eq!(parse_mp3_duration(&buf), Some(8));
    }

    #[test]
    fn test_parse_mp3_duration_parse_failure_returns_none() {
        let buf = b"\x00\x00\x00\x00garbage bytes"; // not a valid MP3
        assert_eq!(parse_mp3_duration(buf), None);
    }

    #[test]
    fn test_parse_mp3_duration_free_bitrate_index_0_returns_none() {
        // Bitrate index 0 = free bitrate (MPEG1_L3_BITRATES_KBPS[0] = 0) → None
        let mut buf = vec![0u8; 1024];
        buf[0] = 0xFF;
        buf[1] = 0xFB;
        buf[2] = 0x00; // upper nibble 0x0 = index 0
        buf[3] = 0x00;
        assert_eq!(parse_mp3_duration(&buf), None);
    }

    #[test]
    fn test_parse_mp3_duration_bad_bitrate_index_15_returns_none() {
        // Bitrate index 15 = bad bitrate (MPEG1_L3_BITRATES_KBPS[15] = 0) → None
        let mut buf = vec![0u8; 1024];
        buf[0] = 0xFF;
        buf[1] = 0xFB;
        buf[2] = 0xF0; // upper nibble 0xF = index 15
        buf[3] = 0x00;
        assert_eq!(parse_mp3_duration(&buf), None);
    }
}
