# PLAN — Sprint 33: DB-backed OMR job queue

## Deliverables

- Replace the in-memory `omr_jobs: DashMap<Uuid, OmrJob>` (lost on restart) with persistent `accompaniments.omr_state` columns; the asset row itself owns the lifecycle.
- Add a single server-process worker task (`server/src/omr_worker.rs`) that drains queued OMR jobs one at a time using `SELECT … FOR UPDATE SKIP LOCKED` (multi-replica safe; no separate coordinator).
- Add a reaper (inside the same worker loop) that marks `running` rows whose `omr_started_at` exceeds `SB_OMR_RUNNING_TIMEOUT_MS` (default 1800 s) as `failed`.
- Replace `POST .../parts` returning a UUID + poll URL with an enqueue → row-state mutation; response is `202 Accepted` carrying `{omr_state, queue_position}`.
- The asset detail endpoint (`GET .../assets/:id`) gains `omr_state`, `omr_error`, `omr_queued_at`, `omr_started_at`, `omr_finished_at`, and computed `queue_position`.
- Remove the `GET .../parts/:job_id` poll route.
- Client library page renders the asset row's right-side region from `omr_state`: `Run OMR` / `Queued (#n)` / `Running…` / `View Score` / `Failed — Retry`. Polling is driven by the visible list state, not by `localStorage` UUIDs.
- Migration backfills existing rows: `musicxml_blob_key IS NOT NULL` → `'done'`, else `'not_started'`. Stale `sb-omr:*` localStorage entries are cleared by the client on first load post-deploy.
- `/healthz` gains an `omr_worker` liveness field; the worker `JoinHandle` is stored in `AppState` so the health check can detect a crashed worker.
- The sidecar `SIDECAR_OMR_CONCURRENCY` semaphore from Sprint 27 stays in place as a last-line guardrail.

---

## Problem Statement

The current OMR flow has four practical problems:

1. **In-memory job state is lost on restart.** `state.omr_jobs` is a `DashMap` populated by `post_parts` (`server/src/http/library.rs:737`) and read by `get_parts_status` (`:779`). A sidecar deploy or server restart while a teacher's OMR is running leaves the row in limbo — the asset never gains a `musicxml_blob_key`, but the client's poll loop sees a 404 (job evicted) and shows a misleading error.
2. **No reaper for stuck jobs.** If the sidecar OOM-kills or the request handler panics between `omr_jobs.insert(Running)` and the terminal write, the entry stays `Running` forever.
3. **No queue-position UX.** With the Sprint 27 sidecar semaphore at `SIDECAR_OMR_CONCURRENCY=1`, a burst of teachers hitting "Run OMR" each get a transient `503/OMR_BUSY` banner asking them to wait — but there is no indicator of position or expected wait time.
4. **Multi-replica races.** Two replicas can each spawn an `omr_job` that races the sidecar's own semaphore — the user-facing 503 banner appears even when the host has spare CPU/RAM.

A DB-backed status column + worker loop fixes all four: `omr_state` on the asset becomes the source of truth, the worker is the only thing that calls the sidecar, and the asset table itself is the queue.

---

## User Outcome

**1. Who benefits and what job are they doing?**
A voice teacher preparing tonight's lesson uploads a multi-page PDF score and runs OMR so that they can pick voices, generate a backing track, and tag bar timings. The job sometimes takes 5–10 minutes on a complex score; today they have to leave the tab open. With the queue, they upload → click Run OMR → close the tab → come back later and the row reads `Done` with the View Score button available.

**2. What does success look like from the user's perspective?**
- A teacher who clicks **Run OMR** sees the row's status flip to `Queued (#1)` or `Running…` immediately and can navigate away. On return (or on poll tick) the row reads `View Score` (success) or `Failed — Retry` (with a one-line reason).
- Two teachers hitting Run OMR within the same minute see `Queued (#1)` and `Queued (#2)`; the second flips to `Running…` when the first finishes, without either having to click again.
- A server restart mid-OMR doesn't lose the work. The asset row reads `Running…`; the new worker picks it back up (or, if `omr_started_at` is stale, the reaper marks it `failed` and the teacher can hit Retry).

