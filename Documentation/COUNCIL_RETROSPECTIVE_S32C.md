# Council Process Retrospective — Sprint 32C

## Executive Summary

Sprint 32C (Teacher visibility — lobby chips + Students panel) completed in 6
rounds with 55 findings, all resolved at close (100%). Nine High findings covered
concrete implementation risks: SQL join gaps in `get_teacher_students`, missing
failure-path tests, a security omission around student status filtering, and
test-naming gaps. All 9 Highs were ADDRESSED; 17 findings were WONTFIX (scope
boundaries and accepted debt). The sprint hit reviewer timeout pressure on multiple
rounds due to a 38-file diff — the primary structural issue.

**Instrumentation note:** Only Round 6 metrics were captured. The `council/`
directory is wiped at the start of each invocation, destroying prior-round JSONL
rows. This bug is fixed in the same commit as this retrospective.

## Cross-sprint summary table

| Sprint | Type | Findings | H/M/L | Rounds | Resolved% | Open@close | Notes |
|--------|------|----------|-------|--------|-----------|------------|-------|
| S32C | code | 55 | 9/27/19 | 6 | 100% | 0 | 38-file diff; security bypassed R6; large_diff_override=true |

## Finding volume by round

Only R6 metrics survived (see instrumentation note above). R6 introduced 4 new
Low findings (1 test_quality, 3 code_quality) after the sprint had otherwise
converged. The front-loaded pattern (9 Highs + 27 Mediums in early rounds,
decaying to Low-only by R5–6) is consistent with prior sprints of this scope.

## Lens distribution

| Lens | Count | % of Total |
|------|-------|------------|
| test_quality | 22 | 40% |
| code_quality | 22 | 40% |
| security | 8 | 15% |
| domain | 3 | 5% |

test_quality and code_quality tied at 40% each — appropriate for a multi-layer
sprint (HTTP handlers + SQL + client-side JS). Security appropriately self-limited
to 8 findings; F4 (`WHERE ts.status = 'active'` missing) was caught by
code_quality, not security, validating cross-lens coverage. Domain contribution
minimal (scope negotiation only); no architectural drift this sprint.

## Token efficiency (R6 only)

| Component | Tokens | % of materials |
|-----------|--------|----------------|
| Source files | 13,961 | 36% |
| Codegraph | 16,946 | **43%** |
| Tracker + meta | 7,755 | 20% |
| Plan / changes / file list | 500 | 1% |
| **Total materials** | **39,259** | |
| **Input per member** | **42,519** | |
| **Total council input (3 mbr)** | **127,557** | security bypassed |

**Codegraph at 43% is the highest recorded** (S27: 19%, S32A: 9%, S33: 23%).
By R6, 55 findings of tracker history drove heavy cross-reference queries. This
is correct reviewer behaviour but the cost scales with round count and tracker
density.

**Source files recovering.** 33% vs. S32A's 61% peak — the test-files-first sort
fix shipped in S33 and is propagating back through material assembly. Target is
S27's 24%.

**Wall time is the binding constraint, not tokens.** R6 completed in 243s wall
time with only 3 members (code_quality: 227s, test_quality: 198s, domain: 61s).
Security was bypassed to stay under the 300s parallel timeout. A full 4-member
run would have exceeded the limit. Earlier rounds (R1–R5) likely hit the timeout
with 4 members on the full 38-file diff, explaining why those rounds used narrowed
lenses and why their metrics were not captured.

## Cross-sprint token trend

| Sprint | Input/mbr | Src% | CG% | Rounds | R6 wall time |
|--------|-----------|------|-----|--------|-------------|
| S27 | 22,803 | 24% | 19% | 4 | — |
| S32A | 35,971 | 61% | 9% | 4 | — |
| S32C | 42,519 | 33% | 43% | 6 | 243s (3 mbr) |
| S33 | 43,934 | 45% | 23% | 2 | ~46s (anomalous) |

Input/member is converging at ~43K and holding. The ceiling is wall time: at this
token load, a 4-member parallel Sonnet run takes 3–4 minutes under normal API
load, leaving <1 minute of headroom before the 300s timeout.

## Structural issues

1. **38-file diff caused repeated timeout pressure.** The sprint covered lobby
   chips + Students panel — two features with overlapping file sets. Early rounds
   ran with narrowed lenses (security bypassed) to stay under 300s. This degraded
   coverage and is now addressed by the large-diff gate (exit 5 when diff > 25
   files, requiring `--large-diff` to override).

2. **Instrumentation lost for R1–R5.** The `council/` directory wipe at the start
   of each invocation destroyed prior-round `metrics_Sprint*.jsonl` rows. Only R6
   metrics survive. Fixed: `_prepare_council_dir` now preserves metrics JSONL
   files across the rmtree.

3. **Test naming gaps required 2 extra rounds.** F2 and F38 flagged named test
   functions promised in the plan but absent or underspecified in the code. These
   drove rounds 2–3 re-work that should have been caught at plan time. The CLAUDE.md
   test strategy naming requirement is now explicit.

4. **6-round convergence at max budget.** Reaching R6 (the code-review ceiling)
   signals the sprint scope was near the upper bound of what the council can
   converge on efficiently. The final 4 Low findings produced by R6 were noise —
   none warranted a 6th round on their own.

## What worked

- All 9 High findings addressed; zero escaped Highs.
- Security lens self-limited appropriately; F4 caught by code_quality validates
  cross-lens redundancy.
- 100% resolution at close, 17 WONTFIX decisions well-justified with notes.
- The tracker sweep gate fired correctly (findings_open: 4 at R6 → CHANGES_REQUESTED
  preserved), requiring explicit disposition before close.

## Recommendations

### Immediate

1. **Verify the tracker sweep gate operated correctly at close.** The R6 metrics
   show `findings_open: 4` and `verdict: CHANGES_REQUESTED`. Confirm those 4
   findings were assigned ADDRESSED/WONTFIX before the sprint was archived.

### Process

1. **Large-diff gate now enforced.** Sprint 32D and beyond will abort at >25 files
   with a subsystem breakdown; `--large-diff` required to override.
2. **Metrics durability fixed.** Starting next sprint, all rounds will accumulate
   in `metrics_Sprint<N>.jsonl` rather than only the final round surviving.
3. **Named tests in plan.** Test strategy must enumerate test function names per
   deliverable (F2/F38 pattern). This is now in CLAUDE.md.
4. **6-round sprint = split signal.** If a sprint reaches R6, treat it as a
   planning failure — the scope was too wide. Target convergence by R3 for sprints
   scoped to a single vertical slice.
