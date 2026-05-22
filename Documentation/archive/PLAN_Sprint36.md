# PLAN_Sprint36.md — Student Portal: Library Page

**Sprint:** 36  
**Title:** Student Portal — Library Page  
**Date:** 2026-05-22  
**Mode:** default (UI sprint)

---

## Problem Statement

Sprint 34 delivered the data layer (tables, REST endpoints, media tokens) and Sprint 35
delivers the teacher sharing UI. Sprint 36 is the first student-facing page in the portal:
a library where students browse teacher-shared accompaniments, upload and manage their own
audio tracks, and navigate to the Practice Room. Without this page, authenticated students
have no way to access the data their teacher has shared with them or manage their own
uploads.

Design references: `Documentation/student-portal-design.md` §Library and
`Documentation/student-portal-ux.md` §Library.

---

## User Outcome

**1. Who benefits and what job are they doing?**

A voice student at home wants to practise before their next lesson. Their teacher has
shared a backing track ("Nessun Dorma") through the portal. The student opens
`/student/library`, sees the track their teacher shared, clicks "Open in Practice Room",
and starts practising — without needing to ask the teacher for a file or a link.

The same student also uploads a WAV of their warmup exercises so they can practice with
it in the Practice Room session and give their teacher context before the next lesson.

**2. What does success look like from the user's perspective?**

The student opens `/student/library` and sees both the teacher-shared track and their own
upload listed within two seconds. The teacher-shared track shows a "score available" badge
when the accompaniment has a rendered score. The student uploads a WAV file: the progress
bar fills, and the new track appears at the top of the "My Tracks" list with the correct
title and duration — all without a page reload. Deleting a track requires a confirmation
and disappears immediately.

**3. Why is this sprint the right next step for the product?**

Sprint 34 built the API; Sprint 35 enables teachers to populate it. Sprint 36 closes the
loop by giving students a surface to see and use what their teacher has shared. Without
this page, the sharing feature built in Sprints 34–35 delivers no student-visible value.

---

## Migration Pre-flight

No new migrations in Sprint 36. Migrations 0018–0021 were introduced in Sprint 34.
Next available slot: 0022.

---

## Dependencies

- Sprint 34 must be merged before Sprint 36 implementation begins:
  - `GET /api/student/library/shared`
  - `GET /api/student/library/own`
  - `POST /api/student/library/upload`
  - `DELETE /api/student/library/own/:id`
  - `GET /api/student/library/own/:id/token` (media token for own asset)
  - `GET /api/student/library/shared/:accompaniment_id/token` (media token for shared)
- Sprint 35 is independent (teacher UI); its completion is not required for Sprint 36.

---

## Current State

| File | Role |
|------|------|
| `server/src/http/student_portal.rs` | Student auth, dashboard, recordings — target for new route |
| `server/src/http/student_library.rs` | Sprint 34: student library API endpoints (add PATCH here); note: `post_student_upload` is ~75 lines (pre-existing) |
| `server/src/http/mod.rs` | Router — add `GET /student/library` and `PATCH /api/student/library/own/:id` |
| `web/assets/library.js` | Teacher library — pattern to follow for XSS invariant (`textContent`-only) |
| `web/assets/student.js` | Student session JS — auth flow only |
| `web/assets/student-auth.js` | Token consumption on auth page |

No student library page or JS exists yet. The student dashboard (`get_student_dashboard`)
renders inline HTML in `student_portal.rs` — the library page follows the same pattern.

---

## Deliverables

### 1. `PATCH /api/student/library/own/:id/title` — title rename

Add `patch_student_asset_title` to `server/src/http/student_library.rs`
(after Sprint 34 is merged):

- Accepts `Content-Type: application/json` **only** (no form body — removes unnecessary
  content-type surface; no use case for form-encoded PATCH in this codebase).
- Body: `{ "title": "new name" }`.
- Validates: title non-empty → 400 `TITLE_EMPTY`; title > 255 chars → 400 `TITLE_TOO_LONG`.
- Ownership check via `require_student_auth` + SQL ownership check: 404 if asset not
  owned by current student (identical to `delete_student_own` pattern — no enumeration).
