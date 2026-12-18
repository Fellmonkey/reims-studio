#!/usr/bin/env python3
"""Checks and indexes the architecture decision records under ``.agent/adr``.

An ADR is a numbered Markdown record of a directional choice: context,
decision and consequences. Numbers are permanent and never reused; a later
record that reverses an earlier one says so in its metadata instead of
editing history.

The README index is generated, not hand-edited: ``index`` rewrites the table
between the ``adr-index`` markers and ``check`` fails when it is stale, so a
new record cannot land without its index row (mirrored by the scripts job in
CI).

Usage::

    python scripts/adr.py check    # validate records and the README index
    python scripts/adr.py index    # regenerate the README index table
"""

from __future__ import annotations

import argparse
import logging
import re
import sys
from dataclasses import dataclass
from datetime import date
from pathlib import Path

from release_tools import (
    EXIT_ERROR,
    EXIT_OK,
    ReleaseError,
    atomic_write_text,
    configure_logging,
    repo_root,
    run,
)

LOGGER = logging.getLogger("adr")

#: Folder holding the records, relative to the repository root.
ADR_DIR = ".agent/adr"
#: Index document with the generated table.
README = "README.md"
#: Markers delimiting the generated index table.
INDEX_START = "<!-- adr-index:start -->"
INDEX_END = "<!-- adr-index:end -->"
#: File names are ``NNNN-lowercase-slug.md``; the template is ignored.
FILENAME_RE = re.compile(r"^(?P<number>\d{4})-(?P<slug>[a-z0-9]+(?:-[a-z0-9]+)*)\.md$")
#: Metadata the record header must carry, one per line: ``Key: value``.
META_KEYS = ("Status", "Date", "Supersedes")
#: Accepted status values; ``Superseded`` additionally needs a target.
STATUSES = ("Accepted", "Superseded", "Retired")
#: Sections every record must have, in this order.
SECTIONS = ("## Context", "## Decision", "## Consequences")


@dataclass(frozen=True)
class Adr:
    """One parsed architecture decision record."""

    number: int
    slug: str
    title: str
    status: str
    date: str
    supersedes: str
    superseded_by: str
    path: Path


def _metadata(lines: list[str]) -> dict[str, str]:
    """Collects ``Key: value`` header lines (the first block after the title)."""
    meta: dict[str, str] = {}
    for line in lines:
        stripped = line.strip()
        if not stripped:
            if meta:
                break
            continue
        if stripped.startswith("#"):
            continue
        key, separator, value = stripped.partition(":")
        if not separator:
            break
        meta[key.strip()] = value.strip()
    return meta


def parse_adr(path: Path) -> Adr:
    """Parses one ADR file, validating its name, title and metadata.

    Raises:
        ReleaseError: when the name, title, metadata or sections are wrong.
    """
    match = FILENAME_RE.match(path.name)
    if match is None:
        raise ReleaseError(f"{path.name}: expected NNNN-lowercase-slug.md")
    number = int(match.group("number"))
    text = path.read_text(encoding="utf-8")
    lines = text.splitlines()
    title = next((line for line in lines if line.startswith("# ")), "")
    if not title:
        raise ReleaseError(f"{path.name}: missing '# NNNN Title' heading")
    if not title.startswith(f"# {number:04d} "):
        raise ReleaseError(f"{path.name}: heading must start with '# {number:04d} '")
    meta = _metadata(lines[1:])
    for key in META_KEYS:
        if not meta.get(key):
            raise ReleaseError(f"{path.name}: missing '{key}:' metadata line")
    status = meta["Status"]
    if status not in STATUSES:
        raise ReleaseError(
            f"{path.name}: Status must be one of {', '.join(STATUSES)}, got {status!r}"
        )
    try:
        date.fromisoformat(meta["Date"])
    except ValueError as error:
        raise ReleaseError(f"{path.name}: Date must be YYYY-MM-DD ({error})") from error
    supersedes = meta["Supersedes"]
    superseded_by = meta.get("Superseded-by", "none")
    for label, value in (("Supersedes", supersedes), ("Superseded-by", superseded_by)):
        if value != "none" and not re.fullmatch(r"\d{4}(, ?\d{4})*", value):
            raise ReleaseError(f"{path.name}: {label} must be 'none' or comma-separated NNNN")
    if status == "Superseded" and superseded_by == "none":
        raise ReleaseError(f"{path.name}: Status Superseded needs 'Superseded-by: NNNN'")
    for section in SECTIONS:
        if section not in text:
            raise ReleaseError(f"{path.name}: missing section '{section}'")
    positions = [text.index(section) for section in SECTIONS]
    if positions != sorted(positions):
        raise ReleaseError(f"{path.name}: sections must appear in {', '.join(SECTIONS)} order")
    return Adr(
        number=number,
        slug=match.group("slug"),
        title=title.removeprefix(f"# {number:04d} ").strip(),
        status=status,
        date=meta["Date"],
        supersedes=supersedes,
        superseded_by=superseded_by,
        path=path,
    )