**3. Why is this sprint the right next step for the product?**
OMR is the gating step for every backing-track feature shipped in Sprints 22–25. Today its UX punishes the teacher (must keep tab open, must understand transient 503s, must guess whether to retry after a restart). Without this work, every later feature that depends on OMR re-implements the same pieces ad hoc.

---

## Current State (from code reads)

### Server: in-memory job map
- `server/src/state.rs:172` — `OmrJobState::{Running, Done(parts), Failed(msg)}` and `OmrJob { teacher_id, asset_id, state, created_at: Instant }`.
- `server/src/state.rs:253` — `AppState` contains `omr_jobs: DashMap<uuid::Uuid, OmrJob>`. Never persisted.
- `server/src/http/library.rs:737` — `post_parts` validates auth + ownership + PDF presence, inserts an `OmrJob::Running` keyed by a freshly minted UUID, spawns `tokio::spawn(run_omr_job(...))`, returns `202` + `poll_url`.
- `server/src/http/library.rs:779` — `get_parts_status` looks up the UUID, returns `202` if still `Running`, `200 + parts` if `Done` (and removes the entry), `422` if `Failed`.
- `server/src/http/library.rs:825` — `run_omr_job` fetches the PDF blob, calls `state.sidecar.omr(pdf)`, stores `musicxml_blob_key` + `bar_coords_json` on the asset.
- `server/src/http/library.rs:1544` — `get_cached_musicxml_or_rerun_omr` / `rerun_omr_from_pdf` (line 1601) are existing direct sidecar paths used by variant score rendering. These are **not** part of the queue flow and remain unchanged this sprint; they are a known deviation from the "worker-only" invariant, acceptable because variant re-rendering is a lightweight, teacher-triggered path that is not subject to the concurrency pressure motivating this sprint.

### Server: schema
- `server/migrations/0015_student_accounts.sql` is the highest-numbered migration.
- `accompaniments` has `musicxml_blob_key`, `bar_coords_json`, `bar_timings_json`, `page_blob_keys_json`, all nullable. No explicit `omr_state` column; `musicxml_blob_key IS NOT NULL` is the de-facto "done" indicator.

### Client: localStorage-driven poll
- `web/assets/library.js:86` — `_omrKey(assetId) = 'sb-omr:' + assetId`. The job UUID is written to localStorage so a reload can resume the poll.
- `web/assets/library.js:120` — `OMR running…` badge, refreshed on a setInterval poll against `/parts/:job_id`.
- A 404 from `/parts/:job_id` (server restart evicted the in-memory entry) is treated as a hard failure.

### Sidecar
- `sidecar/app.py` (post-Sprint-27): `/omr` and `/bar-coords` guarded by `require_omr_slot` against a `BoundedSemaphore(OMR_CONCURRENCY)`; returns `503 OMR_BUSY` when saturated.

---

## Proposed Solution

### State machine

```
            ┌──────────────────┐
            │   not_started    │  ← asset uploaded; no OMR ever run
            └────────┬─────────┘
            POST     ↓ (parts) — also valid from `failed`
            ┌──────────────────┐
            │      queued      │  ← worker hasn't picked it up yet
            └────────┬─────────┘
                     ↓ worker claim
            ┌──────────────────┐
            │     running      │  ← worker is in `sidecar.omr(pdf).await`
            └─┬─────────────┬──┘
              ↓             ↓
        ┌──────────┐  ┌───────────┐
        │   done   │  │  failed   │  ← terminal; `failed → queued` via Retry
        └──────────┘  └───────────┘
```

Valid transitions: `not_started→queued`, `failed→queued`, `queued→running`, `running→done`, `running→failed`.  
No path back from `done` (re-upload PDF to re-OMR; out of scope this sprint).

### Worker model

One `tokio::spawn` task per server replica, started in `main.rs` after `AppState::new()`. The function returns `()` but never terminates because the loop has no break:

```rust
pub async fn run_omr_worker(state: Arc<AppState>) {
    loop {
        match tick_once(&state).await {
            Ok(()) => {}
            Err(e) => tracing::error!(error = %e, "omr_worker tick error; retrying"),
        }
    }
}

#[doc(hidden)] pub async fn tick_once(state: &AppState) -> Result<()> {
    match claim_one(state).await? {
        Some(asset_id) => {
            let outcome = run_omr_for(state, asset_id).await;
            finalize(state, asset_id, outcome).await?;
        }
        None => {
            reap_stuck(state).await?;
            tokio::time::sleep(OMR_WORKER_POLL_INTERVAL).await;
        }
    }
    Ok(())
}
```