- No `sb_student_session` cookie → 401 (via `require_student_auth`).
- Returns 204 No Content on success.
- Update `student_library.rs` file header `Exports` to include `patch_student_asset_title`.

Also in `server/src/http/student_library.rs`: extract the blob-upload-with-cleanup logic
from `post_student_upload` into a private helper:

```rust
async fn upload_blob_with_cleanup(
    blob: &dyn BlobStore, key: &str, body: Bytes,
) -> Result<()>
```

This brings `post_student_upload` under the 60-line limit and makes the orphan-cleanup
guard independently visible. The pre-existing violation is fixed as part of this sprint
because Sprint 36 adds another handler to the same file.

### 2. `GET /student/library` — server route

Add to `server/src/http/student_portal.rs`:

```rust
pub async fn get_student_library(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response
```

- Resolves `sb_student_session` cookie; on failure redirects to `/student`.
- Returns an HTML page with `Cache-Control: no-store`.
- Page embeds `student-library.js` and uses the `nav_bar(StudentTab::Library)` fragment.
- Update `student_portal.rs` file header `Exports` to include `get_student_library`.

Register in `server/src/http/mod.rs`:

```
.route("/student/library", get(student_portal::get_student_library))
.route("/api/student/library/own/:id/title",
    patch(student_library::patch_student_asset_title))
```

### 3. Navigation bar

Add in `student_portal.rs`:

```rust
enum StudentTab { Home, Library, Practice, Recordings }

fn nav_bar(active: StudentTab) -> String
```

- `StudentTab` enum prevents silent "no tab active" bugs from typos; all call sites are
  exhaustive at compile time.
- Renders four tabs: Home (`/student/dashboard`), Library (`/student/library`),
  Practice (`/student/practice`), Recordings (`/student/recordings` — page does not
  exist yet; link is rendered but will 404 until Sprint 38). No "disabled" state;
  the URL is forward-looking and consistent with the final destination.
- The `active` variant sets `aria-current="page"` and CSS class `.sb-nav--active` on the
  matching tab; no other tab receives those attributes.
- Injected into the new `get_student_library` page **and** into `render_dashboard` (Home
  active).

### 4. `web/assets/student-library.js`

New file. **File header** (mandatory per `Documentation/conventions.md`):

```js
// File: web/assets/student-library.js
// Purpose: Student library page: teacher-shared accompaniments + own audio uploads.
// Role: Client-side logic for /student/library.
// Exports: init (called on DOMContentLoaded)
// Last updated: Sprint 36 (2026-05-22)
```

**Security invariant (propagated from `library.js` pattern):**
- All server-supplied strings (`title`, `teacher_email`, error messages, durations, file
  sizes) are set via `.textContent` or `el.value` only. **No `.innerHTML` assignment of
  API-derived data.**
- "Open in Practice Room" hrefs are constructed from integer IDs only:
  `"/student/practice?shared=" + Number.parseInt(item.id, 10)`. If `item.id` is not a
  finite integer the link is not rendered. This ensures no user-controlled string can be
  interpolated into a URL.

**Named constant:**

```js
const MAX_UPLOAD_BYTES = 100 * 1024 * 1024; // client pre-check; keep in sync with server DefaultBodyLimit
```

**Section: Teacher-Shared**

- On load: `GET /api/student/library/shared` → renders list of shared accompaniments.
- Each row: title, teacher attribution ("Shared by {teacher_email}"), optional
  `score available` badge when `has_score` is true (absent when false — no empty element).
- "Open in Practice Room" button: `href="/student/practice?shared={accompaniment_id}"`.
  Variant selection is deferred to the Practice Room (Sprint 37), which will present a
  variant picker when only `accompaniment_id` is present in the URL and multiple variants
  exist. This keeps the library page simple and avoids duplicating variant-selection UI.
  The library page therefore links to `?shared={accompaniment_id}` without a `variant_id`;
  Sprint 37 is responsible for interpreting that param and offering a picker.
- Empty state: "Your teacher hasn't shared any tracks with you yet."
- Sort: newest-share-first (API already returns in this order).

**Section: My Tracks**

- On load: `GET /api/student/library/own` → renders list of own tracks.
- Each row: title (inline-editable on click), duration, file size, upload date.
- "Open in Practice Room" button: href constructed as
  `"/student/practice?own=" + Number.parseInt(track.id, 10)` — same integer guard as
  teacher-shared links; non-finite values → link not rendered.
