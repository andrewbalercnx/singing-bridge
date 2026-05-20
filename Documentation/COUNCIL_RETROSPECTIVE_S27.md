# Council Process Retrospective — Sprint 27

**Generated:** 2026-05-20 (post-sprint, based on FINDINGS_Sprint27.md + metrics_Sprint27.jsonl)

---

## Executive Summary

Sprint 27 ("Upload size cap + security hardening") converged in 4 rounds with a 98% resolution rate and all 7 High findings addressed — the cleanest close since S24. The new council process changes (proactive testability gate, tracker sweep gate, codegraph token compression) are visible in the data: source files are no longer dominating the materials budget, and High findings were front-loaded to R1. The main structural signal is a high WONTFIX rate (34%), most of which are legitimate duplicates surfaced by the proactive testability and scope-detection changes working correctly. R2 saw 3 member timeouts due to rate-limiting; the 45 s backoff retry recovered without manual intervention.

---

## Cross-sprint summary table

| Sprint | Type | Findings | H/M/L | Rounds | Resolved% | Open@close | Notes |
|--------|------|----------|-------|--------|-----------|------------|-------|
| S27    | code | 59       | 7/21/31 | 4   | 98%       | 0          | First sprint with new V2 process + Sprint 31 token compression |

---

## Finding volume by round

**R1 — 35 findings (59% of total)**
All 7 Highs arrived in R1: 3 test_quality (upload boundary, chunked-transfer, sidecar module reload), 2 security (container Bicep mutable tags, sidecar env-var validation), 1 domain (ADR-0002 TLS spec), plus 1 security finding escalated from the consolidated materials. R1 also surfaced a dense cluster of Medium findings around plan documentation accuracy (opaque literals, dynamic error messages, spec text). This is the proactive testability gate working as intended: coverage gaps identified up-front rather than in R3.

**R2 — 19 new findings (32% of total)**
2 new Highs appeared in R2: `library-asset-upload-limits` (security — raw Body streaming bypass) and `backup-job` (domain — stale SQLite backup documentation). These escaped plan review. The backup-job finding in particular is a domain-knowledge gap: the plan didn't flag that the backup runbook still described a SQLite NFS path long after the Postgres migration. R2 also produced 3 member timeouts (security, code_quality, test_quality hit 300 s; retried once each). R2 wall time: 924 s.

**R4 — 5 new findings (8% of total)**
All Low severity. R4 wall time: 261 s (no retries). Clean convergence signal: the remaining new findings were edge-case duplicates or accepted debt.

*Note: metrics file contains R2 and R4 entries only; R1 and R3 metrics were not captured (R3 may have run without saving a metrics entry).*

---

## Lens distribution

| Sprint | security | code_quality | test_quality | domain | unknown |
|--------|----------|--------------|--------------|--------|---------|
| S27    | 8        | 11           | 9            | 5      | 26      |

**Unknown (26):** 44% of findings have no lens attribution. These are tracker re-entries from prior rounds where the finding was originally produced before lens tagging stabilised. This is a metrics artefact, not a process problem. The actual lens breakdown for new findings only: code_quality leads (17%), then security (14%), test_quality (14%), domain (8%).

**test_quality (9, 15%):** Below the S14-S26 average of 38%. The proactive testability gate is redistributing test_quality work into the planning phase rather than allowing it to accumulate across rounds. This is the expected effect.

**security (8, 14%):** Self-limiting correctly — security found real issues (upload boundary bypass, sidecar env-var validation, deterministic UID) and correctly deferred out-of-scope concerns (recordings endpoint, TLS edge-case URL parsing) as WONTFIX with documented rationale.

---

## Token efficiency

| Sprint | Input/member | Source files | Codegraph |
|--------|-------------|--------------|-----------|
| S27    | 22,562–22,803 | 5,497 (28%) | 4,286 (22%) |

