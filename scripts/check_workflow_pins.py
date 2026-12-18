#!/usr/bin/env python3
"""Checks that every GitHub Actions reference is pinned to a commit SHA.

A tag such as ``actions/checkout@v4`` is mutable: whoever controls the action
repository can move it and run different code with this repository's token.
The workflows therefore pin the full 40-character commit SHA with the tag in
a comment, and Dependabot keeps the pins fresh. ``actionlint`` validates the
workflow syntax but not the pinning, so this script does.

Local references (``uses: ./...``) and Docker actions (``uses:
docker://...``) are exempt.

Usage::

    python scripts/check_workflow_pins.py
"""

from __future__ import annotations

import argparse
import logging
import re
from pathlib import Path

from release_tools import EXIT_OK, ReleaseError, configure_logging, repo_root, run

LOGGER = logging.getLogger("workflow_pins")

#: Folders scanned relative to the repository root.
SCAN_DIRS = (".github/workflows", ".github/actions")
#: A `uses:` line, with or without a leading list dash.
USES_RE = re.compile(r"^\s*(?:-\s*)?uses:\s*(?P<ref>[^\s#]+)")
#: A full commit SHA (what every remote action must use).
SHA_RE = re.compile(r"^[0-9a-f]{40}$")


def offenders(text: str) -> list[tuple[int, str]]:
    """Returns ``(line number, reference)`` for every unpinned remote use.

    Args:
        text: One workflow or composite-action file.
    """
    found = []
    for number, line in enumerate(text.splitlines(), start=1):
        match = USES_RE.match(line)
        if match is None:
            continue
        reference = match.group("ref")
        if reference.startswith("./") or reference.startswith("docker://"):
            continue
        _, _, pinned = reference.rpartition("@")
        if not SHA_RE.match(pinned):
            found.append((number, reference))
    return found


def check(root: Path) -> list[str]:
    """Returns one message per unpinned reference under ``root``."""
    problems = []
    files = []
    for folder in SCAN_DIRS:
        base = root / folder
        if base.is_dir():
            files.extend(sorted(base.rglob("*.yml")))
            files.extend(sorted(base.rglob("*.yaml")))
    if not files:
        raise ReleaseError(f"no workflow files found under {', '.join(SCAN_DIRS)}")
    for path in files:
        for number, reference in offenders(path.read_text(encoding="utf-8")):
            problems.append(f"{path.relative_to(root).as_posix()}:{number}: {reference}")
    return problems


def main(argv: list[str] | None = None) -> int:
    """Entry point."""
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.parse_args(argv)
    configure_logging()
    root = repo_root()
    problems = check(root)
    if problems:
        raise ReleaseError(
            "GitHub Actions must be pinned to a full commit SHA "
            "(add the tag as a comment):\n" + "\n".join(problems)
        )
    LOGGER.info("actions pinning: OK")
    return EXIT_OK


if __name__ == "__main__":
    run(main)