- Delete button → confirmation dialog → `fetch DELETE /api/student/library/own/:id`
  → row removed from DOM on 204.
- Empty state: "Upload your first audio track to practise with."

**Upload UI**

- Drag-and-drop zone; `<input type="file" accept="audio/wav,audio/mpeg">` fallback.
- Client-side checks before any network call:
  - MIME type: reject anything other than `audio/wav` or `audio/mpeg`; show inline error.
  - Size: reject if `file.size > MAX_UPLOAD_BYTES`; show inline error.
  - On rejection: no server request is made.
- Progress uses `XMLHttpRequest` (not `fetch`) so `progress` events are available.
  XHR is created via `new XMLHttpRequest()` — mock-able in tests via
  `vi.stubGlobal('XMLHttpRequest', MockXHR)` where `MockXHR` is a minimal class that
  fires `progress`, `load`, and `error` events on demand.
- On 201: parse response JSON, prepend new row to My Tracks list, clear the drop zone.
- On 4xx: show inline error message below drop zone (no page reload).

**Inline title rename**

- Clicking a track title in My Tracks replaces it with an `<input>` field.
- On blur or Enter: `fetch PATCH /api/student/library/own/:id/title`
  with `Content-Type: application/json` and `{ title }`.
- On 204: update displayed title.
- On error: revert to previous title; show transient error message.
- Escape key: cancel rename, revert to previous title without any server call.

---

## Navigation bar CSS (in `web/assets/styles.css`)

```css
/* Nav bar — desktop */
.sb-nav { display: flex; gap: 0; background: var(--color-navy); }
.sb-nav a { flex: 1; text-align: center; padding: 0.75rem; color: var(--color-cream);
            text-decoration: none; }
.sb-nav a.sb-nav--active,
.sb-nav a[aria-current="page"] { border-bottom: 3px solid var(--color-gold); }

/* Nav bar — mobile bottom tab bar */
@media (max-width: 600px) {
  .sb-nav { position: fixed; bottom: 0; left: 0; right: 0; z-index: 100; }
  body { padding-bottom: 3.5rem; }
}
```

---

## File Changes

| File | Change |
|------|--------|
| `server/src/http/student_library.rs` | Add `patch_student_asset_title`; update `Exports` header |
| `server/src/http/student_portal.rs` | Add `get_student_library`, `StudentTab` enum, `nav_bar`; inject nav into `render_dashboard`; update `Exports` header |
| `server/src/http/mod.rs` | Register `GET /student/library`; register `PATCH /api/student/library/own/:id/title` |
| `server/tests/http_student_library.rs` | Add PATCH integration tests |
| `server/tests/http_student_portal.rs` | Add library page + nav bar integration tests |
| `server/tests/common/mod.rs` | Add `seed_student_asset` helper |
| `web/assets/student-library.js` | New file: full library page JS with file header |
| `web/assets/tests/student-library.test.js` | New file: JS unit tests (matches `web/assets/tests/` convention) |
| `web/assets/styles.css` | Add nav bar CSS |

---

## Test Strategy

### Property / invariant coverage

**Rust integration tests:**

- `test_student_library_page_requires_auth`
  — `GET /student/library` with no cookie → 303 redirect to `/student`.
- `test_student_library_page_authenticated`
  — `GET /student/library` with valid session → 200, `Cache-Control: no-store`,
  body contains `student-library.js` script tag, `.sb-nav` nav bar markup, and
  the Library tab anchor carrying `aria-current="page"` (confirming active tab
  identity, not just nav presence).
- `test_student_dashboard_nav_bar_injected`
  — `GET /student/dashboard` → 200; body contains `.sb-nav` element with Home tab
  `aria-current="page"`. Distinct from the regression guard below: this test is in
  `http_student_portal.rs` alongside the new library-page tests and explicitly verifies
  the nav bar structure. The regression guard (`test_student_dashboard_still_renders_after_nav_injection`)
  is in its own test and verifies that the pre-existing teacher-links section is
  untouched — a different assertion against a different risk (content removal vs.
  nav correctness). No duplication; they cover orthogonal failure modes.
