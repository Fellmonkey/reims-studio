#!/usr/bin/env python3
"""Tests for ``scripts/adr.py`` (record validation and index generation).

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))

import adr  # noqa: E402
from release_tools import ReleaseError  # noqa: E402

README = f"""# ADRs

{adr.INDEX_START}
{adr.INDEX_END}
"""


def write_adr(
    directory: Path,
    number: int,
    slug: str = "a-decision",
    *,
    status: str = "Accepted",
    date: str = "2026-12-18",
    supersedes: str = "none",
    superseded_by: str | None = None,
    title: str | None = None,
    sections: tuple[str, ...] = adr.SECTIONS,
) -> Path:
    heading = title if title is not None else f"ADR {number}"
    lines = [
        f"# {number:04d} {heading}",
        "",
        f"Status: {status}",
        f"Date: {date}",
        f"Supersedes: {supersedes}",
    ]
    if superseded_by is not None:
        lines.append(f"Superseded-by: {superseded_by}")
    lines.append("")
    for section in sections:
        lines += [section, "", f"Text for {section}.", ""]
    path = directory / f"{number:04d}-{slug}.md"
    path.write_text("\n".join(lines), encoding="utf-8")
    return path


class ParseTests(unittest.TestCase):
    def test_valid_record_parses(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = write_adr(Path(raw), 7, title="Do the thing")
            record = adr.parse_adr(path)
            self.assertEqual(record.number, 7)
            self.assertEqual(record.slug, "a-decision")
            self.assertEqual(record.title, "Do the thing")
            self.assertEqual(record.status, "Accepted")
            self.assertEqual(record.supersedes, "none")

    def test_bad_filename_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = Path(raw) / "7-Bad_Name.md"
            path.write_text("# 0007 x\n", encoding="utf-8")
            with self.assertRaisesRegex(ReleaseError, "NNNN-lowercase-slug"):
                adr.parse_adr(path)

    def test_heading_number_must_match_filename(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = write_adr(Path(raw), 3)
            path.write_text(
                path.read_text(encoding="utf-8").replace("# 0003", "# 0004", 1),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ReleaseError, "heading must start"):
                adr.parse_adr(path)

    def test_missing_metadata_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = write_adr(Path(raw), 1)
            path.write_text(
                path.read_text(encoding="utf-8").replace("Date: 2026-12-18\n", ""),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ReleaseError, "Date"):
                adr.parse_adr(path)

    def test_unknown_status_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = write_adr(Path(raw), 1, status="Maybe")
            with self.assertRaisesRegex(ReleaseError, "Status"):
                adr.parse_adr(path)

    def test_superseded_needs_a_target(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = write_adr(Path(raw), 1, status="Superseded")
            with self.assertRaisesRegex(ReleaseError, "Superseded-by"):
                adr.parse_adr(path)

    def test_missing_section_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = write_adr(Path(raw), 1, sections=adr.SECTIONS[:2])
            with self.assertRaisesRegex(ReleaseError, "Consequences"):
                adr.parse_adr(path)

    def test_sections_must_keep_order(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = write_adr(Path(raw), 1, sections=tuple(reversed(adr.SECTIONS)))
            with self.assertRaisesRegex(ReleaseError, "order"):
                adr.parse_adr(path)

    def test_duplicate_number_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            directory = Path(raw)
            write_adr(directory, 5, "first")
            write_adr(directory, 5, "second")
            with self.assertRaisesRegex(ReleaseError, "used twice"):
                adr.load_adrs(directory)

    def test_dangling_supersedes_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            directory = Path(raw)
            path = write_adr(directory, 2, supersedes="0009")
            record = adr.parse_adr(path)
            with self.assertRaisesRegex(ReleaseError, "missing ADR 0009"):
                adr.validate_links([record])

    def test_self_supersedes_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = write_adr(Path(raw), 2, supersedes="0002")
            record = adr.parse_adr(path)
            with self.assertRaisesRegex(ReleaseError, "itself"):
                adr.validate_links([record])


class IndexTests(unittest.TestCase):
    def test_index_table_lists_records_in_order(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            directory = Path(raw)
            write_adr(directory, 2, "second", title="Second")
            write_adr(directory, 1, "first", title="First")
            table = adr.render_index(adr.load_adrs(directory))
            self.assertIn("[0001](0001-first.md) | First | Accepted", table)
            self.assertLess(table.index("0001"), table.index("0002"))

    def test_index_rewrites_only_the_marked_block(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            directory = Path(raw)
            readme = directory / adr.README
            readme.write_text(README, encoding="utf-8")
            write_adr(directory, 1, "first", title="First")
            updated = adr.indexPath(readme)
            self.assertIn("| [0001](0001-first.md) | First | Accepted |", updated)
            self.assertTrue(updated.startswith("# ADRs\n"))
            self.assertTrue(updated.rstrip().endswith(adr.INDEX_END))

    def test_check_fails_on_a_stale_index(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            directory = Path(raw)
            (directory / adr.ADR_DIR).mkdir(parents=True)
            write_adr(directory / adr.ADR_DIR, 1, "first", title="First")
            (directory / adr.ADR_DIR / adr.README).write_text(README, encoding="utf-8")
            with self.assertRaisesRegex(ReleaseError, "stale"):
                adr.check(directory)
            (directory / adr.ADR_DIR / adr.README).write_text(
                adr.indexPath(directory / adr.ADR_DIR / adr.README), encoding="utf-8"
            )
            adr.check(directory)

    def test_missing_private_folder_is_a_quiet_pass(self) -> None:
        # .agent/adr is gitignored: CI and forks have no records to check.
        with tempfile.TemporaryDirectory() as raw:
            adr.check(Path(raw))

    def test_missing_markers_are_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            readme = Path(raw) / adr.README
            readme.write_text("# ADRs\n", encoding="utf-8")
            with self.assertRaisesRegex(ReleaseError, "markers"):
                adr.indexPath(readme)


if __name__ == "__main__":
    unittest.main()
