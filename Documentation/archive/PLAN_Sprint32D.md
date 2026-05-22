# PLAN_Sprint32D — Student return auth + dashboard cleanup

**Sprint base commit:** `7cf1f8bb16d18ae8581a6d37fda12cf50675a55a`
**tdd:** false

---

## Problem Statement

Sprint 32A delivered student invitations and the authenticated lobby entry. Sprint 32C delivered
the teacher-side Students panel. The student-facing return path (sign-in, personal dashboard,
recording library) was deferred to Sprint 32B and is now combined with 32C's function-length
cleanup debt into Sprint 32D.

Additionally, two functions flagged by the Sprint 32C council exceed the 60-line threshold:
`renderStudents` in `dashboard.js` (82 lines) and `get_teacher_students` in `teacher_invite.rs`
(67 lines).

---

## User Outcome

**1. Who benefits and what job are they doing?**
An invited student who has completed a lesson wants to return for their next session without
needing their teacher to send a new invitation. They are trying to sign in to their personal
account, rejoin the lesson room, and review recordings from previous lessons — all without
any friction.

**2. What does success look like from the user's perspective?**
The student visits `/student`, enters their email, receives a sign-in link, clicks it, and lands
on a personal dashboard showing a "Join [Teacher]'s room" button and a list of their recordings.
They click Play on a past recording and it streams immediately — no email gate, no token URL.

**3. Why is this sprint the right next step for the product?**
Without a return path, student accounts deliver no ongoing value to the student: each visit
requires a fresh teacher invitation, negating the personalisation built in Sprints 32A and 32C.
This sprint closes the loop by giving students durable self-service access to their lesson
relationship and recording history.

---

## Current State (from codegraph + file reads)

The Sprint 32D backend work was implemented ahead of schedule (during Sprint 33 preparations):

| Component | Status | Location |
|-----------|--------|----------|
| `student_magic_links` + `student_login_attempts` tables | ✅ done | `server/migrations/0016_student_magic_links.sql` |
| `GET /student` — sign-in form / authenticated redirect | ✅ done | `server/src/http/student_portal.rs:87` |
| `POST /student/login` — send login link; no enumeration; rate-limited 5/email, 10/IP | ✅ done | `:123` |
| `GET /student/auth` — currently query-string token; needs fragment fix | ⚠️ needs fix | `:203` |
| `POST /student/auth` — consume token, revoke prior sessions, issue cookie | ✅ done | `:259` |
| `GET /student/dashboard` — teacher list + recordings | ✅ done | `:360` |
| `GET /student/recordings/:id` — authenticated recording stream | ✅ done | `:463` |
| All routes wired in `mod.rs` | ✅ done | `server/src/http/mod.rs:96–101` |
| Comprehensive HTTP integration tests (30+ tests) | ✅ done | `server/tests/http_student_portal.rs` |

**Cleanup debt remaining (F53, F54 from Sprint 32C council):**

- **F53** `renderStudents` in `dashboard.js`: 82 lines (lines 166–247) — threshold 60 lines.
  Fix: extract `_buildStudentRow(s, slug)` returning the `<li>` element; the revoke-click
  handler and double-submit guard move inside the helper.

- **F54** `get_teacher_students` in `teacher_invite.rs`: 67 lines (lines 161–227) — threshold
  60 lines. Fix: extract `query_pending_invitations(pool, teacher_id)` async helper; this
  separates the two independent queries and reduces the handler below 60 lines.

**Recording–student linkage:**
The `post_upload` handler writes `student_email_hash` but not `student_account_id`. The
student dashboard query uses an OR fallback:
```sql
WHERE (r.student_account_id = $1 OR r.student_email_hash = $2)
```
Both `sha256_str` (recordings.rs) and `hash_token` (magic_link.rs) compute `SHA-256(s.as_bytes())`
applied to `.to_lowercase()` at both call sites, so the email-hash fallback is correct
and the exit criterion "recording appears on student dashboard" is satisfied without writing
`student_account_id` at upload time. This is accepted behaviour for this sprint.

---

## Proposed Solution

