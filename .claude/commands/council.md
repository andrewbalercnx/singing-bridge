Run a council review directly. Thin wrapper around `./scripts/council-review.py`.

**Arguments:** `plan|code|tests N "title" [flags]`

- First arg: review type — `plan`, `code`, or `tests`
- `N` — sprint number
- `"title"` — sprint title string
- Remaining args are passed through to `council-review.py`

## What this runs

```
./scripts/council-review.py <type> N "title" [flags]
```

Reviewers diff against `.sprint-base-commit-N`. For `code` and `tests` reviews, **commit your changes first** — untracked files are rejected unless `--allow-untracked` is passed.

## Common flags

| Flag | Effect |
|------|--------|
| `--auto-lenses` | Select lenses from diff content (always includes security + code_quality) |
| `--lenses a,b` | Restrict to named lenses; requires `--allow-no-security` if security omitted |
| `--large-diff` | Override the 25-file diff gate (recorded in metrics) |
| `--verbose` | Per-member timing + full header block for debugging hung reviewers |
| `--allow-untracked` | Include untracked files (pre-commit approach review only) |

## Examples

```
/council plan 34 "Student portal auth"
/council code 34 "Student portal auth"
/council code 34 "Student portal auth" --auto-lenses
/council code 34 "Student portal auth" --lenses security,code_quality --allow-no-security
/council tests 34 "Student portal auth"
/council code 34 "Student portal auth" --large-diff
```

See `scripts/council-config.json` for tuning: `large_diff_threshold`, member timeouts, consolidator model.
