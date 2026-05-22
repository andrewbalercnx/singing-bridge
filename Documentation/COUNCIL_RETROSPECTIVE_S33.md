# Council Process Retrospective — Sprint 33

## Executive Summary

Sprint 33 (OMR state machine + council instrumentation) produced 75 findings in a single
code-review round and was approved, but closed with 5 OPEN findings — a tracker sweep gate
violation. test_quality dominated (47% of findings), reflecting genuine spec gaps in the
OMR worker design and newly-shipped council tooling. Token cost rose to 43,934 per member
(source tokens 19,590), consistent with a large mixed sprint.

## Cross-sprint summary table

| Sprint | Type | Findings | H/M/L | Rounds | Resolved% | Open@close | Notes |
|--------|------|----------|-------|--------|-----------|------------|-------|
| S33 | code | 75 | 14/35/26 | 1 (R2) | 93% | 5 | Tracker gate violated: APPROVED with 5 OPEN; 46s elapsed (anomalous) |

## Finding volume by round

Only one code-review round ran (recorded as R2 — R1 was the plan review for this sprint).
Elapsed time was 46 seconds, which is anomalously fast for a 75-finding sprint; likely a
partial or cached run. All 75 findings were raised in this single round. With no prior
code-round tracker to compare against, trajectory data is not available.

**Pattern:** Single-round approval with residual OPEN findings is a convergence shortcut,
not genuine convergence. The 5 open items should have triggered CHANGES_REQUESTED per the
tracker sweep gate.

## Lens distribution

| Sprint | security | code_quality | test_quality | domain |
|--------|----------|--------------|--------------|--------|
| S33    | 11 (15%) | 23 (31%)     | 35 (47%)     | 6 (8%) |

test_quality exceeds the 40% dominance threshold. Sprint 33 combined OMR state-machine
work (genuinely hard to specify in tests) with council tooling additions (the new TDD
red-phase gate, ledger update script) that were reviewed by the same test_quality lens.
The council tooling itself generated findings F72 (`_summarise_sprint` 104 lines) and F74
(`_build_red_phase_report` 69 lines) — both left OPEN at close.

Domain findings (8%) were low given the OMR migration work; two migration-collision
findings (F1, F43) were the most consequential domain catches.

## Token efficiency

| Sprint | Input/member | Src tokens | Codegraph tokens |
|--------|-------------|------------|-----------------|
| S33    | 43,934      | 19,590     | 10,185          |

Source tokens (19,590 / 45% of materials) remain elevated vs. the S27 baseline (5,497 /
28%). The test-files-first sort fix shipped this sprint and should reduce this for S34+
when test files dominate the diff. Codegraph at 10,185 (23%) is higher than S32A (10%),
suggesting reviewers made effective use of the semantic index.

## Structural issues

1. **Tracker sweep gate violated.** Five findings (F71–F75) remained OPEN when the
   consolidator issued APPROVED. Two are Medium, three Low. The consolidator's own lens
   (rule 5) requires CHANGES_REQUESTED when any OPEN finding has no resolution note. This
   was not enforced. The 5 findings need explicit disposition before S34.

2. **Single code-review round at 46 seconds.** A full parallel council run for this
   sprint size normally takes 3–7 minutes. The 46s elapsed suggests the run may have been
   truncated, partially cached, or hit a rate-limit bypass. Verify the R2 review file is
   complete and that all 4 members contributed.

3. **Test specification gaps survived plan review.** F3, F4, F6, F27, F54–F56 are
   test-coverage issues that should have been flagged during plan review (the Test Strategy
   section). This is the same pattern as S32A — aspirational test strategies not tied to
   named tests per behaviour.

4. **Migration collision not caught in plan review.** F1 and F43 (migration number
   collisions) were caught in code review by domain. The plan review should include a
   domain pre-flight that queries `server/migrations/*.sql` for sequence conflicts.

## What worked

- **All 14 High findings addressed.** Zero escaped Highs is the primary quality signal.
- **Fast convergence on the 14 Highs** despite a broad sprint scope (OMR + council
  tooling + auth cleanup).
- **Codegraph usage increased** (10K tokens vs 3K in S32A) — reviewers are querying
  before asserting, per the lens instructions.
- **New instrumentation committed this sprint** (findings-archive un-gitignored,
  council-ledger.jsonl, metrics staged at archive time) will benefit retrospectives from
  S34 onwards.

## Recommendations

### Immediate

1. **Resolve the 5 OPEN findings before S34 begins.** Assign each to ADDRESSED, WONTFIX,
   or carry forward to S34 backlog:
   - F71 (Medium): domain lens placeholder in council-config.json — update the singing-
     bridge config to use the project-specific domain lens (not the bootstrap template).
   - F72 (Medium): `_summarise_sprint` 104 lines — extract aggregation helpers.
   - F73 (Low): `student_magic_links` expiry cleanup — schedule or WONTFIX with TTL note.
   - F74 (Low): `_build_red_phase_report` 69 lines — acceptable given new code; WONTFIX.
   - F75 (Low): `healthz_worker_dead` sleep — replace with `yield_now` or WONTFIX.

2. **Verify the R2 review was complete.** Check `REVIEW_Sprint33.md` for all 4 member
   sections. If any member returned UNAVAILABLE, that explains the 46s elapsed and the
   gate miss.

### Process

1. **Domain migration pre-flight in plan review.** Add a checklist item to the "Sprint N"
   plan process: before requesting plan review, run
   `ls server/migrations/ | sort` and confirm the next migration number is not already
   taken. This is a 10-second check that would prevent F1/F43-class findings.

2. **Test strategy: named tests per behaviour, not aspirational prose.** The plan's Test
   Strategy section should enumerate test function names (or at minimum test scenarios)
   matched 1:1 to each plan deliverable. Aspirational bullets ("test the happy path") do
   not constitute a strategy the test_quality reviewer can verify.

3. **Tracker sweep gate enforcement.** The consolidator approved with OPEN findings. Add
   a post-consolidation check to `council-review.py` that reads the FINDINGS tracker and
   refuses to write APPROVED if any finding is still OPEN — making the gate mechanical
   rather than relying on the model following its own instructions.
