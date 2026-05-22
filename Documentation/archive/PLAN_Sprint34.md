# PLAN_Sprint34.md — Student Portal: Library Data Layer

**Sprint:** 34  
**Title:** Student Portal — Library Data Layer  
**Date:** 2026-05-22  
**Mode:** TDD (--tdd)

---

## Problem Statement

The student portal (Sprints 36–38) needs a server-side foundation before any UI
can land: three new tables (student_assets, accompaniment_shares, practice_recordings),
all the REST endpoints that the UI will call, and two new media token grant types
for authenticated audio delivery. Without this layer, Sprints 35–38 cannot be
implemented. Sprint 32A–32D supplied student accounts and session auth; Sprint 34
supplies the data surface those UIs will call.

Design references: `Documentation/student-portal-design.md` and
`Documentation/student-portal-ux.md`.

---

## User Outcome

**1. Who benefits and what job are they doing?**

A voice teacher prepares for an upcoming lesson. They want to share a specific
accompaniment backing track with their student so the student can practise at home
before the next session. The student wants to upload their own warmup audio and
practise against the shared track. Both of these jobs require a data layer that
doesn't yet exist.

**2. What does success look like from the user's perspective?**

After Sprints 36–38 build on this layer: the teacher selects an accompaniment from
their library, clicks "Share", ticks a student's name, and saves — done in under
30 seconds. The student opens their library tab, sees the shared track immediately,
opens the Practice Room, and records themselves singing to the teacher's backing
track — all without any teacher involvement. The teacher receives a notification
email within a minute. None of that is possible without the schema and endpoints
delivered in Sprint 34.

**3. Why is this sprint the right next step for the product?**

Sprint 32A/32B/32C gave students a persistent identity and auth infrastructure.
Sprint 33 hardened the OMR pipeline. The natural next step is to give those
authenticated students something to do: practise. Sprint 34 is the mandatory data
layer that all three upcoming portal UI sprints (35, 36, 37, 38) depend on.

---

## Migration Pre-flight

```
ls server/migrations/ | sort
```

Result: highest existing migration is `0017_omr_state.sql`. Slots 0018, 0019,
0020 are confirmed free.

---

## Current State

From codegraph and code inspection:

| File | Role |
|------|------|
| `server/src/http/library.rs` | Teacher accompaniment library — pattern to follow |
| `server/src/http/student_portal.rs` | Student auth, dashboard, recording stream |
| `server/src/http/media_token.rs` | In-memory token store: maps token → blob_key |
| `server/src/auth/student.rs` | `StudentAccountId`, session resolution |
| `server/src/cleanup.rs` | Background blob purge — needs extension for new tables |
| `server/src/http/mod.rs` | Router — needs new routes registered |
| `server/src/state.rs` | `AppState` — `media_tokens`, `db`, `blob` all available |

The `MediaTokenStore` is a simple DashMap: token → `(blob_key, expires_at,
no_cache)`. Authorization checks happen at issue time in handlers, not at delivery
time. The delivery endpoint (`GET /api/media/:token`) is token-only auth.

Student assets, accompaniment shares, and practice recordings tables do not exist.

---

## Proposed Solution

### Migrations

Three sequential migrations, each in its own file.

**`0018_student_assets.sql`**
```sql
CREATE TABLE student_assets (
  id              BIGSERIAL PRIMARY KEY,
  student_id      BIGINT NOT NULL REFERENCES student_accounts(id),
  title           TEXT NOT NULL,
  blob_key        TEXT,              -- nullable: set to NULL by cleanup after blob deletion
  mime_type       TEXT NOT NULL,
  duration_s      INTEGER,
  file_size_bytes BIGINT NOT NULL,
  created_at      BIGINT NOT NULL,
  deleted_at      BIGINT
);
CREATE INDEX student_assets_student ON student_assets (student_id)
  WHERE deleted_at IS NULL;
```