`run_omr_worker` returns `()` and diverges at runtime; `!` is avoided because `?` inside the loop requires a `Result` return from `tick_once`. The loop never exits; if `tick_once` returns `Err`, the error is logged and the loop retries.

`OMR_WORKER_POLL_INTERVAL` defaults to 2 s; overridden in tests via `TestOpts.omr_poll_interval` (set to 5 ms).

### claim_one (pub)

```rust
#[doc(hidden)]
pub async fn claim_one(state: &AppState) -> Result<Option<i64>> {
    sqlx::query_scalar(
        "UPDATE accompaniments
            SET omr_state = 'running',
                omr_started_at = NOW()
          WHERE id = (
            SELECT id FROM accompaniments
             WHERE omr_state = 'queued'
               AND deleted_at IS NULL
             ORDER BY omr_queued_at ASC, id ASC
             FOR UPDATE SKIP LOCKED
             LIMIT 1)
        RETURNING id"
    )
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)
}
```

Exposed as `pub` with `#[doc(hidden)]` so integration tests in `server/tests/` can call it directly. `pub(crate)` is not visible from integration test crates (they compile as a separate crate).

### Reaper

Called only when `claim_one` returns `None` (queue empty), so it does not compete with claim throughput. Capped at 10 rows per call to bound query time:

```sql
UPDATE accompaniments
   SET omr_state      = 'failed',
       omr_finished_at = NOW(),
       omr_error      = 'OMR job timed out'
 WHERE omr_state = 'running'
   AND omr_started_at < NOW() - ($1::bigint * INTERVAL '1 millisecond')
   AND deleted_at IS NULL
   AND id IN (
       SELECT id FROM accompaniments
        WHERE omr_state = 'running'
          AND omr_started_at < NOW() - ($1::bigint * INTERVAL '1 millisecond')
          AND deleted_at IS NULL
        ORDER BY omr_started_at ASC
        LIMIT 10
        FOR UPDATE SKIP LOCKED)
```

Threshold: `SB_OMR_RUNNING_TIMEOUT_MS`, default 1800 s. Error message is user-facing ("OMR job timed out"); the env-var name is not exposed.

### Worker finalize

```rust
enum Outcome {
    Done { musicxml_key: String, page_keys: Vec<String>, bar_coords: Vec<BarCoord>, parts: Vec<PartInfo> },
    Failed { error: String },
}
```

`finalize(state, asset_id, outcome)` writes terminal state. On `Failed`, `error` is sanitized before storage: truncated to 500 characters and stripped of non-printable ASCII (prevents raw sidecar stderr from leaking into the teacher-facing UI).

When the sidecar returns `503 OMR_BUSY`, the worker marks the row `failed` with `error = "sidecar busy — please retry"`. This is the definitive behavior; the teacher uses the Retry button. Automatic re-queueing is not implemented (avoids thundering-herd under sustained overload).

### Worker health probe

`AppState` stores `omr_worker_handle: OnceLock<JoinHandle<()>>`. `OnceLock` allows `main.rs` to set the handle once after spawning the worker without requiring `&mut AppState` through the `Arc`. The health handler calls `state.omr_worker_handle.get()`.

`GET /healthz` includes:
```json
{ "db": "ok", "omr_worker": "ok" }
```
If the handle's `is_finished()` returns `true` (worker exited), the field reads `"dead"` and the HTTP status is `503`.

In test environments where no worker is spawned, `omr_worker_handle` is never set; the `omr_worker` field is omitted from the response entirely. Test `healthz_no_worker_handle_field_absent` verifies this.

### Endpoints

