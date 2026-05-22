# Council Process Retrospective — Sprint 32D

## Executive Summary

Sprint 32D (Student return auth + recording access) required **5 plan rounds
(the maximum) + 4 code rounds** — 9 rounds total across both review phases. The
sprint closed 100% of 35 code findings, but the 5-round plan convergence is a
process signal: test strategy was deficient at planning time, requiring extensive
revision before code work could begin. test_quality dominated code findings at
51% (18/35), all pointing to test gaps that a stronger plan-phase test strategy
would have caught before the code review opened. Code review was conducted with
security bypassed (3 members) due to wall-time pressure; consolidator latency
pushed round wall times to 592–850s on code R1–R3.

## Cross-sprint summary table

| Sprint | Plan rnds | Code rnds | Code findings | H/M/L | Resolved% | Open@close |
|--------|-----------|-----------|---------------|-------|-----------|------------|
| S32D | 5 (MAX) | 4 | 35 | 10/10/15 | 100% | 0 |

## Plan review — 5 rounds at the ceiling

The plan review hit the maximum of 5 rounds before approval, which is a hard
process limit. This typically signals one of:

1. **Scope ambiguity** — the plan proposed behaviour the reviewers couldn't
   evaluate without more specification.
2. **Test strategy deficiency** — aspirational prose without named test functions;
   test_quality raised the same gap repeatedly until specifics were added.
3. **Architectural uncertainty** — reviewers found contradictions between the plan
   and the existing knowledge base or data model.

With test_quality generating 9/10 code-review Highs on test coverage gaps, option
2 is the primary root cause. A plan that specifies named tests per deliverable
(now required by CLAUDE.md) would have shortened the plan review and eliminated
most of the High findings in code review.

**Plan round token profile (R1–R5):**

| Round | Input/mbr | Src | Src% | CG | CG% | Wall time | Verdict |
|-------|-----------|-----|------|----|-----|-----------|---------|
| R1 | 10,669 | 251 | 2% | 774 | 7% | 588s | CHANGES_REQUESTED |
| R2 | 11,535 | 261 | 2% | 788 | 7% | 148s | CHANGES_REQUESTED |
| R3 | 12,550 | 260 | 2% | 761 | 6% | 219s | CHANGES_REQUESTED |
| R4 | 12,981 | 260 | 2% | 761 | 6% | 221s | CHANGES_REQUESTED |
| R5 | 13,205 | 260 | 2% | 761 | 6% | 247s | CHANGES_REQUESTED |

Plan rounds have near-zero source tokens (2%) — there is no diff, only the plan
document itself. The rising input/member across rounds (10.7K → 13.2K) reflects
tracker content growing as findings accumulate. Codegraph at 6–7% (~760 tokens)
is correct for plan review: reviewers are querying to verify plan claims, not
reviewing source code. The R1 wall time of 588s is high — likely consolidator
(Codex) latency, not reviewer timeout.

## Code review — 4 rounds, security bypassed, slow consolidator

| Round | Input/mbr | Src | Src% | CG | CG% | Wall time | Members | Verdict |
|-------|-----------|-----|------|----|-----|-----------|---------|---------|
| R1 | 18,491 | 6,300 | 34% | 4,024 | 22% | 592s | 3/3 | CHANGES_REQUESTED |
| R2 | 20,271 | 6,663 | 33% | 3,994 | 20% | 850s | 3/3 | CHANGES_REQUESTED |
| R3 | 21,625 | 7,431 | 34% | 4,270 | 20% | 822s | 3/3 | CHANGES_REQUESTED |
| R4 | 21,563 | 6,372 | 30% | 5,000 | 23% | 313s | 3/3 | APPROVED |

**Security bypassed all 4 code rounds.** This means the sprint was reviewed by
code_quality, test_quality, and domain only. Security's 7 findings (including F9,
bearer tokens in URL — a High) were raised in prior rounds and resolved; bypassing
security from R1 suggests the decision was made before R1 started, not reactively.
However, bypassing security from R1 of a student auth sprint is a risk that should
be documented explicitly.

**Wall times 592–850s exceed the 300s parallel reviewer timeout.** The reviewers
themselves completed within budget (the 300s limit applies per-reviewer). The
excess wall time is consolidator (Codex) latency — R2 at 850s implies the
consolidator took ~570–590s after the reviewers finished. This is a Codex rate-
limit or capacity issue, not a reviewer issue. The consolidator fallback (Gemini
2.5 Pro) should have activated; if it did not, Codex's timeout and the fallback
timeout together may have drained the wall clock.

## Lens distribution (code review)

