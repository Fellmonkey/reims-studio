#!/usr/bin/env python3
"""Tests for ``scripts/check_workflow_pins.py``.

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

import check_workflow_pins  # noqa: E402
from release_tools import ReleaseError  # noqa: E402

SHA = "a" * 40


class OffendersTests(unittest.TestCase):
    def test_pinned_refs_pass(self) -> None:
        text = f"      - uses: actions/checkout@{SHA} # v4\n"
        self.assertEqual(check_workflow_pins.offenders(text), [])

    def test_tag_branch_and_missing_ref_are_reported(self) -> None:
        text = (
            "steps:\n"
            "  - uses: actions/checkout@v4\n"
            "  - uses: actions/cache@main\n"
            "  - uses: actions/setup-python\n"
            f"  - uses: actions/upload-artifact@{SHA} # pinned\n"
        )
        found = check_workflow_pins.offenders(text)
        self.assertEqual(
            [reference for _, reference in found],
            ["actions/checkout@v4", "actions/cache@main", "actions/setup-python"],
        )
        self.assertEqual([number for number, _ in found], [2, 3, 4])

    def test_local_and_docker_refs_are_exempt(self) -> None:
        text = "  - uses: ./.github/actions/rust-gates\n  - uses: docker://alpine:3\n"
        self.assertEqual(check_workflow_pins.offenders(text), [])

    def test_short_sha_is_not_a_pin(self) -> None:
        text = "  - uses: actions/checkout@abcd123\n"
        self.assertEqual(len(check_workflow_pins.offenders(text)), 1)


class CheckTests(unittest.TestCase):
    def test_check_scans_workflows_and_actions(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            (root / ".github/workflows").mkdir(parents=True)
            (root / ".github/actions/gate").mkdir(parents=True)
            (root / ".github/workflows/ci.yml").write_text(
                f"steps:\n  - uses: actions/checkout@{SHA}\n", encoding="utf-8"
            )
            (root / ".github/actions/gate/action.yml").write_text(
                "runs:\n  steps:\n    - uses: actions/cache@v4\n", encoding="utf-8"
            )
            problems = check_workflow_pins.check(root)
            self.assertEqual(len(problems), 1)
            self.assertIn("action.yml:3: actions/cache@v4", problems[0])

    def test_missing_workflows_is_an_error(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            with self.assertRaisesRegex(ReleaseError, "no workflow files"):
                check_workflow_pins.check(Path(raw))


if __name__ == "__main__":
    unittest.main()
