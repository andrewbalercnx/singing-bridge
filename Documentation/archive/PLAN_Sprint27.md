# PLAN — Sprint 27: Security + Critical Debt Triage

## Deliverables

- Bulk-sweep Sprints 4, 8, 9 findings trackers: mark all 169 OPEN findings ADDRESSED or WONTFIX with resolution notes
- Fix upload resource bounds: wire `SB_UPLOAD_MAX_BYTES` env var; replace `DefaultBodyLimit::disable()` with `DefaultBodyLimit::max(upload_max)` on library asset upload route; make sidecar cap env-configurable via `SIDECAR_MAX_UPLOAD_BYTES`
- Audit `AccompanimentPlay` ownership: confirm `fetch_and_validate_variant` scopes to `teacher_id`; confirm `test_9` regression guard passes
- Restore `production` environment gate in CI deploy job: add `environment: production` to `.github/workflows/ci.yml` deploy job
- Fix ADR-0002 PostgreSQL onboarding: add schema grant steps for `sb_app` role; add password-generation reference; fix `sslmode=require` → `sslmode=verify-full` in psql example
- Document or fix accepted-risk items: fix Sprint 16 #55 (`allowSharedKeyAccess: false`); fix Sprint 16 #58 (sidecar `securityContext`)

---

## Problem Statement

Sprint 27 closes three live security gaps and pays down findings-tracker debt accumulated across Sprints 4, 8, and 9.

