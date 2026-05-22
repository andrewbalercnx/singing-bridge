# Student Portal — System Design

_singing-bridge · Designed 2026-05-22 · Sprints 34–38_

---

## Overview

This document covers the system design for the expanded student portal: a library of
teacher-shared and student-uploaded assets, a solo practice room, practice recording
upload and playback, and teacher notification on student upload.

Sprints 34–38 implement this in five incremental layers. Each sprint is independently
shippable. The data layer (Sprint 34) must land before any UI sprint begins.

---

## Product constraints

- Students have **one teacher** per account. A student account is created by a specific
  teacher via invitation. If the same real-world person is invited by two teachers, they
  must use different email addresses — these become two unrelated accounts. The existing
  `UNIQUE` constraint on `student_accounts.email` enforces this.
- Students have **no access to OMR** or any synthesis pipeline. Audio uploads only.
- Student audio uploads: **WAV or MP3**, **100 MB maximum**, magic-byte validated server-side.
- Practice recordings are **voice-only** (no accompaniment mix). The backing track plays
  through the speaker; only the microphone is captured.
- Teacher notification on practice upload: **email**, using the existing Cloudflare email
  infrastructure. In-app notification badge is deferred to a later sprint.

---

## Data model

Three new tables, each introduced in Sprint 34.

### `student_assets` — student's own audio uploads

```sql
CREATE TABLE student_assets (
  id              BIGSERIAL PRIMARY KEY,
  student_id      BIGINT NOT NULL REFERENCES student_accounts(id),
  title           TEXT NOT NULL,
  blob_key        TEXT NOT NULL,
  mime_type       TEXT NOT NULL,       -- 'audio/wav' | 'audio/mpeg'
  duration_s      INTEGER,             -- populated server-side from file header
  file_size_bytes BIGINT NOT NULL,
  created_at      BIGINT NOT NULL,
  deleted_at      BIGINT              -- soft delete; blob purged by cleanup worker
);
```

Duration for WAV is parsed from the RIFF header on upload. For MP3 it is estimated from
`file_size_bytes / (bitrate / 8)` using the ID3 frame header bitrate field; stored as
NULL if parsing fails.

### `accompaniment_shares` — teacher grants student access to an accompaniment

```sql
CREATE TABLE accompaniment_shares (
  accompaniment_id BIGINT NOT NULL REFERENCES accompaniments(id),
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  shared_by        BIGINT NOT NULL REFERENCES teachers(id),
  shared_at        BIGINT NOT NULL,
  PRIMARY KEY (accompaniment_id, student_id)
);

CREATE INDEX accompaniment_shares_student ON accompaniment_shares (student_id);
CREATE INDEX accompaniment_shares_accompaniment ON accompaniment_shares (accompaniment_id);
```

The teacher who creates the share must own the accompaniment (`accompaniments.teacher_id =
shared_by`). Enforced in the HTTP handler, not via FK constraint.

Revoking a share deletes the row. Students mid-session lose access on next page load (media
tokens already issued remain valid until they expire, which is acceptable).

### `practice_recordings` — recordings from solo practice sessions

```sql
CREATE TABLE practice_recordings (
  id               BIGSERIAL PRIMARY KEY,
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  title            TEXT NOT NULL,
  blob_key         TEXT NOT NULL,
  duration_s       INTEGER,
  created_at       BIGINT NOT NULL,
  deleted_at       BIGINT,
  -- optional context: what was being practiced?
  accompaniment_id BIGINT REFERENCES accompaniments(id),
  student_asset_id BIGINT REFERENCES student_assets(id)
);

CREATE INDEX practice_recordings_student ON practice_recordings (student_id);
```

Teacher visibility is derived at query time via the `teacher_students` relationship: a
teacher can see all practice recordings for students where `teacher_students.teacher_id =
current_teacher AND teacher_students.student_id = practice_recordings.student_id AND
teacher_students.status = 'active'`. Revoked students' practice recordings remain visible
to the teacher (consistent with lesson recordings).

---

## HTTP surface

All student endpoints require a valid `sb_student_session` cookie unless noted.
All teacher endpoints require a valid teacher session and are slug-scoped.

### Student library

```
GET  /student/library
     → library page HTML (Sprint 36)

GET  /api/student/library/shared
     → JSON: accompaniments shared with this student (title, teacher name, id,
       has_score, accompaniment_variant_ids)

GET  /api/student/library/own
     → JSON: student's own uploads (id, title, mime_type, duration_s,
       file_size_bytes, created_at)

POST /api/student/library/upload
     → multipart/form-data; field "file" (WAV or MP3, ≤ 100 MB)
        optional field "title" (default: original filename without extension)
     ← 201 { id, title, duration_s }
     ← 400 INVALID_MIME if not WAV/MP3
     ← 400 FILE_TOO_LARGE if > 100 MB
     ← 422 PARSE_ERROR if magic bytes fail

DELETE /api/student/library/own/:id
     → soft-delete; 404 if not owned by current student
```

### Practice room

```
GET  /student/practice
     → practice room page HTML (Sprint 37)

GET  /api/student/practice/recordings
     → JSON: list of own practice recordings (id, title, duration_s, created_at,
       accompaniment_title, student_asset_title)

POST /api/student/practice/recordings
     → multipart/form-data; field "recording" (WebM, ≤ 200 MB)
        optional fields: "title", "accompaniment_id", "student_asset_id"
     ← 201 { id, title }
     ← 422 INVALID_FORMAT if not WebM

DELETE /api/student/practice/recordings/:id
     → soft-delete; 404 if not owned by current student
```