| Route | Before | After |
|---|---|---|
| `POST /teach/:slug/library/assets/:id/parts` | Insert in-memory job, spawn, return `{job_id, poll_url}` | Enqueue: `UPDATE accompaniments SET omr_state='queued', omr_queued_at=NOW(), omr_error=NULL WHERE id=$1 AND teacher_id=$2 AND deleted_at IS NULL AND omr_state IN ('not_started','failed')`. Returns 202 + `{omr_state, queue_position}`. When zero rows updated: fallback `SELECT omr_state FROM accompaniments WHERE id=$1 AND teacher_id=$2 AND deleted_at IS NULL` to distinguish 404 (no matching row) from idempotent 200 (state is already `queued` or `running`) from 409 (`omr_state = 'done'`). |
| `GET /teach/:slug/library/assets/:id/parts/:job_id` | Look up UUID in memory | **Removed.** |
| `GET /teach/:slug/library/assets/:id` | Existing fields | Add `omr_state`, `omr_error`, `omr_queued_at`, `omr_started_at`, `omr_finished_at`, computed `queue_position` (null unless `omr_state='queued'`). |

`queue_position` computed inline — null for all non-queued states:
```sql
CASE WHEN a.omr_state = 'queued' THEN (
  SELECT COUNT(*) FROM accompaniments AS q
   WHERE q.omr_state = 'queued'
     AND q.deleted_at IS NULL
     AND (q.omr_queued_at, q.id) <= (a.omr_queued_at, a.id)
) ELSE NULL END
```
The `queue_position` field is `null` when `omr_state` is `not_started`, `running`, `done`, or `failed`. Tests assert null for each of these states.

### Client

`renderOmrSlot(asset)` replaces the existing inline OMR rendering:

| `omr_state` | UI |
|---|---|
| `not_started` | "Run OMR" button (enabled) |
| `queued` | Disabled button: `Queued (#n)` |
| `running` | Disabled button: `Running…` + spinner |
| `done` | "View Score" button + bar count |
| `failed` | Red badge with sanitized `omr_error`; "Retry" button (posts to same `/parts` route) |

A single global poll loop (`startListPolling`) refreshes the asset list every 3 s while any visible asset is `queued` or `running`. `stopListPolling` is called when all visible assets are terminal. The per-job `setInterval` is deleted.

`sb-omr:*` localStorage keys are cleared on page init (stale from pre-deploy state; job UUIDs no longer exist server-side).

---

## Component-by-component design

### A. Schema migration (`server/migrations/0017_omr_state.sql`)

> Note: `0016_student_magic_links.sql` was added in Sprint 32a. `0017` is verified as the correct next number.

```sql
ALTER TABLE accompaniments
  ADD COLUMN omr_state      TEXT NOT NULL DEFAULT 'not_started'
    CHECK (omr_state IN ('not_started','queued','running','done','failed')),
  ADD COLUMN omr_queued_at   TIMESTAMPTZ,
  ADD COLUMN omr_started_at  TIMESTAMPTZ,
  ADD COLUMN omr_finished_at TIMESTAMPTZ,
  ADD COLUMN omr_error       VARCHAR(2000);

UPDATE accompaniments
   SET omr_state = 'done',
       omr_finished_at = COALESCE(omr_finished_at, NOW())
 WHERE musicxml_blob_key IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_accompaniments_omr_queue
  ON accompaniments (omr_queued_at, id)
  WHERE omr_state = 'queued';
```

`omr_error` is `VARCHAR(2000)` to bound storage at the schema level. The partial index keeps the worker's claim query O(log queued).

Rollback path (document in PR): `ALTER TABLE accompaniments DROP COLUMN omr_state, omr_queued_at, omr_started_at, omr_finished_at, omr_error; DROP INDEX idx_accompaniments_omr_queue;`

### B. `server/src/state.rs`

- Delete `OmrJobState`, `OmrJob`, `omr_jobs: DashMap<...>`.
- Add `omr_worker_handle: OnceLock<JoinHandle<()>>` to `AppState`. `OnceLock` allows one-time interior initialization after `Arc<AppState>` is formed; no `Mutex` or `&mut` required.
- `Config`: add `omr_poll_interval_ms: u64` (env `SB_OMR_POLL_INTERVAL_MS`, default 2000) and `omr_running_timeout_ms: u64` (env `SB_OMR_RUNNING_TIMEOUT_MS`, default 1_800_000). Milliseconds throughout; the reaper passes `timeout_ms` directly to SQL as `$1::bigint * INTERVAL '1 millisecond'` — no integer division, so a 200 ms test threshold remains precise.