**Live gaps:**
1. `POST /teach/:slug/library/assets` uses `DefaultBodyLimit::disable()` and relies on an application-level Content-Length check + stream `.take()`, but the framework-level limit is absent. A chunked upload without `Content-Length` would be read until `.take()` kicks in, with no early rejection.
2. The GitHub Actions deploy job has no `environment: production` gate. Any push to `main` that passes CI deploys to production without a human approval step (Sprint 13 #68).
3. ADR-0002 PostgreSQL onboarding is incomplete: it omits required schema grants for `sb_app` and has no password-generation standard reference (Sprint 18 #52, #53).

**Debt:**
- Sprints 4, 8, 9 findings trackers (73 + 54 + 42 = 169 findings) are all `OPEN` and have never been triaged. These are plan-review findings from rounds before the implementation landed. The code evolved, but the tracker was never swept.
- Sprint 16 #55 (backup storage shared-key auth) and #58 (sidecar `securityContext`) remain unresolved with no documented owner decision.

---

## User Outcome

**1. Who benefits and what job are they doing?**
Teachers rely on the library upload pipeline being secure: their assets must not be accessible to other teachers and uploads must not exhaust server resources. The ops team needs the production deployment gate so that no push auto-deploys without a sign-off. Developers (including new hires) need accurate documentation to provision PostgreSQL locally.

**2. What does success look like from the user's perspective?**
- A teacher attempting to play another teacher's variant receives `entry_not_found` — verified by an existing integration test (`test_9`).
- An oversized upload (e.g., 60 MB WAV) to `POST /teach/:slug/library/assets` is rejected with `413 Payload Too Large` before the body is fully read.
- A push to `main` that passes CI pauses at a GitHub "Approve" gate before any deployment occurs.
- A developer following ADR-0002 can provision a local PostgreSQL DB for singing-bridge without hitting a missing-schema error.

**3. Why is this sprint the right next step for the product?**
The framework-level upload limit gap and the missing production gate are live exposures on the deployed server. The 169 ghost findings make every code review round noisier; sweeping them now lets future council work focus on real issues rather than plan-era notes.

---

## Current State (from codegraph + code reads)

### Upload resource bounds
`server/src/http/mod.rs:61` — `DefaultBodyLimit::disable()` on POST `/teach/:slug/library/assets`.

`server/src/http/library.rs:374–385` — manual `Content-Length` check using `state.config.accomp_upload_max_bytes`; if the client omits `Content-Length`, the check is skipped. The stream is subsequently limited via `AsyncReadExt::take(max_bytes - 12)` inside `store_asset_blob`, so the body is not read beyond the cap — but the connection is not rejected early with 413.

`server/src/config.rs:291` — `accomp_upload_max_bytes` is hardcoded `50 * 1024 * 1024`; no env var wires it. Config field exists but is not configurable at deploy time.

`sidecar/app.py:55–66` — `MAX_UPLOAD_BYTES = 50 MB`; `app.config["MAX_CONTENT_LENGTH"] = MAX_UPLOAD_BYTES` enforces this globally. Per-endpoint `_require_file` also checks. Already configurable via replacement constant; sidecar does not expose an env var override. Sidecar enforcement is present but not environment-variable-driven.

### AccompanimentPlay ownership
`server/src/ws/accompaniment.rs:319–340` — `fetch_and_validate_variant` JOINs `assets` and `variants` with `AND a.teacher_id = $3`. Scope is correct.

`server/tests/ws_accompaniment.rs:377–407` — `test_9_play_other_teachers_variant_returns_not_found` covers cross-teacher rejection. Integration test already exists and passes.

### CI deploy gate
`.github/workflows/ci.yml:167` — deploy job has no `environment:` key. Deploy runs immediately after `test` and `build` pass on any push to `main`.

### ADR-0002 PostgreSQL
`knowledge/decisions/0002-shared-postgres-platform.md:42–68` — the "Adding a new project" procedure creates roles and grants `CONNECT`, but omits:
- `GRANT USAGE ON SCHEMA public TO <project>app;` — without this, `sbapp` cannot see any tables even after `ALTER DEFAULT PRIVILEGES`.
- Password generation standard: the ADR references "strong-password-A/B" without pointing to a canonical generation command.

### Sprint 16 accepted-risk items
`Documentation/findings-archive/FINDINGS_Sprint16.md`:
- **#55 (Medium / security):** Backup storage account allows shared-key auth. Current state: unchanged — `allowSharedKeyAccess: true` by default in the Bicep definition.
- **#58 (Low / security):** Sidecar container has no `securityContext` declaration. Current state: `infra/bicep/container-apps.bicep` has no `securityContext` for the sidecar container.

### Sprint 4, 8, 9 ghost trackers
All 169 findings are `OPEN`. All were raised during plan/code reviews before implementation. The sprints were completed and archived. The findings cover plan-era issues (contract inconsistencies, test-strategy gaps, spec ambiguities) that were either resolved during implementation or superseded by the delivered code.

---

## Proposed Solution

### A — Wire `SB_UPLOAD_MAX_BYTES` and add `DefaultBodyLimit::max`

1. In `server/src/config.rs`, introduce `const DEFAULT_ACCOMP_UPLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024;`. Parse `accomp_upload_max_bytes` from `SB_UPLOAD_MAX_BYTES` using this constant as the default in `parse_env()`. Update `dev_default()` to reference the constant. Add range validation in `validate_prod_config()`: reject values of `0` (breaks all uploads) and values exceeding `200 * 1024 * 1024` (200 MB; prevents inadvertent `disable()` equivalent).
2. In `server/src/http/mod.rs:61`, replace `DefaultBodyLimit::disable()` with `DefaultBodyLimit::max(state.config.accomp_upload_max_bytes as usize)`. The `router()` function already receives `state: Arc<AppState>` so the value is available.
3. In `sidecar/app.py`, read `SIDECAR_MAX_UPLOAD_BYTES` from `os.environ` (default 50 MB). Replace the hardcoded `"Upload exceeds 50 MB"` string in `_require_file` with a dynamic `f"Upload exceeds {MAX_UPLOAD_BYTES // (1024 * 1024)} MB"`.

**Why this is safe:** `DefaultBodyLimit::max(N)` wraps the incoming body — including chunked transfers — and rejects the request with 413 before any handler code runs. The existing `AsyncReadExt::take` in `store_asset_blob` remains as a second-layer guard.

**Note on recordings upload:** `POST /api/recordings/upload` also uses `DefaultBodyLimit::disable()` (line 82). Accepted risk for this sprint: the recordings pipeline uses chunked streaming to Azure Blob Storage; the configurable cap is `recording_max_bytes = 512 MB` (hardcoded in `config.rs:276`). The same chunked-upload gap exists. Deferred to a dedicated sprint because the recordings pipeline is a separate code path and changing it requires verifying the blob-streaming logic independently. This is a documented accepted risk, not an oversight.

### B — AccompanimentPlay ownership audit

`fetch_and_validate_variant` already scopes to `teacher_id` in the SQL JOIN (`accompaniment.rs:334`). `test_9_play_other_teachers_variant_returns_not_found` already proves cross-teacher play is rejected. No code change required. This deliverable resolves as: audit passed, existing test (`test_9`) is the regression guard.

### C — CI production environment gate

Add `environment: production` to the deploy job in `.github/workflows/ci.yml`. This requires a GitHub `production` environment to be configured in the repository settings with a manual approval rule (one required reviewer). The environment must exist in GitHub before the CI change takes effect.

Steps:
1. Add `environment: production` to the `deploy:` job block.
2. Document (in this plan and the commit message) that a repo admin must create the `production` environment with a required reviewer before merging, or the deploy job will fail immediately.

### D — ADR-0002 PostgreSQL schema grants

Add the missing steps to `knowledge/decisions/0002-shared-postgres-platform.md`:

```sql
-- After ALTER DEFAULT PRIVILEGES, connect as <project>migrate and run:
GRANT USAGE ON SCHEMA public TO <project>app;
```

Add a password generation reference:
```bash
# Generate strong passwords
openssl rand -hex 32
```

These two additions let a new hire follow the ADR end-to-end without hitting a `permission denied for schema public` error or wondering how to choose a password.

### E — Sprint 16 security items

- **#55 (backup storage shared-key auth):** **Fix** (not WONTFIX): `infra/bicep/backup-job.bicep` already uses a system-assigned managed identity with scoped RBAC. Adding `allowSharedKeyAccess: false` to `backupStorageAccount` is one line and does not require a new storage account. Mark #55 `ADDRESSED`.
- **#58 (sidecar securityContext):** Fix: add `securityContext` to the sidecar container definition in `infra/bicep/container-apps.bicep`. Run-as non-root is the correct posture for a Python sidecar.

**Knowledge update for infra changes:** Add a note to `knowledge/runbook/deploy.md` (or `knowledge/decisions/0001-mvp-architecture.md`) recording the sidecar security posture (non-root, no privilege escalation) so the infra state is derivable from `knowledge/`.

### F — Sprint 4, 8, 9 findings sweep

Each finding in `Documentation/findings-archive/FINDINGS_Sprint4.md`, `FINDINGS_Sprint8.md`, `FINDINGS_Sprint9.md` will be evaluated against the current codebase state and marked:
- **ADDRESSED** if the code was delivered in the sprint and the concern was resolved.
- **WONTFIX** if the finding was a plan-era spec issue that was resolved differently in implementation, or if the concern no longer applies to the delivered code.

Rationale template for plan-era findings (covering most Sprint 4 and 8 findings):
> "Plan-era finding. Sprint N was completed and delivered. The implementation resolved the design ambiguity in a way that differs from the original plan spec; the delivered code is the source of truth."

Rationale for runtime findings that were fixed:
> "Verified in current codebase: [specific file:line shows the fix]."

---

## Component-by-component design

### 1. `server/src/config.rs`

**Change:** Introduce named constant; parse `SB_UPLOAD_MAX_BYTES` from env; add prod validation.

```rust
const DEFAULT_ACCOMP_UPLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024;

// In parse_env():
accomp_upload_max_bytes: std::env::var("SB_UPLOAD_MAX_BYTES")
    .unwrap_or_else(|_| DEFAULT_ACCOMP_UPLOAD_MAX_BYTES.to_string())
    .parse::<u64>()
    .map_err(|e| ConfigError::Invalid("SB_UPLOAD_MAX_BYTES", format!("{e}")))?,

// In dev_default():
accomp_upload_max_bytes: DEFAULT_ACCOMP_UPLOAD_MAX_BYTES,
```

**Prod validation** (add to `validate_prod_config()`):
```rust
if c.accomp_upload_max_bytes == 0 {
    return Err(ConfigError::Invalid("SB_UPLOAD_MAX_BYTES", "must be > 0".into()));
}
if c.accomp_upload_max_bytes > 200 * 1024 * 1024 {
    return Err(ConfigError::Invalid("SB_UPLOAD_MAX_BYTES", "must be ≤ 200 MB".into()));
}
```

**Migrate URL TLS validation** (also in `validate_prod_config()`):
```rust
if let Some(ref mu) = c.migrate_url {
    let has_verify_full = mu.find('?').map_or(false, |idx| {
        mu[idx + 1..].split('&').any(|p| p == "sslmode=verify-full")
    });
    if !has_verify_full {
        return Err(ConfigError::Invalid(
            "SB_MIGRATE_URL",
            "production migrate URL must include sslmode=verify-full".into(),
        ));
    }
}
```

### 2. `server/src/http/mod.rs`

**Change:** Replace `DefaultBodyLimit::disable()` on the library asset POST route.

```rust
let upload_max = state.config.accomp_upload_max_bytes as usize;
// ...
.post(library::post_asset).layer(DefaultBodyLimit::max(upload_max))
```

Extract `upload_max` before the `Router::new()` block so the borrow checker is happy.

### 3. `sidecar/app.py`

**Change:** Read `SIDECAR_MAX_UPLOAD_BYTES` from env; fix stale error message.

```python
import os
MAX_UPLOAD_BYTES = int(os.environ.get("SIDECAR_MAX_UPLOAD_BYTES", str(50 * 1024 * 1024)))
```

Remove the hardcoded constant line. Keep `MAX_UPLOAD_BYTES` as the variable name so all downstream usages (`_get_file`, `_require_file`, `app.config["MAX_CONTENT_LENGTH"]`) pick it up automatically.

In `_require_file` (line ~99), change the error message:
```python
# Before:
return None, error_resp("PAYLOAD_TOO_LARGE", "Upload exceeds 50 MB", 413)
# After:
return None, error_resp("PAYLOAD_TOO_LARGE", f"Upload exceeds {MAX_UPLOAD_BYTES // (1024 * 1024)} MB", 413)
```

Similarly update the Flask error handler for 413 at line ~676.

### 4. `.github/workflows/ci.yml`

**Change:** Add environment gate.

```yaml
deploy:
  needs: [test, build]
  if: github.event_name != 'pull_request'
  environment: production   # ← add this line
  runs-on: ubuntu-latest
```

**Prerequisite note:** A repo admin must create a GitHub environment named `production` with at least one required reviewer before this change is merged. Without the environment, the job will error immediately. This is a GitHub repository settings action, not a code change.

### 5. `knowledge/decisions/0002-shared-postgres-platform.md`

**Change (schema grant):** After the `ALTER DEFAULT PRIVILEGES` block, add:

```sql
-- Required: grant schema visibility (PG 16 default: no USAGE on public for new roles)
GRANT USAGE ON SCHEMA public TO <project>app;
```

**Change (password generation):** Add before the `CREATE ROLE` commands:

```bash
# Generate passwords (use separate values for migrate and app roles)
openssl rand -hex 32
```

**Change (TLS posture):** The psql connection example at line 54 uses `sslmode=require`. Change to `sslmode=verify-full` to match the TLS enforcement policy in `validate_prod_config()` and the accepted-risk note in the Consequences section.

### 6. `infra/bicep/container-apps.bicep` — sidecar securityContext (#58)

Add `securityContext` to the sidecar container spec:

```bicep
securityContext: {
  runAsNonRoot: true
  allowPrivilegeEscalation: false
}
```

Add a note to `knowledge/runbook/deploy.md` under a "Container Security Posture" subsection documenting that the sidecar runs as non-root with no privilege escalation, so operators know not to remove the context.

### 7. `infra/bicep/backup-job.bicep` — disable shared-key auth (#55)

Add `allowSharedKeyAccess: false` to the `backupStorageAccount` resource properties block. The job already uses managed identity + RBAC, so this one-line change closes the gap without any functional change.

Mark #55 `ADDRESSED` in `Documentation/findings-archive/FINDINGS_Sprint16.md`.

### 8. `knowledge/runbook/deploy.md` — production gate

Add a subsection "Production Environment Gate" documenting:
- The `environment: production` gate in `.github/workflows/ci.yml` requires a GitHub environment named `production` with at least one required reviewer.
- Setup: GitHub repo Settings → Environments → New environment → name `production` → add required reviewer.
- Failure mode if environment does not exist: deploy job errors immediately with "could not find environment: production".

### 8. `Documentation/findings-archive/FINDINGS_Sprint4.md`, `FINDINGS_Sprint8.md`, `FINDINGS_Sprint9.md`

Mark all 169 findings `WONTFIX` or `ADDRESSED` with resolution notes as per the sweep evaluation in implementation.

---

## Test Strategy (MANDATORY)

### Property / invariant coverage

1. **Upload cap boundary (three-way):** Update `upload_content_length_over_limit_413` in `server/tests/http_library.rs` to cover three cases using `app.state.config.accomp_upload_max_bytes` as the source:
   - `cap - 1` bytes with a valid PDF header → `200`
   - `cap` bytes → `200` (inclusive boundary)
   - `cap + 1` bytes → `413`
2. **Chunked-transfer path:** Add `upload_chunked_over_limit_413` — send a chunked body (no `Content-Length`) exceeding cap; assert `413` before any blob is stored (check asset count in DB is unchanged).
3. **Pre-handler rejection:** After any 413 response, query `SELECT COUNT(*) FROM accompaniment_assets WHERE teacher_id = $1` and assert zero rows were inserted. This proves the framework gate fires before the handler writes anything.
4. **Config error path:** Add inline unit test in `server/src/config.rs` (following the `parse_env_missing_database_url_errors` pattern): set `SB_UPLOAD_MAX_BYTES=not-a-number` → `ConfigError::Invalid`; set `SB_UPLOAD_MAX_BYTES=0` → prod validation error; set `SB_UPLOAD_MAX_BYTES=209715201` (> 200 MB) → prod validation error.
5. **Cross-teacher rejection:** `test_9_play_other_teachers_variant_returns_not_found` — already passes. Regression guard; no change needed.
6. **Sidecar env-var cap:** Add pytest unit test in `sidecar/tests/` (or inline in existing test file if one exists): use `unittest.mock.patch.dict(os.environ, {"SIDECAR_MAX_UPLOAD_BYTES": "1000"})` and assert `MAX_UPLOAD_BYTES == 1000` after reloading the constant. Test the default path too (env var absent → `50 * 1024 * 1024`).
7. **Migrate URL TLS in prod:** Add unit test in `config.rs` test block: set `SB_MIGRATE_URL` to a URL with `sslmode=require` in prod mode → `ConfigError::Invalid`; `sslmode=verify-full` → no error.

### Failure-path coverage

- `POST /teach/:slug/library/assets` with `Content-Length > cap` → `413` (existing test updated).
- `POST /teach/:slug/library/assets` chunked body `> cap`, no `Content-Length` → `413`, no blob stored.
- `POST /teach/:slug/library/assets` with `Content-Length = cap` → `200` (boundary inclusive).
- `SB_UPLOAD_MAX_BYTES=not-a-number` → startup error.
- `SB_MIGRATE_URL` with `sslmode=require` in prod → startup error.
- Cross-teacher `AccompanimentPlay` → `error { code: "entry_not_found" }` (covered by `test_9`).

### Regression guards (one per prior-round finding)

| Guard | File | What it pins |
|-------|------|-------------|
| `test_9_play_other_teachers_variant_returns_not_found` | `server/tests/ws_accompaniment.rs` | Cross-teacher play rejected with `entry_not_found` |
| updated `upload_content_length_over_limit_413` | `server/tests/http_library.rs` | 413 for body > cap; 200 for body = cap; threshold from config not hardcoded |
| new `upload_chunked_over_limit_413` | `server/tests/http_library.rs` | Chunked body > cap rejected with 413, no blob stored |
| `parse_env_upload_max_bytes_errors` (inline) | `server/src/config.rs` | `SB_UPLOAD_MAX_BYTES` invalid/zero/oversized → error |
| `sidecar_max_upload_bytes_from_env` | `sidecar/tests/` | `SIDECAR_MAX_UPLOAD_BYTES` env var overrides constant |
| `runAsNonRoot` grep in CI or plan note | `infra/bicep/container-apps.bicep` | Sidecar securityContext not removed |

### Fixture reuse plan

- Reuse `spawn_app()` and `app.signup_teacher()` from `server/tests/common/mod.rs`.
- Derive upload cap in tests from `app.state.config.accomp_upload_max_bytes` (never duplicate magic number).
- `app.state.db` is available for asserting zero rows after rejected upload.

### Test runtime budget

- Updated + new Rust integration tests: < 5 s total.
- Full Rust test suite: target < 4 min (within existing CI budget).
- New sidecar pytest: < 1 s.
- Flaky policy: all new tests are deterministic (no timing or network); must pass 5 consecutive local runs before merge.

---

## Risks and mitigations

| Risk | Likelihood | Mitigation |
|------|-----------|-----------|
| GitHub `production` environment not yet created → deploy job errors on merge | Medium | Document prerequisite in PR body; do not merge until environment is confirmed to exist |
| `DefaultBodyLimit::max(N)` buffers body in memory up to N bytes before handler runs | Low | The handler currently streams; adding `DefaultBodyLimit::max` means axum buffers up to N bytes for the axum-internal check. However, `post_asset` uses `body: Body` (raw), not a buffering extractor — `DefaultBodyLimit` applies via middleware wrapping. Verify in review that the 413 fires correctly without buffering the full 50 MB. |
| Sprint 4/8/9 sweep misclassifies an ADDRESSED finding that is actually still broken | Low | Each `ADDRESSED` note cites a specific file:line in the current codebase. Council security and domain reviewers will verify the references. |

---

## Exit criteria → deliverable mapping

| Exit criterion | Deliverable |
|----------------|-------------|
| All Sprint 4, 8, 9 findings non-OPEN with resolution notes | Section F + findings sweep |
| `POST /teach/:slug/library/assets` returns 413 for files > configurable cap | Sections A1, A2 + test |
| Sidecar cap is env-configurable | Section A3 |
| Cross-teacher `AccompanimentPlay` integration test passes | `test_9` (existing) confirmed |
| Production deploy requires manual approval via GitHub environment | Section C |
| ADR-0002 updated; new hire can provision local PostgreSQL without errors | Section D |
