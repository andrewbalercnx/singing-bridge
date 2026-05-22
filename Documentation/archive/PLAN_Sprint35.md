# PLAN Sprint 35 — Student Portal: Teacher Share UI & Student Management Dashboard

**Sprint goal:** Teachers can share library items with specific students and manage pending
invitations from the dashboard — without needing to be mid-lesson.

---

## User Outcome

**Who benefits and what job are they doing?**
A teacher who has already invited one or more students via Sprint 32A now wants to give
those students access to specific accompaniment tracks before or after lessons. They also
want to manage pending invitation emails (resend a stale one, cancel an unwanted one) and
send new invitations without having to navigate away from the dashboard.

**What does success look like from the user's perspective?**
The teacher opens their library, clicks "Share" on a backing track, ticks the names of the
students they want, and sees a "Shared with 2 students" badge appear instantly. Later, from
the dashboard Students panel, they see when each pending invitation expires, click "Resend"
to push a fresh email, and "Cancel" to remove an invitation they sent by mistake — all
without leaving the dashboard page.

**Why is this sprint the right next step for the product?**
Sprint 34 built the complete server-side sharing layer (tables, routes, media tokens).
Sprint 35 makes that layer useful to teachers. Without this sprint, the sharing APIs
are inaccessible in the UI and the student portal remains unusable.

---

## Problem Statement

Sprint 34 delivered:
- `accompaniment_shares` table + `POST/DELETE/GET .../shares` routes
- `student_assets` table + student upload API
- Media token grant types for `StudentAsset` and `SharedAccompaniment`

Sprint 35 adds the teacher-facing UI on top of that foundation:
- Library page: Share button per accompaniment, share modal, "Shared with N students" badge
- Dashboard: invitation management (expiry, Resend, Cancel) and an Invite Student button

No new database migrations are required.

---

## Current State

From codegraph / file reads:

| File | Lines | Key symbols |
|------|-------|-------------|
| `web/assets/library.js` | 1647 | `renderSummary`, `expandAsset`, `init`, `initSynthModal` |
| `web/assets/dashboard.js` | 275 | `renderStudents`, `_buildStudentRow`, `renderStudentsError` |
| `web/library.html` | 139 | synth modal, score modal (both `<dialog>`) |
| `web/dashboard.html` | 72 | Students panel `#students-list` |
| `server/src/http/teacher_invite.rs` | 258 | `get_teacher_students`, `PendingInviteRow` (has `expires_at`) |
| `server/src/http/teacher_shares.rs` | 159 | `list_shares`, `post_shares`, `delete_share` |
| `server/src/http/library.rs` | ~1600 | `AssetSummary` (no `share_count`), `list_assets` query |

`query_pending_invitations` in `teacher_invite.rs` already returns `expires_at` in
`PendingInviteRow`. `renderStudents` in `dashboard.js` ignores it today.

No Resend / Cancel routes exist yet.

---

## Proposed Solution

### Alternative A — Inline share modal per asset card (chosen)

The share modal is a `<dialog>` element in `library.html`, reusing the same pattern as the
synthesis modal. It is opened by `openShareModal(assetId, assetTitle)` and saves diffs
client-side (tick = POST, untick = DELETE). Badge data comes from a new `share_count` field
on the asset list response — a single extra `LEFT JOIN` on `accompaniment_shares`, avoiding
N+1 fetches.

### Alternative B — separate share page per asset
Heavier navigation, poor UX for quick shares. Rejected.

---

## Component-by-component Design

### 1. Backend: `share_count` on asset list

**File:** `server/src/http/library.rs`

- `AssetSummary` gains `share_count: i64`.
- `list_assets` query extended with an additional LEFT JOIN that counts only active
  teacher–student relationships (excludes revoked students whose share rows remain
  in `accompaniment_shares` after `post_revoke_student`):

```sql
SELECT a.id, a.title, a.pdf_blob_key, a.midi_blob_key,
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
    SELECT s.accompaniment_id, COUNT(DISTINCT s.student_id) AS cnt
    FROM accompaniment_shares s
    INNER JOIN teacher_students ts
        ON ts.student_id = s.student_id
       AND ts.teacher_id = s.shared_by
       AND ts.status = 'active'
    GROUP BY s.accompaniment_id
) sc ON sc.accompaniment_id = a.id
WHERE a.teacher_id = $1 AND a.deleted_at IS NULL
ORDER BY a.created_at DESC
```

- `accompaniment_shares` uses hard deletes (`DELETE FROM accompaniment_shares`) so no
  `deleted_at` filter is needed on the share subquery.
