# Council Process Retrospective — Sprint 34

## Executive Summary

Sprint 34 (Student Portal — Library Data Layer) was the **first TDD sprint** through the council
process, using the plan → tests → code review sequence. It closed 113/113 findings at 100%
resolution, but at substantially higher cost than any prior sprint: 9 plan rounds (4 forced),
5 tests rounds (never APPROVED), and 11 code rounds (forced APPROVED at R11). Total estimated
token spend exceeds 1.8M across all phases — roughly 3.5× the cost of S32D. The TDD process
did surface genuine test coverage issues early, but the tests phase never converging means the
red-phase gate did not produce the expected cost savings in the code phase.

## Phase Summary

| Phase | Rounds | Verdict | Members | Notes |
|-------|--------|---------|---------|-------|
| Plan | 9 | Forced APPROVED R7–R9 | 4 | Max 5 rounds hit at R5; continued 4 more |
| Tests | 5 | Never APPROVED (CHANGES_REQUESTED ×5) | 3–4 | TDD red phase |
| Code | 11 | Forced APPROVED R11 | 3 | Max 6 rounds hit; continued to R11 |
| **Total** | **25** | | | |

## Token Profile by Phase

| Phase | Rounds | Input/member (last round) | Src tokens | CG tokens | Est. total |
|-------|--------|--------------------------|------------|-----------|------------|
| Plan | 9 | 18,027 | 0 | 198 | ~540K |
| Tests | 5 | 14,404 | 1,683 | 2,524 | ~215K |
| Code | 11 | ~45,000 (est.) | ~14,000 (est.) | ~9,000 (est.) | ~1,100K |
| **Sprint total** | **25** | | | | **~1,855K** |

Code-phase token estimates for R5–R11 are extrapolated from the R1–R4 trend (25K → 37K/member,
+4K/round). Actual cost is likely in the 1.7M–2.0M range.

For comparison: S32D (~484K, 9 rounds), S32C (~510K, 6 rounds). S34 is approximately 3.5–4× more
expensive than any prior sprint.

## TDD Process Effectiveness

### What TDD was supposed to deliver

- Plan review gate ensures tests are named per deliverable
- Tests (red phase) council review: catches wrong-shape tests before implementation begins
- Code review (green phase): shorter because implementation correctness is already partially
  validated; test_quality findings should be low since tests were pre-approved

### What actually happened

**Tests phase never approved (5 × CHANGES_REQUESTED):** The red-phase gate did not converge.
This is the central failure of the TDD flow in S34. Five rounds of tests review without approval
means the tests were revised extensively during what should have been a stable, pre-implementation
phase. Likely causes:

1. **Scope mismatch between plan and tests:** The plan had 9 rounds of revision (with forced
   approvals), meaning the specification was not stable when tests were written. Tests written
   against an unstable spec will fail tests review.
2. **Tests reviewers applying code-quality standards:** During red phase, reviewers should only
   gate on tests that pass when they shouldn't, tests that assert the wrong contract, or tests
   that are clearly testing a different function than planned. If reviewers flagged style,
   organisation, or completeness issues (missing edge cases), those belong in code review, not
   tests review. Without seeing the tests-round findings, this is unconfirmed but consistent with
   5 failing rounds on a relatively small test diff (1,683 source tokens).
3. **F67 false positive:** The TDD gate flagged 350 pre-existing test failures due to
   `DATABASE_TEST_URL` not being set — an infrastructure issue, not a regression. This consumed
   a round and may have set a cautious tone for subsequent rounds.

**Code phase 11 rounds despite TDD:** test_quality was still the dominant lens in findings (43%),
producing findings throughout the code review. If tests had been approved before implementation,
test_quality should have had almost nothing to say in code review — the tests were already
reviewed. The 11-round code phase indicates the implementation diverged significantly from the
approved (or never-approved) tests, or tests reviewers had the same issues in code review that
they raised in tests review.

**Plan phase 9 rounds (4 forced):** The plan exceeded the 5-round max, then ran 4 more rounds
under forced-approval logic. This is the same root cause as S32D: insufficient specificity at
plan time. For TDD, plan specificity matters even more because tests are written directly from
the plan — a vague plan produces wrong tests.

### TDD verdict for S34

The TDD process added two phases (tests review: 5 rounds, ~215K tokens) without producing the
expected cost reduction in code review. The code phase was the longest of any sprint to date
(11 rounds). On balance, TDD as run in S34 added cost rather than reducing it.

**This does not mean TDD is wrong for this codebase.** It means the prerequisites for TDD were
not met:

- The plan must be stable (APPROVED within 3 rounds) before tests are written
- The tests-phase reviewers must be calibrated to red-phase standards only
- The implementation must not diverge from the approved tests

## Lens Distribution (all phases)