| Lens | Count | % | High |
|------|-------|---|------|
| test_quality | 18 | 51% | 9 |
| code_quality | 9 | 26% | 0 |
| security | 7 | 20% | 1 |
| domain | 1 | 3% | 0 |

test_quality at 51% exceeds the 40% dominance threshold. Unlike S33's 47% (which
reflected genuine OMR spec complexity), S32D's dominance is attributable to a
deficient plan test strategy: 9 of 10 Highs were named test-coverage gaps that
should have been specified at plan time. Code review test_quality findings at this
density indicate the plan review didn't enforce the test strategy requirement
tightly enough across 5 rounds.

## Token efficiency — full sprint view

| Phase | Rounds | Members | Total input (est) |
|-------|--------|---------|-------------------|
| Plan | 5 | 4 | ~242K tokens |
| Code | 4 | 3 | ~242K tokens |
| **Sprint total** | **9** | | **~484K tokens** |

This is approximately double the token cost of a code-only sprint at similar
scope (S32C: ~510K with 6 rounds, 4 members). The plan review added 240K tokens
and 5 rounds without producing any code. The same test strategy deficiencies that
drove 5 plan rounds also drove 9 code-review High findings — both costs trace to
the same root.

**Source tokens recovering:** 30–34% (code rounds) vs S32A's 61% peak and S32C's
33%. The sort fix is holding. **Codegraph at 20–23%** is healthy — reviewers are
verifying claims. The slight increase at R4 (23%) reflects the full tracker
state (35 findings) being referenced more heavily in convergence-checking.

## Cross-sprint token trend

| Sprint | Review | Input/mbr | Src% | CG% | Rounds |
|--------|--------|-----------|------|-----|--------|
| S27 | code | 22,803 | 24% | 19% | 4 |
| S32A | code | 35,971 | 61% | 9% | 4 |
| S32C | code | 42,519 | 33% | 43% | 6 |
| S32D | plan | 13,205 | 2% | 6% | 5 |
| S32D | code | 21,563 | 30% | 23% | 4 |
| S33 | code | 43,934 | 45% | 23% | 2 |

S32D code review (21.6K/member) is the lowest of the recent sprints, reflecting
the narrow diff scope (student auth + recording access — a focused vertical slice).
This is the right shape: a small diff reviewed efficiently. The problem was the
5 plan rounds that preceded it, not the code review quality.

## What worked

- **Complete resolution:** 100% of 35 findings, all ADDRESSED with two WONTFIX.
  No RECURRING, no REOPENED.
- **Security High caught:** F9 (bearer tokens in URL query string) is a concrete
  vulnerability that a security reviewer correctly flagged. The bypass started from
  R1, but F9 was resolved before code review began (raised in plan).
- **Codegraph usage consistent:** 20–23% across code rounds; reviewers verifying
  claims rather than asserting.
- **R4 approval:** Clean convergence at R4 with only 2 new Low findings, both
  accepted. No spurious extension.

## Structural issues

1. **5-round plan review (maximum).** Primary root cause: test strategy was
   insufficiently specified. Named test functions per deliverable are now required
   in CLAUDE.md. A plan that hits R3 in plan review should trigger an explicit
   review of the test strategy section before R4.

2. **Security bypassed from code R1.** An auth sprint should have security active
   for at least R1. If bandwidth requires bypassing, the decision should be
   recorded in the metrics with an explicit rationale (currently only
   `security_bypassed: true`).

3. **Consolidator wall times 592–850s on code R1–R3.** This is Codex throughput
   under load, not reviewer timeout. The Gemini fallback should activate
   automatically when Codex exceeds its timeout; verify the fallback is wired
   correctly in council-config.json.

4. **Double-phase sprint cost (~484K tokens, 9 rounds).** A plan with named tests
   that passes in 2 rounds, combined with a 4-round code review, would cost ~300K
   tokens. Three rounds of plan review saved ~120K tokens and would have reduced
   code-review Highs from 10 to ~1.

## Recommendations

### Process

1. **Plan review gate at R3:** If a plan review reaches R3, halt and audit the
   Test Strategy section specifically. List every deliverable and verify it has
   a named test function. Do not proceed to R4 until this is done.

2. **Auth sprints: security always active for code R1.** Bearer-token and
   session-management findings can appear in round 1 context. Budget for
   4-member R1 even if subsequent rounds drop to 3.

3. **Monitor consolidator latency.** Wall times >600s suggest Codex fallback
   to Gemini is not activating. Add a consolidator-elapsed warning to the
   metrics digest when `est_consolidator_elapsed_s > 120`.
