# PLAN: Sprint 32B — Student Return Auth + Recording Access

**R1 changes:** Four High and nine Medium findings addressed. Key structural changes:
(1) `GET /student/auth` now validates token and renders a confirm-page; `POST /student/auth` atomically
consumes — eliminates email-client prefetch from burning tokens. (2) Prior student sessions for the
returning student are revoked before the new cookie is issued (re-login invalidates old sessions).
(3) `IssuedLoginToken` struct body defined (raw_token, expires_at). (4) `check_login_rate` uses the
existing `Limits` struct. (5) Email-hash helper explicitly specified as `hash_token(&email.to_lowercase())`.
(6) Named test list expanded: concurrent race, malformed tokens, HTTP 429 integration, DevMailer
dispatch assertion, window-boundary, Cache-Control on all handlers, 302 + Location assertion for
recording route, best-effort upload failure. (7) SPRINTS.md formula corrected. (8) ADR note expanded.
(9) `get_student_index` renamed to `get_student_signin`. (10) `StudentDashboardData` + `load_dashboard`
extracted. (11) CSRF note added, email-hash follow-up scheduled, DevMailer token-redaction noted as
observability constraint (not testable without tracing-subscriber capture — accepted).

---

## Problem Statement

Sprint 32A delivered the student accounts schema, invitation claim flow, session cookies, and WS lobby
integration — but a student who has already claimed their invitation has no way to return. There is no
`/student` sign-in page, no login-token infrastructure, and the `recordings.student_account_id` column
added in migration 0015 is never written (all rows remain NULL). The student can visit `/teach/<slug>`
and take the guest path, losing their identity; they cannot stream their recordings without the email-gate
token each time.

This sprint closes those gaps: login token infrastructure (migration 0016), the six student-portal
HTTP handlers, authenticated recording access, and `student_account_id` population at recording upload.

Spec ref: `SPRINTS.md` §Sprint 32B. Depends on Sprint 32A (schema, session cookies, `auth/student.rs`).

---

## User Outcome

**Who benefits and what job are they doing?**
A student who was invited last week wants to return for today's lesson and also replay last week's
recording before the session starts. They open their browser, visit `/student`, enter their email, and
want to be in their teacher's lobby and playing back the recording — without needing to track down a
per-recording email-gate link.

**What does success look like from the user's perspective?**
The student visits `/student`, enters their email, sees "Check your email — we've sent you a sign-in
link", clicks the link within 24 hours, lands on a confirmation page, clicks "Sign in", and lands on
a dashboard that shows their teacher(s) with a "Join room" button and a list of their past recordings
they can play directly — no email address entry required. The entire return flow takes under a minute.

**Why is this sprint the right next step?**
Sprint 32A created the account infrastructure but left the student unable to use it after the initial
invite claim. Without 32B the account is a one-shot novelty — the student gains nothing by returning.
32B turns accounts into a durable relationship and makes the student-visible value (recordings,
teacher room links) accessible without friction. Sprint 32C's teacher UI also requires the session
count data that only starts accumulating once students actually return via authenticated sessions.

---

## ADR-0001 Coverage

The 32A amendment already covers the authenticated student path. The amendment text states:

> **Authenticated path (additive, opt-in):** A teacher may invite a student by email. The student
> claims the invitation, sets a display name, and receives a persistent account (`student_accounts`)
> and a session cookie (`student_sessions`). On subsequent visits, the server recognises the student
> via cookie…

This sprint operates entirely within that amendment. The following 32B-specific items are additive
extensions covered by the phrase "subsequent visits":

- **Login tokens** (`student_magic_links` table) — the mechanism by which a student with an existing
  account obtains a new session cookie. Token generation, single-use enforcement, and 24-hour TTL
  follow the same invariants as teacher magic links.
- **`/student/*` routes** — the student-facing portal (sign-in, dashboard, authenticated recording
  access). These are the UI side of the "subsequent visit" path.
- **Session revocation on re-login** — any prior unexpired `student_sessions` rows for the returning
  student are deleted atomically before the new cookie is issued. This aligns with the existing
  `process_invite_claim` pattern (32A R2 finding: old session revoked on email mismatch).
