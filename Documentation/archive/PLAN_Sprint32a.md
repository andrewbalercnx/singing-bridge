# PLAN: Sprint 32A — Student Accounts + Invitation Backend (R4)

## Problem Statement

Teachers regularly work with the same students over weeks or months, yet each session the student re-enters an email and appears in the lobby as an anonymous entry. There is no persistent relationship, no recognition, and no way for a student to return to a lesson without knowing the slug. Sprint 32A lays the auth foundation that Sprint 32B (student portal) and Sprint 32C (teacher UI) both depend on: the database schema, invitation send/claim flows, student session infrastructure, and WebSocket lobby changes that carry authenticated identity from cookie to lobby entry.

Spec ref: `SPRINTS.md` §Sprint 32A. ADR-0001 §Identity — amendment required (see below).

**R1 changes:** Six High and seven Medium findings addressed. Key structural fixes: `StudentAccountId` newtype to avoid `session_history::StudentId` collision; `student_magic_links` table deferred to 32B (only invite tokens needed in 32A, stored directly in `student_invitations`); claim identity resolution rewritten to look up by email rather than dead `existing_student_id`; WS propagation fully specified with pre-lock DB lookups; invite rate limit uses a `student_invitations`-count approach rather than the signup-only `rate_limit` module; DB-sourced email replaces client-supplied email for authenticated lobby entries; named test list expanded.

**R2 changes:** Three High and four Medium findings addressed. Token-URL equivalence claim corrected (path tokens are server-visible, fragment tokens are not — not equivalent posture); `teacher_id` provenance for `join_lobby` now specified (slug-to-teacher lookup before write lock); named test list completed (all exported helpers, all handler branches, all failure paths, mailer failure, session revocation on mismatch, display-name boundaries); old `student_sessions` row deleted on mismatch before new cookie issued; SHA-256 helpers delegate to existing `auth::cookie_hash` / `auth::magic_link::hash_token` (no new call sites); `send_student_login` deferred to 32B (no 32A call site); `post_invite_claim` logic extracted to `process_invite_claim()` helper; nextest priority entries noted.

**R3 changes:** One High and three Medium findings addressed. `consumed_at BIGINT` added to `student_invitations` migration (was missing; blocked `consume_invite` atomic update); POST route changed to `POST /student/invite` (no `:token` in path — token submitted body-only, keeping consumption out of access logs); `random_token_hex` made `pub(crate)` in `magic_link.rs` (was private, inaccessible to sibling modules); email validation dependency clarified (check Cargo.toml first, add if absent); two missing Low named tests added (`test_issue_student_session_cookie_inserts_row`, `test_get_invite_claim_page_consumed`); `student_display_name`/`student_email` two-query concern marked WONTFIX for 32A.

---

## User Outcome

**Who benefits and what job are they doing?**
A voice teacher who works with the same students week after week wants to invite a student by email and have them show up in the lobby as a named person. The student — who may not know the room slug — wants to click a link once, enter their name once, and be recognised from then on.

**What does success look like from the user's perspective?**
The teacher fills in an email address and clicks "Invite". The student receives an email, clicks the link, types "Call me Alice", and lands in the teacher's room lobby. From this sprint, the server-side `LobbyEntry` carries Alice's `display_name` and `student_account_id` (verified by integration test). The teacher UI chip comes in Sprint 32C — but the data is there and cross-teacher isolation is proven.

**Why is this sprint the right next step?**
Sprints 32B and 32C have a hard dependency on the schema, session cookies, and token infrastructure built here. The security-critical patterns — HMAC-SHA256 tokens, same-hash storage as teacher sessions, no account enumeration, cross-teacher isolation on WS upgrade — must be council-reviewed before any UI layer builds on top of them.

---

## ADR-0001 Amendment

**Current text** (§Identity): *"Student: stateless. No account, no student record, no persistent state between visits."*

**Amended text:**
- **Guest path (default):** A student arriving at `/teach/<slug>` without a session cookie enters their email, appears in the lobby, and leaves no record. This path is unchanged and remains the default for any student who has not been explicitly invited.
- **Authenticated path (additive, opt-in):** A teacher may invite a student by email. The student claims the invitation, sets a display name, and receives a persistent account (`student_accounts`) and a session cookie (`student_sessions`). On subsequent visits, the server recognises the student via cookie and populates `LobbyEntry` with their identity, including their DB-sourced email (not client-supplied). Authenticated access is additive; it does not replace the guest path.
- **WS upgrade:** The `/ws` upgrade handler now checks both `sb_session` (teacher) and `sb_student_session` (student) cookies. Student identity resolution only populates `LobbyEntry` fields when the student has an active `teacher_students` row for the specific room being joined.

