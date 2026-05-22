# PLAN — Sprint 32C: Teacher visibility — lobby chips + Students panel

## Problem Statement

Sprint 32A delivered the student-account backend: `LobbyEntryView` now carries
`display_name`, `student_account_id`, and `prior_session_count`; the WS data
flows to the teacher's browser on every lobby update. Despite this, the teacher
sees no visible difference — `renderEntry()` in `teacher.js` ignores those
fields. The dashboard has no Students panel, session view still shows a raw
email, and there is no way to manage or revoke relationships from the UI.

---

## User Outcome

**Who benefits and what job are they doing?**
The teacher. After inviting a student (Sprint 32A), the teacher runs their next
lesson. When the student joins the lobby, the teacher should immediately
recognise them by name and recall how many sessions they've had together — not
have to decode an email address to know who it is.

**What does success look like from the user's perspective?**
An invited student joins the lobby; the teacher sees "Alice Chen — 3 sessions"
as a distinctive chip alongside the normal browser/device info. The session
view shows "Alice Chen" instead of "alice@example.com". On the dashboard, the
teacher can open a Students panel, see all active relationships with session
counts, send a new invite, and revoke access for a student they no longer teach.

**Why is this sprint the right next step for the product?**
Sprint 32A is invisible to the teacher without 32C. The invitation feature has
zero visible payoff in the teacher's daily workflow until the UI surfaces the
data. This sprint completes the teacher half of the 32A/32B/32C triad.

---

## Current State (from codegraph + source reads)

### Backend — ready from Sprint 32A

| Fact | Location |
|------|----------|
| `LobbyEntryView` carries `display_name`, `student_account_id`, `prior_session_count` | `server/src/ws/protocol.rs:113` |
| `LobbyEntry.view()` maps those fields correctly | `server/src/state.rs:105` |
| `prior_session_count()` is a **stub returning 0** | `server/src/auth/student.rs:129` |
| `teacher_students` table exists (status: active/revoked) | `server/migrations/0015_student_accounts.sql` |
| `student_invitations` table exists (accepted_at nullable) | same migration |
| `POST /teach/:slug/students/invite` route exists | `server/src/http/teacher_invite.rs` |
| No `GET /teach/:slug/students` list route | — |
| No revoke route | — |

### Frontend — unchanged

| Fact | Location |
|------|----------|
| `renderEntry()` is 79 lines; ignores `display_name` / `student_account_id` | `teacher.js:196` |
| No "Known" chip | — |
| No "Invite this guest" action | — |
| `lastStudentEmail` used as `remoteName` in session mount | `teacher.js:382` |
| Recording modal uses `lastStudentEmail` | `teacher.js:172` |
| Dashboard has **no Students panel** | `dashboard.html:30–57` |
| `dashboard.js` renders recordings + library only | `dashboard.js` |
| `dashboard.test.js` `resetNodes` has no `students-list` node | `dashboard.test.js:30` |

---

## Proposed Solution

### 1. Backend: implement `prior_session_count`

Replace the stub in `server/src/auth/student.rs` with a real query. The
`students` table stores per-teacher session students by email (lowercase);
`student_accounts.email` is CITEXT. Join them by equality — no `lower()` needed
because `students.email` is already lowercase on insert and CITEXT handles
case-insensitive comparison.

```sql
SELECT COUNT(*)
FROM session_events se
JOIN students s ON s.id = se.student_id
                AND s.teacher_id = $1
WHERE se.teacher_id = $1
  AND s.email = (SELECT email FROM student_accounts WHERE id = $2)
  AND se.ended_at IS NOT NULL
```

Both `se.teacher_id = $1` and `s.teacher_id = $1` are required — the first
scopes the events to this teacher; the second guards against cross-contamination
from malformed `students` rows.

Update the stub-era comment and exports header in `student.rs` to reflect the
real implementation.

### 2. Backend: new teacher_students API routes

Add two routes in `server/src/http/teacher_invite.rs`:

**`GET /teach/:slug/students`** — teacher session + slug ownership required.
Response carries `Cache-Control: private, no-store` and `Vary: Cookie` via
the existing `set_private_headers` helper. Returns:

```json
{
  "students": [
    { "student_id": 1, "display_name": "Alice Chen", "email": "alice@example.com",
      "session_count": 3, "last_session_at": 1716000000, "status": "active" }
  ],
  "pending_invitations": [
    { "invitation_id": 5, "invited_email": "bob@example.com",
      "sent_at": 1716100000, "expires_at": 1716360000 }
  ]
}
```

**Active students query** (single aggregate query, no N+1):

```sql
SELECT
  sa.id            AS student_id,
  sa.display_name,
  sa.email,
  ts.status,
  COUNT(se.id) FILTER (WHERE se.ended_at IS NOT NULL) AS session_count,
  MAX(se.ended_at)                                     AS last_session_at
FROM teacher_students ts
JOIN  student_accounts sa ON sa.id   = ts.student_id
LEFT JOIN students      s  ON s.email = sa.email AND s.teacher_id = $1
LEFT JOIN session_events se ON se.student_id = s.id AND se.teacher_id = $1
WHERE ts.teacher_id = $1 AND ts.status = 'active'
GROUP BY sa.id, sa.display_name, sa.email, ts.status
ORDER BY sa.display_name
```

