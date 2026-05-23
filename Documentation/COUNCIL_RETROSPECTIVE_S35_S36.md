# Council Process Retrospective — Sprints 35 & 36

## Executive Summary

Sprints 35 and 36 delivered the teacher share UI (S35) and the student library page (S36),
completing the student portal's first usable end-to-end flow. Both sprints closed at 100%
finding resolution. The dominant story is the plan phase: S35 hit 15 plan rounds (the worst
plan convergence in any sprint) while S36 improved to 8 rounds with a natural APPROVED — the
same structural problem but trending in the right direction. Code review was efficient for
both sprints (3 rounds in S35, 6 in S36). Total token spend is lower than S34: ~1149K and
~1049K vs S34's ~1280K.

## Phase Summary

| Sprint | Phase | Rounds | Final Verdict | Notes |
|--------|-------|--------|---------------|-------|
| S35 | Plan | **15** | Forced APPROVED | Every round CHANGES_REQUESTED; never converged naturally. Worst plan phase to date. |
| S35 | Code | 3 | APPROVED | Efficient: resolved in 3 rounds. |
| **S35 total** | | **18** | | |
| S36 | Plan | 8 | **APPROVED (natural)** | Converged naturally — improvement over S35. Still 3 over the 5-round max. |
| S36 | Code | 6 | APPROVED | At the 6-round max but converged. |
| **S36 total** | | **14** | | |

## Token Profile

| Sprint | Est. input tokens | Est. output tokens | Plan rounds | Code rounds | Total rounds |
|--------|------------------|--------------------|-------------|-------------|-------------|
| S34 | ~1,280K | ~135K | 9 | 11 | 25 (incl. tests) |
| S35 | ~1,149K | ~137K | 15 | 3 | 18 |
| S36 | ~1,049K | ~102K | 8 | 6 | 14 |

S35 and S36 are cheaper than S34 despite their plan overruns, because S34 also included a
5-round tests phase and an 11-round code review. S35's 3-round code review is a significant
improvement over any prior sprint.

## Lens Distribution

| Sprint | test_quality | code_quality | security | domain | unknown/multi |
|--------|-------------|--------------|---------|--------|--------------|
| S35 | 14 (26%) | 7 (13%) | 6 (11%) | 2 (4%) | 25 (46%) |
| S36 | 7 (13%) | 19 (37%) | 2 (4%) | 0 | 24 (46%) |

The 46% "unknown" category is large in both sprints — this reflects multi-lens findings that
the consolidator did not assign to a single primary lens, or findings where the lens tag was
not captured by the metrics parser. This is not a content problem but a metrics instrumentation
gap; the findings themselves are attributed in the REVIEW files.

The cross-sprint lens pattern is coherent: test_quality dominated S35 (share modal and
dashboard test coverage gaps); code_quality dominated S36 (implementing the library page
with correct patterns). Security had a presence in S35 (6 findings, share token and
authorization) and minimal presence in S36 (2 findings on a pure UI sprint). Domain was
absent from S36, indicating no architectural concerns in the student library page.

## Plan Phase Analysis

**S35: 15 plan rounds — the worst plan convergence to date.**

S34 had 9 plan rounds (with forced approval from round 6). S35 surpassed that with 15
rounds, all CHANGES_REQUESTED, never reaching natural APPROVED. This is the same root cause
as S34 and S32D: plan specificity insufficient at submission time. For S35, the likely
contributors:

1. **UI + API integration complexity.** The share modal required coordinating JS components,
   REST endpoints (already built in S34), and state management — a surface area that's hard
   to fully specify before implementation.
2. **Test strategy gap.** With test_quality at 26% of findings, the plan probably lacked
   named test functions for the share flows, triggering repeated CHANGES_REQUESTED verdicts
   as the test strategy section was incrementally built out.