- **`recordings.student_account_id` writes** — best-effort population in `post_upload` so the
  authenticated recording stream can use primary-key equality rather than relying solely on the
  email-hash fallback.

No ADR text change is required. The amendment's "subsequent visits" phrase covers all of the above.

---

## Current State

From code reads and migration inspection:

### Auth infrastructure (student) — in place from 32A
- `auth/student.rs`: `StudentAccountId`, `STUDENT_SESSION_COOKIE_NAME`, `issue_student_session_cookie`,
  `resolve_student_from_cookie`, `active_teacher_student`, `prior_session_count` (returns `Ok(0)` — stub)
- `auth/student_invite.rs`: `issue_invite`, `consume_invite`, `mark_invitation_accepted`, `check_invite_rate`
- `auth/mailer.rs`: `Mailer` trait has `send_student_invite`; `send_student_login` deferred to 32B
  (noted in file header)
- `auth/rate_limit.rs`: `Limits { per_email, per_ip, window_secs }` struct — reused by Component 2

### Migration status
- Highest migration: `0015_student_accounts.sql`
- Migration 0015 comment: *"student_magic_links (login tokens) deferred to migration 0016 in Sprint 32B"*
- `recordings.student_account_id BIGINT NULL` exists but is never written

### Recording upload path
- `http/recordings.rs::post_upload` line 128: `sha256_str(&student_email.to_lowercase())` — no pepper.
  **Important:** The sprint spec references `sha256(lower(email) || pepper)` for the recordings
  email-hash fallback, but the actual stored hash is `sha256(lower(email))` with no pepper. **SPRINTS.md
  has been corrected** (see §Required SPRINTS.md Change below). The plan and implementation use
  `hash_token(&student_email.to_lowercase())` (the existing `auth::magic_link::hash_token` helper,
  which is `SHA-256(bytes)`).
- INSERT into `recordings` omits `student_account_id`; all rows are NULL.

### Recording gate (for comparison)
- `recording_gate.rs::post_verify` returns `blob.get_url(&blob_key)` as a JSON URL. The new
  authenticated route issues a `302 Location: <url>` redirect instead — standard media delivery,
  avoids a client-side JS fetch.

### Routes not yet registered
- `GET /student` — student sign-in form or redirect to dashboard
- `POST /student/login` — send login magic link
- `GET /student/auth` — validate token, render confirm page  ← two-step (see R1 change)
- `POST /student/auth` — consume token, issue cookie, redirect
- `GET /student/dashboard` — teacher list + recordings
- `GET /student/recordings/:id` — authenticated recording stream

### Rate limiting pattern
- `signup_attempts` table (email + peer_ip + attempted_at) used by teacher signup
- `recording_gate_attempts` table (peer_ip only) used by recording gate
- Student login needs both email and IP dimensions → new `student_login_attempts` table
- Asymmetry from invite rate limit: `check_invite_rate` (in `student_invite.rs`) only checks per-teacher
  count; student login checking per-email + per-IP is a different security property (prevents address
  enumeration, not just spam). The different shapes are intentional and documented.

---

## Required SPRINTS.md Change

`SPRINTS.md` Sprint 32B deliverables section incorrectly states:
> `recordings.student_id = current_student_id` OR `student_email_hash = sha256(lower(student.email) || pepper)`

The stored hash (from `recordings.rs` line 128) contains no pepper. The corrected formula is:
> `recordings.student_account_id = current_student_id` OR `student_email_hash = sha256(lower(student.email))`

This correction is applied to `SPRINTS.md` as part of this sprint.

---

## Component-by-Component Design

### Component 1: Migration 0016

**File:** `server/migrations/0016_student_magic_links.sql`

```sql
-- File: server/migrations/0016_student_magic_links.sql
-- Purpose: Login tokens for returning student auth, and login attempt tracking.
-- Last updated: Sprint 32B

CREATE TABLE student_magic_links (
  token_hash   BYTEA  PRIMARY KEY,
  student_id   BIGINT NOT NULL REFERENCES student_accounts(id),
  expires_at   BIGINT NOT NULL,
  consumed_at  BIGINT
);

CREATE TABLE student_login_attempts (
  email        CITEXT NOT NULL,
  peer_ip      TEXT   NOT NULL,
  attempted_at BIGINT NOT NULL
);

CREATE INDEX idx_student_login_attempts_email
  ON student_login_attempts(email, attempted_at DESC);
CREATE INDEX idx_student_login_attempts_ip
  ON student_login_attempts(peer_ip, attempted_at DESC);
```