The ADR amendment is committed to `knowledge/decisions/0001-mvp-architecture.md` and `knowledge/architecture/signalling.md` as part of this sprint.

---

## Current State

From codegraph and code reads:

### Auth infrastructure (teacher)
- `auth/mod.rs`: `SESSION_COOKIE_NAME = "sb_session"`, `issue_session_cookie`, `resolve_teacher_from_cookie`, `cookie_hash`, `extract_cookie_value`
- `auth/magic_link.rs`: SHA-256 hash stored, raw never persisted; atomic `UPDATE … RETURNING` consume pattern
- `auth/mailer.rs`: `Mailer` trait with `DevMailer` (file sink) and `AcsMailer` (Azure Communication Services) implementations

### Existing `StudentId` — name collision
`ws/session_history.rs` already defines `pub struct StudentId(i64)` — an opaque newtype for the `students` table (teacher-scoped email records). The new `student_accounts` table uses **`StudentAccountId`** throughout to avoid any collision.

### WebSocket upgrade
`ws/mod.rs::ws_upgrade` (line 84): already calls `resolve_teacher_from_cookie` and passes `candidate_teacher: Option<TeacherId>` to `run()`. Student cookie resolution follows the identical pattern.

### Lobby state
- `state.rs::LobbyEntry` (line 87): no student identity fields yet
- `ws/protocol.rs::LobbyEntryView` (line 113): serialised mirror
- `ws/lobby.rs::join_lobby` (line 133): constructs `LobbyEntry` from `ClientMsg::LobbyJoin`

### Routes / router
`http/mod.rs::router` (line 42): axum router; all new routes added here. Slug ownership checks follow the existing pattern in `library.rs` / `history.rs`: `resolve_teacher_from_cookie` then `SELECT id FROM rooms WHERE slug = $1 AND teacher_id = $2`.

### Migrations
Current highest: `0014_variant_score_render_status.sql`. Next: `0015_student_accounts.sql`.

### Rate limiting
`auth/rate_limit.rs::check_and_record`: keyed on `(email, peer_ip)` against `signup_attempts` table. Invite rate limiting needs a different shape — teacher-id-keyed — implemented as a COUNT query against `student_invitations` (see Component 4).

---

## Proposed Solution

Mirror the teacher auth pattern for student sessions. Invite tokens are stored in `student_invitations.token_hash` (SHA-256); no separate `student_magic_links` table is needed in 32A — login tokens (kind=login) are 32B's concern and will be added in migration 0016. This removes the unused-table ambiguity raised in R1.

**Token posture — important distinction from teacher magic links.** Teacher magic links are delivered as URL fragments (`/auth/verify#token=...`). Fragments are never sent to the server and do not appear in access logs. Student invite tokens use path parameters (`/student/invite/:token`), which are server-visible and access-log-visible.

Compensating controls (applied in this sprint):
- `Cache-Control: no-store` on all claim responses (disables CDN/proxy caching)
- No application-level logging of raw token values — mailer logs the recipient email only
- Tokens are single-use (atomic consume) and short-lived (72 h)
- Claim HTML form embeds the token in a `<input type="hidden">` in a POST body — actual consumption does not re-expose the token in a logged URL

Access-log redaction at the reverse-proxy level (strip/mask `/student/invite/<token>` paths in nginx) is a hardening step noted for Sprint 32B infra work. It does not block 32A, which relies on the controls above.

---

## Component Design

### 1. Migration: `server/migrations/0015_student_accounts.sql`