### C. `server/src/omr_worker.rs` (new file)

- `pub async fn run_omr_worker(state: Arc<AppState>)` — the loop described above.
- `#[doc(hidden)] pub async fn claim_one(state: &AppState) -> Result<Option<i64>>` — `pub` so integration test crates can call it directly.
- `async fn run_omr_for(state: &AppState, asset_id: i64) -> Outcome` — fetches PDF, calls sidecar, returns typed outcome.
- `#[doc(hidden)] pub async fn finalize(state: &AppState, asset_id: i64, outcome: Outcome) -> Result<()>` — writes terminal state; sanitizes error strings before storage. `pub` so `omr_error_sanitized` integration test can call it directly.
- `#[doc(hidden)] pub enum Outcome { Done { … }, Failed { error: String } }` — `pub` so integration tests can construct `Outcome::Failed`.
- `#[doc(hidden)] pub async fn reap_stuck(state: &AppState) -> Result<u64>` — returns reaped count; `pub` for test.

Spawned once in `main.rs` after `AppState::new()`; handle stored on `AppState.omr_worker_handle`.

### D. `server/src/http/library.rs`

- Rewrite `post_parts` to the enqueue logic described above.
- **PDF blob validation before enqueue**: if `pdf_blob_key IS NULL` on the asset, return `422 Unprocessable Entity` immediately — do not allow an asset with no PDF to enter the `queued` state. Test: `enqueue_without_pdf_returns_4xx`.
- Delete `get_parts_status`.
- Move `run_omr_job` body into `omr_worker::run_omr_for`; the request handler no longer calls the sidecar.
- Update `get_asset` (currently `get_asset` at line 503) to include the new OMR fields. Extract a `fn map_omr_fields(row: &AssetRow) -> OmrFields` helper to keep the response mapping readable.

### E. `server/src/http/mod.rs`

- Remove the route `/teach/:slug/library/assets/:id/parts/:job_id`.
- No new routes; Retry uses the existing `POST /parts`.

### F. `web/assets/library.js`

- Delete `_omrKey`, `setOmrJob`, `clearOmrJob`, the per-row OMR `setInterval`, and `sb-omr:*` localStorage scanning at init.
- Add `renderOmrSlot(asset)` returning the right-side region's DOM nodes per the state table above.
- **`omr_error` rendering safety**: set error text via `.textContent` (never `.innerHTML`). This prevents stored server-supplied error strings from executing as HTML/JS. The `renderomrtslot_failed` JS guard must assert that a payload of `<script>alert(1)</script>` is rendered as literal text with no `HTMLScriptElement` created.
- Add `startListPolling()` / `stopListPolling()` controlling a single 3 s `setInterval` over `loadAssets()`. Starts when any visible asset is `queued` or `running`; stops when all visible assets are terminal. Guard `list_polling_starts_when_nonterminal` verifies the start condition.
- "Retry" button posts to the same `/parts` route; rely on idempotency.

### G. `web/library.html`

No structural changes; asset rows are JS-rendered.

### H. Documentation

- `CHANGES.md` — add Sprint 33 entry on completion.
- `SPRINTS.md` — set Sprint 33 to COMPLETE on completion.
- `knowledge/architecture/accompaniment.md` — update OMR section to describe the worker loop, state machine, and the `rerun_omr_from_pdf` carve-out.
- `knowledge/runbook/deploy.md` — add `SB_OMR_POLL_INTERVAL_MS` and `SB_OMR_RUNNING_TIMEOUT_MS` to the env-var reference table; note that `running` rows present at deploy time will be reaped within `SB_OMR_RUNNING_TIMEOUT_MS` and surface as Retry buttons (acceptable one-time UX hit). Add Sprint 33 deploy note: run `0017_omr_state.sql` migration **before** starting new server replicas (prevents old-server completions from racing the backfill UPDATE); quiesce sidecar OMR queue before migrating if possible.

---

## Test Strategy (MANDATORY)

### Property / invariant coverage