### Component 2: `auth/student_login.rs` (new file)

**Purpose:** Login token issuance, atomic single-use consumption, and rate limiting for returning
students. Mirror of `auth/student_invite.rs` but for `student_magic_links`.

**Exports:** `IssuedLoginToken`, `issue_login_token`, `consume_login_token`, `check_login_rate`

**Struct:**
```rust
pub struct IssuedLoginToken {
    /// Sent to the student by email only — never persisted.
    pub raw_token: String,
    pub expires_at: i64,
}
```

**`issue_login_token(pool, student_id: StudentAccountId, ttl_secs: i64) -> Result<IssuedLoginToken>`**
- Calls `random_token_hex()`; stores `hash_token(&raw)` in `student_magic_links`
- Returns `IssuedLoginToken { raw_token: raw, expires_at }`

**`consume_login_token(pool, raw: &str) -> Result<StudentAccountId>`**
- `UPDATE student_magic_links SET consumed_at = $now WHERE token_hash = $hash AND consumed_at IS NULL AND expires_at > $now RETURNING student_id`
- Returns `AppError::BadRequest` on miss (identical response for expired, unknown, consumed — no oracle)

**`check_login_rate(pool, email: &str, peer_ip: &str, limits: &Limits, window_secs: i64) -> Result<()>`**
- Uses `auth::rate_limit::Limits` struct (consistent with teacher rate limiting)
- INSERT-before-COUNT pattern: INSERT into `student_login_attempts` first, then count per-email and
  per-IP within window in the same transaction
- Returns `AppError::TooManyRequests` if either limit exceeded
- Rationale for separate table (vs `signup_attempts`): different semantics (student login vs teacher
  signup), different per-email limit (5 vs 3), and avoiding cross-contamination of rate-limit windows

**Invariants:**
- Raw tokens never persisted; only `hash_token(raw)` stored (SHA-256)
- `consume_login_token` is atomic: exactly one concurrent caller wins
- `check_login_rate` counts the current attempt (tight TOCTOU window, acceptable soft guard)

### Component 3: `auth/mailer.rs` update

Add to the `Mailer` trait:
```rust
async fn send_student_login(&self, to: &str, url: &Url) -> Result<(), MailerError>;
```

Add `MAIL_SUBJECT_STUDENT_LOGIN = "Sign in to singing-bridge"`.

`DevMailer` implementation: `write_entry(to, "student_login", url)`.
Note: the raw claim URL is written to the dev-mail file but is not logged via `tracing::info!` — the
`tracing::info!` line logs recipient only (consistent with `send_student_invite`). The raw URL is
observable in the dev-mail file for test assertions.

`AcsMailer` implementation:
```
Hello,

Sign in to your singing-bridge account:

{url}

This link expires in 24 hours and can only be used once.
After clicking the link, click "Sign in" to complete the process.
```

### Component 4: `http/student_portal.rs` (new file)

**Six handlers.** All responses include `Cache-Control: no-store`.

---

**`get_student_signin` — `GET /student`**

- If valid `sb_student_session` cookie → `303 /student/dashboard`
- Otherwise → render sign-in form HTML (email input + submit, POST action `/student/login`)

---

**`post_student_login` — `POST /student/login`** (form-encoded `email`)

```
1. Normalise email: trim + to_lowercase; validate non-empty + contains '@'; max length per protocol::MAX_EMAIL_LEN
2. Extract peer_ip (ConnectInfo<SocketAddr> + trust_forwarded_for, same pattern as login.rs)
3. check_login_rate(pool, &email, &peer_ip, &Limits { per_email: 5, per_ip: 10 }, 3600) → 429 if exceeded
4. Lookup: SELECT id FROM student_accounts WHERE email = $1
   - Found: issue_login_token(pool, student_id, 24*3600) → state.mailer.send_student_login(&email, &url)
   - Not found: no token issued, no email sent
5. Always respond with the same "check your email" page (no enumeration)
```