```sql
-- File: server/migrations/0015_student_accounts.sql
-- Purpose: Student accounts, invitations, sessions, and teacher-student relationships.
-- Last updated: Sprint 32A
-- Note: student_magic_links (login tokens) deferred to 0016 in Sprint 32B.

CREATE TABLE student_accounts (
  id           BIGSERIAL PRIMARY KEY,
  email        CITEXT    NOT NULL UNIQUE,
  display_name TEXT      NOT NULL,
  created_at   BIGINT    NOT NULL
);

-- Invite tokens are stored directly here (token_hash = SHA-256(raw_token)).
-- consumed_at: set atomically on first claim attempt (prevents dual-consume).
-- accepted_at + student_id: set after account is found/created (records completion).
CREATE TABLE student_invitations (
  id             BIGSERIAL PRIMARY KEY,
  teacher_id     BIGINT NOT NULL REFERENCES teachers(id),
  invited_email  CITEXT NOT NULL,
  token_hash     BYTEA  NOT NULL UNIQUE,
  sent_at        BIGINT NOT NULL,
  expires_at     BIGINT NOT NULL,
  consumed_at    BIGINT,
  accepted_at    BIGINT,
  student_id     BIGINT REFERENCES student_accounts(id)
);

CREATE TABLE student_sessions (
  cookie_hash  BYTEA  PRIMARY KEY,
  student_id   BIGINT NOT NULL REFERENCES student_accounts(id),
  issued_at    BIGINT NOT NULL,
  expires_at   BIGINT NOT NULL
);

CREATE TABLE teacher_students (
  teacher_id   BIGINT NOT NULL REFERENCES teachers(id),
  student_id   BIGINT NOT NULL REFERENCES student_accounts(id),
  invited_at   BIGINT NOT NULL,
  status       TEXT   NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'revoked')),
  PRIMARY KEY (teacher_id, student_id)
);

CREATE INDEX idx_student_invitations_teacher ON student_invitations(teacher_id, sent_at DESC);
CREATE INDEX idx_teacher_students_teacher    ON teacher_students(teacher_id, status);

ALTER TABLE recordings ADD COLUMN IF NOT EXISTS student_account_id BIGINT
  REFERENCES student_accounts(id);
```

### 2. `server/src/auth/student.rs` (new)

Mirrors `auth/mod.rs` for students. `StudentAccountId` is a distinct newtype — no collision with `session_history::StudentId`.

```rust
// Constants
pub const STUDENT_SESSION_COOKIE_NAME: &str = "sb_student_session";
pub const STUDENT_SESSION_TTL_SECS: i64 = 30 * 24 * 3600; // 30 days

// Newtype — prevents cross-use with session_history::StudentId at compile time
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(transparent)]
pub struct StudentAccountId(i64);

// Delegates to auth::cookie_hash — no new SHA-256 call site introduced.
// Re-exported here as an alias so callers in student.rs don't cross-import.
use super::cookie_hash as student_cookie_hash;

// INSERT INTO student_sessions; returns raw cookie value
pub async fn issue_student_session_cookie(
    pool: &PgPool, student_id: StudentAccountId, ttl_secs: i64
) -> Result<String>

// Extracts STUDENT_SESSION_COOKIE_NAME → SHA-256 → queries student_sessions
// WHERE cookie_hash = $1 AND expires_at > now(); returns None on any failure (silent)
pub async fn resolve_student_from_cookie(
    pool: &PgPool, headers: &HeaderMap
) -> Option<StudentAccountId>

// SELECT display_name FROM student_accounts WHERE id = $1
pub async fn student_display_name(
    pool: &PgPool, student_id: StudentAccountId
) -> Result<Option<String>>

// SELECT email FROM student_accounts WHERE id = $1
pub async fn student_email(
    pool: &PgPool, student_id: StudentAccountId
) -> Result<Option<String>>

// SELECT EXISTS (... WHERE teacher_id = $1 AND student_id = $2 AND status = 'active')
pub async fn active_teacher_student(
    pool: &PgPool, teacher_id: TeacherId, student_id: StudentAccountId
) -> Result<bool>

// Returns Ok(0) in 32A — stub. 32B adds session_log.student_account_id and a real query.
pub async fn prior_session_count(
    _pool: &PgPool, _teacher_id: TeacherId, _student_id: StudentAccountId
) -> Result<u32> { Ok(0) }
```

### 3. `server/src/auth/student_invite.rs` (new)

Token issuance and atomic consumption for invite tokens stored in `student_invitations`.

```rust
pub struct IssuedInvite {
    pub raw_token: String,  // sent to student via email only; never persisted
    pub expires_at: i64,
    pub invitation_id: i64,
}

pub struct ConsumedInvite {
    pub invitation_id: i64,
    pub teacher_id: TeacherId,
    pub invited_email: String,
    // NOTE: student_id field from student_invitations is NOT used here —
    // see post_invite_claim for why account lookup is done by email instead.
}

// Delegates to auth::magic_link::hash_token — no new SHA-256 call site.
use super::magic_link::hash_token as hash_invite_token;

// random_token_hex() → hash → INSERT INTO student_invitations
pub async fn issue_invite(
    pool: &PgPool,
    teacher_id: TeacherId,
    invited_email: &str,
    ttl_secs: i64,
) -> Result<IssuedInvite>

// Atomic: UPDATE student_invitations SET consumed_at = now
//         WHERE token_hash = $1 AND consumed_at IS NULL AND expires_at > now
//         RETURNING id, teacher_id, invited_email
// Returns Err(BadRequest) for unknown/expired/already-consumed.
// Response is identical for all failure cases — no oracle.
pub async fn consume_invite(pool: &PgPool, raw: &str) -> Result<ConsumedInvite>

// UPDATE student_invitations SET accepted_at = $1, student_id = $2
// WHERE id = $3
pub async fn mark_invitation_accepted(
    pool: &PgPool,
    invitation_id: i64,
    student_id: StudentAccountId,
    now: i64,
) -> Result<()>

// Invite rate limit: count invites sent by this teacher in the last window_secs.
// Uses student_invitations table directly — no separate attempts table needed.
// Returns Err(TooManyRequests) if count >= limit.
pub async fn check_invite_rate(
    pool: &PgPool,
    teacher_id: TeacherId,
    limit: usize,
    window_secs: i64,
) -> Result<()>
// Implementation:
//   let count: (i64,) = SELECT COUNT(*) FROM student_invitations
//                        WHERE teacher_id = $1 AND sent_at > $2
//   if count.0 as usize >= limit { Err(TooManyRequests) }
```