**`0019_accompaniment_shares.sql`**
```sql
CREATE TABLE accompaniment_shares (
  accompaniment_id BIGINT NOT NULL REFERENCES accompaniments(id),
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  shared_by        BIGINT NOT NULL REFERENCES teachers(id),
  shared_at        BIGINT NOT NULL,
  PRIMARY KEY (accompaniment_id, student_id)
);
CREATE INDEX accompaniment_shares_student      ON accompaniment_shares (student_id);
CREATE INDEX accompaniment_shares_accompaniment ON accompaniment_shares (accompaniment_id);
```

**`0020_practice_recordings.sql`**
```sql
CREATE TABLE practice_recordings (
  id               BIGSERIAL PRIMARY KEY,
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  title            TEXT NOT NULL,
  blob_key         TEXT,              -- nullable: set to NULL by cleanup after blob deletion
  duration_s       INTEGER,
  created_at       BIGINT NOT NULL,
  deleted_at       BIGINT,
  accompaniment_id BIGINT REFERENCES accompaniments(id),
  student_asset_id BIGINT REFERENCES student_assets(id)
);
CREATE INDEX practice_recordings_student ON practice_recordings (student_id)
  WHERE deleted_at IS NULL;
```

### New source files

| File | Contents |
|------|----------|
| `server/src/http/student_library.rs` | Student library endpoints (upload, list, delete, token, shared list) |
| `server/src/http/teacher_shares.rs` | Teacher share endpoints (list, create, delete) |
| `server/tests/http_student_library.rs` | Integration tests for all of the above |

### Modified files

| File | Change |
|------|--------|
| `server/src/http/mod.rs` | Register 9 new routes; `DefaultBodyLimit::max(100 MB)` on upload |
| `server/src/cleanup.rs` | Add purge for student_assets and practice_recordings (30-day grace) |

### Route table (9 new routes)

**Student library (in `student_library.rs`)** — require `sb_student_session`

| Method | Path | Handler |
|--------|------|---------|
| POST | `/api/student/library/upload` | `post_student_upload` |
| GET | `/api/student/library/own` | `get_student_own` |
| DELETE | `/api/student/library/own/:id` | `delete_student_asset` |
| GET | `/api/student/library/own/:id/token` | `get_student_asset_token` |
| GET | `/api/student/library/shared` | `get_student_shared` |
| GET | `/api/student/library/shared/:accompaniment_id/token` | `get_shared_accompaniment_token` |

**Teacher shares (in `teacher_shares.rs`)** — require teacher session + slug ownership

| Method | Path | Handler |
|--------|------|---------|
| GET | `/teach/:slug/library/assets/:id/shares` | `get_shares` |
| POST | `/teach/:slug/library/assets/:id/shares` | `post_shares` |
| DELETE | `/teach/:slug/library/assets/:id/shares/:student_id` | `delete_share` |

Teacher share handlers must call `require_slug_owner` (same as `library.rs`) before
the accompaniment ownership check. This prevents a teacher accessing another teacher's
accompaniment via a valid-but-wrong slug URL.

`require_slug_owner` is currently a private `async fn` in `library.rs`. Change its
visibility to `pub(crate)` so `teacher_shares.rs` can call it:
```rust
pub(crate) async fn require_slug_owner(state: &AppState, teacher_id: i64, raw_slug: &str) -> Result<()>
```

### Upload: magic-byte validation (explicit allow-list)

Only WAV and MP3 are permitted. All other file types — including PDF, MIDI, and MP4
— are rejected with `400 { code: "INVALID_MIME" }` regardless of Content-Type.

Validation order:
1. Read first 12 bytes.
2. If bytes [0..4] == `RIFF` AND bytes [8..12] == `WAVE` → WAV, continue.
3. Else if bytes [0..3] == `ID3` OR bytes [0..2] matches any of `FF FB`, `FF F3`,
   `FF F2` → MP3, continue.
4. Any other pattern → `400 INVALID_MIME`.

