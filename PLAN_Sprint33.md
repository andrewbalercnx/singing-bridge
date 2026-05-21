# PLAN — Sprint 33: DB-backed OMR job queue

## Deliverables

- Replace the in-memory `omr_jobs: DashMap<Uuid, OmrJob>` (lost on restart) with persistent `accompaniments.omr_state` columns; the asset row itself owns the lifecycle.
- Add a single server-process worker task that drains queued OMR jobs one at a time using `SELECT … FOR UPDATE SKIP LOCKED` (multi-replica safe; no separate coordinator).
- Add a reaper that marks `running` rows whose `omr_started_at` exceeds `OMR_RUNNING_TIMEOUT_SECS` (default 30 min) as `failed` with a `timeout` error.
- Replace `POST .../parts` returning a UUID + poll URL with an enqueue → row-state mutation; the response is `202 Accepted` carrying the asset id and the new `omr_state`.
- The library detail endpoint (`GET .../assets/:id`) gains `omr_state`, `omr_error`, and a computed `queue_position` for `queued` rows.
- Client library page renders the asset row's right-side region from `omr_state`: `Run OMR` / `Queued (#n)` / `Running…` / `View Score` / `Failed — Retry`. Polling is driven by the visible list state, not by `localStorage` UUIDs.
- Migration backfills existing rows: `musicxml_blob_key IS NOT NULL` → `'done'`, else `'not_started'`. Existing `sb-omr:*` localStorage entries are cleared by the client on first load post-deploy.
- The sidecar `SIDECAR_OMR_CONCURRENCY` semaphore from Sprint 27 stays in place as a last-line guardrail.

---

## Problem Statement

The current OMR flow has four practical problems:

1. **In-memory job state is lost on restart.** `state.omr_jobs` is a `DashMap` populated by `post_parts` (`server/src/http/library.rs:749`) and read by `get_parts_status` (`:795`). A sidecar deploy or server restart while a teacher's OMR is running leaves the row in limbo — the asset never gains a `musicxml_blob_key`, but the client's poll loop sees a 404 (job evicted) and shows a misleading error.
2. **No reaper for stuck jobs.** If the sidecar OOM-kills or the request handler panics between the `omr_jobs.insert(Running)` and the `omr_jobs.get_mut(...).state = Done/Failed` write, the entry stays `Running` forever. Today this leaks until process restart; tomorrow it'll silently shadow new attempts.
3. **No queue-position UX.** With the Sprint 27 sidecar semaphore at `SIDECAR_OMR_CONCURRENCY=1`, a burst of teachers hitting "Run OMR" together each get a transient `503/OMR_BUSY` banner asking them to wait — but there's no honest indicator of how long ("are you 2nd in line, or 12th?"). The semaphore is a safety net, not a workflow.
4. **Multi-replica races.** The server is intended to run as multiple Container App replicas. Two replicas concurrently servicing two teachers can each spawn an `omr_job` that races the sidecar's own semaphore — the user-facing 503 banner shows up in production even when the host has spare CPU/RAM.

A DB-backed status column + worker loop fixes all four with little additional state: `omr_state` on the asset becomes the source of truth, the worker is the only thing that calls the sidecar, and the asset table itself is the queue.

---

## User Outcome

**1. Who benefits and what job are they doing?**
A voice teacher preparing tonight's lesson uploads a multi-page PDF score and runs OMR so that they can pick voices, generate a backing track, and tag bar timings. The job sometimes takes 5–10 minutes on a complex score; today they have to leave the tab open. With the queue, they upload → click Run OMR → close the tab → come back later and the row reads `Done` with the View Score button available.