### 4. `server/src/auth/mailer.rs` (modified)

Add two methods to the `Mailer` trait. Parameters use `&Url` (from the `url` crate, consistent with `Config::base_url`) to ensure the claim URL is structurally valid before sending.

```rust
fn send_student_invite(&self, to: &str, claim_url: &Url) -> Result<(), MailerError>;
```

Only `send_student_invite` is added in 32A — it has a concrete call site in Component 7 (`post_teacher_invite`). `send_student_login` is deferred to Sprint 32B (login token flow) to avoid expanding the trait surface before it has a call site. `DevMailer` writes the claim URL to file (no logging of the raw URL value — only the recipient email is logged); `AcsMailer` sends via Azure Communication Services. Add constant `MAIL_SUBJECT_STUDENT_INVITE`.

### 5. `server/src/auth/magic_link.rs` (modified)

Change `random_token_hex` from private to `pub(crate)` so sibling modules (`student.rs`, `student_invite.rs`) can call it for token and session cookie generation without duplicating the random-bytes logic.

### 6. `server/src/auth/mod.rs` (modified)

Add `pub mod student;` and `pub mod student_invite;`. Re-export `StudentAccountId` and `STUDENT_SESSION_COOKIE_NAME` at module level for convenience.

### 6. `server/src/http/student_invite.rs` (new)

```
GET  /student/invite/:token  → get_invite_claim_page
POST /student/invite         → post_invite_claim
```

**Important: POST uses a separate route without `:token` in the path.** The token is submitted only in the POST body (as a hidden form field). This keeps the raw token out of server access logs on the consumption path — only the GET URL exposes the token in the access log (unavoidable; mitigated by single-use consume and short TTL).

**Both responses include `Cache-Control: no-store`.**

Note: `html_escape_attr` currently lives in `signup.rs` as a private function. It will be changed to `pub(crate)` in `signup.rs` and imported from there — no duplication.

**`get_invite_claim_page`:**
- Look up `student_invitations` by `hash_invite_token(token)` (read-only — does not consume)
- If the row is missing, expired, or `consumed_at IS NOT NULL`: return 200 with the generic "This invitation has expired — ask your teacher to resend" HTML. **Do not distinguish** between missing, expired, and consumed — same response body, same status code, same timing.
- Otherwise: return claim HTML with display name `<input>` and the raw token in a hidden `<input name="token">` within a `<form method="POST">`. The token value in the form field must be HTML-attribute-escaped via `crate::http::signup::html_escape_attr`.

**`post_invite_claim`:**
The handler calls `process_invite_claim(pool, form, headers) -> Result<ClaimResult, ClaimError>` for all business logic; the handler itself only parses input, calls the helper, sets the cookie, and redirects.

`process_invite_claim(pool, form, headers) -> Result<ClaimResult, ClaimError>`:
1. Extract `token` from form body (not path — POST body is not server-access-logged)
2. Call `student_invite::consume_invite(pool, token)` → `ConsumedInvite { invitation_id, teacher_id, invited_email }`. On Err: return `ClaimError::Expired`.
3. Look up existing account: `SELECT id FROM student_accounts WHERE email = $1` binding `invited_email`. This is the authoritative lookup — the client-supplied email from `LobbyJoin` is not trusted.
4. **If account found:** use that `student_account_id`. Skip account creation.
5. **If no account:** validate `display_name` from form (non-empty after trim, ≤ 100 chars); `INSERT INTO student_accounts`; get new `student_account_id`.
6. **Session-email safety:** if the caller already has a valid `sb_student_session` cookie, resolve the cookie's `student_account_id`. If it differs from the resolved `student_account_id` (different student claiming this invite): `DELETE FROM student_sessions WHERE cookie_hash = $1` to revoke the old session before proceeding. Return the invited email's account.
7. `INSERT INTO teacher_students (teacher_id, student_id, invited_at, status='active') ON CONFLICT DO NOTHING`
8. `mark_invitation_accepted(pool, invitation_id, student_account_id, now)`
9. Return `ClaimResult { student_account_id, teacher_id }`.