- Row tuple gains one `i64` column at the end; `AssetSummary::share_count` serialises
  as `"share_count"` in the JSON list response.

### 2. Backend: Resend + Cancel invitation routes

**File:** `server/src/http/teacher_invite.rs`

```
POST   /teach/:slug/students/invitations/:id/resend
DELETE /teach/:slug/students/invitations/:id
```

Add module-level constant:

```rust
const EXPIRES_IMMEDIATELY: i64 = 0; // sentinel: past epoch forces row out of pending query
```

**Resend (`post_resend_invitation`):**
1. `require_teacher_owns_slug`
2. Fetch invitation by `id` AND `teacher_id` → 404 if missing
3. If `accepted_at IS NOT NULL` → 409 Conflict
4. `check_invite_rate` (reuses existing rate limiter)
5–6. Within a single DB transaction:
   - `UPDATE student_invitations SET expires_at = $1
     WHERE id = $2 AND teacher_id = $3 AND accepted_at IS NULL AND expires_at > 0`
     with `.bind(EXPIRES_IMMEDIATELY).bind(inv_id).bind(teacher_id)`
     → if `rows_affected = 0` (accepted in the TOCTOU window, or already expired by a
       concurrent resend) → rollback, return 409
   - `issue_invite(&mut *tx, teacher_id, &old_email, INVITE_TTL_SECS)` → new row on same connection
7. Send email via `state.mailer.send_student_invite` → 503 on failure (transaction already
   committed; email send failure is logged but does not undo DB state). The error log MUST
   NOT include `invited_email` or any other PII — log only the invitation ID and error kind.
   Note: if the caller retries after a 503, the previous unsent token row remains in the DB
   with a valid `expires_at`; it appears as a second pending row until it naturally expires. Teachers
   should be advised that a 503 on resend may result in a duplicate pending invitation
   that expires on its own.
8. Return `200 { "invitation_id": new_id }`

**Cancel (`delete_invitation`):**
1. `require_teacher_owns_slug`
2. `UPDATE student_invitations SET expires_at = $1
   WHERE id = $2 AND teacher_id = $3 AND accepted_at IS NULL`
   with `.bind(EXPIRES_IMMEDIATELY).bind(id).bind(teacher_id)` → `rows_affected == 0` → 404
   Note: double-cancel (already `expires_at = 0`) still matches the predicate and returns
   200 idempotently — this is acceptable and expected.
3. Return `200 { "ok": true }`

**File:** `server/src/auth/student_invite.rs`

`issue_invite` signature is generalised to accept any sqlx executor so it can participate
in a caller-managed transaction:

```rust
pub async fn issue_invite<'c, E>(
    executor: E,
    teacher_id: TeacherId,
    invited_email: &str,
    ttl_secs: i64,
) -> Result<IssuedInvite>
where
    E: sqlx::Executor<'c, Database = sqlx::Postgres>,
```

Existing call sites (`post_teacher_invite`) pass `pool` unchanged — `&PgPool` implements
`Executor`, so there are no API-surface changes to existing callers.

The resend route passes `&mut *tx` (a `sqlx::PgConnection` dereference from the
transaction handle) so the INSERT executes on the same DB connection as the UPDATE:

```rust
let mut tx = state.db.begin().await?;
let result = sqlx::query(
    "UPDATE student_invitations SET expires_at = $1
     WHERE id = $2 AND teacher_id = $3 AND accepted_at IS NULL AND expires_at > 0"
).bind(EXPIRES_IMMEDIATELY).bind(inv_id).bind(teacher_id).execute(&mut *tx).await?;
if result.rows_affected() == 0 { tx.rollback().await?; return Err(AppError::Conflict); }
let issued = issue_invite(&mut *tx, teacher_id, &old_email, INVITE_TTL_SECS).await?;
tx.commit().await?;
// email sent after commit; a send failure is logged but does not undo DB state
```

**File:** `server/src/http/mod.rs`

```rust
.route("/teach/:slug/students/invitations/:id/resend",
    post(teacher_invite::post_resend_invitation))
.route("/teach/:slug/students/invitations/:id",
    delete(teacher_invite::delete_invitation))
```

### 3. Frontend: library.js — Share button, badge, modal

**File:** `web/library.html`

Add share `<dialog>` skeleton after the synth modal:

```html
<dialog id="share-modal" class="sb-dialog share-modal" aria-labelledby="share-modal-title">
  <h2 id="share-modal-title" class="share-modal__title">Share with Students</h2>
  <div id="share-modal-body"></div>
  <p id="share-modal-status" class="share-modal__status" aria-live="polite" hidden></p>
  <div class="share-modal__actions sb-mt-4">
    <button type="button" id="share-modal-cancel" class="sb-btn sb-btn--ghost">Cancel</button>
    <button type="button" id="share-modal-save" class="sb-btn">Save</button>
  </div>
</dialog>
```