CSRF note: `POST /student/login` sends a login email and consumes a rate-limit slot. Cross-site
requests can exhaust the rate limit for a target email. Mitigations: the rate limit is per-IP (the
attacker's browser is the origin), and the CSRF request would need to know the victim's email. No
CSRF token is added in 32B; this is accepted risk, consistent with the teacher magic-link login flow.

Behaviour when an existing session cookie is present: the handler proceeds normally (issues a fresh
login link). No redirect — the user may be requesting a new link on a different device.

---

**`get_student_auth` — `GET /student/auth?token=<…>`** ← VALIDATE ONLY (R1 change)

```
1. Extract token from query param
2. Compute hash_token(&token); check student_magic_links WHERE token_hash = $hash AND consumed_at IS NULL AND expires_at > $now
   - Invalid/expired/missing token → render "link expired or already used" page (no Set-Cookie; no consumption)
   - Valid → render confirm page:
       <h1>Sign in to singing-bridge</h1>
       <p>Click the button below to sign in.</p>
       <form method="POST" action="/student/auth">
         <input type="hidden" name="token" value="<html-escaped token>">
         <button type="submit">Sign in</button>
       </form>
```

The GET never consumes the token. Email-client prefetch or security-scanner GET cannot burn the link.

---

**`post_student_auth` — `POST /student/auth`** (form-encoded `token`)

```
1. Extract token from form body
2. consume_login_token(pool, &token) → StudentAccountId | 400 → render "link expired" page
3. Revoke prior sessions: DELETE FROM student_sessions WHERE student_id = $student_id
4. issue_student_session_cookie(pool, student_id, STUDENT_SESSION_TTL_SECS) → raw
5. Set-Cookie: sb_student_session=…; HttpOnly; SameSite=Lax; Path=/; Max-Age=…[; Secure]
6. 303 /student/dashboard
```

Revocation of prior sessions before issuing new cookie ensures re-login invalidates all prior devices.
This is the same behaviour as `process_invite_claim` for the email-mismatch case, generalised to always
revoke on login.

---

**`get_student_dashboard` — `GET /student/dashboard`** (requires `sb_student_session` cookie)

```
1. resolve_student_from_cookie → Some(id) or 303 /student
2. Fetch student email: SELECT email FROM student_accounts WHERE id = $1
3. load_dashboard(pool, student_id, &email) -> StudentDashboardData
4. Render HTML from StudentDashboardData
```

**`StudentDashboardData` struct:**
```rust
struct StudentDashboardData {
    teachers: Vec<TeacherRelationship>,
    recordings: Vec<RecordingEntry>,
}

struct TeacherRelationship {
    slug: String,
    teacher_email: String,
}

struct RecordingEntry {
    id: i64,
    created_at: i64,
    duration_s: Option<i64>,
    teacher_email: String,
    teacher_slug: String,
}
```

**`load_dashboard` async fn** (extracted to keep handler ≤ 30 lines):

```sql
-- Teachers (active relationships only):
SELECT t.slug, t.email AS teacher_email
FROM teacher_students ts
JOIN teachers t ON t.id = ts.teacher_id
WHERE ts.student_id = $1 AND ts.status = 'active'
ORDER BY ts.invited_at DESC

-- Recordings (student_account_id OR email-hash fallback):
SELECT r.id, r.created_at, r.duration_s, t.email AS teacher_email, t.slug
FROM recordings r
JOIN teachers t ON t.id = r.teacher_id
WHERE (r.student_account_id = $1 OR r.student_email_hash = $2)
  AND r.deleted_at IS NULL
ORDER BY r.created_at DESC
-- where $2 = hash_token(&student_email.to_lowercase())
```

Rendered HTML:
- Teacher section: each active teacher → "Join [teacher_email]'s room" button → `/teach/<slug>`
  (cookie carries auth, no URL parameter needed)
- Revoked relationships: excluded from join list; recordings from revoked teachers still visible
  (the recording belongs to the student regardless of relationship status)
- Recordings section: sorted newest-first; each row: date, teacher, duration, "Play" link → `/student/recordings/<id>`
- Empty teacher list: "Ask your teacher to send you an invitation."
- Empty recordings list: "Recordings from your lessons will appear here."

---

**`get_student_recording` — `GET /student/recordings/:id`** (requires `sb_student_session` cookie)

```
1. resolve_student_from_cookie → Some(id) or 404 (not redirect — avoids open-redirect risk)
2. Fetch student email for hash fallback: SELECT email FROM student_accounts WHERE id = $1
3. SELECT blob_key FROM recordings
   WHERE id = $2 AND deleted_at IS NULL
     AND (student_account_id = $1 OR student_email_hash = hash_token(&lower(&email)))
4. Not found / unauthorized → 404 (identical response; no oracle)
5. blob.get_url(&blob_key) → 302 Location: <url>
   (Azure SAS URL in prod; /api/dev-blob/:key in dev)
```

Response: `302` with `Location` header and no body.

### Component 5: `http/recordings.rs` — write `student_account_id` at upload

In `post_upload`, after `let teacher_id = require_auth(...)` and `let student_email = ...`:

```rust
// Best-effort: link to student account if one exists for this email.
let student_account_id: Option<StudentAccountId> = sqlx::query_as::<_, (StudentAccountId,)>(
    "SELECT id FROM student_accounts WHERE email = lower($1)",
)
.bind(&student_email)
.fetch_optional(&state.db)
.await
.ok()
.flatten()
.map(|(id,)| id);
```

Update the INSERT to:
```sql
INSERT INTO recordings
  (teacher_id, student_email, student_email_hash, created_at, duration_s, blob_key, token_hash, student_account_id)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
RETURNING id
```

`.ok().flatten()`: on DB failure the upload succeeds with NULL `student_account_id`. The email-hash
fallback covers the recording in all dashboard and recording-stream queries.

### Component 6: Router additions in `http/mod.rs`

Add `pub mod student_portal;` and:

```rust
.route("/student",
    get(student_portal::get_student_signin).post(student_portal::post_student_login))
.route("/student/auth",
    get(student_portal::get_student_auth).post(student_portal::post_student_auth))
.route("/student/dashboard", get(student_portal::get_student_dashboard))
.route("/student/recordings/:id", get(student_portal::get_student_recording))
```

### Component 7: `auth/student.rs` — update `prior_session_count` doc comment

Change the stub comment to: "Sprint 32C adds session_log.student_account_id (needed for lobby
prior-session chips)". No behaviour change — still returns `Ok(0)`.