Handler after `process_invite_claim`:
- `issue_student_session_cookie(pool, student_account_id, STUDENT_SESSION_TTL_SECS)` → raw cookie
- Look up `rooms.slug` WHERE `teacher_id = $1`; redirect 303 to `/teach/<slug>`
- Set `Set-Cookie: sb_student_session=<raw>; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age=<ttl>`
- **`Cache-Control: no-store`** on all responses from this handler.

### 7. `server/src/http/teacher_invite.rs` (new)

```
GET  /teach/:slug/students/invite → get_invite_form   (minimal HTML form for manual testing)
POST /teach/:slug/students/invite → post_teacher_invite
```

```rust
struct InviteForm { email: String }
```

**`post_teacher_invite`:**
1. `resolve_teacher_from_cookie(pool, headers)` → 401 if not authenticated
2. `SELECT id FROM rooms WHERE slug = $1 AND teacher_id = $2` → 403 if not the room owner (same pattern as `library.rs`)
3. Validate email: basic RFC 5321 format check. Use the `email_address` crate (add to `server/Cargo.toml` if absent — check first with `grep "email_address" server/Cargo.toml`; otherwise use `addr::parse_email_address` or a simple regex checking for `@` and max 254 chars), ≤ 254 chars → 422 on invalid
4. `check_invite_rate(pool, teacher_id, 20, 3600)` → 429 if exceeded
5. `student_invite::issue_invite(pool, teacher_id, email, 72 * 3600)` → `IssuedInvite`
6. Build claim URL: `config.base_url.join(&format!("/student/invite/{}", issued.raw_token))?`
7. `mailer.send_student_invite(&email, &claim_url)` — on mailer error: log at `warn!` level (log the error kind, **not** the raw token or claim URL), return 503
8. Return 200 JSON `{ "invitation_id": <id> }`

### 8. `server/src/ws/mod.rs` (modified)

In `ws_upgrade` (line 84), after resolving `candidate_teacher`:

```rust
let candidate_student = auth::student::resolve_student_from_cookie(&state.db, &headers).await;
```

Pass `candidate_student: Option<StudentAccountId>` to `run()`. `run()` stores it in a local variable passed into `handle_lobby_join`.

### 9. `server/src/ws/connection.rs` (modified)

Add to `ConnContext`:

```rust
pub candidate_student_id: Option<StudentAccountId>,
```

Populated at upgrade; read in `join_lobby`.

### 10. `server/src/ws/lobby.rs` (modified)

In `handle_lobby_join` (which dispatches to `join_lobby`), **before acquiring the room write lock**, resolve the owning teacher from the room slug. The student path does not rely on a teacher cookie — the teacher identity comes from the room record:

```rust
// Resolve owning teacher from slug — required for active_teacher_student check.
// Done before the write lock to avoid await_holding_lock.
let teacher_id: TeacherId = sqlx::query_scalar!(
    "SELECT teacher_id FROM rooms WHERE slug = $1",
    slug
)
.fetch_one(pool)
.await
.map(TeacherId::from)?;
```

Then in `join_lobby` (line 133), **before acquiring the room write lock**, perform student identity resolution:

```rust
// All DB lookups happen before room_or_insert() acquires the write guard
// to avoid await_holding_lock violations.
let student_identity = if let Some(sid) = ctx.candidate_student_id {
    // teacher_id resolved from slug above — not from cookie
    if auth::student::active_teacher_student(pool, teacher_id, sid).await? {
        let display_name = auth::student::student_display_name(pool, sid).await?;
        let db_email = auth::student::student_email(pool, sid).await?;
        let prior_count = auth::student::prior_session_count(pool, teacher_id, sid).await?;
        Some((sid, display_name, db_email, prior_count))
    } else {
        None
    }
} else {
    None
};
```

Then when constructing `LobbyEntry`:
- If `student_identity` is `Some((sid, name, db_email, count))`: set `student_account_id`, `display_name`, `prior_session_count`; **override `email` with `db_email.unwrap_or(join_msg.email)`** — the server-sourced email replaces the client-supplied email for authenticated entries (prevents impersonation via crafted `LobbyJoin` email field)
- If `None`: all identity fields are `None`; `email` is the client-supplied value as before

### 11. `server/src/state.rs` (modified)