1. **State machine transition DAG** (`server/tests/omr_worker.rs`, function `test_state_machine_transitions_exhaustive`). Encode the allowed set as `HashSet<(&str, &str)>` (prev_state, next_state). For every pair of states, assert that if the transition is in the allowed set the helper function accepts it, and if not it rejects it. No property framework required; the set is small and hand-enumerable.

2. **Single-claim invariant** (`server/tests/omr_worker.rs`, `test_concurrent_claim_skip_locked`). Insert N=10 `queued` rows; spawn K=4 concurrent `tokio::spawn` tasks each calling `omr_worker::claim_one(&state)` N/K times; collect returned `asset_id`s; assert no duplicates and count matches N. Uses `pub(crate) claim_one`.

3. **Idempotent enqueue** (`server/tests/http_library.rs`). POST `/parts` on `not_started` → 202, `omr_state='queued'`; same POST → 200, `queued`; POST while `running` → 200, `running`; POST while `done` → 409 (no DB mutation). POST while `failed` → 202, `omr_state='queued'` (Retry path; guard: `enqueue_failed_returns_202_and_requeues`).

4. **queue_position monotonicity** (`server/tests/http_library.rs`). Insert 3 `queued` rows at known `omr_queued_at` offsets; GET asset detail for each; assert positions 1, 2, 3. After `claim_one` picks up row 1, assert its `queue_position` is null and row 2's position is 1. **Tie-breaker sub-case**: insert 2 rows with the same `omr_queued_at` timestamp; assert the row with the lower `id` is always position 1 and the higher `id` is position 2 (deterministic ordering by `id ASC`).

5. **Reaper threshold is exact** (`server/tests/omr_worker.rs`). Insert a row with `omr_state='running'` and `omr_started_at = NOW() - (timeout + 1s)`; call `reap_stuck`; assert state becomes `failed` with `omr_error = 'OMR job timed out'`. Insert another row with `omr_started_at = NOW() - (timeout - 1s)`; assert it remains `running`.

### Failure-path coverage

- **Sidecar returns `503 OMR_BUSY`** → worker calls `finalize` with `Outcome::Failed { error: "sidecar busy — please retry" }`; row goes to `failed`; client shows Retry button. Test: mock sidecar endpoint returns `503 OMR_BUSY`; call `run_omr_for`; assert row is `failed`.
- **Sidecar returns `503 AUDIVERIS_MISSING`** → row goes to `failed` with `error='audiveris unavailable'`.
- **Sidecar returns `422`** → row goes to `failed` with the sanitized sidecar error message.
- **Worker panics inside `run_omr_for`** → row stays `running` until reaper. Test strategy: rather than injecting a panic (hard to do safely in async Rust), simulate the stuck-running condition directly: seed a row with `omr_state='running'` and `omr_started_at` past the reaper threshold; call `pub(crate) reap_stuck`; assert the row becomes `failed`. This covers the outcome without requiring panic injection.
- **Server restart mid-job**: in test: seed a `running` row → construct a fresh `AppState` (same DB, new process context) → spawn worker → wait for either `done` or `failed` (reaper fires if `omr_started_at` is stale). Assert the row reached a terminal state.
- **Error sanitization**: assert `finalize` with a 2000-char error truncates to 500 chars and strips non-printable bytes.

### Regression guards (one per prior-round finding)