---

## Test Strategy

### Property / invariant coverage

**File: `server/tests/http_student_portal.rs` (new)**

_Login token helpers (via `auth/student_login` fns directly)_
- `test_issue_login_token_inserts_row` — row inserted; hash stored; expires_at > now + 86399
- `test_login_token_hash_not_raw_in_db` — stored hash == `hash_token(&raw)`; raw string not in DB
- `test_consume_login_token_ok` — returns correct StudentAccountId; consumed_at set in DB
- `test_consume_login_token_second_attempt_rejected` — second consume returns BadRequest; consumed_at already set
- `test_consume_login_token_expired_rejected` — expired token (expires_at < now) returns BadRequest
- `test_consume_login_token_concurrent_only_one_wins` — spawn two tasks that simultaneously call
  `consume_login_token`; assert exactly one returns `Ok` and one returns `Err(BadRequest)` (regression
  guard for the atomic UPDATE invariant)

_Rate limiting_
- `test_login_rate_limit_per_ip_429` — 11th attempt from same IP within window → 429
- `test_login_rate_limit_per_email_429` — 6th attempt for same email within window → 429
- `test_login_rate_different_ip_not_blocked` — 5 attempts from IP-A do not block IP-B
- `test_login_rate_window_boundary_not_counted` — attempts outside the window (> 3600s ago) do not
  count toward the limit; verify the 6th attempt in window does not fire when the first 5 are stale

_`GET /student` (sign-in page)_
- `test_get_student_signin_unauthenticated_returns_form` — 200; body contains `<form`; Cache-Control: no-store
- `test_get_student_signin_authenticated_redirects_dashboard` — valid session cookie → 303 `/student/dashboard`