3. **No forced-approval circuit breaker.** The plan ran to 15 rounds without halting for
   human intervention. From round 6 onward, each round cost ~18K tokens × 4 members with no
   convergence benefit. Rounds 6–15 = ~720K tokens of plan review overhead.

**S36: 8 plan rounds, natural APPROVED — measurable improvement.**

Three rounds over the 5-round max, but converged without forcing. This is the right
direction. The improvement likely reflects:

- Cleaner scope (UI-only, no new migrations, no server changes)
- Plan written with S35's test_quality feedback already incorporated

## Code Phase Analysis

**S35: 3 rounds (excellent).** The code review was the most efficient of any sprint — tighter
than S32C (6 rounds), S32D (9 rounds), S34 (11 rounds). The 15-round plan investment
paid off in the code phase: reviewers had enough specificity to converge quickly.

**S36: 6 rounds (at max).** At the 6-round code review limit. This is expected for a sprint
delivering a complete student-facing page (library UI, upload, player integration) that had
no prior test infrastructure. The UI sprint lens guidance (`--auto-lenses`) reduced
test_quality noise — only 7 test_quality findings vs 14 in S35.

## What Worked

- **100% finding resolution in both sprints.** 54 findings (S35) and 52 findings (S36), all
  closed. No open debt at sprint end.
- **S35 code review: 3 rounds.** Best code convergence to date. Validates that a thorough
  (even over-long) plan phase compresses code review.
- **S36 plan converged naturally.** First sprint since S32C to get a natural plan APPROVED
  within 10 rounds.
- **Security resolved without WONTFIX in both sprints.** All 6 S35 security findings and
  both S36 security findings addressed.
- **Token trend downward.** S36 (~1049K) is the cheapest sprint since S32C (~510K) if
  excluding the S34 TDD overhead. The trajectory is in the right direction.

## Structural Issues

**1. Plan max-rounds + forced-approval still broken for complex sprints.**

S35's 15 plan rounds are 3× the 5-round limit. The retrospective recommendation from S34
(halt at 2 forced rounds, require human intervention) was not implemented. Until a
circuit breaker is added, complex sprints will continue burning tokens on plan rounds 6–N
with no convergence signal. This is the highest-priority process fix.

**2. "Unknown" lens at 46% in both sprints.**

The large unknown/multi-lens category in S35 and S36 (vs 4% in S34) suggests a metrics
parsing regression or change in how the consolidator formats lens attribution. S34's lens
attribution was clean (113 findings, all attributed). Investigate whether the JSONL metrics
structure changed between S34 and S35 or whether the findings archive format diverged.

**3. S36 code review at the 6-round max.**

Six rounds is the configured maximum; the run did not need forced approval but was close to
the limit. If S37 or S38 involves a similar UI scope, consider raising the code max to 8 for
UI-heavy sprints or using `--auto-lenses` more aggressively to focus reviewer attention.

## Recommendations

### Immediate

1. **Implement the plan-phase circuit breaker.** After 2 forced plan rounds (R7+), halt and
   require human confirmation before continuing. Add this to the `/sprint` skill and
   `council-review.py`. S35's rounds 6–15 were pure waste at ~72K tokens/round.

2. **Investigate lens attribution gap.** Run the S35 and S36 JSONL files through the metrics
   parser manually and check why 46% of findings are "unknown". Compare the raw JSONL
   structure against S34 to identify when the format diverged.

### Process

3. **S35's plan-to-code ratio is worth replicating.** The 15-round plan → 3-round code
   pattern shows the trade-off: depth in the plan compresses the code phase more than 1:1.
   If plan rounds could be held to 7–8 (as in S36) while retaining the specificity that
   drove S35's 3-round code review, that would be the optimal balance.

4. **Test strategy pre-flight for UI sprints.** S35's test_quality at 26% was primarily
   missing named tests in the share modal and dashboard flows. A pre-review check — scan the
   Test Strategy section for "named test function" entries per deliverable — would surface
   these gaps before round 1 rather than across 15 plan rounds.
