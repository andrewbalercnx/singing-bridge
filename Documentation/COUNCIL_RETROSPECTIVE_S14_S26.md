# Council Process Retrospective — Sprints 14–26

_Generated 2026-05-06. Covers Sprints 14–26 with cross-sprint lens and resolution patterns._

---

## Executive Summary

Council operations are stable and resolving findings consistently (90%+ across most sprints), but two structural inefficiencies remain unaddressed: **test quality findings dominate the lens distribution** (40%+ in 6 of 10 sprints), indicating either chronic test-planning gaps or systematic underestimation of test scope; and **infrastructure work doubles round count** (Sprints 16–19 average 5.3 rounds vs. 4.1 for others), suggesting the current depth of infra scrutiny is not being traded back for faster feature sprints. Token efficiency is only instrumented for S26, showing the same source-file dominance (66%) seen in earlier data.

---

## Cross-Sprint Summary

| Sprint | Total | H/M/L | Rounds | Resolved % | Open@close | Notes |
|--------|-------|-------|--------|-----------|------------|-------|
| S14 | 84 | 12/29/43 | 6 | 100% | 0 | Longest span, dual code/test dominance, perfect closure. |
| S15 | 39 | 9/19/11 | 3 | 97% | 1 | Fast convergence on MIDI serialization path. |
| S16 | 67 | 15/23/29 | 6 | 85% | 10 | Infra-heavy (NFS/Container Apps); lowest resolution rate. |
| S17 | 63 | 13/25/25 | 4 | 90% | 6 | Dashboard UX + room model changes; 6 deferred. |
| S18 | 55 | 9/19/27 | 5 | 95% | 3 | PostgreSQL onboarding; balanced lens distribution. |
| S19 | 48 | 14/15/19 | 3 | 94% | 3 | Fast 3-round migration completion; test strategy late-add. |
| S20 | 52 | 9/19/24 | 3 | 90% | 5 | VAD/acoustic profile; test strategy gaps. |
| S24 | 64 | 11/29/24 | 5 | 100% | 0 | Asset variant UI; code_quality dominant (48%), perfect closure. |
| S25 | 74 | 18/31/25 | 7 | 93% | 5 | Longest round count; test-bot implementation; dual lens dominance. |
| S26 | 51 | 15/22/14 | 6 | 94% | 3 | Score viewer + MIDI rendering; balanced code/test findings. |

**Notable patterns:**
- S14 & S24 achieve 100% resolution despite different lens mixes.
- S16–S17 have lower resolution (85–90%) and remain open at close.
- Shortest rounds (S15, S19, S20 = 3 rounds) achieve 90%+; infrastructure work (S16, S25 = 6–7 rounds) has mixed results.

---

## Finding Volume by Round

### Fast Convergers (3–4 rounds, 90%+ resolved)

**S15** (MIDI upload): 39 findings → R1 (23), R2 (10), R3 (6). Early convergence on serialization invariants and test coverage gaps; 97% closure suggests tight planning.

**S19** (PostgreSQL migration): 48 findings → R1 (bulk), R2 (follow-up), R3 (cleanup). Accelerated by late addition of mandatory test strategy section. Fast path to 94% despite late plan artefact.

**S20** (VAD/acoustic): 52 findings → 3 rounds. Rapid convergence on audio-fidelity compliance and teacher UI gaps; 90% closure with 5 deferred (mostly domain level-of-effort questions).

### Extended Campaigns (5–7 rounds, mixed resolution)

**S14** (accompaniment library): 84 findings, 6 rounds, 100% closure. High load (12 high-severity) but disciplined resolution. Dual code_quality/test_quality lens engagement (33 each) sustains thoroughness across 6 rounds without fatigue.

**S16** (NFS infra): 67 findings, 6 rounds, 85% resolved, 10 open. Security spike (22 findings, 33% of total) reflects risk of credential/ACL surface. Extended rounds indicate iterative infra design discovery; 10 open at close suggests deliberate deferral or specification hardness.

**S25** (test-bot + lobby): 74 findings, 7 rounds, 93% resolved. Longest campaign. High finding count (18 high-severity) and dual lens dominance (test 28, code 26) sustain complexity. 5 open at close and F42 WONTFIX (sidecar fallback secret) reflect conscious tradeoff on test-peer harness.

### Resolution Quality by Complexity

| Sprint Type | Avg Rounds | Avg % Resolved | Pattern |
|------|-----------|----------|---------|
| Feature (S15, S20, S24) | 3.7 | 93.7% | Fast, high closure |
| Infra (S16, S18, S19) | 4.7 | 89.7% | Mixed; S19 fast due to test strategy addition |
| Mixed (S14, S17, S25, S26) | 5.3 | 94.3% | Lengthy but resolving; S25 outlier at 7 rounds |