**File:** `web/assets/library.js`

`renderSummary` gains a call to a new helper, keeping the function under the 60-line
logic threshold:

```js
function _buildShareControls(asset, base) {
  // Returns { shareBtn, shareBadge }
  var shareBtn = document.createElement('button');
  shareBtn.type = 'button';
  shareBtn.className = 'asset-share-btn';
  shareBtn.setAttribute('aria-label', 'Share ' + asset.title + ' with students');
  shareBtn.textContent = 'Share';
  shareBtn.addEventListener('click', function () {
    openShareModal(asset.id, asset.title, base);
  });

  var shareBadge = document.createElement('span');
  shareBadge.className = 'asset-share-badge';
  // data-share-badge enables saveShareModal to locate this badge by asset id.
  shareBadge.setAttribute('data-share-badge', String(asset.id));
  if (asset.share_count > 0) {
    shareBadge.textContent = 'Shared with ' + asset.share_count +
      (asset.share_count === 1 ? ' student' : ' students');
  } else {
    shareBadge.hidden = true;
  }
  return { shareBtn: shareBtn, shareBadge: shareBadge };
}
```

`renderSummary` calls `_buildShareControls(asset, base)` and appends the returned
elements to the asset header (shareBtn alongside deleteBtn; shareBadge below title).

Before adding share controls, extract the auto-expand/collapse block from `renderSummary`
into a `_buildExpandToggle(asset, base, bannerEl)` helper to ensure `renderSummary` stays under the
60-line logic threshold after the addition.

Add module-level variables: `_shareModalAssetId`, `_shareModalBase`, `_studentsBase`, `_originalShareIds`.

Add module-level constant: `var SHARE_BATCH_SIZE = 50;` — used by `saveShareModal` when chunking the batch POST.

New functions:

```js
function _renderShareCheckboxes(students, currentShareIds, bodyEl) {
  // Renders checkbox list (or empty-state message) into bodyEl.
  // Student display_name and email labels use textContent (not innerHTML) — XSS guard.
}

function initShareModal() {
  // Wire cancel button → dialog.close()
  // Wire save button → saveShareModal()
  // Wire dialog 'cancel' event (Escape key)
}

function openShareModal(assetId, assetTitle, base) {
  // Store _shareModalAssetId, _shareModalBase; set title via textContent (not innerHTML);
  // show "Loading…"; showModal()
  // Promise.all([fetch students, fetch shares])
  // On success: _renderShareCheckboxes; store _originalShareIds Set
  // On any fetch failure: show inline error in modal body; modal stays open
}

function saveShareModal() {
  // If ticked set equals _originalShareIds (no change) → close modal; return immediately
  // Disable save button; show "Saving…"
  // Diff ticked vs _originalShareIds → newlyTicked[], unticked[]
  // Batch POST: chunk newlyTicked into slices of ≤SHARE_BATCH_SIZE student IDs; send one
  //   POST .../shares { student_ids: slice } per chunk. A single chunk suffices
  //   when newlyTicked.length ≤ SHARE_BATCH_SIZE (the common case).
  // Individual DELETE .../shares/:student_id for each unticked.
  //   Cardinality bound: unticked.length ≤ active-student cap (200) from get_teacher_students;
  //   the share modal only renders students from that bounded set, so the DELETE array
  //   is implicitly bounded and no additional client-side guard is required.
  // Promise.all for all pending requests (batch POSTs + DELETEs)
  // On complete success: close modal; update badge via
  //   document.querySelector('[data-share-badge="' + _shareModalAssetId + '"]')
  //   new_count = count of currently ticked checkbox IDs
  //   if new_count > 0: badge.textContent = 'Shared with ' + new_count + (new_count === 1 ? ' student' : ' students'); badge.hidden = false
  //   else: badge.hidden = true; badge.textContent = ''
  // On any failure: re-enable save button, show inline error; modal stays open
}

function _resetShareModal() {  // test-only: reset all module-level share state
  _shareModalAssetId = null;
  _shareModalBase = null;
  _originalShareIds = null;
}
```

`init()` calls `initShareModal()` and sets `_studentsBase = '/teach/' + slug + '/students'`.

Exported return object gains `openShareModal`, `saveShareModal`, `initShareModal`,
`_buildShareControls`, `_renderShareCheckboxes`, `_resetShareModal`.