- `test_patch_student_asset_title`
  — `PATCH /api/student/library/own/:id/title` with valid JSON → 204; subsequent
  `GET /api/student/library/own` returns updated title.
- `test_patch_student_asset_title_unauthenticated`
  — PATCH with no `sb_student_session` cookie → 401.
- `test_patch_student_asset_title_not_owner`
  — PATCH on another student's asset id → 404.
- `test_patch_student_asset_title_too_long`
  — title of 256 chars → 400 with error code `TITLE_TOO_LONG`.
- `test_patch_student_asset_title_empty`
  — empty string title → 400 with error code `TITLE_EMPTY`.
- `test_patch_student_asset_title_max_length`
  — exactly 255-char title → 204; title stored and returned correctly (off-by-one guard).
- `test_patch_student_asset_title_wrong_content_type`
  — PATCH with `Content-Type: text/plain` body → 415 Unsupported Media Type (axum
  `Json<T>` extractor returns 415 for wrong content-type; not 400).

**Rust unit tests (in `server/src/http/student_portal.rs` `#[cfg(test)]` module):**

`nav_bar` is a pure Rust `fn` returning a `String` — no DB required; test as a unit test
in the same file, not a JS test.

- `test_nav_bar_active_tab_marked`
  — call `nav_bar(StudentTab::Library)`; assert returned HTML string contains the Library
  anchor with both `aria-current="page"` and `class` containing `sb-nav--active`; assert
  the other three tab anchors lack `aria-current`.
- `test_nav_bar_inactive_tabs_not_marked`
  — call `nav_bar(StudentTab::Home)`; assert Home tab has `aria-current="page"`; Library,
  Practice, Recordings tabs do not.
- `test_nav_bar_all_tabs_present`
  — call `nav_bar(StudentTab::Home)`; assert the returned string contains href values
  `/student/dashboard`, `/student/library`, `/student/practice`, `/student/recordings`.

**JS unit tests (in `web/assets/tests/student-library.test.js`):**

- `test_student_library_xss_title`
  — render a shared item with title `<img src=x onerror=window._xss=1>`;
  assert `window._xss` is `undefined`; assert the literal string appears as `.textContent`.

### Failure-path coverage

- `test_student_library_upload_wrong_mime` (JS)
  — select a PDF (`type: "application/pdf"`); assert inline error message shown; assert
  no XHR instance created.
- `test_student_library_upload_oversized` (JS)
  — create a mock file with `size: MAX_UPLOAD_BYTES + 1`; assert inline size error shown;
  assert no XHR instance created.
- `test_student_library_upload_server_400` (JS)
  — stub `XMLHttpRequest` via `vi.stubGlobal('XMLHttpRequest', MockXHR)`;
  trigger XHR `load` event with `status: 400`; assert inline error shown below drop zone;
  assert no new row added to the list.
- `test_student_library_delete_cancel` (JS)
  — click Delete; dismiss the confirmation; assert no `fetch` call made; assert row still
  present in DOM.
- `test_student_library_upload_progress_bar` (JS)
  — stub `XMLHttpRequest`; trigger `progress` event with `{ loaded: 50, total: 100 }`;
  assert progress bar element reflects 50% (e.g., `style.width` or `value` attribute).
- `test_student_library_upload_network_error` (JS)
  — stub `XMLHttpRequest`; trigger `error` event (network failure, no HTTP status);
  assert inline error message shown; assert no new row added to the list.

### Regression guards

