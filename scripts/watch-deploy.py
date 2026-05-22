#!/usr/bin/env python3
# File: scripts/watch-deploy.py
# Purpose: Watch the GitHub Actions CI run for the current HEAD commit and
#   print a compact failure summary. Used in the sprint Complete process to
#   catch CI regressions before moving to the next sprint.
# Role: CLI tool — standalone invocation, no library imports from this repo.
# Exports: (none)
# Last updated: Sprint 33 (2026-05-22) -- initial implementation

"""
Usage:
    python3 scripts/watch-deploy.py [--sha SHA] [--max-wait N] [--repo OWNER/REPO]

Options:
    --sha SHA        Commit SHA to watch (default: git HEAD).
    --max-wait N     Seconds to wait for the run to appear on GitHub (default: 120).
    --repo           GitHub repo slug (default: auto-detected from git remote).

Exit codes:
    0  Run succeeded (all jobs green).
    1  Run failed — failure summary printed to stdout.
    2  Run not found within --max-wait seconds.
    3  gh CLI not available or not authenticated.
"""

import argparse
import json
import re
import subprocess
import sys
import time


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

def _run(cmd: list[str], *, check: bool = True, capture: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, capture_output=capture, text=True, check=check)


def _strip_ansi(text: str) -> str:
    return re.sub(r"\x1b\[[0-9;]*[mGKHF]", "", text)


def _gh(*args: str, check: bool = True) -> str:
    result = _run(["gh"] + list(args), check=check)
    return result.stdout


def _detect_repo() -> str:
    try:
        out = _run(["git", "remote", "get-url", "origin"]).stdout.strip()
        # git@github.com:owner/repo.git  or  https://github.com/owner/repo.git
        m = re.search(r"[:/]([^/]+/[^/]+?)(?:\.git)?$", out)
        if m:
            return m.group(1)
    except subprocess.CalledProcessError:
        pass
    return ""


def _head_sha() -> str:
    return _run(["git", "rev-parse", "HEAD"]).stdout.strip()


# ---------------------------------------------------------------------------
# Run discovery
# ---------------------------------------------------------------------------

def _find_run(repo: str, sha: str, max_wait: int) -> dict | None:
    """Poll until a workflow run for `sha` appears on GitHub, or timeout.

    Matches by SHA prefix (supports both short and full SHAs). Lists the
    20 most recent runs and filters; this avoids the gh CLI --commit flag
    which requires an exact full SHA.
    """
    sha_prefix = sha.lower()
    deadline = time.monotonic() + max_wait
    poll = 8
    while True:
        raw = _gh(
            "run", "list",
            "--repo", repo,
            "--limit", "20",
            "--json", "databaseId,status,conclusion,workflowName,event,headSha",
            check=False,
        )
        try:
            runs = json.loads(raw)
        except json.JSONDecodeError:
            runs = []
        matching = [r for r in runs if r.get("headSha", "").lower().startswith(sha_prefix)]
        if matching:
            # Prefer push/workflow_dispatch over pull_request
            for r in matching:
                if r.get("event") in ("push", "workflow_dispatch"):
                    return r
            return matching[0]
        remaining = int(deadline - time.monotonic())
        if remaining <= 0:
            break
        print(f"  Waiting for CI run to appear... ({remaining}s remaining)", flush=True)
        time.sleep(min(poll, remaining))
    return None


# ---------------------------------------------------------------------------
# Failure summariser
# ---------------------------------------------------------------------------

_NEXTEST_FAIL = re.compile(r"FAIL\s+\[\s*[\d.]+s\]\s+\([\d/]+\)\s+(\S+)\s+(\S+)")
_PANIC_LINE = re.compile(r"thread '.*?' panicked at (.+):(\d+):\d+:")
_ASSERTION_LEFT = re.compile(r"left:\s+(.+)")
_ASSERTION_RIGHT = re.compile(r"right:\s+(.+)")
_DB_ERROR = re.compile(r'PgDatabaseError \{[^}]*message: \\"([^\\"]+)\\"')