**2. What does success look like from the user's perspective?**
- A teacher who clicks **Run OMR** sees the row's status flip to `Queued (#1)` or `Running…` immediately and can navigate away. On return (or on poll tick) the row reads `View Score` (success) or `Failed — Retry` (with a one-line reason).
- Two teachers hitting Run OMR within the same minute see `Queued (#1)` and `Queued (#2)`; the second flips to `Running…` when the first finishes, without either having to click again.
- A server restart mid-OMR doesn't lose the work. The asset row reads `Running…`; the new worker picks it back up (or, if `omr_started_at` is stale, the reaper marks it `failed` and the teacher can hit Retry).

**3. Why is this sprint the right next step for the product?**
OMR is the gating step for every backing-track feature shipped in Sprints 22–25. Today its UX punishes the teacher (must keep tab open, must understand transient 503s, must guess whether to retry after a restart). Without this work, every later feature that depends on OMR (re-OMR after PDF replacement, batch upload, scheduled background OMR) re-implements the same pieces ad hoc.

---

## Current State (from code reads)

### Server: in-memory job map
- `server/src/state.rs:172-183` — `OmrJobState::{Running, Done(parts), Failed(msg)}` and `OmrJob { teacher_id, asset_id, state, created_at: Instant }`.
- `server/src/state.rs:260` — `pub omr_jobs: DashMap<uuid::Uuid, OmrJob>` on `AppState`. Never persisted.
- `server/src/http/library.rs:737-775` — `post_parts` validates auth + ownership + PDF presence, inserts an `OmrJob::Running` keyed by a freshly minted UUID, spawns `tokio::spawn(run_omr_job(...))`, returns `202` + `poll_url`.
- `server/src/http/library.rs:779-823` — `get_parts_status` looks up the UUID, returns `202` if still `Running`, `200 + parts` if `Done` (and removes the entry), `422` if `Failed`.
- `server/src/http/library.rs:825-915` — `run_omr_job` fetches the PDF blob, calls `state.sidecar.omr(pdf)`, stores `musicxml_blob_key` + `bar_coords_json` on the asset, returns `parts`. Errors bubble up as `AppError`.

### Server: schema
- `server/migrations/*` — `accompaniments` has `musicxml_blob_key`, `bar_coords_json`, `bar_timings_json`, `page_blob_keys_json`, all nullable. There is no explicit OMR state column; `musicxml_blob_key IS NOT NULL` is the de-facto "done" indicator.

### Client: localStorage-driven poll
- `web/assets/library.js:86-104` — `_omrKey(assetId) = 'sb-omr:' + assetId`. The job UUID returned by `/parts` is written to localStorage so a reload can resume the poll.
- `web/assets/library.js:120-161` — `OMR running…` badge inside the asset row, refreshed on a setInterval poll against `/parts/:job_id`.
- The client treats a 404 from `/parts/:job_id` (server restart evicted the in-memory entry) as a hard failure and surfaces "OMR failed — expand to retry."

### Sidecar
- `sidecar/app.py` (post-Sprint-27): `/omr` and `/bar-coords` guarded by `require_omr_slot` against a `BoundedSemaphore(OMR_CONCURRENCY)`; returns `503 OMR_BUSY` when saturated. Otherwise unchanged.

### Existing 202 + poll surface area
The protocol shape is already what the new design needs (POST returns 202, client polls). The change is internal: replace the in-memory UUID map with DB state, and move the work out of the request handler into a worker loop.

---

## Proposed Solution

### State machine

