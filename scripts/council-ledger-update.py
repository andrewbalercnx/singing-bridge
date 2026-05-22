#!/usr/bin/env python3
"""File: scripts/council-ledger-update.py

Purpose: Maintain Documentation/council-ledger.jsonl — one JSON line per
sprint, containing key council metrics for cross-sprint analysis and
retrospective generation.

Role:
  Called automatically by archive-plan.sh at sprint close. Also supports
  --all to backfill from the findings-archive. Reads FINDINGS_Sprint<N>.md
  for finding detail and council/metrics_Sprint<N>.jsonl for token/timing
  data. Writes/updates a single line in council-ledger.jsonl, sorted by
  sprint number. Metrics are taken from the last (highest-round) row in the
  JSONL, which reflects the final state at convergence.

Exports: None (CLI only)
Depends: pathlib, re, json, sys, argparse
Last updated: Sprint 33 (2026-05-22) -- initial implementation
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

_REPO_ROOT = Path(__file__).resolve().parent.parent
_FINDINGS_DIR = _REPO_ROOT / "Documentation" / "findings-archive"
_COUNCIL_DIR = _REPO_ROOT / "council"
_LEDGER_PATH = _REPO_ROOT / "Documentation" / "council-ledger.jsonl"


# ---------------------------------------------------------------------------
# Sprint sort key
# ---------------------------------------------------------------------------

def _sprint_key(sprint_id: str) -> tuple:
    m = re.match(r"^(\d+)([A-Za-z]*)$", sprint_id)
    if m:
        return (int(m.group(1)), m.group(2).upper())
    return (0, sprint_id)


# ---------------------------------------------------------------------------
# Data loading (mirrors council-retrospective.py)
# ---------------------------------------------------------------------------

def _load_findings(sprint: str) -> list[dict]:
    path = _FINDINGS_DIR / f"FINDINGS_Sprint{sprint}.md"
    if not path.exists():
        return []
    rows = []
    for line in path.read_text().splitlines():
        if not re.match(r"\|\s*\d+\s*\|", line):
            continue
        cols = [c.strip() for c in line.split("|")[1:-1]]
        if len(cols) < 7:
            continue
        rows.append({
            "id": cols[0],
            "round": cols[1],
            "severity": cols[2],
            "lens": cols[3],
            "tag": cols[4],
            "finding": cols[5],
            "status": cols[6],
            "resolution": cols[7] if len(cols) > 7 else "",
        })
    return rows


_REVIEW_TYPE_PRIORITY = {"code": 2, "tests": 1, "plan": 0}


def _load_metrics_last_row(sprint: str) -> dict:
    """Return the authoritative final-round metrics row for a sprint.

    When both plan and code (or tests) rows exist, prefer the code/tests
    row — it reflects the final state of the implementation. Within a
    review type, take the highest round number.
    """
    path = _COUNCIL_DIR / f"metrics_Sprint{sprint}.jsonl"
    if not path.exists():
        return {}
    best: dict = {}
    for line in path.read_text().splitlines():
        line = line.strip()
        if not line or "_schema" in line:
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        row_priority = _REVIEW_TYPE_PRIORITY.get(row.get("review_type", "plan"), 0)
        best_priority = _REVIEW_TYPE_PRIORITY.get(best.get("review_type", "plan"), 0)
        if row_priority > best_priority:
            best = row
        elif row_priority == best_priority and row.get("round", 0) >= best.get("round", 0):
            best = row
    return best


# ---------------------------------------------------------------------------
# Ledger I/O
# ---------------------------------------------------------------------------

def _load_ledger() -> dict[str, dict]:
    """Return existing ledger as dict keyed by sprint id."""
    if not _LEDGER_PATH.exists():
        return {}
    entries: dict[str, dict] = {}
    for line in _LEDGER_PATH.read_text().splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            entry = json.loads(line)
            entries[entry["sprint"]] = entry
        except (json.JSONDecodeError, KeyError):
            continue
    return entries


def _write_ledger(entries: dict[str, dict]) -> None:
    """Write ledger sorted by sprint number."""
    sorted_keys = sorted(entries.keys(), key=_sprint_key)
    _LEDGER_PATH.parent.mkdir(exist_ok=True)
    with _LEDGER_PATH.open("w", encoding="utf-8") as fh:
        for key in sorted_keys:
            fh.write(json.dumps(entries[key], separators=(",", ":")) + "\n")


# ---------------------------------------------------------------------------
# Entry construction
# ---------------------------------------------------------------------------

def _build_entry(sprint: str, title: str, findings: list[dict], metrics: dict) -> dict:
    by_sev: dict[str, int] = {}
    by_lens: dict[str, int] = {}
    by_status: dict[str, int] = {}
    max_round = 0

    for f in findings:
        sev = f["severity"]
        by_sev[sev] = by_sev.get(sev, 0) + 1
        lens = f["lens"]
        by_lens[lens] = by_lens.get(lens, 0) + 1
        status = f["status"]
        by_status[status] = by_status.get(status, 0) + 1
        m = re.match(r"R(\d+)", f["round"])
        if m:
            max_round = max(max_round, int(m.group(1)))

    total = len(findings)
    resolved = (
        by_status.get("ADDRESSED", 0)
        + by_status.get("WONTFIX", 0)
        + by_status.get("VERIFIED", 0)
    )
    resolved_pct = round(resolved / total * 100) if total else None

    # Prefer metrics-sourced counts for round number (covers plan-phase sprints
    # where findings aren't filed per round).
    rounds = metrics.get("round", max_round) or max_round

    entry: dict = {
        "sprint": sprint,
        "title": title,
        "archived": _today(),
        "review_type": metrics.get("review_type", "?"),
        "total": total,
        "high": by_sev.get("High", 0),
        "medium": by_sev.get("Medium", 0),
        "low": by_sev.get("Low", 0),
        "rounds": rounds,
        "resolved_pct": resolved_pct,
        "open_at_close": by_status.get("OPEN", 0),
        "by_lens": by_lens,
        "by_status": by_status,
    }

    # Token fields — only include when metrics are available
    for field in (
        "est_input_tokens_per_member",
        "est_mat_source_files_tokens",
        "est_mat_codegraph_tokens",
    ):
        val = metrics.get(field)
        if val is not None:
            entry[field] = val

    return entry


def _today() -> str:
    from datetime import date
    return date.today().isoformat()


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def _update_sprint(sprint: str, title: str) -> None:
    findings = _load_findings(sprint)
    metrics = _load_metrics_last_row(sprint)

    if not findings and not metrics:
        print(
            f"  WARNING: no findings or metrics found for Sprint {sprint}",
            file=sys.stderr,
        )

    entries = _load_ledger()
    existing_title = entries.get(sprint, {}).get("title", "")
    resolved_title = title or existing_title

    entries[sprint] = _build_entry(sprint, resolved_title, findings, metrics)
    _write_ledger(entries)
    print(f"  Ledger updated for Sprint {sprint} ({len(entries)} total entries)")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Update council-ledger.jsonl for one or all sprints."
    )
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--sprint", "-s", help="Sprint identifier, e.g. 27 or 32A")
    group.add_argument("--all", action="store_true", help="Backfill all sprints with findings files")
    parser.add_argument("--title", default="", help="Sprint title (stored in ledger entry)")
    ns = parser.parse_args()

    if ns.all:
        sprints = sorted(
            {
                re.sub(r"FINDINGS_Sprint(.+)\.md", r"\1", p.name)
                for p in _FINDINGS_DIR.glob("FINDINGS_Sprint*.md")
            },
            key=_sprint_key,
        )
        if not sprints:
            print("  No findings files found in findings-archive/", file=sys.stderr)
            return 1
        for sprint in sprints:
            _update_sprint(sprint, "")
    else:
        _update_sprint(ns.sprint, ns.title)

    return 0


if __name__ == "__main__":
    sys.exit(main())
