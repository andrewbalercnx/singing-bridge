# singing-bridge — Development Conventions

Reference document for conventions that are too detailed for CLAUDE.md but too important to leave undocumented.

---

## Database environments

Three distinct Postgres environments are in use. Each has a different credential structure and different operational constraints.

### Local development

**Connection string:** read from `SB_DATABASE_URL` env var, or fetch the `sb-db-url` secret from the Azure `sb-server` app config and pass it as the env var.

**Credential:** `sb_app` role. Schema grants are required — see `knowledge/decisions/ADR-0002.md` for the one-time setup steps.

**Migration:** `cargo run -- migrate` (or the server runs migrations on startup). The `sbmigrate` DDL-capable credential is required for migrations; `sb_app` is read-write only.

**Behaviour:** A single shared database. Parallel test runs from different terminals will conflict — use a unique DB name per run or accept that test isolation requires the `TestDb` harness.

### CI (GitHub Actions)

**Connection string:** `DATABASE_TEST_URL=postgres://postgres:test@localhost/postgres` — set via the `postgres:15` service container in `.github/workflows/ci.yml`.

**Credential:** superuser (`postgres`) within the ephemeral container. Migrations run via `TestDb::make_test_db()` which calls `run_migrations` with the admin URL.

**Behaviour:** Each test binary gets its own database cloned from a shared template (`TestDb` harness). The template is created once per process using a Postgres advisory lock; subsequent test processes wait, then clone. This allows 8-thread parallelism without per-test migration overhead. See `server/tests/common/mod.rs` → `make_test_db`.

**Local servers only:** the tests refuse to start if `DATABASE_TEST_URL` points anywhere but this machine (`check_local_server` in `server/src/db.rs`). They create a database per test and never drop their templates, so do not point them at `vvp-postgres`.

**Template DB name:** derived from a fingerprint of the migration files — changing any migration automatically invalidates and rebuilds the template.

### Production

**Connection string:** stored in Azure Key Vault; injected into the container as `SB_DATABASE_URL` via the ACA secret reference. `sslmode=verify-full` is required.

**Credential:** `sb_app` role (read-write, no DDL). Migrations require a separate deployment step with `sbmigrate`.

**Connection pool:** `max_connections=5` (see `server/src/db.rs`). Keep this low — Azure Postgres has a connection cap and the sidecar does not use the pool.

---

## File headers

Every source file carries a structured header. The PostToolUse hook auto-bumps `Last updated` after every Write/Edit. Required fields and the language-specific comment syntax are in CLAUDE.md.

---

## Council of Experts

See CLAUDE.md for the full process. Quick reference:

- `./scripts/council-review.py plan <N> "<title>"` — plan review
- `./scripts/council-review.py code <N> "<title>"` — code review
- `--auto-lenses` for narrow diffs; never omit `security` without `--allow-no-security`
- Finding states: `OPEN` → `ADDRESSED` → `VERIFIED`; or `WONTFIX` with rationale

---

## Bootstrap permission model

`claude -p` runs with `--permission-mode default`. User-supplied inputs are wrapped in `<<<USER_INPUT_BEGIN>>>`/`END>>>` fences. Claude outputs are AST-validated before any disk write. `bypassPermissions` is never used.
