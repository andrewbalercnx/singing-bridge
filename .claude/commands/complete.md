Close out a completed sprint: verify deliverables, update docs, archive, push, optionally watch CI.

**Arguments:** `N [--deploy]`

- `N` — sprint number (required)
- `--deploy` — after pushing, run `python3 scripts/watch-deploy.py` and iterate on CI failures up to 3 times

**Step 0 is mandatory and must not be skipped.**

0. `python3 scripts/check-sprint-completion.py N` — confirm every plan deliverable is implemented. For any unimplemented item, record an explicit descope reason before proceeding. Do not move to step 1 until this is done.
1. Update `SPRINTS.md` — mark sprint N complete.
2. Update `knowledge/` for anything that shifted this sprint.
3. Re-read every file touched this sprint. Update Purpose/Role/Exports/Depends/Invariants if they drifted; set `Last updated` to the current sprint. Note: the PostToolUse hook only bumps `Last updated` on Write/Edit — files only read or added via git merge need manual updates.
4. `./scripts/check-headers.py --sprint N --strict` — must exit 0. Fix stale files and re-run until clean.
5. If `FINDINGS_SprintN.md` exists: review for council-process inefficiencies; update `scripts/council-config.json` if needed. If digest is enabled: `python3 scripts/findings-digest.py`.
6. Confirm every finding has a non-OPEN status (ADDRESSED, WONTFIX, or VERIFIED) with a resolution note.
7. `./scripts/archive-plan.sh N "title"`
8. Commit and push.
9. If `--deploy`: `python3 scripts/watch-deploy.py` — polls GitHub Actions for the HEAD commit, streams the run, prints a compact failure summary on exit 1. Iterate on failures up to **3 times** before escalating. Exit code 2 (run not found) is safe to retry once after 60s.