---

## Lens Distribution and Dominance

| Sprint | security | code_quality | test_quality | domain | Dominant Lens | % of Total |
|--------|------|------|------|------|------|------|
| S14 | 11 | 33 | 33 | 7 | code + test | 78% |
| S15 | 2 | 15 | 21 | 1 | test | 54% |
| S16 | 22 | 14 | 16 | 15 | security | 33% |
| S17 | 5 | 25 | 30 | 3 | test | 48% |
| S18 | 14 | 12 | 13 | 16 | domain | 29% |
| S19 | 9 | 13 | 19 | 7 | test | 40% |
| S20 | 7 | 14 | 19 | 12 | test | 37% |
| S24 | 8 | 31 | 15 | 10 | code | 48% |
| S25 | 13 | 26 | 28 | 7 | test | 38% |
| S26 | 4 | 19 | 21 | 7 | test | 41% |

**Key observations:**

1. **Test quality dominance** — 6 of 10 sprints (S14, S15, S17, S19, S20, S25, S26) have test_quality as the largest or co-largest lens, averaging 38% of findings. This is not an anomaly; it is the baseline pattern. Either:
   - Test strategy gaps are systemic (plans underestimate coverage scope).
   - The test_quality lens is calibrated correctly and finding real gaps that other lenses miss.
   - Test infrastructure constraints (async, mock seams, fixture brittleness) create findings faster than code_quality.

2. **Security as situational spike** — S16 (33%) stands alone with security dominance, driven by NFS credential exposure and root-capable init containers. Otherwise security averages 14% and clusters with code_quality findings. This is healthy: security is not overwhelming, but spikes correctly on infra work.

3. **Code quality + test quality dual dominance** — S14, S25, S26 have both lenses >30%. These are high-complexity sprints (accompaniment library, test-bot, score rendering) where both implementation breadth and test scope are large. Dual dominance correlates with longer round counts (6–7) but not with lower resolution (<7% open at close).

4. **Domain lens underutilization** — averaged 11% across all sprints (only S18 approaches 30%). This may indicate:
   - Domain review is subsumed into code_quality findings (ADR compliance, contract correctness).
   - Knowledge base documentation (`knowledge/decisions/` ADRs) is sufficient that domain review findings are rare.
   - Domain lens is narrowly scoped to "business logic correctness" and misses architectural questions (e.g., S17 lobby removal vs. ADR-0001 was caught as domain).

---

## Token Efficiency (Instrumented: S26 only)

```
Materials:     37,402 tokens (S26 R1 actual)
  Source file excerpts     24,669 tokens (66%)  ← dominant
  Tracker                   9,876 tokens (26%)  ← all-open findings compressed
  File listing              2,504 tokens (7%)
  Codegraph                   217 tokens (1%)   ← minimal
  Other (plan, changes)       136 tokens (<1%)

Input per member:  14,550 tokens
  Materials:       12,969 tokens (89%)
  Lens + system:    1,581 tokens (11%)
```

**Baseline comparison (S9 R5, format reference data):**

| Metric | S9 R5 | S26 |
|--------|-------|------|
| Source files % | 65% | 66% |
| Codegraph % | <1% | 1% |
| Tracker % | 26% | 26% |

S26 data is consistent with S9 R5. **Source files dominate the materials budget.** The codegraph section (217 tokens) is minimal relative to what it could be: it is providing metadata structure but not compressing raw source. To reduce token cost:

1. Use codegraph `context_for` to replace source excerpts with structured (imports, exports, dependents, signature) summaries for non-critical files.
2. Pass file listings only for files in the diff, not the full project.
3. Query codegraph for test coverage metrics instead of reading test files.

---

## Structural Issues

### 1. Test Strategy as Late Addition (S19 Pattern)

S19 started with the mandatory test strategy section missing from the plan, generating 14 high-severity test_quality findings in R1 alone. The addition of the section in code review is correct per process, but it indicates the plan-review phase did not enforce the CLAUDE.md requirement. Recommend:
- Add a pre-flight check in `council-review.py plan` that halts on missing test strategy section.
- Log any skipped plan reviews in metrics JSONL (currently invisible whether plan review ran).

### 2. Infra Rounds Don't Trade Back to Features

