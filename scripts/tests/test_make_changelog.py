#!/usr/bin/env python3
"""Tests for ``scripts/make_changelog.py`` summary handling and headers.

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))

import make_changelog  # noqa: E402
from release_tools import ReleaseError  # noqa: E402

ENTRY = {
    "sha": "0123456789ab",
    "date": "2026-11-27T12:00:00Z",
    "subject": "vgpu: fix the thing",
    "body": "",
}


class RenderSummaryTests(unittest.TestCase):
    def test_summary_section_sits_above_commits(self) -> None:
        text = make_changelog.render(
            "owner/repo", "a" * 40, "b" * 40, [ENTRY], "20261206T000000Z", "One fix."
        )
        self.assertIn("\n### Summary\n\nOne fix.\n", text)
        self.assertLess(text.index("### Summary"), text.index("## 0123456789ab"))

    def test_no_summary_no_section(self) -> None:
        text = make_changelog.render("owner/repo", "", "b" * 40, [ENTRY])
        self.assertNotIn("### Summary", text)

    def test_empty_range_keeps_summary_and_says_so(self) -> None:
        text = make_changelog.render("owner/repo", "", "b" * 40, [], "", "Nothing new.")
        self.assertIn("### Summary\n\nNothing new.", text)
        self.assertIn("No engine commits in this range.", text)


class NormalizeSummaryTests(unittest.TestCase):
    def test_strips_summary_headings(self) -> None:
        self.assertEqual(
            make_changelog.normalize_summary("## Summary\n\nProse here.\n"),
            "Prose here.",
        )
        self.assertEqual(
            make_changelog.normalize_summary("### Summary\nProse here."),
            "Prose here.",
        )

    def test_rejects_commit_headings(self) -> None:
        with self.assertRaises(ReleaseError):
            make_changelog.normalize_summary("Prose.\n\n## abc123 · 2026-01-01")

    def test_rejects_empty(self) -> None:
        with self.assertRaises(ReleaseError):
            make_changelog.normalize_summary("  \n### Summary\n")


class WithHeaderTests(unittest.TestCase):
    def test_injects_header_when_missing(self) -> None:
        text = make_changelog.with_header(
            "# My changelog\n\nBody.\n", "owner/repo", "a" * 40, "b" * 40, "20261206T000000Z"
        )
        self.assertTrue(text.startswith("# Engine changelog\nGenerated: "))
        self.assertIn("Build: 20261206T000000Z", text)
        self.assertIn("Range: " + "a" * 40 + ".." + "b" * 40, text)
        self.assertIn("Repository: owner/repo", text)
        self.assertIn("Body.", text)
        self.assertEqual(text.count("# Engine changelog"), 1)

    def test_demotes_summary_heading_and_keeps_existing_header(self) -> None:
        source = "# Engine changelog\nGenerated: 2026-01-01T00:00:00+00:00\n\n## Summary\n\nText.\n"
        text = make_changelog.with_header(source, "", "", "", "")
        self.assertIn("\n### Summary\n", text)
        self.assertNotIn("\n## Summary", text)
        self.assertEqual(text.count("Generated:"), 1)


class SourceFileCliTests(unittest.TestCase):
    def test_source_file_gets_header_injected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prepared = root / "prepared.md"
            prepared.write_text("## Summary\n\nHello.\n", encoding="utf-8")
            output = root / "CHANGELOG-20261206T000000Z.md"
            result = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPTS / "make_changelog.py"),
                    "--source-file",
                    str(prepared),
                    "--build-id",
                    "20261206T000000Z",
                    "--output",
                    str(output),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            text = output.read_text(encoding="utf-8")
            self.assertIn("Generated:", text)
            self.assertIn("### Summary\n\nHello.", text)


if __name__ == "__main__":
    unittest.main()