def load_adrs(directory: Path) -> list[Adr]:
    """Parses every record in ``directory``, sorted by number.

    Raises:
        ReleaseError: on a duplicate number or an unparsable record.
    """
    adrs = []
    seen: dict[int, str] = {}
    for path in sorted(directory.glob("[0-9][0-9][0-9][0-9]-*.md")):
        adr = parse_adr(path)
        if adr.number in seen:
            raise ReleaseError(
                f"ADR number {adr.number:04d} used twice: {seen[adr.number]} and {path.name}"
            )
        seen[adr.number] = path.name
        adrs.append(adr)
    return adrs


def validate_links(adrs: list[Adr]) -> None:
    """Checks that supersedes references point at existing records.

    Raises:
        ReleaseError: on a dangling or self reference.
    """
    numbers = {adr.number for adr in adrs}
    for adr in adrs:
        for label, raw in (("Supersedes", adr.supersedes), ("Superseded-by", adr.superseded_by)):
            for part in raw.split(","):
                part = part.strip()
                if part == "none":
                    continue
                target = int(part)
                if target not in numbers:
                    raise ReleaseError(f"{adr.path.name}: {label} points at missing ADR {target:04d}")
                if target == adr.number:
                    raise ReleaseError(f"{adr.path.name}: {label} points at itself")


def render_index(adrs: list[Adr]) -> str:
    """Returns the Markdown index table for ``adrs``."""
    rows = ["| ADR | Title | Status |", "|---|---|---|"]
    for adr in adrs:
        rows.append(
            f"| [{adr.number:04d}]({adr.number:04d}-{adr.slug}.md) | {adr.title} | {adr.status} |"
        )
    return "\n".join(rows)


def indexPath(readme: Path) -> str:
    """Returns the README text with a freshly generated index table.

    Raises:
        ReleaseError: when the markers are missing.
    """
    text = readme.read_text(encoding="utf-8")
    start = text.find(INDEX_START)
    end = text.find(INDEX_END)
    if start < 0 or end < 0 or end < start:
        raise ReleaseError(f"{readme}: missing {INDEX_START}/{INDEX_END} markers")
    adrs = load_adrs(readme.parent)
    table = render_index(adrs)
    head = text[: start + len(INDEX_START)]
    tail = text[end:]
    return f"{head}\n{table}\n{tail}"


def check(root: Path) -> None:
    """Validates every record, the links and the README index.

    The ADR folder is private documentation and gitignored, so a checkout
    without it (CI, a fork) has nothing to check and passes quietly.

    Raises:
        ReleaseError: on the first problem when the folder exists.
    """
    directory = root / ADR_DIR
    if not directory.is_dir():
        LOGGER.info("%s is absent (private docs); nothing to check", directory)
        return
    adrs = load_adrs(directory)
    if not adrs:
        raise ReleaseError(f"no ADR records in {directory}")
    validate_links(adrs)
    readme = directory / README
    expected = indexPath(readme)
    if readme.read_text(encoding="utf-8") != expected:
        raise ReleaseError(
            f"{readme}: index is stale; run 'python scripts/adr.py index'"
        )
    LOGGER.info("checked %d ADR record(s)", len(adrs))


def main(argv: list[str] | None = None) -> int:
    """Entry point: ``check`` (default) or ``index``."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", nargs="?", choices=("check", "index"), default="check")
    arguments = parser.parse_args(argv)
    configure_logging()
    root = repo_root()
    if arguments.command == "index":
        readme = root / ADR_DIR / README
        atomic_write_text(readme, indexPath(readme))
        LOGGER.info("indexed %s", readme)
        return EXIT_OK
    try:
        check(root)
    except ReleaseError:
        raise
    except OSError as error:
        raise ReleaseError(f"cannot read the ADR folder: {error}", EXIT_ERROR) from error
    return EXIT_OK


if __name__ == "__main__":
    run(main)
