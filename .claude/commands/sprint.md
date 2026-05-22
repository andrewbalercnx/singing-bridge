Start and run a sprint through plan review, implementation, and council code review.

**Arguments:** `N [--tdd] [--human-review]`

- `N` — sprint number (required)
- `--tdd` — TDD flow: write failing tests first, council-review tests phase, then implement
- `--human-review` — show PLAN + REVIEW summaries for human approval before acting on verdicts

When the code review is APPROVED, run `/complete N [--deploy]` to close out the sprint.

## Setup

1. Set human-review mode: write `on` to `memory/human-review-mode` if `--human-review` was passed; write `off` if it was not.
2. Read `SPRINTS.md` — confirm goal, deliverables, exit criteria for sprint N.
3. **User Outcome gate**: verify you can answer all three User Outcome questions (see CLAUDE.md "Mandatory User Outcome section"). Source answers from `SPRINTS.md` and `knowledge/`. If any answer is absent or unclear, **stop and ask the human** — do not infer or invent.
4. `python3 scripts/index-codebase.py --incremental`
5. `codegraph_context_for` on key files identified in the sprint goal.

## Plan

6. Draft `PLAN_SprintN.md` with all mandatory sections (see CLAUDE.md for full specs):
   - `## User Outcome` — three questions answered
   - Problem statement + spec refs
   - Current State (from codegraph)
   - Proposed solution with alternatives
   - Component-by-component design with file paths
   - `## Test Strategy` — named test functions per deliverable
   - Risks and mitigations
7. `./scripts/council-review.py plan N "title"`
8. Iterate on plan feedback until `APPROVED`.

## Implementation — standard (no --tdd)

9. Implement all deliverables.
10. **Commit before code review** — reviewers diff against `.sprint-base-commit-N`; untracked files are rejected.
11. `./scripts/council-review.py code N "title"`
12. Iterate until `APPROVED`. Then run `/complete N`.

## Implementation — TDD (--tdd)

9. Write **failing tests only**. No implementation. Commit. Every introduced test must be red.
10. `./scripts/council-review.py tests N "title"`
    Gate: any new test that passes before implementation is a [High] finding.
    Gate: any existing test that now fails is a [High] regression finding.
11. Iterate on tests feedback until `APPROVED`.
12. Write implementation (green phase). Every test from step 9 must now pass. Commit.
13. `./scripts/council-review.py code N "title"`
14. Iterate until `APPROVED`. Then run `/complete N`.

**--tdd is appropriate for:** algorithmic logic, HTTP handlers, pure-Rust modules, auth flows.
**Avoid --tdd for:** UI/JS, infra/Bicep, WebRTC protocol changes, one-off migrations.