### Teacher library sharing

```
GET  /teach/:slug/library/:id/shares
     → JSON: list of { student_id, display_name, shared_at }

POST /teach/:slug/library/:id/share
     → body: { student_ids: [bigint] }
     → idempotent: already-shared students are ignored
     ← 200 { shared_count: N }
     ← 403 if accompaniment not owned by this teacher

DELETE /teach/:slug/library/:id/share/:student_id
     → 204 on success; 404 if share does not exist
```

### Teacher view of practice recordings

Extended in Sprint 38. The existing `GET /api/recordings` response gains an optional
`include_practice=true` query param that merges in practice recordings from the teacher's
active students. Each practice recording entry carries `source: "practice"`,
`student_display_name`, and `student_id` so the teacher UI can filter or group them.

---

## Media token extension

The existing media token system (`server/src/http/media_token.rs`) issues short-lived
tokens that grant unauthenticated access to a specific blob key. Sprint 34 extends the
grant logic with two new cases:

| Grant type | Auth check |
|------------|-----------|
| `StudentAsset { student_asset_id }` | `student_assets.student_id = current_student_id` |
| `PracticeRecording { practice_recording_id }` | `practice_recordings.student_id = current_student_id` OR teacher visibility |
| `SharedAccompaniment { accompaniment_id }` | `accompaniment_shares` row exists for current student |

The token payload is extended to carry the grant type alongside the blob key. No changes
to the token delivery endpoint (`/api/media/:token`).

---

## Blob storage

No changes to the flat `{uuid}.ext` namespace or the `BlobStore` trait. New asset types
use the same pattern:

| Asset | Key format |
|-------|-----------|
| Student audio upload | `{uuid}.wav` or `{uuid}.mp3` |
| Practice recording | `{uuid}.webm` |

Authorization is enforced entirely at the HTTP layer. The blob store has no ACL awareness.

Cleanup worker (`server/src/cleanup.rs`) extended to purge soft-deleted `student_assets`
and `practice_recordings` after 30 days, matching the existing recording purge policy.

---

## Practice session architecture

The practice room is **entirely client-side**. No WebSocket or WebRTC involvement.

Flow:
1. Student selects a track from their library (or no track).
2. Browser fetches a media token for the selected asset and plays it via Web Audio API.
3. Student clicks "Start Recording" — `MediaRecorder` captures the microphone only.
4. Student clicks "Stop" — recording blob is held in memory.
5. Student confirms title and clicks "Save" — `POST /api/student/practice/recordings`
   uploads the blob as `multipart/form-data`.
6. Server stores the blob, writes the `practice_recordings` row, sends a notification
   email to the teacher, and returns `201 { id }`.

Why not WebSocket? The practice room has no remote party. The signalling protocol is
designed for two-party sessions. Adding a "solo room" to the WebSocket state machine
would add significant complexity for no user benefit. Client-side recording with server
upload is the pattern already used by `recorder.js` in teacher sessions.

If pitch feedback or real-time analysis is added in a future sprint, an SSE stream
from the server is the right upgrade path — not WebSocket.

---

## Teacher notification

When a student uploads a practice recording (`POST /api/student/practice/recordings`),
the server:

1. Looks up the teacher via `teacher_students WHERE student_id = current_student_id AND
   status = 'active'` (always exactly one row given the 1:1 constraint).
2. Fetches the teacher's email from `teachers.email`.
3. Sends an email via the existing Cloudflare email client with subject:
   `[singing-bridge] {student_display_name} uploaded a practice recording`
   and body containing: student name, recording title, duration, and a direct link to
   the teacher's recording list (`/teach/{slug}/recordings`).
4. Email send failure is logged but does not fail the upload response (fire-and-forget).

In-app notification badge (teacher sees unread count on their dashboard) is out of scope
for Sprints 34–38. It is documented as a Backlog item.

---

## Security constraints

| Constraint | Enforcement |
|-----------|------------|
| No OMR access for students | No student-authed route touches `library.rs` OMR path; `POST /api/student/library/upload` only accepts WAV/MP3 |
| Upload size limit | `axum` body limit set to 100 MB for student upload routes; 200 MB for practice recording route |
| Magic-byte validation | WAV: `52 49 46 46 … 57 41 56 45`; MP3: `FF FB` / `FF F3` / `FF F2` / ID3 `49 44 33`; WebM: `1A 45 DF A3` |
| Student can only access own assets | All `student_assets` and `practice_recordings` queries filter by `student_id = current_student_id` |
| Teacher can only share own accompaniments | `POST .../share` checks `accompaniments.teacher_id = current_teacher_id` before insert |
| Shared accompaniment access | Media token grant verifies `accompaniment_shares` row at token issue time |
| Download | Lesson recordings: existing authenticated route + media token download attribute. Practice recordings: same media token system, `Content-Disposition: attachment` header added |

---

## Migration sequence

Next free migration slot as of Sprint 33 completion: `0018`.

| Number | File | Contents |
|--------|------|----------|
| `0018` | `student_assets.sql` | `student_assets` table + index |
| `0019` | `accompaniment_shares.sql` | `accompaniment_shares` table + two indexes |
| `0020` | `practice_recordings.sql` | `practice_recordings` table + index |

Run `ls server/migrations/ | sort` before plan review to confirm slots are still free.