### Security fix: Fragment-based student auth token delivery

**Problem:** `build_auth_url` in `student_portal.rs` currently emits
`/student/auth?token=RAW_TOKEN`. The token appears in server request logs and
Cloudflare access logs between when the student clicks the link and when they
complete sign-in. This is inconsistent with the teacher magic-link pattern, which
uses `/auth/verify#token=RAW_TOKEN` (fragment never sent to server).

**Fix:** Change `build_auth_url` to emit `/student/auth#token=RAW_TOKEN`. The
GET handler no longer validates tokens at request time. A new client-side script
(`web/assets/student-auth.js`) reads `location.hash`, extracts the token, fills a
hidden form input, and auto-submits a POST to `/student/auth`. The POST handler is
unchanged — it validates, consumes, and issues the session cookie exactly as now.

**Design:**

| Step | Current | After |
|------|---------|-------|
| Email URL | `/student/auth?token=T` | `/student/auth#token=T` |
| `GET /student/auth` | DB query → expired or confirm page | Serves static page with `student-auth.js` |
| `student-auth.js` | n/a | Reads `#token=T`, fills hidden form, auto-submits |
| `POST /student/auth` | Consumes, issues cookie, 302 | Unchanged |

The `AuthQuery` struct and its DB lookup are removed from `get_student_auth`. The
`post_student_auth` form handler is unchanged.

**Implementation specifics for `student-auth.js`:**
- Token extraction: `window.location.hash.match(/^#token=([^&]+)$/)` — same pattern as `verify.js`
- Hidden input population: `inputEl.value = decodeURIComponent(m[1])` — assignment only, no `innerHTML`/`outerHTML`
- History cleanup: `history.replaceState(null, '', '/student/auth')` before `form.submit()`, so the token is removed from the address bar
- Empty hash guard: if `!m`, update status text and return without submitting
- DOM references: `document.getElementById('student-auth-form')` and `document.getElementById('student-auth-token')`

**Existing test updates required by this change:**
- 7 GET-with-token tests need updating: they previously asserted the server
  validated the token at GET time. After the fix, GET always returns 200 with the
  auth page regardless of query params. Five tests (`expired`, `unknown`,
  `consumed`, `empty_param`, `missing_param`) are collapsed into a single
  `test_get_student_auth_returns_auth_page_with_script` assertion.
- Coverage previously provided by the removed GET tests migrates to POST:
  `test_post_student_auth_ok` (already exists) and two new POST tests
  `test_post_student_auth_unknown_token_shows_expired_page` and
  `test_post_student_auth_already_consumed_shows_expired_page`.
- `test_get_student_auth_does_not_consume_token` stays but loses the query-param
  setup (GET now unconditionally does no DB work, so this is trivially true — the
  test becomes an assertion that GET never sets a session cookie).

### F53: Extract `_buildStudentRow` from `renderStudents` (dashboard.js)

Extract the `students.slice(0, cap).forEach` callback body into a standalone function
`_buildStudentRow(s, slug)` that returns a `<li>` element. The revoke-click handler and the
double-submit guard (`if (revokeBtn.disabled) return;`) move inside the helper.

After extraction:
- `renderStudents`: ≤ 50 lines (empty guard, active-students section call, pending-invitations
  section, overflow indicator)
- `_buildStudentRow`: ~25 lines (private — not added to `module.exports`)

The CommonJS `module.exports` guard stays unchanged. No behaviour change.

### F54: Extract `query_pending_invitations` from `get_teacher_students` (teacher_invite.rs)

Extract the second DB query block (lines 197–221 in `teacher_invite.rs`) into:

```rust
async fn query_pending_invitations(
    pool: &sqlx::PgPool,
    teacher_id: TeacherId,
) -> crate::error::Result<Vec<PendingInviteRow>>
```

`get_teacher_students` calls this helper instead of inlining the query, reducing from 67 to
≤ 50 lines.

### Security hardening: `CF-Connecting-IP` length cap

