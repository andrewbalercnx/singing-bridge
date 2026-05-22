# singing-bridge — Claude Code Instructions

## Project overview

**Product:** Browser-based high-fidelity audio/video tool for singing lessons. A teacher holds a persistent, magic-link–authenticated room at a stable URL (`/teach/<slug>`). Students visit, enter an email, wait in a lobby, and are admitted one at a time into a bidirectional full-fidelity A/V session. The teacher can play accompaniment tracks (PDF → OMR → MIDI → WAV pipeline), record sessions, and chat with students.

**Stack:** Rust (axum server, WebSocket signalling, PostgreSQL via sqlx) · Python sidecar (Flask, Audiveris OMR, FluidSynth synthesis) · JavaScript/HTML frontend (no bundler)

**Production:** `singing.rcnx.io` — Azure Container Apps (Rust server) + Azure Blob Storage + shared Azure PostgreSQL + Cloudflare (DNS/TLS/CDN/email)

## Knowledge base

### Tier 0: Codegraph — QUERY FIRST, READ SECOND (mandatory)

Before reading any source file to understand structure, use the
`codegraph_*` MCP tools. They are the primary interface — no SQL
schema knowledge required. The codegraph DB is auto-updated after
every Write/Edit via a PostToolUse hook.

**Primary (MCP tools — prefer these):**
- `codegraph_context_for` — imports, exports, dependents for a file
- `codegraph_search_headers` — find files by purpose/role keyword
- `codegraph_file_header` — structured header for a single file
- `codegraph_stats` — table row counts and DB overview
- `codegraph_stale_exports` — exports declared but not in DB
- `codegraph_stale_depends` — depends headers that are stale
- `codegraph_query` — raw SQL (only when above tools are insufficient;
  requires knowing exact column names — check `codegraph_stats` first)

**Bash (re-index only):**
```bash
python3 scripts/index-codebase.py --incremental  # refresh DB after external changes
```

Do not use `scripts/index-codebase.py --query`, `--context-for`,
`--stats`, or `--stale-exports` — these duplicate MCP tools but require
exact schema knowledge and are error-prone.

### Tier 1: Always loaded

`CLAUDE.md` (this file), `MEMORY.md` (auto-memory index).

### Tier 2: Directory-scoped

Each top-level directory may have its own `CLAUDE.md`. Read when
working in that directory.

### Tier 3: Deep reference (`knowledge/`)

- `knowledge/decisions/0001-mvp-architecture.md` — foundational ADR: browser-only clients, teacher magic-link auth, lobby admission, AEC-off + music-mode Opus, bidirectional fidelity, bandwidth degradation order, Azure + Cloudflare deployment. Read before proposing changes to the session model, codec settings, or infra shape.
- `knowledge/architecture/signalling.md` — how the `/ws` signalling protocol works: tagged-union `ClientMsg` / `ServerMsg`, single-writer pump (`PumpDirective::Close` carries every close code), slug-aware role resolution, `tokio::sync::RwLock` room state with the no-`.await`-under-guard rule, atomic room cap. Read before touching `server/src/ws/*` or the protocol.

## Sprint process

Use `/sprint N [--tdd] [--human-review]` to start a sprint and
`/complete N [--deploy]` to close it out. Full step sequences are
in `.claude/commands/sprint.md` and `.claude/commands/complete.md`.
For ad-hoc council invocation use `/council plan|code|tests N "title" [flags]`.

### Mandatory User Outcome section

Every `PLAN_Sprint<N>.md` MUST include `## User Outcome` immediately
after the Problem Statement, with answers to these three questions:

1. **Who benefits and what job are they doing?**
   Name the user (teacher / student / both) and describe the real-world
   task they are trying to accomplish — not the feature, the goal behind
   it. E.g. "A voice teacher preparing tonight's lesson wants to attach a
   backing track so the student can practise timing without the teacher
   playing piano live."

2. **What does success look like from the user's perspective?**
   A concrete, observable outcome — not "tests pass". E.g. "The teacher
   sets up accompaniment in under 2 minutes without reading any
   instructions; the student hears the track start at the same moment
   the teacher clicks Play."

3. **Why is this sprint the right next step for the product?**
   One or two sentences on the business or product rationale — what
   would be blocked or worse without this sprint.

If the answers are not derivable from `SPRINTS.md` or `knowledge/`,
ask the human before writing the plan.

### Mandatory Test Strategy section

Every `PLAN_Sprint<N>.md` MUST include `## Test Strategy` with five
subsections: **Property / invariant coverage**, **Failure-path
coverage**, **Regression guards** (one per prior-round finding),
**Fixture reuse plan**, **Test runtime budget** (+ flaky policy).

Each deliverable in the plan must appear in the Test Strategy with at
least one **named test function** (e.g. `test_omr_worker_rejects_empty_pdf`)
matched to it. Aspirational prose ("test the happy path") is not a
strategy — the test_quality reviewer will flag any deliverable with no
named test as a [High] finding.

### Domain migration pre-flight (mandatory before plan review)

Before requesting plan review for any sprint that includes a database
migration, run:

```bash
ls server/migrations/ | sort
```