**Pending invitations query** (separate, simple):

```sql
SELECT id, invited_email, sent_at, expires_at
FROM   student_invitations
WHERE  teacher_id = $1
  AND  accepted_at IS NULL
  AND  expires_at > $2
ORDER BY sent_at DESC
```

`$2` = current unix timestamp.

**`POST /teach/:slug/students/:student_id/revoke`** — teacher session + slug
ownership required. `UPDATE teacher_students SET status = 'revoked' WHERE
teacher_id = $1 AND student_id = $2`. Returns 200 on success, 404 if no
matching active row.

Update `teacher_invite.rs` file header Exports list to include the two new
functions.

Register both routes in `server/src/http/mod.rs`.

### 3. Frontend: teacher lobby chips (`teacher.js`)

**Extract two helpers from `renderEntry`** to keep the function focused:

- `renderIdentityChip(entry)` → `HTMLElement` — returns a `sb-chip sb-chip--known`
  span when `entry.display_name` is set (textContent: display name + session
  count badge if `prior_session_count > 0`), or `sb-chip sb-chip--guest` span
  ("Guest") otherwise. All strings via `.textContent` only.
- `renderInviteForm(entry, slug)` → `HTMLElement | null` — returns an inline
  invite form pre-filled with `entry.email` if `!entry.student_account_id`,
  otherwise null. Submit fires `fetch POST /teach/:slug/students/invite` with
  `application/x-www-form-urlencoded`. On 200: disables the submit button
  (preventing double-submit) and shows "Invitation sent ✓". On error: shows
  inline error text. Always via `.textContent`, never `.innerHTML`.

`renderEntry` calls both helpers; its own line count stays ≤ 45 lines.

Track `lastStudentDisplayName = entry.display_name || null` at admit time.

### 4. Frontend: session view display name (`teacher.js`)

```js
remoteName: lastStudentDisplayName || lastStudentEmail,
```

Recording modal: add a `<span id="send-recording-name">` element; set its
`.textContent` to `lastStudentDisplayName` when truthy.

### 5. Frontend: dashboard Students panel

**`dashboard.html`** — add after `panel-recordings`:
```html
<section class="sb-dashboard-panel" id="panel-students">
  <span class="sb-dashboard-panel-eyebrow">Your students</span>
  <h2 class="sb-dashboard-panel-title">Students</h2>
  <div id="students-list" aria-live="polite">
    <p class="sb-dashboard-loading">Loading…</p>
  </div>
</section>
```

**`dashboard.js`** — add `renderStudents(data)` and `renderStudentsError()`.
Rules:
- Active list capped at 10 (consistent with existing dashboard render caps).
- All server-supplied strings (display_name, email, invited_email) via
  `.textContent` only — never `.innerHTML`.
- Revoke button fires `fetch POST /teach/:slug/students/:id/revoke`; on 200
  removes the corresponding `<li>` from the DOM. The button is disabled
  immediately on click to prevent double-submit.
- "No students yet." shown when both lists are empty.

Export `renderStudents` and `renderStudentsError` under the CommonJS guard:
```js
if (typeof module !== 'undefined') {
  module.exports = { renderStudents, renderStudentsError };
}
```
(Consistent with `home.js`, `lobby-toast.js` pattern.)

---

## Component-by-component Design

### `server/src/auth/student.rs`

- Replace stub body at line 129 with the query above.
- Remove "Sprint 32A — stub" comment from the invariants header; replace with
  real description of the join.
- Update exports header comment for `prior_session_count`.

### `server/src/http/teacher_invite.rs`

- Add `#[derive(Serialize)] struct StudentRow { student_id, display_name, email, session_count, last_session_at, status }`
- Add `#[derive(Serialize)] struct PendingInviteRow { invitation_id, invited_email, sent_at, expires_at }`
- Add `#[derive(Serialize)] struct StudentsResponse { students, pending_invitations }`
- Add `pub async fn get_teacher_students(...)` — active-students aggregate query + pending invitations query; `set_private_headers` on response.
- Add `pub async fn post_revoke_student(...)` — ownership check; `UPDATE … status = 'revoked'`; 404 on no row.
- Update file header Exports + Last updated.

### `server/src/http/mod.rs`

```rust
.route("/teach/:slug/students",
    get(teacher_invite::get_teacher_students))
.route("/teach/:slug/students/:student_id/revoke",
    post(teacher_invite::post_revoke_student))
```

### `.config/nextest.toml`

Add to the CI priority table so the new auth-path tests surface early on
failure:
```toml
[[profile.ci.overrides]]
filter = 'binary(http_students)'
priority = 80
```

### `web/assets/teacher.js`

- Extract `renderIdentityChip(entry)` and `renderInviteForm(entry, slug)`.
- Add `let lastStudentDisplayName = null;` alongside `lastStudentEmail`.
- On admit: `lastStudentDisplayName = entry.display_name || null;`
- Session mount: `remoteName: lastStudentDisplayName || lastStudentEmail`
- Recording modal: `<span id="send-recording-name">` set via `.textContent`.