### 4. Frontend: dashboard.js — Invite button + invitation management

**File:** `web/assets/dashboard.js`

**Invite button** — prepended inside `renderStudents` before any list content, rendered
regardless of whether any students exist:

```js
var inviteBtn = document.createElement('a');
inviteBtn.href = '/teach/' + slug + '/students/invite';
inviteBtn.className = 'sb-btn sb-btn--sm sb-mt-2';
inviteBtn.textContent = 'Invite student';
studentsList.appendChild(inviteBtn);
```

**Pending invitations row** — extract `_buildPendingRow(inv, slug, onRemove)` helper
(mirrors pattern of `_buildStudentRow`):

```js
function _buildPendingRow(inv, slug, onRemove) {
  // Shows inv.invited_email via textContent (not innerHTML); expiry date formatted from inv.expires_at via textContent
  // Resend button:
  //   - Disabled immediately on click (double-submit prevention)
  //   - POST /teach/:slug/students/invitations/:id/resend
  //   - On success: re-enable + show "Sent" feedback; caller re-renders if desired
  //   - On failure: re-enable + show inline error message
  // Cancel button:
  //   - Disabled immediately on click
  //   - DELETE /teach/:slug/students/invitations/:id
  //   - On success: call onRemove() to remove li from DOM
  //   - On failure: re-enable + show inline error message
}
```

`renderStudents` calls `_buildPendingRow` per pending invitation.
Exports updated: `_buildPendingRow` added to CommonJS guard for tests.

---

## Test Strategy

### Property / invariant coverage

- `share_count` in asset list reflects actual number of distinct students with a share row.
- Resend atomically expires the old invitation and creates a new one.
- Cancel removes the row from the pending list without touching `accepted_at` semantics.
- Share modal pre-ticks the current share set on open.
- Badge is hidden when `share_count = 0`; visible and correct otherwise.
- Invite button present regardless of student/invitation count.
- Expiry date is rendered via `.textContent` (XSS guard).

### Failure-path coverage

- Resend when invitation already accepted → 409.
- Resend when invitation already cancelled (`expires_at = 0`) → 409 (the `AND expires_at > 0` predicate returns `rows_affected = 0`, rollback, 409).
- Resend for unknown invitation → 404.
- Resend for another teacher's invitation → 404 (teacher_id mismatch in WHERE).
- Resend when rate limit exhausted → 429.
- Resend when mailer fails → 503 (DB state committed; email not sent).
  `test_resend_invitation_returns_503_on_mailer_failure` must verify DB state after the 503:
  the old invitation row has `expires_at = 0` (EXPIRES_IMMEDIATELY) and the new invitation
  row exists in `student_invitations` with a valid `expires_at > 0`.
- Cancel for unknown / accepted invitation → 404.
- `openShareModal`: either fetch (students or shares) fails → inline error in modal body.
- `saveShareModal`: at least one save request fails → modal stays open, inline error shown, badge not updated.
- Resend button POST fails → row stays visible, inline error shown.
- `_buildPendingRow` cancel fails → row stays visible, inline error shown.

### Regression guards

- `list_assets` with no shares for any asset: `share_count = 0` for all rows (guard against
  NULL from LEFT JOIN breaking existing tests).
- Existing `renderStudents` tests (active students, pending email only) still pass after
  adding invite button and `_buildPendingRow`.
- Existing `renderSummary` tests still pass after share button + badge addition.

### Fixture reuse plan

- Rust: reuse `common::spawn_app`, `common::seed_accompaniment_asset`,
  `common::create_teacher_student_relationship` (confirmed at `common/mod.rs:876`),
  `common::issue_student_session`.
- `test_resend_invitation_returns_503_on_mailer_failure` requires a `FailingMailer` test
  double. Add a `build_failing_app()` variant in `common/mod.rs` (or a `TestOpts { fail_mailer: true }`
  flag on `spawn_app`) that wires in a mailer that always returns an error, so the test can
  trigger the 503 path without depending on network state.
- Use `common::issue_student_invite` to seed pending invitation rows for resend and cancel
  tests (this is the primary seeding helper for `student_invitations`).
- Cross-teacher 404 tests (`test_resend_invitation_cross_teacher_returns_404`,
  `test_cancel_invitation_cross_teacher_returns_404`) require a second teacher's app
  context; seed an invitation owned by teacher A, then send the request authenticated as
  teacher B. Use a second `spawn_app()` call or a `build_second_teacher()` helper.
