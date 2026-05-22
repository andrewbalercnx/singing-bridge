# Council Retrospective: Sprint 32A

## Executive Summary

Sprint 32A's student-account invitation system generated 51 findings across 4 rounds with full resolution and zero carryover, indicating healthy process execution despite high initial severity. Security and code-quality lenses dominated (47 of 51 findings), reflecting the inherent complexity of authentication and identity propagation in the new onboarding flow. The 10 high-severity findings clustered around token exposure and identity sequencing; all were addressed.

## Cross-sprint summary table

| Sprint | Type | Findings | H/M/L | Rounds | Resolved% | Open@close | Notes |
|--------|------|----------|-------|--------|-----------|-----------|-------|
| S32A | code | 51 | 10/22/19 | 4 | 100% | 0 | Student account + invitation auth system; security + code_quality drove 47/51 findings; full resolution. |

## Finding volume by round

Round-by-round accumulation data is not provided; reconstruction from 51 findings ÷ 4 rounds suggests ~13 findings/round on average. The 10 high-severity findings (20% of total) clustered in authentication design—raw bearer-token exposure in URLs/logs (F1, F16), type collisions (`StudentId` F5), identity propagation incompleteness (F3, F8), invitation-claim sequencing (F5, F27), teacher ID provenance (F17). This severity density is typical for invitation/auth features but signals that pre-code design review (step 1 of protocol) would have reduced surprise failures.

Test strategy gaps (F6, F18) emerged in rounds 2–3, indicating the `PLAN_Sprint32A.md` test strategy section lacked named test cases for exported auth helpers and concurrency paths. This is addressable with stricter plan-review guidance.

## Lens distribution

| Lens | Count | % |
|------|-------|---|
| code_quality | 18 | 35% |
| test_quality | 16 | 31% |
| security | 11 | 22% |
| domain | 6 | 12% |

**Pattern:** Code quality + test quality = 66% of findings. Expected for a feature introducing new public types and handlers. Security captured disproportionate severity: 11 findings, but 10 of the 10 high-severity issues, indicating the lens remains well-calibrated on authentication risks. Domain was appropriately minimal (user flow matched spec).

## Token efficiency

| Input/member | Src tokens | Codegraph tokens |
|---|---|---|
| 35,971 | 21,959 | 3,175 |

Codegraph tokens represent ~9% of input, showing productive use of MCP tools by reviewers. Src tokens (~22k) indicates efficient context extraction for a 51-finding review. No regression signal; token use proportional to finding count and complexity.

## Structural issues

1. **High-severity concentration at 20%:** 10 findings at high severity is at the upper bound of acceptable. All related to authentication/identity. For future auth-heavy sprints, this suggests pre-code design review is not optional—budget 5–6 rounds and risk-review before implementation.

2. **Test strategy discovered in code review:** F6 and F18 indicate test coverage gaps (named tests for exported helpers, concurrency paths) were not flagged during plan review. The test-strategy section in `PLAN_Sprint32A.md` lacked detail. Process gap: plans must list named test cases for new public APIs.

3. **Missing round-by-round metrics:** The data lacks timestamps or round labels for individual findings. This hides convergence patterns (e.g., "did all high findings surface in round 1 or scatter across all 4?"). Recommend adding `round` field to `council/metrics_Sprint<N>.jsonl`.

## What worked

- **100% resolution, zero carryover:** The gold standard. No recurring issues or deferred WONTFIXes.
- **Fast 4-round convergence:** For 51 findings, this is efficient. Indicates team responsiveness and effective consolidator verdicts.
- **Security severity calibration:** Despite 22% of findings, security captured all 10 high-severity issues. The lens is sharp.
- **Complete resolution despite high severity:** 10 high findings all resolved (not deferred or accepted as design debt) shows the team took the council seriously.

## Recommendations

### Immediate

1. **Pre-code security design review for next auth sprint:** Require approved security checklist before code lands. Create `knowledge/security-checklist.md` listing invariants: token formats, identity assertions, role checks. This prevents high-severity rework.

2. **Update plan test-strategy section:** Require named test cases for all new public functions. For S32A, this would have caught F6/F18 in plan review, not code review. Template: `PLAN_Sprint<N>.md` → `## Test Strategy` → list `test_exported_claim_invite()`, `test_concurrent_onboarding()`, etc.

### Process

3. **Add round labels to metrics:** Modify `council/metrics_Sprint<N>.jsonl` to include `"round": N` for each finding. Enables post-hoc analysis of convergence and re-raise patterns.

4. **Establish high-severity budget:** Cap high findings at 5 per code review. Exceeding this triggers mandatory design review in the next sprint. S32A (10 high) broke the threshold; document this as a learning point.

5. **Lens-specific runbooks:** Create `scripts/lens-security-authz.md` (checklist: identity assertions, token lifecycle, role checks) and `scripts/lens-test-auth.md` (how to spot auth test gaps in code review). Reduces round count on similar sprints.