The Content-Type request header is ignored for validation purposes. Magic bytes are
the sole arbiter of file type. This prevents MIME-type spoofing.

Helper: extract `fn detect_audio_magic(buf: &[u8]) -> Option<&'static str>` returning
`"audio/wav"`, `"audio/mpeg"`, or `None`. This avoids replicating detection logic in
the handler body.

Direct unit tests for `detect_audio_magic` (inline `#[cfg(test)]` in `student_library.rs`):
- `test_detect_magic_wav` — RIFF+WAVE → `Some("audio/wav")`
- `test_detect_magic_riff_non_wave` — RIFF+AVI_ → `None`
- `test_detect_magic_riff_too_short_returns_none` — `b"RIFF"` (4 bytes, no WAVE marker) → `None`
- `test_detect_magic_id3` — `ID3` bytes → `Some("audio/mpeg")`
- `test_detect_magic_mp3_sync_ff_fb` — `FF FB` → `Some("audio/mpeg")`
- `test_detect_magic_mp3_sync_ff_f3` — `FF F3` → `Some("audio/mpeg")`
- `test_detect_magic_mp3_sync_ff_f2` — `FF F2` → `Some("audio/mpeg")`
- `test_detect_magic_pdf` — `%PDF` → `None`
- `test_detect_magic_empty` — `[]` → `None`

Duration helpers (extracted, not inlined in handler):
- `fn parse_wav_duration(header_bytes: &[u8]) -> Option<i32>` — reads bytes [28..32]
  as LE u32 (byte_rate); verifies `header_bytes[36..40] == b"data"` (the "data" chunk ID);
  reads bytes [40..44] as LE u32 (data sub-chunk size); returns `Some((data_size / byte_rate) as i32)`
  if byte_rate > 0 and header_bytes.len() >= 44, else `None`. Returns `None` when
  bytes [36..40] are not `b"data"` (e.g. LIST, JUNK, INFO chunks appear before data —
  simple parser cannot seek; return None rather than silent wrong duration).
  Do NOT use `file_size_bytes - 44` (inaccurate for files with extra chunks).
- `fn parse_mp3_duration(buf: &[u8]) -> Option<i32>` — `buf` is the entire upload body.
  Scans for TLEN ID3 frame (ms → s); if absent, reads bitrate from first audio frame header
  and estimates `buf.len() as i64 * 8 / bitrate_bps`; returns `None` on any failure.
  No separate `file_size_bytes` parameter — use `buf.len()` internally.

Files that fail magic-byte check → `400 { code: "INVALID_MIME" }`.
Files that exceed the 100 MB body limit → `413` (axum DefaultBodyLimit, before handler).

### Duration parsing

**WAV (PCM RIFF):** Read at least 44 bytes. Bytes [28..32] = byte_rate (LE u32).
Verify bytes [36..40] == `b"data"` (the chunk ID); return NULL if not (WAV files with
LIST/JUNK/INFO chunks before `data` cannot be parsed by this simple fixed-offset reader).
Bytes [40..44] = data sub-chunk size in bytes (LE u32). If byte_rate > 0:
`duration_s = data_size / byte_rate`. Store NULL if header < 44 bytes, byte_rate
= 0, chunk ID != `b"data"`, or parsing fails. Do NOT use `file_size_bytes - 44`.

**MP3:** `buf` is the full upload body. Read ID3v2 tag to find TLEN frame (ms → s).
If absent, estimate from first audio frame's bitrate field and body length:
`duration_s ≈ buf.len() as i64 * 8 / bitrate_bps`. Store NULL on any parse failure.
No `file_size_bytes` parameter — use `buf.len()` internally.

### Body limit

`DefaultBodyLimit::max(STUDENT_UPLOAD_MAX_BYTES)` on the upload route. Axum enforces
this before the handler runs. Response: `413 Payload Too Large` — follow the same
status-only rejection pattern used in `library.rs` (no custom rejection body).