```
            ┌──────────────────┐
            │   not_started    │  ← asset uploaded; no OMR ever run
            └────────┬─────────┘
            POST    ↓ (parts) — also valid from `failed`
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

The only path back into the work pool is `failed → queued` on an explicit Retry POST. `done → queued` requires a separate "Re-run OMR" affordance (out of scope this sprint; current behaviour is to upload a fresh PDF).

### Worker model

One `tokio::spawn` task per server replica, started in `main.rs` after `AppState::new()`:

```rust
loop {
    let claim = sqlx::query_as::<_, (i64,)>(
        "UPDATE accompaniments
            SET omr_state = 'running',
                omr_started_at = NOW()
          WHERE id = (
            SELECT id FROM accompaniments
             WHERE omr_state = 'queued'
             ORDER BY omr_queued_at ASC, id ASC
             FOR UPDATE SKIP LOCKED
             LIMIT 1)
        RETURNING id"
    ).fetch_optional(&state.db).await?;

    match claim {
        Some((asset_id,)) => {
            let res = run_omr_for(&state, asset_id).await;
            mark_terminal(&state, asset_id, res).await?;
        }
        None => {
            reap_stuck(&state).await?;
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
}
```

`FOR UPDATE SKIP LOCKED` is the entire reason this is multi-replica safe. The `UPDATE … WHERE id = (SELECT … FOR UPDATE SKIP LOCKED LIMIT 1) RETURNING id` pattern atomically claims one row.

`POLL_INTERVAL` defaults to 2 s; configurable via `SB_OMR_POLL_INTERVAL_MS`. Tests override to 5 ms.

### Reaper

Same task, fired only when the queue is empty (so it doesn't compete with claim throughput):

```sql
UPDATE accompaniments
   SET omr_state = 'failed',
       omr_finished_at = NOW(),
       omr_error = 'timeout: exceeded OMR_RUNNING_TIMEOUT_SECS'
 WHERE omr_state = 'running'
   AND omr_started_at < NOW() - INTERVAL '$1 seconds'
```

Threshold: `OMR_RUNNING_TIMEOUT_SECS`, default 1800 (30 min). Reasoning: Audiveris subprocess timeout from `886d8ac` is 480 s; budget another 480 s for the second Audiveris pass (`extract_measure_coords` runs Audiveris a second time inside `run_omr_job` for some flows); buffer to 30 min so a legitimately-slow large PDF on contested hardware does not get reaped.

### Endpoints

| Route | Before | After |
|---|---|---|
| `POST /teach/:slug/library/assets/:id/parts` | Insert in-memory job, spawn, return `{job_id, poll_url}` | `UPDATE … SET omr_state = 'queued', omr_queued_at = NOW(), omr_error = NULL WHERE id = $1 AND omr_state IN ('not_started','failed')`. Returns 202 + `{omr_state, queue_position}`. Idempotent when `omr_state` is already `queued` or `running` (returns the current state with 200). Returns 409 when state is `done` (Retry not allowed; teacher must re-upload). |
| `GET /teach/:slug/library/assets/:id/parts/:job_id` | Look up UUID | **Removed.** The client polls the asset detail. |
| `GET /teach/:slug/library/assets/:id` | Existing fields + `bar_coords` | Add `omr_state`, `omr_error`, `omr_queued_at`, `omr_started_at`, `omr_finished_at`, and computed `queue_position` (NULL unless `omr_state = 'queued'`). |

`queue_position` is computed in SQL:
```sql
(SELECT COUNT(*) FROM accompaniments AS q
  WHERE q.omr_state = 'queued'
    AND (q.omr_queued_at, q.id) <= (a.omr_queued_at, a.id))
```

### Client

`renderSummary()` in `library.js` reads `asset.omr_state` and renders one of:

| `omr_state` | UI |
|---|---|
| `not_started` | Existing "Run OMR" button |
| `queued` | Disabled button reading `Queued (#n of m)`; clicking is a no-op |
| `running` | Disabled button reading `Running…` + spinner |
| `done` | Existing "View Score" button + bar count etc. |
| `failed` | Red badge with `omr_error`; "Retry" button posts to the same `/parts` route |

A single global poll loop (replacing the per-job loop) refreshes the asset list every 3 s while any visible asset is in `queued` or `running`. Stops when all assets are terminal.

The localStorage `sb-omr:*` keys are cleared on page init since job UUIDs no longer exist server-side; the row state is fetched from the asset detail on render.

---

## Component-by-component design

### A. Schema migration (`server/migrations/0011_omr_state.sql`)

```sql
ALTER TABLE accompaniments
  ADD COLUMN omr_state TEXT NOT NULL DEFAULT 'not_started'
    CHECK (omr_state IN ('not_started','queued','running','done','failed')),
  ADD COLUMN omr_queued_at   TIMESTAMPTZ,
  ADD COLUMN omr_started_at  TIMESTAMPTZ,
  ADD COLUMN omr_finished_at TIMESTAMPTZ,
  ADD COLUMN omr_error       TEXT;

UPDATE accompaniments
   SET omr_state = 'done',
       omr_finished_at = COALESCE(omr_finished_at, NOW())
 WHERE musicxml_blob_key IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_accompaniments_omr_queue
  ON accompaniments (omr_queued_at, id)
  WHERE omr_state = 'queued';
```

The partial index keeps the worker's claim query O(log queued) instead of O(N total assets).

### B. `server/src/state.rs`

- Delete `OmrJobState`, `OmrJob`, `omr_jobs: DashMap<...>`.
- Add `pub omr_poll_interval: Duration` and `pub omr_running_timeout: Duration` derived from env vars in `Config`.

### C. `server/src/omr_worker.rs` (new file)

- `pub async fn run_omr_worker(state: Arc<AppState>) -> !` — the loop above.
- `async fn claim_one(state: &AppState) -> Result<Option<i64>>`.
- `async fn finalize(state: &AppState, asset_id: i64, outcome: Outcome) -> Result<()>` where `Outcome = Done { musicxml_key, page_keys, bar_coords, ... } | Failed { error }`.
- `async fn reap_stuck(state: &AppState) -> Result<u64>` returning the number of rows reaped (logged at info).

The worker is spawned once in `main.rs` after the HTTP server starts.

### D. `server/src/http/library.rs`

- Rewrite `post_parts` to update `omr_state` and return the new shape.
- Delete `get_parts_status` (route removed from `mod.rs`).
- Move `run_omr_job` body into `omr_worker::run_omr_for(asset_id)`; the worker, not the request handler, owns the sidecar call.
- Update `get_asset_detail` to include the new fields.

### E. `server/src/http/mod.rs`

- Remove the route `/teach/:slug/library/assets/:id/parts/:job_id`.
- (No new routes; Retry uses the existing `POST /parts`.)

### F. `web/assets/library.js`

- Delete `_omrKey`, `setOmrJob`, `clearOmrJob`, the per-row OMR poll setInterval, and the `sb-omr:*` localStorage scanning at init.
- Add `renderOmrSlot(asset)` returning the right-side region's DOM nodes per the state table above.
- Add `startListPolling()` / `stopListPolling()` controlling a single 3 s setInterval over `loadAssets()`. Stops when no visible asset has `omr_state ∈ {queued, running}`.
- "Retry" button posts to the same `/parts` route the "Run OMR" button uses; rely on idempotency.

### G. `web/library.html`

No changes to structure; the asset rows are JS-rendered.

### H. CHANGES.md + SPRINTS.md

- Add Sprint 33 to `SPRINTS.md`.
- Add an entry to `CHANGES.md` on completion.

---

## Test Strategy (MANDATORY)

### Property / invariant coverage

1. **State machine is a DAG.** Property test (rust-side): random sequences of `enqueue`, `claim`, `mark_done`, `mark_failed`, `retry` calls; for every reachable `(prev, action) → next`, assert the transition is in the allowed set. The set is hand-coded.
2. **Single-claim invariant.** Test: insert N=10 `queued` rows; spawn K=4 concurrent `claim_one` tasks against the same DB; assert each task gets a distinct `asset_id` and no row is claimed twice. (`FOR UPDATE SKIP LOCKED` guarantee.)
3. **Idempotent enqueue.** Test: `POST /parts` on a `not_started` row returns 202 with `omr_state='queued'`; same POST again returns 200 with the unchanged `queued` state; a third POST while `running` returns 200 with `running`.
4. **queue_position monotonicity.** Test: insert 3 `queued` rows at known `omr_queued_at` offsets; `GET .../assets/:id` for each returns positions 1, 2, 3 in order.
5. **Reaper threshold is exact.** Test: insert a row with `omr_state='running'` and `omr_started_at = NOW() - (timeout + 1s)`; call `reap_stuck`; assert state is now `failed` with `omr_error` matching `/timeout/i`. Insert another with `omr_started_at = NOW() - (timeout - 1s)`; assert it's still `running` after `reap_stuck`.

### Failure-path coverage

- Sidecar returns `503 OMR_BUSY` → worker leaves the row `running` momentarily, then restores it to `queued` on retry-after-backoff (single-attempt design preferred: mark as `failed` with `error='sidecar busy'` and let the client Retry; revisit if production shows this is too aggressive).
- Sidecar returns `503 AUDIVERIS_MISSING` → row goes to `failed` with `error='audiveris unavailable'`; not retried automatically.
- Sidecar returns `422 OMR_FAILED` → row goes to `failed` with the sidecar's error message.
- Worker panics inside `run_omr_for` → row stays `running` until reaper. Test: inject a panic in a test-only path; assert reaper picks up the row within `timeout`.
- Server restart mid-job: simulate by `DROP CONNECTION` then re-spawning the worker; assert the row's `omr_state` is observable across the restart and the new worker either resumes (if `queued`) or waits for the reaper (if `running`).

### Regression guards (one per prior-round finding)

| Guard | File | What it pins |
|-------|------|-------------|
| `enqueue_idempotent_when_queued` | `server/tests/http_library.rs` | Re-POSTing /parts in `queued`/`running` doesn't double-claim |
| `claim_skip_locked_two_workers` | `server/tests/omr_worker.rs` (new) | Concurrent claim doesn't duplicate |
| `reaper_timeout_boundary` | `server/tests/omr_worker.rs` (new) | Threshold inclusive at exactly `timeout`, exclusive at `timeout - 1s` |
| `localstorage_cleared_on_init` | `web/assets/tests/library.test.js` | After deploy, stale `sb-omr:*` keys are removed |
| `existing_done_rows_unaffected` | migration test in `server/tests/regression.rs` | Pre-migration rows with `musicxml_blob_key` get `omr_state='done'`; the asset detail still returns `bar_coords` etc. |
| `delete_asset_clears_queue_position` | `server/tests/http_library.rs` | Deleting an asset that was `queued` doesn't strand queue_position for the next row |
| `sidecar_omr_busy_propagates_to_failed` | `server/tests/omr_worker.rs` (new) | Worker hitting OMR_BUSY ends in `failed`, not stuck `running` |

### Fixture reuse plan

- Reuse `spawn_app()` and `app.signup_teacher()` from `server/tests/common/mod.rs`.
- New helper `app.seed_queued_omr(asset_id, queued_at_offset)` in `common/mod.rs` for queue-ordering tests.
- New helper `app.run_one_worker_tick()` for worker tests that drives `omr_worker` once without the loop.
- Override `omr_poll_interval` to 5 ms and `omr_running_timeout` to 100 ms in `TestOpts` so reaper tests are sub-second.
- JS tests reuse the existing `makeEl()` stub harness; the localStorage clear test stubs `globalThis.localStorage`.

### Test runtime budget

- New Rust integration tests: budget < 30 s total. The longest is `reaper_timeout_boundary` at ~250 ms (timeout 100 ms + buffer).
- New JS test for localStorage clear: < 5 ms.
- Full Rust suite target: stays under 5 min CI budget.
- **Flaky policy.** All new tests are deterministic. Worker-loop tests use `tokio::time::pause()` + `advance()` instead of wall-clock sleeps. Any new test must pass 10 consecutive local runs before merge; CI re-run policy unchanged.

---

## Risks and mitigations

| Risk | Likelihood | Mitigation |
|---|---|---|
| `FOR UPDATE SKIP LOCKED` not supported on Postgres < 9.5 | Very Low | Project is on PG 16; CI runs PG 16. Document in plan. |
| Worker task crashes silently, no jobs progress, no alert | Medium | Wrap the worker `loop` body in `panic::catch_unwind` (won't help on async panics) — better: use `tokio::spawn` then `tokio::task::JoinHandle` checked in `/healthz`; if dead, mark service `degraded`. Adds an exit criterion: `/healthz` reports `omr_worker: ok`. |
| Reaper timeout of 30 min too aggressive for very large scores | Low | Threshold is env-configurable (`OMR_RUNNING_TIMEOUT_SECS`). Default chosen as 2× the Audiveris subprocess timeout (480 s × 2 = 960 s) + buffer. Surface the timeout in the `failed` error message so we see it in logs. |
| Migration is irreversible | Medium | Migration adds columns with safe defaults; rollback path is `ALTER TABLE … DROP COLUMN omr_*`. Document the rollback step in the PR body. Verify in staging before prod merge. |
| The teacher's existing in-flight OMR at deploy time gets lost | Medium | Deploy notice: orphan `running` rows from before deploy get reaped within `OMR_RUNNING_TIMEOUT_SECS` and surface as Retry buttons. Accept the one-time UX hit. |
| Race between Retry POST and worker claim of the same row | Low | Retry uses `UPDATE … WHERE omr_state = 'failed'`; worker claim uses `WHERE omr_state = 'queued'`. Both are atomic. The Retry can't fire on a row the worker is already claiming because the worker would have flipped it to `running` first. |
| `queue_position` query is per-request and O(queued) | Low | Partial index `idx_accompaniments_omr_queue` makes this O(log queued + n_returned). Production queue depth is expected ≤ 10. Re-evaluate if depth exceeds 100. |

---

## Exit criteria → deliverable mapping

| Exit criterion | Deliverable |
|---|---|
| Server restart mid-OMR doesn't lose the row's state | Schema migration + worker resumes from DB |
| Two teachers hitting Run OMR within a minute see correct `Queued #1` / `Queued #2` | `queue_position` computed in asset detail + client UI |
| `running` rows older than `OMR_RUNNING_TIMEOUT_SECS` are surfaced as `failed` automatically | Reaper |
| Failed OMR can be retried with one click | POST /parts idempotent on `failed`; Retry button |
| Existing assets with `musicxml_blob_key` still show as `done` and View Score works | Migration backfill |
| `/healthz` reports the worker is alive | Worker JoinHandle health probe |
| Sidecar OMR concurrency cap from Sprint 27 still enforced | Untouched; worker calls the same sidecar route |

---

## Out of scope

- "Re-run OMR" on a `done` row (today: upload a fresh PDF). Add later if teachers ask.
- Cancellation of `running` jobs (Audiveris subprocess can't be safely interrupted; reaper handles the cleanup path).
- Multi-tenant priority queue (FIFO across all teachers is enough at current scale).
- Push-based updates (SSE / WebSocket) — the 3 s poll on the library page is adequate while max active OMRs ≤ 10.
- Batch enqueue (one click → run OMR on N assets) — easy follow-on once the queue exists.

---

## Pre-flight checklist before kicking off implementation

- [ ] `python3 scripts/index-codebase.py --incremental`
- [ ] Confirm Postgres 16 in dev + CI + prod (PR notes)
- [ ] Confirm there are no pre-existing `running` rows in prod that the migration would orphan (run a `SELECT COUNT(*) ...` snapshot first)
- [ ] Council plan review: `./scripts/council-review.py plan 33 "DB-backed OMR job queue"`
- [ ] Iterate on findings to APPROVED
- [ ] Implement
- [ ] `./scripts/council-review.py code 33 "DB-backed OMR job queue"`
- [ ] On APPROVED: `./scripts/archive-plan.sh 33 "DB-backed OMR job queue"`
