# Accompaniment library architecture

**Last updated:** Sprint 33 (2026-05-22)

## Overview

The accompaniment library lets teachers upload backing tracks (PDF sheet music, MIDI, or WAV) and manage synthesised WAV variants. It sits entirely behind the teacher session cookie — no anonymous access.

## Upload pipeline

```
POST /teach/:slug/library/assets
  │
  ├─ Step 1: Parse X-Title header (≤255 bytes)
  ├─ Step 2: Content-Length early check → 413 if > 50 MB (no body read)
  ├─ Step 3: Read exactly 12 bytes for magic detection
  ├─ Step 4: detect_file_type(magic, declared_ct) → FileKind | ContentTypeMismatch | UnsupportedFileType
  ├─ Step 5: store_asset_blob → blob key
  └─ Step 6: db_insert_accompaniment → (accompaniment_id, variant_id?)
```

WAV upload auto-creates one `accompaniment_variants` row (`tempo_pct=100, transpose_semitones=0`). The two DB inserts run inside a SQLite transaction; the blob is deleted on rollback.

## Magic byte detection

| Bytes 0–3 | Bytes 8–11 | Kind |
|-----------|-----------|------|
| `%PDF` | any | PDF |
| `MThd` | any | MIDI |
| `RIFF` | `WAVE` | WAV |
| `RIFF` | other | UnsupportedFileType |
| other | — | UnsupportedFileType |

Declared `Content-Type` is checked only when it is one of `application/pdf`, `audio/midi`, or `audio/wav`. Mismatch → `ContentTypeMismatch` (422). MIME parameters are stripped before comparison.

## Sidecar (Python, `sidecar/`)

Stateless Flask service on port 5050. All endpoints require `Authorization: Bearer <SIDECAR_SECRET>`.

Error codes → AppError mapping:
- `AUDIVERIS_MISSING` / `FLUIDSYNTH_MISSING` → `SidecarUnavailable` (503)
- All other codes → `SidecarBadInput` (422); raw message logged server-side, not exposed in HTTP response

## Media tokens

`GET /api/media/:token` is public — the 64-hex-char token is the auth. Tokens are issued by `GET /teach/:slug/library/assets/:id` and invalidated on asset/variant delete. Both unknown and expired tokens return 404 (no oracle).

## OMR queue (Sprint 33)

OMR is now DB-backed. State machine on `accompaniments`:

```
not_started → queued (via POST /parts)
queued      → running (worker claims via FOR UPDATE SKIP LOCKED)
running     → done | failed (worker finalises)
failed      → queued (via POST /parts retry)
done        → 409 (cannot re-enqueue)
```

Columns: `omr_state TEXT NOT NULL DEFAULT 'not_started'`, `omr_queued_at TIMESTAMPTZ`, `omr_started_at TIMESTAMPTZ`, `omr_finished_at TIMESTAMPTZ`, `omr_error VARCHAR(2000)`.

**Worker** (`server/src/omr_worker.rs`): polls every 2 s (configurable via `SB_OMR_POLL_INTERVAL_MS`). Claims jobs with `SELECT … FOR UPDATE SKIP LOCKED` — multi-replica safe. Reaps stuck `running` rows after `SB_OMR_RUNNING_TIMEOUT_MS` (default 30 min). Errors are truncated to 500 chars and sanitised to printable ASCII before storage.

**GET /teach/:slug/library/assets** returns `omr_state` per asset (used by JS list-polling). **GET …/assets/:id** returns full OMR fields including `queue_position` (null for non-queued states).

## SSRF protection

`SIDECAR_URL` host is validated at startup:
- Loopback always allowed
- Non-loopback must appear in `SIDECAR_HOST_ALLOWLIST` (comma-separated, exact string equality on parsed hostname, no wildcards)
- Private/link-local IPs not on the allowlist → startup error