Actually: axum's `DefaultBodyLimit` returns `413` automatically when exceeded. The
body will be axum's default rejection (not our `ErrorBody` shape). For Sprint 34 the
JSON error code is only tested at the integration level by sending `Content-Length`
in the header before body; the server returns 413 before reading the body. Existing
pattern in library.rs (the `post_asset` route) behaves the same way — the test just
checks status code 413, not the code field. Match that pattern.

### Token lifecycle and invalidation

**Token TTL:** 5 minutes (`Duration::from_secs(300)`) for student asset tokens and
shared accompaniment tokens. This is shorter than the existing 2-hour library TTL and
limits the exposure window after share revocation or asset deletion.

**On `DELETE /api/student/library/own/:id`:** after soft-deleting the row, call
`state.media_tokens.invalidate_by_blob_keys(&[blob_key])` (existing method) to
immediately revoke any in-flight tokens for that asset.

**On `DELETE /teach/:slug/library/assets/:id/shares/:student_id`:** the share row is
deleted; already-issued WAV tokens for that variant remain valid until expiry (max
5 min — accepted as per the design doc: "media tokens already issued remain valid
until they expire, which is acceptable"). No active invalidation needed here; the
reduced TTL (5 min) is the mitigation.

**Token cap exposure:** `get_student_shared` issues at most N_variants tokens per
call. The existing `TOKEN_CAP = 1000` handles this via LRU eviction. To avoid
flooding the cap, cap the returned variants to the first 20 non-deleted variants per
accompaniment (ordered by created_at DESC). This matches realistic usage (teachers
do not create 20 variants per piece). Document the cap in the handler comment.

### `GET /api/student/library/own` response shape

```json
{
  "assets": [
    {
      "id": 1,
      "title": "Warmup Bb.wav",
      "mime_type": "audio/wav",
      "duration_s": 134,
      "file_size_bytes": 24117248,
      "created_at": 1716393600,
      "media_token": "<64-hex>"
    }
  ]
}
```

Token issued via `state.media_tokens.insert(blob_key, Duration::from_secs(300), false)`.
Assets with `blob_key IS NULL` (already purged) are omitted from the list.
Response carries `Cache-Control: no-store` (standard for all authenticated student endpoints).

### `GET /api/student/library/shared` response shape

```json
{
  "shared": [
    {
      "accompaniment_id": 5,
      "title": "Nessun Dorma",
      "teacher_email": "ms-jones@rcnx.io",
      "has_score": true,
      "shared_at": 1716393600,
      "variants": [
        { "variant_id": 12, "label": "A=120", "tempo_pct": 100, "wav_token": "<64-hex>" }
      ]
    }
  ]
}
```

SQL constraints on the shared list:
- `accompaniment_shares` join: `as.student_id = current_student_id`.
- `teacher_students` join: `ts.teacher_id = a.teacher_id AND ts.student_id = current_student_id AND ts.status = 'active'` — revoked teacher relationships → accompaniment excluded from list.
- `accompaniments.deleted_at IS NULL`.
- Total accompaniments returned: capped at 200 per call (`LIMIT 200 ORDER BY shared_at DESC`). This bounds total token issuance regardless of variant count.
- Variants: `accompaniment_variants.deleted_at IS NULL AND wav_blob_key IS NOT NULL`; capped at 20 per accompaniment. Skip variants with null wav_blob_key (in-progress or purged) — no token issued.
- Combined worst-case token issuance per call: 200 × 20 = 4000. This can exceed `TOKEN_CAP = 1000` via LRU eviction, which is the designed behaviour. The cap ensures bounded memory use, not zero eviction. Document this in the handler comment.
- `has_score = true` when `page_blob_keys_json IS NOT NULL` AND `json_array_length(page_blob_keys_json) > 0`. (The `!= '[]'` predicate is redundant given the array-length check; omit it.)
- Accompaniments with zero non-deleted variants are included (empty `variants: []`).
- Response carries `Cache-Control: no-store`.

### `GET /api/student/library/own/:id/token`

Checks `student_assets.student_id = current_student_id AND deleted_at IS NULL
AND blob_key IS NOT NULL`.
Returns `{ "token": "<64-hex>" }` (TTL 300 s) with `Cache-Control: no-store` on success.
Returns 404 if not owned, deleted, or blob purged.

### `GET /api/student/library/shared/:accompaniment_id/token`

Query param `?variant_id=N` (required; missing or non-integer → `400 BAD_REQUEST`).
Checks:
1. `accompaniment_shares` row exists for `(accompaniment_id, current_student_id)`.
2. `teacher_students` active row for the accompaniment's teacher + current student.
3. `accompaniment_variants.id = variant_id AND accompaniment_id = :id AND deleted_at IS NULL AND wav_blob_key IS NOT NULL`.
Returns `{ "token": "<64-hex>" }` (TTL 300 s) with `Cache-Control: no-store` on success.
Returns 404 on any auth or data failure (including null `wav_blob_key`) — no oracle.

### Teacher share routes

**`POST /teach/:slug/library/assets/:id/shares`**

Body: `{ "student_ids": [1, 2, 3] }`. Cardinality cap: max 50 student IDs per call;
exceed → `400 { code: "bad_request", message: "too many student_ids (max 50)" }`.

- Verify slug ownership: `require_slug_owner`.
- Verify teacher owns accompaniment: `accompaniments.teacher_id = current_teacher_id AND id = :id`.
- Bulk insert using a CTE that inner-joins against `teacher_students WHERE teacher_id = current_teacher_id AND status = 'active'`, so non-relationship or revoked student IDs are silently skipped (not an error).
- `INSERT INTO accompaniment_shares … ON CONFLICT DO NOTHING`.
- Returns `{ "shared_count": N }` where N = rows actually inserted (not ON CONFLICT-skipped).
  Mixed valid/invalid request (one active, one not) returns `shared_count: 1`.

**`DELETE /teach/:slug/library/assets/:id/shares/:student_id`**

- Verify slug ownership: `require_slug_owner`.
- Verify teacher owns accompaniment: `accompaniments.teacher_id = current_teacher_id`.
  Wrong teacher → 403 Forbidden.
- `DELETE FROM accompaniment_shares WHERE accompaniment_id = :id AND student_id = :student_id`.
- Returns 204 on success, 404 if row didn't exist.

**`GET /teach/:slug/library/assets/:id/shares`**

- Verify slug ownership: `require_slug_owner`.
- Verify teacher owns accompaniment: `SELECT id FROM accompaniments WHERE id = :id AND teacher_id = current_teacher_id` — 403 if not owned.
- Returns `{ "shares": [{ "student_id", "display_name", "shared_at" }] }`.
- Joins `accompaniment_shares` → `student_accounts` for display_name.

### Cleanup extension

Extract a reusable private helper in `cleanup.rs`:
```rust
async fn purge_soft_deleted_table(
    db: &PgPool,
    blob: &Arc<dyn BlobStore>,
    table: &'static str,
    cutoff: i64,
) -> usize { … }
```

The helper selects `(id, blob_key)` from the target table where
`deleted_at < cutoff AND blob_key IS NOT NULL`, calls `BlobStore::delete`, then
sets `blob_key = NULL` on success. Returns count of purged rows. Same pattern as
existing recordings purge.

The `table` parameter is a `&'static str` constant (e.g., `"student_assets"`), not
user input. The helper builds the SQL string at call time using `format!` on a static
literal — no user-controlled data enters the query. All bind parameters (`$1` cutoff)
use sqlx placeholders normally. Add a `// table is a &'static str — no user input enters the query`
comment on the format! call (do NOT use `// Safety:` — that convention is reserved for Rust unsafe blocks).

Student upload body limit: define `pub(crate) const STUDENT_UPLOAD_MAX_BYTES: usize = 100 * 1024 * 1024;`
in `student_library.rs` and reference it in `DefaultBodyLimit::max(STUDENT_UPLOAD_MAX_BYTES)`
in `mod.rs`. Must be `pub(crate)` so `mod.rs` can reference it. Do not use raw literal `104_857_600`.

Extend `run_one_cleanup_cycle` to compute a separate 30-day cutoff and call:
```rust
let student_cutoff = now - STUDENT_BLOB_GRACE_SECS;  // NOT the existing 1-day cutoff
purge_soft_deleted_table(db, blob, "student_assets", student_cutoff).await;
purge_soft_deleted_table(db, blob, "practice_recordings", student_cutoff).await;
```

The existing `cutoff` (1-day `BLOB_GRACE_SECS`) is only used for the `recordings`
table. Student assets and practice recordings use a separate `student_cutoff`
computed from `STUDENT_BLOB_GRACE_SECS`. This prevents the two grace periods from
being accidentally conflated. Grace period: 30 days.

Use `pub(crate) const STUDENT_BLOB_GRACE_SECS: i64 = 30 * 86_400;` (not `pub` —
no external crate consumption).

---

## Component Design

```
server/migrations/
  0018_student_assets.sql
  0019_accompaniment_shares.sql
  0020_practice_recordings.sql

server/src/http/
  student_library.rs    ← new; student-authed endpoints
  teacher_shares.rs     ← new; teacher-authed share CRUD
  mod.rs                ← +9 route registrations

server/src/
  cleanup.rs            ← +2 table purges

server/tests/
  http_student_library.rs  ← TDD test file (written first)
```

---

## Test Strategy

### Property / invariant coverage

- Upload rejects non-audio MIME at magic-byte level (not just Content-Type header).
- Upload enforces 100 MB body limit before body is read.
- `student_assets.student_id` is the sole ownership gate — no cross-student access.
- `accompaniment_shares` (accompaniment_id, student_id) PK enforces idempotency.
- Teacher-share routes enforce `accompaniments.teacher_id = current_teacher_id`.
- Media tokens issued only after ownership/share verified at handler level.
- `deleted_at IS NULL` filter consistently applied in all list queries.

### Failure-path coverage

- Upload: wrong MIME, oversized body, no auth, magic-byte mismatch, WAV too short for header.
- Delete: other student's asset (404), already-deleted asset (404), no auth.
- Share: wrong teacher (403), non-existent student silently skipped.
- Token: owner gets 200, non-owner/non-share gets 404.

### Regression guards (from prior-round findings)

- Upload endpoint uses `DefaultBodyLimit` (R12 finding in library sprint: body-limit
  enforcement before handler). Guard: `Content-Length: 104857601` → 413 before handler runs.
- Cross-teacher isolation (library R2 pattern): teacher B cannot list/modify teacher A's shares.
- `student_accounts` CITEXT email uniqueness — upload from two students same email is blocked at DB level (not a new test, but insertion is via existing student_accounts table).

### Fixture reuse plan

- `common::create_student_account` (exists) — used in every test.
- `common::issue_student_session` (exists) — provides cookie.
- `common::spawn_app` (exists) — fresh per-test PostgreSQL DB.
- `common::seed_accompaniment_asset` (exists, confirmed via grep in `http_library.rs`) — insert accompaniment directly; reuse here.
- New `common` helper: `seed_student_asset(app, student_id, blob_key, title) -> i64` — inserts a `student_assets` row directly (for tests that don't need the upload path).
- New `common` helper: `seed_accompaniment_share(app, accompaniment_id, student_id, teacher_id)` — inserts a share row directly.

### Test runtime budget

Each test uses a real PostgreSQL DB (CI service container). Upload tests post ≤ 1 MB WAV
fixture (in-memory bytes, no disk I/O). Expected: ≤ 3 minutes total for this file.
Flaky policy: `sleep` is banned — use DB queries to assert state. All tests are
independent (no shared state between tests).

### Named test functions (one per deliverable)

**Migration foreign keys (direct SQL — exercise practice_recordings FKs)**
- `test_practice_recordings_fk_student_id_required` — INSERT with bad student_id → FK violation
- `test_practice_recordings_fk_accompaniment_id_optional` — NULL accompaniment_id allowed
- `test_practice_recordings_fk_student_asset_id_optional` — NULL student_asset_id allowed

**Duration parsing unit tests (in `src/http/student_library.rs` inline `#[cfg(test)]`)**
- `test_parse_wav_duration_standard_pcm` — 44-byte header, known byte_rate → correct seconds
- `test_parse_wav_duration_byte_rate_zero_returns_none` — byte_rate = 0 → None
- `test_parse_wav_duration_header_too_short_returns_none` — < 44 bytes → None
- `test_parse_wav_duration_extra_chunk_before_data_returns_none` — bytes [36..40] = `b"LIST"` (not `b"data"`) → None
- `test_parse_mp3_duration_tlen_frame_success` — ID3v2 TLEN frame present → correct seconds
- `test_parse_mp3_duration_fallback_from_bitrate` — no TLEN, bitrate readable → estimate
- `test_parse_mp3_duration_parse_failure_returns_none` — corrupt MP3 bytes → None

**`POST /api/student/library/upload`**
- `test_student_upload_wav_returns_201_with_duration`
- `test_student_upload_mp3_returns_201`
- `test_student_upload_pdf_returns_400_invalid_mime`
- `test_student_upload_mp4_returns_400_invalid_mime`
- `test_student_upload_midi_returns_400_invalid_mime`
- `test_student_upload_too_large_returns_413` — send actual 100MB+1 bytes with configured low limit
- `test_student_upload_no_auth_401`
- `test_student_upload_magic_byte_mismatch_returns_400` — Content-Type wav but bytes are PDF
- `test_student_upload_content_type_ignored` — Content-Type `application/octet-stream` but bytes are valid WAV → 201 (MIME from magic bytes, not header)
- `test_student_upload_wav_header_too_short_stores_null_duration`
- `test_student_upload_stores_blob_and_row`

**`GET /api/student/library/own`**
- `test_student_list_own_returns_own_assets`
- `test_student_list_own_excludes_deleted`
- `test_student_list_own_cross_isolation`
- `test_student_list_own_includes_media_token`
- `test_student_list_own_no_auth_401`
- `test_student_list_own_omits_blob_purged_assets`
- `test_student_list_own_cache_control_no_store` — response includes `Cache-Control: no-store`

**`DELETE /api/student/library/own/:id`**
- `test_student_delete_own_asset_soft_deletes`
- `test_student_delete_invalidates_media_token`
- `test_student_delete_other_asset_404`
- `test_student_delete_already_deleted_404`
- `test_student_delete_no_auth_401`

**`GET /api/student/library/own/:id/token`**
- `test_student_asset_token_owner_ok`
- `test_student_asset_token_is_usable_via_media_endpoint`
- `test_student_asset_token_other_student_404`
- `test_student_asset_token_deleted_404`
- `test_student_asset_token_no_auth_401`
- `test_student_asset_token_ttl_five_minutes` — token expires after 300 s (check TTL in store)
- `test_student_asset_token_cache_control_no_store` — response includes `Cache-Control: no-store`

**`GET /api/student/library/shared`**
- `test_student_list_shared_own_shares_only`
- `test_student_list_shared_has_score_true_when_pages_present`
- `test_student_list_shared_has_score_false_when_pages_null`
- `test_student_list_shared_has_score_false_when_pages_empty_array`
- `test_student_list_shared_includes_wav_tokens`
- `test_student_list_shared_no_auth_401`
- `test_student_list_shared_excludes_revoked_teacher_relationship`
- `test_student_list_shared_excludes_deleted_accompaniment`
- `test_student_list_shared_accompaniment_zero_variants_included`
- `test_student_list_shared_variant_cap_at_20` — accompaniment with 25 variants returns max 20
- `test_student_list_shared_excludes_null_wav_blob_key_variant` — variant with `wav_blob_key = NULL` is excluded from response and receives no token
- `test_student_list_shared_cache_control_no_store` — response includes `Cache-Control: no-store`
- `test_student_list_shared_accompaniment_cap_at_200` — 201 shared accompaniments → max 200 returned

**`GET /api/student/library/shared/:accompaniment_id/token`**
- `test_shared_accompaniment_token_shared_student_ok`
- `test_shared_accompaniment_token_unshared_student_404`
- `test_shared_accompaniment_token_bad_variant_404`
- `test_shared_accompaniment_token_missing_variant_id_400`
- `test_shared_accompaniment_token_revoked_teacher_404`
- `test_shared_accompaniment_token_no_auth_401`
- `test_shared_accompaniment_token_ttl_five_minutes` — token expires after 300 s (check TTL in store)
- `test_shared_accompaniment_token_cache_control_no_store` — response includes `Cache-Control: no-store`
- `test_shared_accompaniment_token_deleted_variant_404` — soft-deleted variant → 404
- `test_shared_accompaniment_token_null_wav_blob_key_404` — variant with `wav_blob_key = NULL` → 404 (no token issued)

**`GET /teach/:slug/library/assets/:id/shares`**
- `test_teacher_list_shares_returns_students`
- `test_teacher_list_shares_empty`
- `test_teacher_list_shares_wrong_teacher_403`
- `test_teacher_list_shares_no_auth_401`

**`POST /teach/:slug/library/assets/:id/shares`**
- `test_teacher_share_creates_rows`
- `test_teacher_share_idempotent`
- `test_teacher_share_wrong_teacher_403`
- `test_teacher_share_skips_non_relationship_students`
- `test_teacher_share_mixed_valid_invalid_shared_count_correct`
- `test_teacher_share_too_many_student_ids_400`
- `test_teacher_share_no_auth_401`

**`DELETE /teach/:slug/library/assets/:id/shares/:student_id`**
- `test_teacher_unshare_removes_row`
- `test_teacher_unshare_not_found_404`
- `test_teacher_unshare_wrong_teacher_403`
- `test_teacher_unshare_no_auth_401`

**Cleanup**
- `test_cleanup_purges_deleted_student_assets`
- `test_cleanup_purges_deleted_practice_recordings`
- `test_cleanup_does_not_purge_within_30d_grace_period`
- `test_cleanup_does_not_purge_active_student_assets`
- `test_cleanup_blob_delete_failure_preserves_blob_key` — if `BlobStore::delete` fails, `blob_key` remains non-null for retry next cycle

---

## Risks and Mitigations

| Risk | Mitigation |
|------|------------|
| WAV/MP3 duration parsing edge cases (truncated file, unusual encoding) | Store NULL on any parse error; test explicitly with a 20-byte "WAV" that has a too-short header |
| Cross-teacher data leakage through share routes | JOIN through `teacher_students.teacher_id = current_teacher_id` in student share queries; enforce `accompaniments.teacher_id` check before any insert |
| Body limit doesn't fire before handler (axum layer ordering) | Test `Content-Length: 104857601` with empty body — 413 expected; follow `post_asset` pattern exactly |
| Migration slot collision | Pre-flight check confirms 0018–0020 are free ✓ |
| Practice recordings table referenced in cleanup but upload route is Sprint 38 | Sprint 34 creates the table and cleanup hook; Sprint 38 adds the route. No conflict. |

---

## Out of Scope

- Practice recording upload/download API (Sprint 38)
- Teacher notification emails (Sprint 38)
- Student library UI (Sprint 36)
- Practice Room UI (Sprint 37)
- `PATCH /api/student/library/own/:id` (inline rename, Sprint 36)