def _extract_failure_summary(log: str) -> str:
    """Parse raw CI log into a compact human-readable failure summary."""
    log = _strip_ansi(log)
    lines = log.splitlines()

    # Collect nextest FAIL lines (deduplicated, preserving first-seen order)
    seen: set[str] = set()
    failed_tests: list[str] = []
    for line in lines:
        m = _NEXTEST_FAIL.search(line)
        if m:
            key = f"{m.group(1)} {m.group(2)}"
            if key not in seen:
                seen.add(key)
                failed_tests.append(key)

    # For each failed test, try to extract the immediate cause
    causes: dict[str, list[str]] = {}
    current_test = None
    for line in lines:
        # Detect which test section we're in
        for ft in failed_tests:
            parts = ft.split()
            if len(parts) == 2 and parts[1] in line and "panicked" not in line:
                current_test = ft
                break
        if current_test:
            m = _PANIC_LINE.search(line)
            if m:
                causes.setdefault(current_test, []).append(f"  panicked at {m.group(1)}:{m.group(2)}")
            m = _ASSERTION_LEFT.search(line)
            if m:
                causes.setdefault(current_test, []).append(f"  left:  {m.group(1).strip()}")
            m = _ASSERTION_RIGHT.search(line)
            if m:
                causes.setdefault(current_test, []).append(f"  right: {m.group(1).strip()}")
            m = _DB_ERROR.search(line)
            if m:
                causes.setdefault(current_test, []).append(f"  db error: {m.group(1)}")

    parts = []
    if failed_tests:
        parts.append(f"Failed tests ({len(failed_tests)}):")
        for ft in failed_tests:
            parts.append(f"  FAIL  {ft}")
            for cause in causes.get(ft, []):
                parts.append(cause)
    else:
        # Fallback: last 20 non-empty lines
        tail = [l for l in lines if l.strip()][-20:]
        parts.append("(No nextest FAIL lines found — raw tail:)")
        parts.extend(tail)

    return "\n".join(parts)


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Watch GitHub Actions CI for current HEAD.")
    parser.add_argument("--sha", default=None, help="Commit SHA (default: git HEAD)")
    parser.add_argument("--max-wait", type=int, default=120, metavar="N",
                        help="Seconds to wait for run to appear (default: 120)")
    parser.add_argument("--repo", default=None, help="GitHub repo slug (default: auto-detect)")
    ns = parser.parse_args(argv)

    # Check gh is available
    try:
        _run(["gh", "auth", "status"], check=True)
    except (FileNotFoundError, subprocess.CalledProcessError):
        print("ERROR: gh CLI not available or not authenticated. Run: gh auth login", file=sys.stderr)
        return 3

    sha = ns.sha or _head_sha()
    repo = ns.repo or _detect_repo()
    if not repo:
        print("ERROR: could not detect GitHub repo from git remote. Use --repo owner/repo.", file=sys.stderr)
        return 3

    print(f"  Watching CI for {repo}@{sha[:8]}...")

    run = _find_run(repo, sha, ns.max_wait)
    if not run:
        print(f"\nERROR: No CI run found for {sha[:8]} within {ns.max_wait}s.", file=sys.stderr)
        print("  The push may not have triggered a workflow, or GitHub is slow.", file=sys.stderr)
        print(f"  Check manually: gh run list --repo {repo} --limit 5", file=sys.stderr)
        return 2

    run_id = run["databaseId"]
    print(f"  Run #{run_id} ({run['workflowName']}) — watching...", flush=True)

    # Stream until completion
    result = subprocess.run(
        ["gh", "run", "watch", str(run_id), "--repo", repo, "--exit-status"],
        check=False,
    )

    if result.returncode == 0:
        print(f"\n  CI PASSED — run #{run_id}")
        return 0

    # Fetch failure logs
    print(f"\n  CI FAILED — run #{run_id}")
    print("  Fetching failure details...", flush=True)
    log_result = subprocess.run(
        ["gh", "run", "view", str(run_id), "--repo", repo, "--log-failed"],
        capture_output=True, text=True, check=False,
    )
    raw_log = log_result.stdout + log_result.stderr
    summary = _extract_failure_summary(raw_log)

    print()
    print("=" * 70)
    print("CI FAILURE SUMMARY")
    print("=" * 70)
    print(summary)
    print("=" * 70)
    print(f"\n  Full logs: gh run view {run_id} --repo {repo} --log-failed")
    print(f"  Web view:  gh run view {run_id} --repo {repo} --web")
    return 1


if __name__ == "__main__":
    sys.exit(main())