### `web/dashboard.html`

Add Students panel section (HTML above).

### `web/assets/dashboard.js`

- Add `renderStudents(data)` + `renderStudentsError()` with cap, `.textContent`,
  revoke handler.
- Add `students-list` element fetch and fetch call at init time.
- Add CommonJS export guard for both functions.

---

## Test Strategy

### Property / invariant coverage

**`prior_session_count` tests** (in `server/tests/http_students.rs`):
Setup: insert `teacher_students`, `student_accounts`, `students` (via
`upsert_student`), and `session_events` (via `open_event`/`close_event` or
direct INSERT). Named tests:
- `prior_session_count_returns_correct_count` — 3 completed events → returns 3
- `prior_session_count_returns_zero_when_no_sessions` — 0 events → returns 0
- `prior_session_count_excludes_other_teacher` — 2 events for teacher B → 0 for teacher A
- `prior_session_count_excludes_open_sessions` — 1 completed + 1 in-progress → returns 1

**`GET /teach/:slug/students`**:
- Active student appears with correct `session_count` and `last_session_at`
- Revoked student absent from active list
- Pending invitation appears with `accepted_at IS NULL`
- Expired invitation absent (accepted_at IS NULL but expires_at < now)

### Failure-path coverage

Named tests in `server/tests/http_students.rs`:
- `get_students_unauthenticated` → 401
- `get_students_wrong_slug` → 403 or 404
- `revoke_student_unauthenticated` → 401
- `revoke_student_not_in_relationship` → 404
- `revoke_student_cross_teacher` → 404 (Teacher B cannot revoke Teacher A's student)
- `revoke_student_already_revoked` → 404

### Regression guards (prior findings)

- Lobby entries with no `display_name` — `renderEntry` falls through to the
  guest chip path; `data-testid="admit-btn"` still present (Sprint 25 guard).
- `remoteName` for guest sessions falls back to `lastStudentEmail` (Sprint 17
  regression).
- Session UI headphones chip and acoustic-profile path unchanged (Sprint 20).

### JS test additions

**`web/assets/tests/teacher.test.js`** — extend:
- Source contains `renderIdentityChip` and `renderInviteForm` helpers.
- `renderIdentityChip`: `display_name` set → source renders `sb-chip--known`
  and display name via `.textContent`; `prior_session_count = 0` → no session
  badge; `prior_session_count = 3` → badge present.
- `renderInviteForm`: `student_account_id` present → returns null (no form);
  absent → form present; submit disables button after first click (double-submit
  prevention).
- `remoteName` expression is `lastStudentDisplayName || lastStudentEmail`
  (source-level grep).
- XSS regression: `display_name` containing `<script>` never appears in
  `.innerHTML` assignment (source-level grep: no `innerHTML` assignment uses
  the `display_name` variable).

**`web/assets/tests/dashboard.test.js`** — extend:
- Add `students-list` to `resetNodes`:
  `_nodes['students-list'] = makeEl('students-list')`.
- Add `classList: { contains: () => false, add: () => {}, remove: () => {} }`
  to `makeEl` stubs.
- Named tests:
  - `renderStudents with active students renders display names via textContent`
  - `renderStudents with pending invitations renders invited_email via textContent`
  - `renderStudents empty shows no-students placeholder`
  - `renderStudentsError shows error message`
  - `renderStudents XSS: display_name payload is inert (no innerHTML)`
  - `renderStudents revoke click removes row from DOM`
  - `renderStudents caps active list at 10 items`

### Fixture reuse plan

Rust: reuse `common::make_test_db()`. Insert `student_accounts`, `teacher_students`,
`students` (via `session_history::upsert_student`), and `session_events` (via
`session_history::open_event` + `close_event` or direct INSERT). No new shared
helpers needed.

JS: `dashboard.test.js` calls the exported `renderStudents` / `renderStudentsError`
functions directly against the stub DOM. `teacher.test.js` uses source-level
grep tests (no DOM needed for structural guards).

### Test runtime budget

Target: JS suite < 3 s, Rust incremental < 30 s. No real network calls.
Flaky policy: any test that relies on real HTTP is forbidden.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| `get_teacher_students` aggregate query slow on large tables | Index on `teacher_students(teacher_id, status)` exists from migration 0015; `session_events(teacher_id)` index exists; acceptable at this scale |
| `renderEntry` refactor breaks existing lobby tests | Extract helpers as pure functions; existing tests still call `renderEntry` end-to-end |
| Revoke mid-session: admitted student not ejected | By design — revoke only affects next WS upgrade; session in progress is not disrupted (consistent with Sprint 32A §Security) |
| `dashboard.js` IIFE export pattern | Use `typeof module !== 'undefined'` guard (established pattern in `home.js`, `lobby-toast.js`) |
| Cross-teacher isolation in `get_teacher_students` | Both queries bind `teacher_id` from the session cookie; URL slug is used only for ownership validation, not as the filter key |
| Double-submit on Invite and Revoke buttons | Both buttons disabled on first click in JS; rate limit on server side provides last-line guard |