Add to `LobbyEntry`:
```rust
pub student_account_id: Option<StudentAccountId>,
pub display_name: Option<String>,
pub prior_session_count: Option<u32>,
```

Update `view()` to project these into `LobbyEntryView`.

### 12. `server/src/ws/protocol.rs` (modified)

Add to `LobbyEntryView`:
```rust
#[serde(skip_serializing_if = "Option::is_none")]
pub student_account_id: Option<i64>,
#[serde(skip_serializing_if = "Option::is_none")]
pub display_name: Option<String>,
#[serde(skip_serializing_if = "Option::is_none")]
pub prior_session_count: Option<u32>,
```

Fields absent from JSON when `None` (not null). Guest lobby entries are serialisation-identical to pre-sprint.

### 13. `server/src/http/mod.rs` (modified)

Add modules and routes:
```rust
pub mod student_invite;
pub mod teacher_invite;

// Routes:
.route("/student/invite/:token",
    get(student_invite::get_invite_claim_page))
.route("/student/invite",
    post(student_invite::post_invite_claim))
.route("/teach/:slug/students/invite",
    get(teacher_invite::get_invite_form)
    .post(teacher_invite::post_teacher_invite))
```

### 14. Knowledge base (modified)

- `knowledge/decisions/0001-mvp-architecture.md`: append ADR amendment as described above
- `knowledge/architecture/signalling.md`: add note that `ws_upgrade` now also resolves `sb_student_session` cookie; `LobbyEntry` has three optional student identity fields populated server-side (not client-supplied). Also document the **pre-lock student identity resolution order**: (1) slug → teacher_id lookup, (2) `active_teacher_student` check, (3) `student_display_name`/`student_email`/`prior_session_count` — all before `room_or_insert()` acquires the `RwLock` write guard. This extends the existing "no `.await` under the write guard" invariant.

---

## Test Strategy

### Property / invariant coverage

- `test_invite_token_hash_not_raw_in_db` — issue invite, query `student_invitations.token_hash` directly; assert it does not equal the raw token string's bytes; assert `SHA-256(raw) == stored_hash`
- `test_student_session_cookie_hash_not_raw` — issue session, query `student_sessions.cookie_hash`; same invariant
- `test_lobby_entry_view_json_omits_null_identity_fields` — guest `LobbyEntryView` serialised JSON has no `student_account_id`, `display_name`, or `prior_session_count` keys

### Failure-path coverage

- `test_claim_expired_token_generic_html` — POST with an expired token → 200 with generic HTML body
- `test_claim_unknown_token_generic_html` — POST with random hex → 200 with identical generic HTML body (byte-equal to expired case — same HTML constant)
- `test_claim_consumed_token_generic_html` — POST twice with same valid token → second POST returns generic HTML
- `test_invite_non_owner_teacher_rejected` — teacher session for different slug → 403
- `test_invite_invalid_email_rejected` — `POST /teach/:slug/students/invite` with `"not-an-email"` → 422
- `test_invite_rate_limit` — POST 21 invites in one hour from same teacher → 21st returns 429
- `test_ws_revoked_student_guest_path` — student with `teacher_students.status='revoked'` joins → `LobbyEntry` has null identity fields
- `test_ws_cross_teacher_isolation` — student authenticated for Teacher A joins Teacher B's room → null identity fields

### Regression guards

- `test_guest_lobby_entry_unchanged` — guest student (`LobbyJoin` with no session cookie) → `LobbyEntryView` fields match pre-sprint shape exactly; no new keys present (S1/S3/S9 regression)
- `test_teacher_session_unaffected` — teacher auth flow unchanged; `resolve_teacher_from_cookie` returns same result with and without `sb_student_session` cookie present in same request (S10 regression)
- `test_existing_ws_clients_unaffected` — `LobbyJoin` message without student cookie → handled identically to pre-sprint

### Named tests for each exported auth function