`peer_ip_string` in `student_portal.rs` currently trusts the full value of the
`CF-Connecting-IP` header without bounding its length. Cap the extracted string at 45
characters before using it as a rate-limit key, preventing oversized DB values. Values
exceeding 45 characters fall back to the socket address IP.

---

## Test Strategy

### Property / invariant coverage

| Deliverable | Named tests | Where |
|-------------|-------------|-------|
| Student sign-in form | `test_get_student_signin_unauthenticated_returns_form`, `test_get_student_signin_authenticated_redirects_dashboard` | `http_student_portal.rs` |
| Login — no enumeration | `test_post_student_login_unknown_email_same_response` | `http_student_portal.rs` |
| Rate limiting | `test_login_rate_limit_per_ip_429`, `test_login_rate_limit_per_email_429`, `test_post_student_login_http_429_on_ip_limit` | `http_student_portal.rs` |
| CF-Connecting-IP cap | `test_login_rate_limit_oversized_cf_connecting_ip_accepted` (new) | `http_student_portal.rs` |
| Fragment auth page delivery | `test_get_student_auth_returns_auth_page_with_script` (replaces 5 query-token GET tests: `expired`, `unknown`, `consumed`, `empty_param`, `missing_param`; `test_get_student_auth_valid_token_renders_confirm_page` updated to assert script tag not confirm form) | `http_student_portal.rs` |
| Token not consumed on GET | `test_get_student_auth_does_not_consume_token` (simplified — GET now does no DB work; verifies no session cookie set) | `http_student_portal.rs` |
| Login email uses fragment URL | `test_post_student_login_email_url_uses_fragment` (new — verifies DevMailer URL contains `#token=` not `?token=`) | `http_student_portal.rs` |
| Dual-consume race | `test_consume_login_token_concurrent_only_one_wins` | `http_student_portal.rs` |
| Session revocation | `test_post_student_auth_revokes_prior_sessions` | `http_student_portal.rs` |
| POST auth success | `test_post_student_auth_ok` | `http_student_portal.rs` |
| POST auth unknown/consumed token | `test_post_student_auth_unknown_token_shows_expired_page` (new), `test_post_student_auth_already_consumed_shows_expired_page` (new) | `http_student_portal.rs` |
| Dashboard — teachers | `test_get_student_dashboard_shows_active_teachers`, `test_get_student_dashboard_revoked_teacher_no_join` | `http_student_portal.rs` |
| Dashboard — recordings | `test_get_student_dashboard_shows_student_account_id_recordings`, `test_get_student_dashboard_email_hash_fallback`, `test_get_student_dashboard_revoked_teacher_recordings_still_visible` | `http_student_portal.rs` |
| Authenticated recording access | `test_get_student_recording_ok`, `test_get_student_recording_email_hash_fallback_ok`, `test_get_student_recording_other_student_404`, `test_get_student_recording_no_auth_404` | `http_student_portal.rs` |
| Cache-Control: no-store on all routes | `test_get_student_signin_cache_control`, `test_post_student_login_cache_control`, `test_get_student_auth_cache_control`, `test_get_student_recording_cache_control` | `http_student_portal.rs` |
| `student-auth.js` hash extraction and form submit | `student-auth extracts token from hash and submits form`, `student-auth with empty hash does not submit form`, `student-auth clears token from history before submit`, `student-auth sets input value not innerHTML` | `web/assets/tests/student-auth.test.js` (new) |
| F53: `renderStudents` behaviour after extraction | `renderStudents with active students renders display_name via textContent`, `renderStudents caps active list at 10 with +N more indicator`, `renderStudents XSS: display_name payload is inert`, `renderStudents double-submit: revoke button stays disabled during fetch`, `renderStudents revoke: duplicate click does not fire a second fetch` | `dashboard.test.js` (existing) |
| F54: `get_teacher_students` returns pending invitations after extraction | `get_students_returns_pending_invitation`, `get_students_excludes_expired_invitation` | `server/tests/http_students.rs` (existing) |

### Failure-path coverage