| Guard | File | What it pins |
|-------|------|-------------|
| `enqueue_idempotent_when_queued` | `server/tests/http_library.rs` | Re-POST on `queued`/`running` doesn't double-claim |
| `enqueue_done_returns_409` | `server/tests/http_library.rs` | POST on `done` returns 409 without mutating the row |
| `enqueue_scoped_to_teacher` | `server/tests/http_library.rs` | Another teacher's POST on a foreign asset returns 404 |
| `claim_skip_locked_no_duplicates` | `server/tests/omr_worker.rs` | Concurrent `claim_one` gives distinct ids |
| `reaper_timeout_boundary` | `server/tests/omr_worker.rs` | Exactly at threshold → reaped; one second under → not reaped |
| `omr_error_sanitized` | `server/tests/omr_worker.rs` | Raw sidecar stderr is truncated and stripped |
| `omr_busy_propagates_to_failed` | `server/tests/omr_worker.rs` | Worker hitting OMR_BUSY ends in `failed` with `omr_error='sidecar busy — please retry'`; not stuck `running` |
| `localstorage_cleared_on_init` | `web/assets/tests/library.test.js` | Stale `sb-omr:*` keys removed on page init |
| `renderomrtslot_not_started` | `web/assets/tests/library.test.js` | `renderOmrSlot({omr_state:'not_started'})` → enabled "Run OMR" |
| `renderomrtslot_queued` | `web/assets/tests/library.test.js` | `queued` → disabled button with position |
| `renderomrtslot_running` | `web/assets/tests/library.test.js` | `running` → disabled button + spinner |
| `renderomrtslot_done` | `web/assets/tests/library.test.js` | `done` → "View Score" button |
| `renderomrtslot_failed` | `web/assets/tests/library.test.js` | `failed` → red badge + enabled "Retry" |
| `list_polling_stops_when_terminal` | `web/assets/tests/library.test.js` | `stopListPolling` called when all assets are `done`/`failed` |
| `asset_detail_includes_omr_fields` | `server/tests/http_library.rs` | GET asset detail returns `omr_state`, `omr_error`, `queue_position` |
| `delete_queued_asset_renumbers` | `server/tests/http_library.rs` | Deleting a `queued` asset renumbers remaining rows (position 2→1) |
| `healthz_worker_alive` | `server/tests/health.rs` | GET /healthz returns `omr_worker: ok` when worker is running |
| `healthz_worker_dead` | `server/tests/health.rs` | GET /healthz returns `omr_worker: dead` + 503 when handle is finished |
| `migration_backfill_done_rows` | `server/tests/http_library.rs` | Assets with `musicxml_blob_key` get `omr_state='done'` post-migration; View Score still works |
| `omr_worker_completes_job_to_done` | `server/tests/omr_worker.rs` | Seeds a `queued` row, mocks a 200 sidecar `/omr` response with valid MusicXML, calls `tick_once`, asserts `omr_state='done'` and `musicxml_blob_key IS NOT NULL` |
| `omr_audiveris_missing_propagates_to_failed` | `server/tests/omr_worker.rs` | Mock sidecar returns `503 AUDIVERIS_MISSING`; `tick_once` produces `omr_state='failed'` with `omr_error='audiveris unavailable'` |
| `enqueue_without_pdf_returns_4xx` | `server/tests/http_library.rs` | POST /parts on an asset with no `pdf_blob_key` returns 422; the row stays `not_started` |
| `enqueue_failed_returns_202_and_requeues` | `server/tests/http_library.rs` | POST /parts on `failed` row returns 202 and row flips to `queued` (Retry path) |
| `queue_position_null_for_non_queued` | `server/tests/http_library.rs` | GET asset detail returns null `queue_position` for `not_started`, `running`, `done`, and `failed` states |
| `sidecar_422_propagates_to_failed` | `server/tests/omr_worker.rs` | Mock sidecar returns 422 with error body; `tick_once` produces `failed` with sanitized error message |
| `worker_resumes_after_simulated_restart` | `server/tests/omr_worker.rs` | Seed a `running` row; construct fresh AppState (same DB); spawn worker; assert row reaches terminal state |
| `list_polling_starts_when_nonterminal` | `web/assets/tests/library.test.js` | `startListPolling` is called when asset list contains a `queued` or `running` asset on load |
| `healthz_no_worker_handle_field_absent` | `server/tests/health.rs` | GET /healthz with OnceLock never set omits `omr_worker` from the JSON body |

### Fixture reuse plan

- Reuse `spawn_app()` and `app.signup_teacher()` from `server/tests/common/mod.rs`.
- New `TestOpts` fields: `omr_poll_interval_ms: Option<u64>` (default 5 in tests that need the worker to tick fast) and `omr_running_timeout_ms: Option<u64>` (default 200 in reaper tests — milliseconds throughout, matching `omr_poll_interval_ms`). Both override the corresponding `Config` fields before the app is built.
- New helper `app.seed_omr_state(asset_id, state, queued_at_offset)` in `common/mod.rs` for state-seeding without going through HTTP.
- New helper `app.run_one_worker_tick()` calls `omr_worker::tick_once(&app.state)` once — avoids timing-dependent worker-loop tests. Requires `tick_once` to be `pub` (with `#[doc(hidden)]`); `pub(crate)` is not visible from `server/tests/` which is a separate crate.
- JS tests reuse existing `makeEl()` stub harness; localStorage stub via `globalThis.localStorage`.