- JS: reuse existing `loadDashboardAndGetExports` helper from `dashboard.test.js`.
- JS: reuse existing library module loader pattern from `library.test.js`.
- JS: call `_resetShareModal()` in `afterEach` for all share-modal tests to prevent
  module-level state (`_shareModalAssetId`, `_shareModalBase`) from leaking between
  test cases. The module is loaded once per Jest test suite (not per test).

### Named tests per deliverable

**`server/tests/http_library.rs`** (existing file, new tests):
- `test_list_assets_share_count_zero_when_no_shares`
- `test_list_assets_share_count_increments_with_each_share`
- `test_list_assets_share_count_not_inflated_by_duplicate_share_attempt`
- `test_list_assets_share_count_excludes_revoked_student`

**`server/tests/http_teacher_invite.rs`** (new file):
- `test_resend_invitation_creates_new_row_and_expires_old`
- `test_resend_invitation_returns_404_for_unknown`
- `test_resend_invitation_returns_409_for_accepted`
- `test_resend_invitation_cross_teacher_returns_404`
- `test_resend_invitation_rate_limited_returns_429`
- `test_resend_invitation_returns_503_on_mailer_failure`
- `test_resend_invitation_returns_409_for_cancelled`
- `test_cancel_invitation_removes_from_pending_list`
- `test_cancel_invitation_returns_404_for_unknown`
- `test_cancel_invitation_returns_404_for_accepted`
- `test_cancel_invitation_cross_teacher_returns_404`

**`web/assets/tests/library.test.js`** (new tests):
- `renderSummary_includes_share_button`
- `renderSummary_badge_hidden_when_share_count_zero`
- `renderSummary_badge_visible_with_correct_count`
- `initShareModal_cancel_button_closes_dialog`
- `initShareModal_save_button_calls_saveShareModal`
- `initShareModal_escape_key_fires_cancel_event`
- `openShareModal_renders_checkbox_per_student`
- `openShareModal_preticks_shared_students`
- `openShareModal_empty_state_when_no_students`
- `openShareModal_shows_error_when_fetch_fails`
- `saveShareModal_calls_batch_post_for_newly_ticked`
- `saveShareModal_exactly_50_newly_ticked_sends_single_chunk`
- `saveShareModal_sends_multiple_chunks_when_newly_ticked_exceeds_50`
- `saveShareModal_calls_delete_for_unticked`
- `saveShareModal_updates_badge_text_and_visibility_on_success`
- `saveShareModal_stays_open_and_shows_error_on_partial_failure`
- `saveShareModal_no_op_when_no_changes_skips_request_and_closes`
- `openShareModal_student_name_rendered_via_textContent_not_innerHTML`
- `openShareModal_title_set_via_textContent`

**`web/assets/tests/dashboard.test.js`** (new tests):
- `renderStudents_always_shows_invite_button`
- `renderStudents_pending_row_shows_invited_email`
- `renderStudents_pending_row_shows_expiry_date`
- `renderStudents_pending_row_expiry_via_textContent_not_innerHTML`
- `renderStudents_pending_row_email_via_textContent_not_innerHTML`
- `renderStudents_resend_calls_post_api`
- `renderStudents_resend_double_click_prevention`
- `renderStudents_resend_failure_shows_inline_error`
- `renderStudents_resend_success_shows_sent_feedback`
- `renderStudents_cancel_calls_delete_and_removes_row`
- `renderStudents_cancel_double_click_prevention`
- `renderStudents_cancel_failure_shows_inline_error`

### Test runtime budget

Target: existing Rust suite under 90 s (`cargo nextest run`), JS under 3 minutes (`npm test`).
New tests: ~15 Rust (4 library + 11 invite) + ~31 JS (19 library.test.js + 12 dashboard.test.js). Estimated overhead < 20 s Rust, < 10 s JS.
Flaky policy: no `sleep`/`setTimeout` in tests; any test that fails intermittently on CI
is removed or fixed within the same sprint.

---

## Migration pre-flight

`ls server/migrations/ | sort` — next slot is `0022`. No migration is needed for this sprint.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|------------|
| N+1 share fetches per asset if `share_count` omitted | Avoided: `share_count` is a LEFT JOIN aggregate on the list query |
| Share modal race: two tabs open, one saves before the other | Modal re-fetches shares on open; last-write wins (acceptable at single-teacher scale) |
| Resend rate-limit: teacher spams resend | `check_invite_rate` already applied to initial invitations; resend reuses same limiter |
| Cancel on an already-claimed invitation | `WHERE accepted_at IS NULL` in UPDATE prevents accidental cancellation |
| `_buildPendingRow` DOM manipulation coupled to fetch state | Helper is exported and independently unit-testable with mock fetch; follows `_buildStudentRow` pattern |