_`POST /student/login`_
- `test_post_student_login_known_email_sends_mail` — known email → response is "check your email" HTML;
  DevMailer file for the email exists and contains `"kind":"student_login"` (verifies mail dispatch)
- `test_post_student_login_unknown_email_same_response` — unknown email → response body byte-identical
  to known-email case (no enumeration); no DevMailer file written
- `test_post_student_login_http_429_on_ip_limit` — 11 POST requests from same peer IP → 11th is HTTP 429
- `test_post_student_login_invalid_email_empty_400` — empty email field → 400
- `test_post_student_login_invalid_email_no_at_400` — email without `@` → 400
- `test_post_student_login_with_existing_session_sends_new_link` — POST with valid session cookie →
  proceeds normally (issues new link); does not redirect
- `test_post_student_login_cache_control_no_store` — response carries Cache-Control: no-store

_`GET /student/auth` (validate only)_
- `test_get_student_auth_valid_token_renders_confirm_page` — valid unused token → 200; body contains
  `<form method="POST" action="/student/auth">`; `<input … name="token"`; no Set-Cookie header
- `test_get_student_auth_expired_renders_expired_page` — expired token → "link expired" page; no Set-Cookie
- `test_get_student_auth_unknown_token_renders_expired_page` — byte-identical to expired case
- `test_get_student_auth_consumed_token_renders_expired_page` — already-consumed token → same "expired" page
- `test_get_student_auth_empty_token_param_renders_expired_page` — `?token=` (empty) → expired page
- `test_get_student_auth_malformed_token_renders_expired_page` — `?token=notvalidhex!` → expired page
- `test_get_student_auth_missing_token_param_renders_expired_page` — no `?token=` query → expired page
- `test_get_student_auth_does_not_consume_token` — GET with valid token; assert `consumed_at IS NULL` in DB
- `test_get_student_auth_cache_control_no_store` — Cache-Control: no-store on all outcomes

_`POST /student/auth` (consume)_
- `test_post_student_auth_ok` — valid token → consumed_at set; Set-Cookie issued; 303 `/student/dashboard`
- `test_post_student_auth_revokes_prior_sessions` — student has one existing session row; POST → existing
  row deleted from `student_sessions` before new cookie issued
- `test_post_student_auth_expired_token_renders_expired_page` — expired → "link expired" page; no cookie
- `test_post_student_auth_consumed_token_renders_expired_page` — already consumed → same page

_`GET /student/dashboard`_
- `test_get_student_dashboard_requires_auth` — no cookie → 303 `/student`
- `test_get_student_dashboard_shows_active_teachers` — active `teacher_students` row → teacher's slug
  in response body
- `test_get_student_dashboard_revoked_teacher_no_join` — revoked teacher → no join button for that teacher
- `test_get_student_dashboard_shows_student_account_id_recordings` — recording with `student_account_id`
  set → appears
- `test_get_student_dashboard_email_hash_fallback` — recording with only `student_email_hash` (no
  `student_account_id`) → appears
- `test_get_student_dashboard_revoked_teacher_recordings_still_visible` — recordings from revoked
  teacher still in list
- `test_get_student_dashboard_empty_state` — student with no teachers, no recordings → page renders
  with "Ask your teacher" and "Recordings from your lessons" empty-state text
- `test_get_student_dashboard_cache_control_no_store` — Cache-Control: no-store

_`GET /student/recordings/:id`_
- `test_get_student_recording_ok` — own recording (student_account_id match) → 302 with non-empty
  Location header; no response body
- `test_get_student_recording_email_hash_fallback_ok` — own recording (email_hash only) → 302
- `test_get_student_recording_other_student_404` — other student's `recording_id` → 404
- `test_get_student_recording_deleted_404` — soft-deleted recording → 404
- `test_get_student_recording_no_auth_404` — no session cookie → 404 (not 303)
- `test_get_student_recording_cache_control_no_store` — Cache-Control: no-store

_`post_upload` changes (additions to `server/tests/http_recordings.rs`)_
- `test_post_upload_writes_student_account_id` — upload where student email matches `student_accounts`
  → `student_account_id` set in DB; verify via SELECT after upload
