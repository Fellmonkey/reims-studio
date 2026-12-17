#!/usr/bin/env python3
"""Tests for ``scripts/check_i18n_keys.py`` (locale sync against en.ftl).

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))

import check_i18n_keys as checker  # noqa: E402


def run_script(*arguments: str) -> subprocess.CompletedProcess[str]:
    """Runs the checker with the current interpreter."""
    return subprocess.run(
        [sys.executable, str(SCRIPTS / "check_i18n_keys.py"), *arguments],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
        timeout=120,
    )


EN_FTL = """\
# English source.

hello = Hello { $name }
count =
    { $count ->
        [one] { $count } item
       *[other] { $count } items
    }
bye = Bye
"""

RU_OK_FTL = """\
# Russian.

hello = Привет { $name }
count =
    { $count ->
        [one] { $count } элемент
       *[other] { $count } элементов
    }
bye = Пока
"""

# One defect of each kind: missing "bye", extra "surprise", a duplicate
# "hello", an empty "blank", and wrong placeholders on "hello"/"count"
# (count loses its placeable on the continuation line only).
RU_DRIFT_FTL = """\
hello = Привет
hello = Привет { $name }
count =
    [other] элементов
surprise = Сюрприз
blank =
"""

LOCALES_RELATIVE = Path("crates") / "app" / "src" / "i18n" / "locales"


class FixtureTestCase(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary.cleanup)
        self.root = Path(self._temporary.name)
        self.locales = self.root / LOCALES_RELATIVE
        self.locales.mkdir(parents=True)

    def write(self, name: str, text: str) -> None:
        (self.locales / name).write_text(text, encoding="utf-8")


class ParserTests(unittest.TestCase):
    def test_placeholders_cover_spaced_select_and_numeric_forms(self) -> None:
        self.assertEqual(
            checker.placeholders("{ $a } {$b} { $c -> done } {0} text"),
            ["0", "a", "b", "c"],
        )

    def test_continuation_lines_join_until_next_key_or_comment(self) -> None:
        entries = checker.parse_ftl(
            "# header\n"
            "multi =\n"
            "    first { $a }\n"
            "    second\n"
            "# section\n"
            "next = value\n"
        )
        self.assertEqual(
            entries,
            [("multi", "\n    first { $a }\n    second"), ("next", " value")],
        )

    def test_crlf_and_missing_final_newline(self) -> None:
        entries = checker.parse_ftl("one = 1\r\ntwo = 2")
        self.assertEqual(entries, [("one", " 1"), ("two", " 2")])


class SyncRunTests(FixtureTestCase):
    def test_in_sync_tree_passes_plain_and_json(self) -> None:
        self.write("en.ftl", EN_FTL)
        self.write("ru.ftl", RU_OK_FTL)

        plain = run_script("--root", str(self.root))
        self.assertEqual(plain.returncode, 0, plain.stderr)
        self.assertIn("OK", plain.stdout)

        machine = run_script("--root", str(self.root), "--json")
        self.assertEqual(machine.returncode, 0, machine.stderr)
        report = json.loads(machine.stdout)
        self.assertEqual(report["source"], "en.ftl")
        self.assertTrue(report["ok"])
        self.assertEqual(
            report["locales"],
            {
                "ru": {
                    "missing": [],
                    "extra": [],
                    "duplicates": [],
                    "invalid": [],
                    "placeholder_mismatches": [],
                    "empty": [],
                }
            },
        )

    def test_root_may_be_the_locales_folder_itself(self) -> None:
        self.write("en.ftl", EN_FTL)
        self.write("ru.ftl", RU_OK_FTL)
        result = run_script("--root", str(self.locales))
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_drift_reports_every_kind_and_exits_1(self) -> None:
        self.write("en.ftl", EN_FTL)
        self.write("ru.ftl", RU_DRIFT_FTL)

        plain = run_script("--root", str(self.root))
        self.assertEqual(plain.returncode, 1, plain.stderr)
        for fragment in (
            "ru:",
            "missing (1): bye",
            "extra (2): blank, surprise",
            "duplicates (1): hello",
            "empty (1): blank",
            "placeholder mismatches (2):",
            "count: expected [count], actual [(none)]",
            "hello: expected [name], actual [(none)]",
        ):
            self.assertIn(fragment, plain.stdout)

        machine = run_script("--root", str(self.root), "--json")
        self.assertEqual(machine.returncode, 1, machine.stderr)
        report = json.loads(machine.stdout)
        self.assertFalse(report["ok"])
        self.assertEqual(
            report["locales"]["ru"],
            {
                "missing": ["bye"],
                "extra": ["blank", "surprise"],
                "duplicates": ["hello"],
                "invalid": [],
                "placeholder_mismatches": [
                    {"key": "count", "expected": ["count"], "actual": []},
                    {"key": "hello", "expected": ["name"], "actual": []},
                ],
                "empty": ["blank"],
            },
        )

    def test_nested_bundles_are_discovered(self) -> None:
        self.write("en.ftl", EN_FTL)
        nested = self.locales / "extra"
        nested.mkdir()
        (nested / "ru-RU.ftl").write_text(RU_OK_FTL, encoding="utf-8")

        result = run_script("--root", str(self.root), "--json")
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(list(report["locales"]), ["extra/ru-RU"])

    def test_invalid_key_names_are_reported(self) -> None:
        self.write("en.ftl", "good-key = x\nBad_Key = y\n")
        self.write("ru.ftl", "good-key = x\nBad_Key = y\n")

        plain = run_script("--root", str(self.root))
        self.assertEqual(plain.returncode, 1, plain.stderr)
        self.assertIn("en.ftl (source):", plain.stdout)
        self.assertIn("invalid (1): Bad_Key", plain.stdout)
        self.assertIn("ru:", plain.stdout)

        machine = run_script("--root", str(self.root), "--json")
        self.assertEqual(machine.returncode, 1, machine.stderr)
        report = json.loads(machine.stdout)
        self.assertFalse(report["ok"])
        self.assertEqual(report["locales"]["ru"]["invalid"], ["Bad_Key"])

    def test_missing_en_ftl_exits_2(self) -> None:
        self.write("ru.ftl", RU_OK_FTL)
        result = run_script("--root", str(self.root))
        self.assertEqual(result.returncode, 2)
        self.assertIn("en.ftl", result.stderr)

    def test_missing_root_exits_2(self) -> None:
        result = run_script("--root", str(self.root / "nope"))
        self.assertEqual(result.returncode, 2)
        self.assertIn("error", result.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