### Test runtime budget

- New Rust integration tests: < 30 s total. Slowest is the restart simulation at ~1 s (100 ms reaper timeout + spawn overhead).
- New JS tests: < 5 ms.
- Full Rust suite target: stays under 5 min CI budget.
- **Flaky policy.** Worker tests use `TestOpts.omr_poll_interval_ms = 5` (not wall-clock sleeps). `tokio::time::pause()` + `advance()` used where applicable. Any new test must pass 10 consecutive local runs before merge.

---

## Risks and mitigations

| Risk | Likelihood | Mitigation |
|---|---|---|
| Worker task crashes silently | Medium | `JoinHandle` stored in `AppState`; `/healthz` returns 503 if `is_finished()`. Oncall alert on 503 healthz. |
| Reaper timeout too aggressive for large scores | Low | Threshold is env-configurable (`SB_OMR_RUNNING_TIMEOUT_MS`). Default 1800 s is 2× Audiveris subprocess timeout. Error message visible in UI and logs. |
| Migration is irreversible | Medium | Rollback step documented in PR body. Verify in staging before prod merge. Run `SELECT COUNT(*) WHERE omr_state = 'running'` snapshot before deploy. |
| In-flight OMR jobs lost at deploy time | Medium | Accept one-time UX hit: existing `running` rows get reaped within timeout and surface as Retry buttons. Note in `knowledge/runbook/deploy.md`. **Deploy order**: run migration before starting new server replicas so old-server completions writing `musicxml_blob_key` do not race the backfill UPDATE. Ideal: quiesce OMR traffic (drain sidecar queue) before migrating. |
| `rerun_omr_from_pdf` bypasses the worker | Low | Scoped to variant score rendering; does not compete with Audiveris concurrency (it calls sidecar only for MusicXML, not the full OMR pipeline). Document as known deviation in `knowledge/architecture/accompaniment.md`. |
| `queue_position` query is per-request | Low | Partial index bounds this to O(log queued + n_returned). Re-evaluate if depth exceeds 100. |

---

## Exit criteria → deliverable mapping

| Exit criterion | Deliverable |
|---|---|
| Server restart mid-OMR doesn't lose the row's state | Schema migration + worker resumes from DB |
| Two teachers hitting Run OMR within a minute see `Queued #1` / `Queued #2` | `queue_position` computed in asset detail + client UI |
| `running` rows older than `SB_OMR_RUNNING_TIMEOUT_MS` surface as `failed` | Reaper |
| Failed OMR can be retried with one click | POST /parts idempotent on `failed`; Retry button |
| Existing assets with `musicxml_blob_key` still show `View Score` | Migration backfill |
| `/healthz` reports worker liveness | JoinHandle health probe |
| Sidecar OMR concurrency cap from Sprint 27 still enforced | Untouched; worker calls same sidecar route |

---

## Out of scope

- "Re-run OMR" on a `done` row (teacher re-uploads PDF instead).
- Cancellation of `running` jobs.
- Push-based updates (SSE/WebSocket) — 3 s poll adequate at current scale.
- Batch enqueue.
- Moving `rerun_omr_from_pdf` / `get_cached_musicxml_or_rerun_omr` into the queue (variant score rendering path; separate sprint if needed).

---

## Pre-flight checklist before kicking off implementation

- [x] `python3 scripts/index-codebase.py --incremental`
- [ ] Confirm `0017_omr_state.sql` is the correct next migration number (re-verify: `0016_student_magic_links.sql` is Sprint 32a)
- [ ] Confirm there are no pre-existing `running` rows in prod (`SELECT COUNT(*) FROM accompaniments WHERE omr_state_col…` — pre-migration: `SELECT COUNT(*) FROM accompaniments WHERE musicxml_blob_key IS NULL`)
- [ ] Council plan review approved
- [ ] Implement
- [ ] `./scripts/council-review.py code 33 "DB-backed OMR job queue"`
- [ ] On APPROVED: `./scripts/archive-plan.sh 33 "DB-backed OMR job queue"`