- `test_issue_invite_inserts_row` — `issue_invite` inserts a `student_invitations` row with correct `teacher_id`, `invited_email`, `expires_at`
- `test_consume_invite_marks_consumed_at` — `consume_invite` sets `consumed_at` atomically; subsequent `consume_invite` returns Err
- `test_consume_invite_concurrent_dual_consume` — spawn two tasks calling `consume_invite` with the same raw token concurrently; exactly one returns Ok, one returns Err
- `test_resolve_student_from_cookie_valid` — session inserted with future `expires_at` → `resolve_student_from_cookie` returns the correct `StudentAccountId`
- `test_resolve_student_cookie_expired` — session inserted with `expires_at` in past → `resolve_student_from_cookie` returns None
- `test_active_teacher_student_active` — `teacher_students.status='active'` → `active_teacher_student` returns true
- `test_active_teacher_student_false_for_revoked` — `teacher_students.status='revoked'` → `active_teacher_student` returns false
- `test_student_display_name_from_db` — `student_display_name(pool, id)` returns the name set at account creation
- `test_student_email_from_db` — `student_email(pool, id)` returns the email set at account creation
- `test_issue_student_session_cookie_inserts_row` — `issue_student_session_cookie(pool, id, ttl)` inserts a row in `student_sessions`; the returned cookie value hashes to the stored `cookie_hash`
- `test_mark_invitation_accepted_sets_accepted_at_and_student_id` — after `mark_invitation_accepted`, `student_invitations.accepted_at IS NOT NULL` and `student_invitations.student_id = student_account_id`
- `test_prior_session_count_zero_in_32a` — fresh teacher-student pair → `prior_session_count` returns 0 (32A stub)

### Claim branch tests

- `test_claim_new_account_created` — no prior `student_accounts` row for invited_email → row created, `display_name` stored, `teacher_students` row inserted, session cookie set
- `test_claim_existing_account_by_email` — `student_accounts` row already exists for invited_email → no new row created, existing `student_account_id` used, `teacher_students` relationship added
- `test_claim_already_authenticated_matching_email` — caller has valid `sb_student_session` cookie whose account email = invited_email → no new account, relationship added, cookie refreshed
- `test_claim_already_authenticated_mismatched_email` — caller has valid session but for a different email → old session row deleted; invited_email's account used (created if needed); new session cookie issued for that account
- `test_claim_session_revoked_on_mismatch` — after mismatched claim, the old `student_sessions.cookie_hash` row is absent from DB; the old cookie value is no longer valid
- `test_claim_redirects_to_teacher_room` — successful claim → 303 redirect to `/teach/<slug>` for the inviting teacher
- `test_display_name_boundary_empty_rejected` — POST claim with empty `display_name` → 422
- `test_display_name_boundary_101_chars_rejected` — POST claim with 101-char display_name → 422
- `test_display_name_boundary_100_chars_ok` — POST claim with exactly 100-char display_name → success, account created

### Teacher invite handler tests

- `test_teacher_invite_happy_path` — authenticated teacher POST to `/teach/:slug/students/invite` with valid email → `student_invitations` row inserted, `send_student_invite` called, 200 JSON with `invitation_id`
- `test_teacher_invite_unauthenticated` — no `sb_session` cookie → 401
- `test_invite_form_shows_for_authenticated` — GET `/teach/:slug/students/invite` with valid teacher cookie → 200 HTML form
- `test_invite_form_unauthenticated` — GET without cookie → 401
- `test_mailer_failure_returns_503` — `send_student_invite` returns `MailerError` → handler returns 503; no raw token or claim URL in log output

### GET claim page tests

- `test_get_invite_claim_page_valid` — GET `/student/invite/:token` with valid unexpired token → 200 HTML with `<form method="POST" action="/student/invite">` containing hidden token field; response includes `Cache-Control: no-store`
- `test_get_invite_claim_page_consumed` — GET `/student/invite/:token` after token has been consumed → 200 generic "expired" HTML (same body as unknown/expired; no oracle)

### Response-security tests

- `test_claim_response_cache_control_no_store` — GET and POST claim responses include `Cache-Control: no-store`
- `test_claim_set_cookie_attributes` — successful POST response `Set-Cookie` header contains `HttpOnly`, `Secure`, `SameSite=Lax`, `Path=/`
- `test_bad_token_responses_identical` — GET responses for expired and unknown tokens have identical body content (same HTML constant)

### WS tests

- `test_ws_authenticated_lobby_entry_fields` — student with valid session + active `teacher_students` row → `LobbyEntryView` has `student_account_id`, `display_name`, `prior_session_count = 0` set
- `test_ws_authenticated_lobby_entry_email_from_db` — student sends `email: "different@example.com"` in `LobbyJoin` but DB has `email: "real@example.com"` → `LobbyEntryView.email` is `"real@example.com"` (client-supplied email overridden)
- `test_ws_teacher_id_from_slug_not_cookie` — student has no teacher cookie; connects to `/ws?slug=<slug>`; `teacher_id` is resolved from the rooms table, not from any cookie; `active_teacher_student` check uses that teacher_id; authenticated fields are set correctly
- `test_ws_student_email_none_fallback` — `student_email()` returns None (account row deleted between upgrade and join); `LobbyEntry.email` falls back to client-supplied value; entry is otherwise treated as guest (no identity fields)