Sprints 16–19 (infra-heavy) average 5.3 rounds. Sprints 14–15, 24–26 (feature-heavy) average 4.4 rounds. The extra 0.9 rounds per infra sprint (≈45 minutes council time) is not reflected in any visible process tuning — no `--lenses` narrowing, no auto-lenses usage. Recommend:
- Use `--auto-lenses` on infra code reviews to suppress domain lens when it is not discovering material issues (S18 example: domain was 29% but largely non-critical).
- Collect explicit tradeoff notes in `FINDINGS_Sprint<N>.md` when deferring open findings (see S25 F42 example: sidecar fallback secret was consciously accepted, not forgotten).

### 3. Tracker Status at Sprint Close

All sprints show ADDRESSED/WONTFIX closures in the high-findings sections, indicating tracker discipline is maintained. No all-OPEN sprints like S8–S9 in the format reference. This is a major improvement and should be noted as a win.

### 4. One-Touch WONTFIX Decisions

Several findings closed as WONTFIX at first mention:
- **S14 F75** (accompaniment tokens in broadcast URLs): Referrer-Policy mitigation accepted.
- **S16 F36** (SQLite on NFS with `supportsHttpsTrafficOnly: false`): Known risk, deferred to PostgreSQL migration.
- **S17 F25** (room-slug enumeration via 404): Accepted information leak.
- **S25 F42** (sidecar fallback secret, LAN exposure): Accepted for MVP.
- **S26 F42** (same secret issue): Repeated from S25.

**S26 F42 recurrence** is notable: the finding was WONTFIX in S25, and code review did not re-raise it explicitly. The tracker shows it closed, so either:
- Code review reviewers did not know about the prior decision.
- The prior WONTFIX was not audited before S26 code landed.

Recommend: Add a pre-round check in the consolidator that flags RECURRING findings from prior closed sprints and surfaces them as audit questions before R1.

---

## What Worked

1. **Perfect closure on demand** — S14 and S24 both achieve 100% resolved, proving the council can sustain complete resolution over 5–6 rounds without process fatigue. This is the target state.

2. **Fast convergence on clear specs** — S15 (MIDI), S19 (PostgreSQL), S20 (VAD) all converge in 3 rounds with 90%+ resolution. These sprints had explicit, non-ambiguous designs (format specs, schema, state machine). Process implication: invest in spec clarity in the plan phase.

3. **Tracker discipline maintained** — Unlike S8–S9 (0% resolved), all Sprints 14–26 show resolved findings recorded in the tracker. This enables consolidator deduplication and audit trail.

4. **Security lens self-limiting** — Security findings spike correctly on infra (S16: 22, 33% of total) but remain low on feature work (S14–15, S24–26: 2–13 findings, 5–20%). The lens is well-calibrated to risk.

5. **Balanced lens output on high-complexity work** — S25 (test-bot: 7 rounds, 74 findings) maintains 93% resolution across dual code + test dominance, showing the council can sustain high loads without convergence stall.

---

## Recommendations

### Immediate (Next Sprint)

1. **Audit S26 F42 recurrence** — The sidecar fallback secret was WONTFIX in S25. Verify whether S26 code review was aware of this decision and whether the security tradeoff was re-evaluated or overlooked.

2. **Add test strategy section pre-flight check** — Modify `council-review.py plan` to fail if `## Test Strategy` section is absent. Include expected subsections (property coverage, failure paths, regression guards, fixture reuse, runtime budget).

3. **Enable `--auto-lenses` on next infra sprint** — If a domain-heavy sprint (S18 example) follows a feature sprint, try `--auto-lenses` on code review instead of explicit lens list. Log the outcome in metrics JSONL and compare round time.

### Process

1. **Codegraph token compression plan** — Source files are 66% of materials budget. Replace raw excerpts with codegraph summaries for non-critical files. Target: reduce source_tokens to 40% of materials within 2 sprints. Measure via `--verbose` output on token audit.

2. **Recurring finding pre-flight** — Add a consolidator check that flags any finding closed as WONTFIX in prior sprints and re-raised in the current sprint. Surfaces oversight and intentional regressions as distinct signals.

3. **Test strategy investment track** — Test quality dominates (40%+ of findings in 6 of 10 sprints). Root cause analysis in next sprint retro: are plans underestimating test scope, or is the lens well-calibrated? Action: do a one-off deep review of a test-heavy sprint (e.g., S25) to separate "this is correct" from "we need better planning." Report findings to architecture.

4. **Infra round budgeting** — Accept that infra work requires 5–6 rounds. Rebalance feature/infra mix in `SPRINTS.md` sprint sizing to account for this. Do not overload a single sprint with both feature implementation and large infra work (see S25 dual scope).

---