- `test_student_dashboard_still_renders_after_nav_injection`
  — `GET /student/dashboard` → 200; body contains teacher links section; nav bar present
  with `Home` tab `aria-current="page"` (nav injection doesn't remove existing content).
- `test_student_library_own_endpoint_unaffected`
  — `GET /api/student/library/own` returns correct schema after PATCH handler added
  (no accidental column-order breakage).

### Happy-path gaps (required additions to the Test Strategy)

- `test_student_library_upload_success` (JS)
  — stub `XMLHttpRequest` returning 201 with `{ id: 1, title: "Warmup", duration_s: 134 }`;
  trigger `load` event; assert new row prepended to My Tracks list; assert drop zone reset.
- `test_student_library_delete_confirmed` (JS)
  — mock `fetch` returning 204 for `DELETE .../own/1`; click Delete; confirm dialog;
  assert row removed from DOM.
- `test_student_library_title_rename_success` (JS)
  — click title element; assert `<input>` appears with current title as value;
  change value; trigger blur; mock PATCH returning 204;
  assert displayed title updated to new value.
- `test_student_library_title_rename_escape` (JS)
  — click title element; `<input>` appears; dispatch `keydown` Escape;
  assert no PATCH fetch call; assert original title restored in DOM.
- `test_student_library_title_rename_enter` (JS)
  — click title element; `<input>` appears; change value; dispatch `keydown` Enter;
  mock PATCH returning 204; assert displayed title updated (Enter key triggers submit
  same as blur).
- `test_student_library_title_rename_server_error` (JS)
  — click title; change value; blur; mock PATCH returning 500;
  assert original title restored in DOM; assert transient error message shown.
- `test_student_library_shared_score_badge_shown` (JS)
  — render shared item with `has_score: true`; assert badge element present with text
  "score available".
- `test_student_library_shared_score_badge_absent` (JS)
  — render shared item with `has_score: false`; assert no badge element present.
- `test_student_library_shared_empty_state` (JS)
  — mock API returning empty array for shared; assert empty-state message shown.
- `test_student_library_own_empty_state` (JS)
  — mock API returning empty array for own; assert empty-state message shown.
- `test_student_library_practice_link_shared` (JS)
  — render shared item with `id: 42`; assert "Open in Practice Room" `href` equals
  `/student/practice?shared=42`.
- `test_student_library_practice_link_own` (JS)
  — render own track with `id: 7`; assert "Open in Practice Room" `href` equals
  `/student/practice?own=7`.
- `test_student_library_practice_link_invalid_id` (JS)
  — render shared item with `id: "injected"` and own track with `id: NaN`;
  assert neither item renders a Practice Room link (non-finite integer guard).

### Fixture reuse plan

- Rust integration tests use the shared `TestDb` helper from `server/tests/common/mod.rs`.
- Each test creates its own student account, teacher, and session via `seed_*` helpers.
- New `seed_student_asset(db, student_id, title) -> StudentAssetId` helper added to
  `server/tests/common/mod.rs`; inserts one `student_assets` row with a fake blob key.
- JS tests use `vitest` with:
  - `fetch` mocked via `vi.fn()` for all DELETE and PATCH calls.
  - `XMLHttpRequest` mocked via `vi.stubGlobal('XMLHttpRequest', MockXHR)` for upload.
    `MockXHR` is defined as a top-level class in `web/assets/tests/student-library.test.js`
    (not a shared fixture — it is tightly coupled to upload-specific test events). It
    exposes `open()`, `send()`, `setRequestHeader()`, and a `triggerEvent(type, detail)`
    helper that fires `progress`, `load`, `error` events on the instance.
  - `window.confirm` mocked via `vi.stubGlobal('confirm', vi.fn())`. Tests that require
    the user to confirm deletion stub it to return `true`; tests for the cancel path stub
    it to return `false`. Stub is restored via `vi.unstubAllGlobals()` in `afterEach`.
  - Same fixture pattern as `library.test.js` for DOM setup.

### Test runtime budget

- Rust: ≤ 15 new tests total (10 integration in `http_student_library.rs` +
  `http_student_portal.rs`, including the content-type rejection test + 3 unit in
  `student_portal.rs` + 2 regression guards); each < 500 ms with the local PostgreSQL
  container.
- JS: ≤ 20 new unit tests in `web/assets/tests/student-library.test.js` (counts: 1 XSS +
  6 failure/network/progress + 12 happy-path including Enter-key rename + 1 invalid-id
  guard = 20); total JS test runtime target stays under 3 minutes.
- No flaky policy exceptions: no `sleep` in new tests; no real network calls.

---

## Out of scope

- Recordings tab (`/student/recordings`) — Sprint 38.
- Practice tab (`/student/practice`) — Sprint 37; variant selection deferred there.
- Sorting / filtering own tracks by date or name.
- Bulk delete.
- Download button for own tracks.
- Push notification when teacher shares a new track.