Confirm the next migration number is not already taken. A number
collision causes deploy-time failures and is a [High] domain finding.
This is a 10-second check.


## File headers

Every source file carries a structured header block with at least
`File`, `Purpose`, `Last updated`. Non-trivial code also needs
`Role` + `Exports`. The PostToolUse hook auto-bumps `Last updated`
after every Edit/Write. **Full template, language table, automation
layers**: `Documentation/conventions.md`.

## Council of Experts

Four parallel reviewers (Security / Code Quality / Test Quality /
Domain) + a consolidator. All are Claude CLI subprocesses with
live MCP codegraph access.

```bash
./scripts/council-review.py plan <N> "<title>"
./scripts/council-review.py code <N> "<title>"
```

Config: `scripts/council-config.json`. Guardrails: plan max 5
rounds, code max 6. Metrics: `council/metrics_Sprint<N>.jsonl`.

**Selective routing** (code reviews only):
`--lenses security,code_quality` narrows to a subset; `--auto-lenses`
picks based on the diff (security + code_quality always;
test_quality if `tests/` changed; domain if `knowledge/` changed).
`--allow-no-security` is required when `--lenses` omits security.

**Finding states**: `OPEN`, `ADDRESSED`, `VERIFIED`, `WONTFIX`,
`REOPENED`, `RECURRING`. See `Documentation/conventions.md` for the
state machine and the `RECURRING` auto-demotion rule.

**Council tuning**:
- **Large-diff gate:** code and tests reviews abort when the diff
  exceeds `large_diff_threshold` files (default 25, set in
  `scripts/council-config.json`). The gate prints a subsystem
  breakdown and three options: split the sprint, narrow lenses, or
  `--large-diff` to override (recorded in metrics). The right fix
  is almost always splitting — reviewer timeouts and noisy findings
  are symptoms of a sprint spanning too many independent subsystems.
- When the diff is narrow — e.g. tests-only, a docs-only touch, a
  knowledge-base refresh — prefer `--auto-lenses` on the code
  review. Skipping irrelevant lenses cuts round time ~50% and keeps
  the metrics digest honest about which lens is doing the work.
- Use explicit `--lenses security,code_quality` only when you
  specifically want to silence a noisy lens for one round. Never
  omit `security` on code; the override requires `--allow-no-security`
  and is recorded as `security_bypassed: true` in metrics.
- **UI-only sprints (JS/HTML, no test infrastructure yet):** use
  `--lenses security,code_quality,domain` for the first code review.
  test_quality findings on a sprint with no existing test scaffolding
  are aspirational — they identify a missing test layer, not bugs in
  existing tests. Collect them as a backlog item for a dedicated test
  sprint rather than blocking the current sprint. Re-introduce
  test_quality once test scaffolding exists.
- `python3 scripts/council-metrics-digest.py` — advisory digest of
  rounds-to-convergence, lens activity, reviewer success rate,
  security-bypass count. Run before deciding whether a lens is
  pulling its weight.
- `python3 scripts/council-retrospective.py <sprint> [sprint2 ...]` —
  generate a cross-sprint retrospective draft using Haiku 4.5
  (cheap model). Reads findings archive + metrics JSONL; outputs
  structured markdown. Pass `--output <path>` to write a file.
  Edit the draft before committing to `Documentation/`.
- `python3 scripts/token-audit.py` — tier-1 + meta-prompt token
  sizes against baseline; fails CI on growth. Run with
  `--update-baseline` after intentional growth and commit the new
  `Documentation/TOKEN_BASELINE.json`.
- `--verbose` on `council-review.py` restores per-member timing and
  the full header block when debugging a hung or UNAVAILABLE
  reviewer. Default output is terse for cheap eyeballing of steady-
  state runs.
- **Infra round budget:** Infrastructure-heavy sprints (Azure Bicep,
  Docker Compose, database migrations, CI pipeline changes) consistently
  require 5–6 rounds. Budget for this when planning — do not combine
  a large infra change with a significant feature in the same sprint.
  Use `--auto-lenses` on infra code reviews to suppress domain when
  domain findings are not materialising.
- **Cross-sprint WONTFIX carry-forward:** When starting a sprint that
  touches code reviewed in a prior sprint, pass
  `--prior-sprint-wontfix <N>` to `council-review.py`. This surfaces
  any prior WONTFIX decisions to the consolidator so re-raised findings
  are flagged as intentional recurrence vs. oversight.

## Permissions (pre-authorised)

- `git`, `gh` — all operations.
- `./scripts/*` — all project scripts.
- `pytest`, `python3`, `pip3` — test + tooling.
- `cargo`, `npm` — build + test.

## Auto-memory

`memory/MEMORY.md` is the index. Types: `user`, `feedback`, `project`,
`reference`. Full convention: the auto-memory section that Claude
Code surfaces automatically.

## Troubleshooting

See `Documentation/conventions.md` for the full table. Common:
`check-headers` warns → bump `Last updated`. Council UNAVAILABLE →
`./scripts/council-check.sh`. Codegraph stale → `--incremental`.
Token audit fails → trim or re-baseline.