### Fixture reuse plan

Extend `common/mod.rs` with:
- `create_student_account(pool, email, display_name) -> StudentAccountId` (direct INSERT)
- `create_teacher_student_relationship(pool, teacher_id, student_id)` (direct INSERT)
- `issue_student_session(pool, student_id) -> String` (raw cookie value)
- `issue_student_invite(pool, teacher_id, email) -> String` (raw token)

Reuse: existing `spawn_app`, teacher registration helpers, `ws_client`, `recv_json` timeout helpers.

### Test runtime budget

All tests are integration tests in the existing nextest suite. Target: ≤ 30 s added to CI runtime. No `sleep` in tests — use existing polling helpers. Flaky policy: any `recv_json timeout` failure blocks the PR until root-caused.

Add nextest priority entries in `.config/nextest.toml` for the two new DB-heavy integration test files so they start early and don't delay total runtime:
```toml
[[profile.default.overrides]]
filter = 'test(http_student_invite) | test(ws_student_auth)'
threads-required = 1
```

---

## New Files

| File | Purpose |
|------|---------|
| `server/migrations/0015_student_accounts.sql` | 5 tables + `recordings.student_account_id` |
| `server/src/auth/student.rs` | `StudentAccountId` newtype; session cookies; resolve/issue/query helpers |
| `server/src/auth/student_invite.rs` | Invite token issuance, atomic consumption, rate check |
| `server/src/http/student_invite.rs` | Claim page GET/POST |
| `server/src/http/teacher_invite.rs` | Teacher invite send route + minimal form |
| `server/tests/http_student_invite.rs` | HTTP-level invite + claim tests (20 named cases) |
| `server/tests/ws_student_auth.rs` | WS authenticated LobbyEntry + isolation tests |

## Modified Files

| File | Change |
|------|--------|
| `server/src/auth/magic_link.rs` | Change `random_token_hex` from private to `pub(crate)` |
| `server/src/auth/mod.rs` | Add `pub mod student`, `pub mod student_invite` |
| `server/src/auth/mailer.rs` | Add `send_student_invite` to trait + impls (32A only); `&Url` param; `send_student_login` deferred to 32B |
| `server/src/http/mod.rs` | Register 4 new route handlers and 2 modules |
| `server/src/http/signup.rs` | Change `html_escape_attr` from private to `pub(crate)` |
| `server/src/state.rs` | `LobbyEntry` + 3 optional `StudentAccountId`-typed fields |
| `server/src/ws/protocol.rs` | `LobbyEntryView` + 3 optional fields; `skip_serializing_if` |
| `server/src/ws/connection.rs` | Add `candidate_student_id: Option<StudentAccountId>` |
| `server/src/ws/mod.rs` | Resolve student cookie at upgrade; pass to `run()` and `handle_lobby_join` |
| `server/src/ws/lobby.rs` | Pre-lock student identity resolution; DB-sourced email override |
| `server/tests/common/mod.rs` | 4 new student test helpers |
| `knowledge/decisions/0001-mvp-architecture.md` | ADR-0001 amendment |
| `knowledge/architecture/signalling.md` | Note on dual-cookie WS upgrade, LobbyEntry identity fields, and pre-lock resolution order |
| `.config/nextest.toml` | Priority/thread entries for new DB-heavy integration test files |

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| Generic error responses for different token failure reasons are subtly distinguishable (timing, body) | Use a single HTML constant string for all failure cases; no early return before `consume_invite` completes |
| `join_lobby` DB calls add latency to WS startup | All student lookups happen before room write lock; 3 indexed primary-key selects, <1 ms on warm pool; failure returns None gracefully |
| Concurrent dual-consume race on invite tokens | Atomic `UPDATE … WHERE consumed_at IS NULL … RETURNING` — at most one transaction wins; named test verifies this |
| `SameSite=Lax` on student cookie not sent from email client redirect | GET `/student/invite/:token` is a top-level navigation — Lax permits cookie send on top-level cross-site GET. Cookie is set on the POST response, which is same-origin. Correct. |
| Invite rate limit race: two concurrent invites could both pass the COUNT check | `check_invite_rate` reads committed state; worst case two invites slip through at the boundary. Acceptable — the invite count check is a soft guard (20/hour). No hard uniqueness violation results. |
| Raw token in GET URL appears in access logs | Path tokens differ from teacher fragment tokens (which are never server-visible). Compensating controls: `Cache-Control: no-store` on all claim responses; no application-level logging of raw token values; single-use atomic consume; 72h TTL. Token consumed via POST body (not a logged URL). Access-log redaction at reverse-proxy level is a 32B hardening step. |