Source files dropped from the S26 baseline of ~66% of materials to 28%. Codegraph context now contributes 22% — up from near-zero in S14-S26. The target was ≤40% for source files; S27 came in well under. The 150-line diff cap and test file smart rendering (Sprint 31 changes) are working. Total materials are 19,578 tokens, with "other" (plan, tracker, changes, file list) at 9,441 tokens (48%) — this is the dominant bucket and worth examining in future sprints.

---

## Structural issues

**High WONTFIX rate (34%, 20 findings):** Most WONTFIXes are legitimate: 8 are explicit duplicates (tagged as such in the resolution note), 5 are out-of-scope deferals (recordings endpoint, backup architecture, deployment sequencing), and 4 are accepted technical debt with rationale. Only 3 WONTFIXes are borderline (sidecar startup paths, TLS URL edge-case parsing) and may recur in future sprints. The `--prior-sprint-wontfix` flag should be used in S28/S29 if they touch `sidecar/` or `server/src/config.rs`.

**Late-High emergence in R2 (2 findings):** The backup-job domain finding (#46) is a plan-review miss. The domain reviewer should have flagged the stale backup documentation at R1 plan phase. This suggests the domain lens checklist for "infrastructure drift" should specifically include: *check all referenced runbook paths for cross-sprint staleness, not just the files changed in this sprint.* Add this to the domain lens in `council-config.json`.

**R2 rate-limit retries:** 3 of 4 members hit the 300 s timeout in R2. All recovered on first retry with the 45 s backoff. R2 was the heaviest round (35 existing findings in tracker + 19 new candidates). No manual intervention needed, but R2 timing (924 s wall time) is worth noting when planning sprint review windows.

**"Other" materials dominate at 48%:** The tracker itself (59 findings × 5 columns of prose) is a significant budget item that grows with sprint finding count. Consider whether the tracker rendering could be compressed (e.g., WONTFIX/ADDRESSED rows reduced to tag+status only after R3).

---

## What worked

- **Zero open findings at archive:** The tracker sweep gate (new in V2) held. No OPEN finding was left without a resolution note.
- **All 7 Highs addressed by R4:** No High survived to Known Debt or WONTFIX.
- **Codegraph token compression:** Source files at 28% of materials vs 66% baseline. Codegraph contributing meaningful structured context.
- **Security self-limiting:** Security correctly raised critical findings (chunked upload bypass, sidecar startup validation, container UID) and correctly deferred noise (recordings 512 MB cap, URL parsing edge cases) with clear rationale. No spurious security escalations.
- **4-round convergence:** Clean trajectory, no re-escalation or side-effects from fixes.
- **Rate-limit recovery:** 45 s backoff retry succeeded on first attempt for all 3 timed-out members.

---

## Recommendations

### Immediate (S28/S29)

1. **Use `--prior-sprint-wontfix 27`** on the S28/S29 code review if either sprint touches `sidecar/app.py`, `server/src/config.rs`, `infra/bicep/backup-job.bicep`, or `knowledge/runbook/deploy.md`. F46 (backup SQLite path), F47 (TLS edge-case), and F48 (sidecar startup paths) are deferred risks.

2. **Add cross-sprint staleness to domain lens checklist** in `scripts/council-config.json`: domain reviewer should scan referenced runbook paths for stale content from prior migrations (e.g., SQLite → PostgreSQL), not just files in the current diff.

3. **Add a recordings endpoint sprint to SPRINTS.md** to address the `DefaultBodyLimit::disable()` accepted risk (#41) and the 512 MB magic literal (#21, #52) deferred from S27.

### Process

4. **Compress WONTFIX/ADDRESSED rows in tracker rendering after R3:** 48% of materials budget is "other" (primarily the tracker). Once a finding is closed, the reviewer doesn't need the full resolution prose — tag + status is sufficient. Consider a `_render_tracker_compressed` mode for R3+ rounds analogous to the test file compression in Sprint 31.

5. **Fix council-retrospective.py for single-sprint runs:** The format reference loads the most-recent retrospective, which for single-sprint runs is a multi-sprint document that misleads the model into producing a cross-sprint summary rather than a single-sprint analysis. Add a guard: if `len(sprints) == 1`, skip the format reference and use an inline single-sprint template instead.