| Lens | Count | % | High |
|------|-------|---|------|
| test_quality | 52 | 46% | 18 |
| code_quality | 33 | 29% | 8 |
| security | 15 | 13% | 5 |
| domain | 9 | 8% | 2 |
| (multi/unknown) | 4 | 4% | — |

test_quality at 46% across all phases exceeds the 40% dominance threshold. Unlike S33 (justified
by OMR spec complexity), S34's dominance reflects the tests-phase activity — which is expected
for a TDD sprint — plus ongoing test coverage gaps in the code phase that should have been
resolved by the tests review.

## Notable Findings

**F67 (High, tests R1):** TDD gate flagged 350 test failures from missing `DATABASE_TEST_URL`.
WONTFIX — correct decision. The gate needs to distinguish infrastructure-failure from regression;
this is a process improvement item.

**Recurring findings:** `wav_blob_key IS NOT NULL` filter appeared in plan R4, R7, and R9 — the
same issue missed in three separate locations across three rounds. Similarly,
`Cache-Control: no-store` appeared in plan R2 and R4. Both indicate the implementation was
making targeted fixes without scanning for the same pattern elsewhere.

**Quorum failure (infrastructure):** Running with `--lenses code_quality,test_quality
--allow-no-security` caused consistent quorum failures (`successful < QUORUM_THRESHOLD=3` with
only 2 members). Fixed post-sprint by capping effective quorum at `min(3, active_members)`.

**Codex consolidator exits 1 (infrastructure):** Google API blocked as fallback when Codex fails.
This left the consolidator without a working fallback during several rounds, extending wall times.
Needs investigation — either unblock the Google API or configure an alternative consolidator
fallback.

## What Worked

- **100% finding resolution:** 113/113 resolved, no open debt. Even at 11 code rounds, the
  process converged.
- **Security findings all ADDRESSED:** 15 security findings, 0 WONTFIX. Share revocation, bulk
  listing token cap, and authorization gaps were all fixed — no accepted risk.
- **No recurring findings in code phase:** Unlike S32D, the code-phase findings were not
  repeatedly re-raised across rounds.
- **83 named test functions verified:** The test strategy was specific and all deliverables were
  covered. The tests themselves were substantive.

## Structural Issues

1. **TDD requires a stable plan.** Do not begin tests (red phase) until the plan has been
   APPROVED without forcing (i.e., within the 5-round max). If the plan goes to forced approval,
   treat it as a signal to rewrite the relevant sections before writing tests.

2. **Tests-phase reviewer calibration.** Red-phase reviewers should only flag: (a) tests that
   pass when they shouldn't, (b) tests asserting the wrong contract, (c) tests that are clearly
   testing a different deliverable than specified. Style, completeness of edge cases, and
   fixture organisation are code-review concerns. Consider a brief reviewer-brief prepended to
   the tests-phase prompt clarifying this scope.

3. **Plan max-rounds + forced-approval interaction.** Once forced approval fires (R6+), the
   system continues running rounds against a plan that isn't stable. Four forced rounds (R6–R9)
   each cost ~18K tokens/member × 4 members = ~72K tokens, for no convergence benefit. Consider
   halting after 2 forced rounds and requiring human intervention.

4. **Codex/Gemini fallback reliability.** The consolidator fallback is broken in this environment
   (Google API blocked). Until resolved, any Codex failure leaves the sprint without a
   consolidator — a single point of failure.

## Recommendations

### TDD process

1. **Gate: plan must be APPROVED (not forced) before tests are written.** Add this as an explicit
   check in the `/sprint --tdd` skill. If plan is forced-approved, halt and prompt the human.

2. **Add a tests-phase brief to reviewer prompts.** Prepend to the tests system prompt:
   > "You are reviewing failing tests ONLY. Flag tests that pass prematurely, assert incorrect
   > contracts, or test a different function than specified. Do NOT flag style, organisation,
   > fixture completeness, or missing edge cases — those are code-review concerns."

3. **For sprints with >6K src tokens in the diff, do not use TDD.** The TDD overhead (tests phase
   + extended plan review) breaks even only when code review rounds are substantially reduced.
   S34's scope was too large for TDD to pay for itself.

### Infrastructure

4. **Resolve Codex/Gemini fallback:** Investigate why the Google API is blocked in this
   environment and either unblock it or replace Gemini 2.5 Pro with an Anthropic API-based
   fallback that uses the existing `ANTHROPIC_API_KEY`.

5. **TDD gate: exclude infrastructure failures.** When the red-phase gate runs the test suite,
   catch exit codes that indicate missing environment (e.g., `DATABASE_TEST_URL` not set) and
   treat them as infrastructure failures rather than gate violations. The gate should only fail
   on test functions that pass when they should be red.

### Token budget

6. **25 rounds × 3–4 members at the observed token density is unsustainable.** The plan-phase
   forced-approval mechanism needs a circuit breaker. A sprint that hits 9 plan rounds has
   a structural problem that more rounds will not fix — it needs the plan rewritten, not
   another review pass.