- Expired token → `test_consume_login_token_expired_rejected`, `test_post_student_auth_expired_token_renders_expired_page`
- Unknown token → `test_post_student_auth_unknown_token_shows_expired_page` (new)
- Already-consumed token → `test_post_student_auth_already_consumed_shows_expired_page` (new)
- Deleted recording → `test_get_student_recording_deleted_404`
- Other student's recording → `test_get_student_recording_other_student_404`
- Invalid email format → `test_post_student_login_invalid_email_empty_400`, `test_post_student_login_invalid_email_no_at_400`
- Oversized `CF-Connecting-IP` → `test_login_rate_limit_oversized_cf_connecting_ip_accepted` (new)

### Regression guards

- **Fragment auth guard:** `test_get_student_auth_returns_auth_page_with_script` — confirms
  GET always returns the auth page and token never appears in the request path.
- **F53 guard (XSS):** `renderStudents XSS: display_name payload is inert` — no innerHTML path.
- **F53 guard (revoke):** `renderStudents double-submit: revoke button stays disabled during fetch`
  and `renderStudents revoke: duplicate click does not fire a second fetch`.
- **F54 guard:** `get_students_returns_pending_invitation`, `get_students_excludes_expired_invitation`
  — full response shape verified after extraction.
- **Email-hash fallback:** `test_get_student_dashboard_email_hash_fallback` — confirms
  recordings appear via hash fallback without explicit `student_account_id`.

### Fixture reuse plan

`http_student_portal.rs` uses `common::create_student_account`, `common::issue_student_session`,
`common::issue_login_token_for`, `common::insert_recording_for_student`, and
`common::insert_recording_email_hash_only` — all implemented in `tests/common/mod.rs`.
No new fixtures required.

### Test runtime budget

Target: < 5 minutes for all Rust tests (CI budget from Sprint 28). JS suite target: < 3 minutes.
New tests: 4 new Rust tests, 4 new JS tests in `student-auth.test.js`. Flaky policy: re-run once;
if still flaky, serialise with `binary()` in `.config/nextest.toml` and file as debt.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| `student-auth.js` blocked by CSP | CSP is `script-src 'self'`; the file is served at `/assets/student-auth.js` (same-origin), so no change to CSP required. Matches the `verify.js` pattern exactly. |
| F53 extraction breaks XSS guard (`.textContent` not `.innerHTML`) | `renderStudents XSS: display_name payload is inert` catches any regression |
| F53 extraction breaks revoke double-submit guard | `renderStudents double-submit: revoke button stays disabled during fetch` and `renderStudents revoke: duplicate click does not fire a second fetch` cover this |
| F54 extraction changes query behaviour (e.g., different `now` binding) | `query_pending_invitations` computes `now` internally using the same `time::OffsetDateTime::now_utc().unix_timestamp()` call; no semantic change |
| Email-hash fallback hash mismatch | `sha256_str` and `hash_token` both compute `SHA-256(s.as_bytes())` — verified identical via source read; both apply `.to_lowercase()` before hashing |
| Student login token exposure in logs | Fixed by fragment delivery. Token appears in the email body (bounded by TTL + single-use consume) but never in any HTTP request URL or server log entry. |
| `CF-Connecting-IP` oversized input | Capped at 45 chars in `peer_ip_string`; values beyond 45 chars fall back to socket IP. Regression guard: `test_login_rate_limit_oversized_cf_connecting_ip_accepted`. |

---

## File Change Summary

| File | Change |
|------|--------|
| `server/src/http/student_portal.rs` | Fragment-based URL in `build_auth_url`; simplify `get_student_auth`; 45-char cap in `peer_ip_string` |
| `web/assets/student-auth.js` | New — reads `location.hash`, fills form, auto-submits to `POST /student/auth` |
| `web/assets/dashboard.js` | Extract `_buildStudentRow(s, slug)` from `renderStudents` (F53) |
| `server/src/http/teacher_invite.rs` | Extract `query_pending_invitations` async fn (F54) |
| `web/assets/tests/student-auth.test.js` | New — 4 tests covering hash extraction, form submit, history cleanup, and XSS safety |
| `server/tests/http_student_portal.rs` | Update GET auth tests; add 3 new tests for POST and CF-IP |
