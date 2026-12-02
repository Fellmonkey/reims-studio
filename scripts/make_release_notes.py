#!/usr/bin/env python3
"""Aggregate per-build engine changelogs into a one-line-per-build timeline.

Every engine build publishes its own ``CHANGELOG-<build-id>.md`` asset with the
commit range it covered (that file is machine-readable by the launcher). The
GitHub release notes are a short timeline: one line per build with its build
time, build id, the number of engine commits and the commit range. The full
changelog stays in the release asset.
"""

from __future__ import annotations

import argparse
import logging
import re
from pathlib import Path

from release_tools import ReleaseError, atomic_write_text, run

LOGGER = logging.getLogger("make_release_notes")

_RANGE_RE = re.compile(r"^Range:\s*(.+)$")
_GENERATED_RE = re.compile(r"^Generated:\s*(.+)$")
_COMMIT_SECTION_RE = re.compile(r"^## [0-9a-f]{12} · ")
_METADATA_MAX_LINES = 12


def summary(path: Path) -> tuple[str, str, str, int]:
    """Reads ``(build id, generated, range, commit count)`` from a changelog.

    Only the header and the count of commit sections are used; commit bodies
    stay in the asset and are never copied into the release notes.
    """
    build_id = path.name.removeprefix("CHANGELOG-").removesuffix(".md")
    if not build_id:
        raise ReleaseError(f"empty build id in {path}")
    lines = path.read_text(encoding="utf-8").splitlines()
    if not lines:
        raise ReleaseError(f"changelog is empty: {path}")
    commit_range = ""
    generated = ""
    commits = 0
    for index, line in enumerate(lines):
        stripped = line.strip()
        if index < _METADATA_MAX_LINES:
            match = _RANGE_RE.match(stripped)
            if match:
                commit_range = match.group(1).strip()
            match = _GENERATED_RE.match(stripped)
            if match:
                generated = match.group(1).strip()
        if _COMMIT_SECTION_RE.match(stripped):
            commits += 1
    return build_id, generated, commit_range, commits


def collect(changelogs: Path) -> list[tuple[str, str, str, int]]:
    """Returns per-build summaries sorted newest build first."""
    entries: list[tuple[str, str, str, int]] = []
    if changelogs.is_dir():
        for path in sorted(changelogs.glob("CHANGELOG-*.md")):
            entries.append(summary(path))
    if not entries:
        raise ReleaseError(f"no per-build changelogs in {changelogs}")
    entries.sort(key=lambda entry: entry[0], reverse=True)
    return entries


def render(entries: list[tuple[str, str, str, int]]) -> str:
    """Formats a one-line-per-build timeline for the release notes."""
    lines = ["# Engine release timeline", ""]
    for build_id, generated, commit_range, commits in entries:
        line = f"- {generated} — build `{build_id}`"
        if commits:
            line += f" ({commits} engine commit{'s' if commits != 1 else ''}, {commit_range})"
        elif commit_range:
            line += f" ({commit_range})"
        lines.append(line)
    lines.append("")
    return "\n".join(lines)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--changelogs", required=True, type=Path, help="directory with CHANGELOG-<build-id>.md files"
    )
    parser.add_argument("--output", required=True, type=Path, help="release notes path (written atomically)")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    entries = collect(args.changelogs)
    atomic_write_text(args.output, render(entries))
    LOGGER.info("aggregated %d build changelog(s) into %s", len(entries), args.output)
    return 0


if __name__ == "__main__":
    run(main)