- `test_post_upload_no_account_student_account_id_null` — email with no matching account → column NULL;
  upload succeeds with 200
- `test_post_upload_best_effort_failure_succeeds` — not directly testable without mocking the DB;
  accepted as covered by NULL-account test above (the `.ok().flatten()` path)

### Failure-path coverage

- Unknown email `POST /student/login` → same "check your email" HTML as found email (no enumeration)
- Expired/consumed/unknown `GET /student/auth?token=…` → "link expired" page; no Set-Cookie; identical
  HTML for all failure cases
- Malformed/empty/missing token in GET or POST auth → "link expired" page
- Deleted recording → 404
- No session cookie on dashboard → 303 `/student`
- No session cookie on recording → 404 (not redirect)
- `post_upload` best-effort DB failure → upload succeeds, `student_account_id` NULL

### Regression guards (one per prior-round finding from 32A)

- (32A R1: email source DB-authoritative) `test_login_email_from_db_not_input` — account inserted with
  `email = 'alice@test.com'`; POST with `email = 'ALICE@TEST.COM'` (different case) → normalised to
  lowercase before lookup; login link sent to the stored address not the input address
- (32A R2: token not in POST path) `test_get_student_auth_does_not_consume_token` (covered above) — GET
  route never consumes; POST route in body only, not path
- (32A R3: consumed_at prevents dual-consume) `test_consume_login_token_concurrent_only_one_wins` (covered above)
- (32A R2 session revoke on mismatch) `test_post_student_auth_revokes_prior_sessions` (covered above)

### Fixture reuse plan

- `common::spawn_app()` and `app.insert_teacher_no_password()` from existing helpers
- New `common` helper: `app.create_student_account(email, display_name) -> StudentAccountId`
- New helper: `app.link_teacher_student(teacher_id, student_id)` — inserts active `teacher_students` row
- New helper: `app.issue_login_token_for(student_id) -> String` — returns raw token
- New helper: `app.insert_recording_for_student(teacher_id, student_account_id, email) -> i64` —
  inserts with both `student_account_id` and `student_email_hash` set; returns recording id
- Existing `app.insert_teacher_no_password` for teacher fixture
- Existing `app.state.db` for direct SQL assertions

### Test runtime budget

- Target: each test ≤ 500 ms; full new test file ≤ 15 s on CI
- No real HTTP calls to mailer (DevMailer writes to `tmp` dir; tests read the file)
- Rate-limit tests use distinct emails/IPs per test to avoid inter-test state
- Concurrent race test uses `tokio::join!` with real DB; acceptable since each spawns own TxDB

---

## Risks and Mitigations

1. **Two-step auth adds a confirm click.** GET validates + renders confirm form; POST consumes. This
   adds one browser click vs a single-click link. **Mitigation:** The confirm page is intentional UX
   (user sees "Sign in" button and clicks) — the extra step is minimal friction and protects against
   email-client prefetch burning tokens. Body: "Click Sign in to complete signing in."

2. **Prior session revocation on re-login.** Deleting all prior `student_sessions` rows on login means
   a student who logs in on device B loses their session on device A. **Accepted:** consistent with
   the existing `process_invite_claim` revocation behaviour from 32A. Students are typically on one
   device.

3. **Sprint spec pepper discrepancy.** Already corrected in SPRINTS.md and throughout this plan. The
   stored hash is `sha256(lower(email))` with no pepper. Using `hash_token(&email.to_lowercase())`.

4. **Email-hash fallback is brute-forceable after a DB breach.** A future sprint should backfill
   `student_account_id` for all historical recordings and then drop the email-hash fallback from
   student-auth queries. This is accepted risk for 32B; a FINDINGS tracker entry will be created as
   WONTFIX-for-now with a note to revisit once accounts are widely adopted.

5. **Blob redirect (302) vs JSON URL.** The recording gate returns JSON `{ url: "…" }` requiring JS.
   The student recording route returns `302 Location`. Both call `blob.get_url()`. No client-side
   code change needed for the student route since the "Play" links are native `<a href>` elements.
