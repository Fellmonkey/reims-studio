#!/usr/bin/env python3
"""Checks that every locale bundle stays in sync with ``en.ftl``.

``en.ftl`` is the source of truth. For every other ``.ftl`` file in
``crates/app/src/i18n/locales/`` (including nested folders) the checker
reports missing keys, extra keys, duplicate keys, empty values, invalid
key names, and placeholder mismatches (the ``{ $name }`` set of a key must
match English; numeric ``{0}`` placeables count too). Locale names in the
report are relative paths without the ``.ftl`` suffix (``ru``,
``pt-BR``, ``team/ru``).

Usage::

    python scripts/check_i18n_keys.py [--root PATH] [--json]

``--root`` points at the repository root (default: the parent folder
of this script) or directly at a locales folder. ``--json`` emits one
machine-readable report object instead of the grouped text report.

Exit codes: ``0`` in sync, ``1`` drift reported, ``2`` usage or I/O
error (missing folder, missing ``en.ftl``, unreadable bundle).

Parsing is line based. A key starts at column 0 as ``name = value``;
indented lines continue the value until the next key or comment at
column 0. Comments start with ``#``. CRLF input is accepted.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

EXIT_OK = 0
EXIT_DRIFT = 1
EXIT_USAGE = 2

#: Folder holding the bundles, relative to the repository root.
LOCALES_RELATIVE = Path("crates") / "app" / "src" / "i18n" / "locales"

#: Message key at column 0: ``name =`` (name charset follows the spec).
KEY_RE = re.compile(r"^([A-Za-z0-9_-]+)\s*=(.*)$")

#: Repository key convention (matches the Rust bundle integrity test):
#: lowercase ASCII letters, digits and hyphens, starting with a letter.
KEY_NAME_RE = re.compile(r"^[a-z][a-z0-9-]*$")

#: Fluent variable placeables: ``{$name}``, ``{ $name }``, ``{ $name ->``.
PLACEHOLDER_RE = re.compile(r"\{\s*\$([A-Za-z0-9_-]+)")

#: Numeric placeables, if a bundle ever uses them: ``{0}``, ``{ 0 }``.
NUMERIC_RE = re.compile(r"\{\s*(\d+)\s*\}")


def parse_ftl(text: str) -> list[tuple[str, str]]:
    """Splits Fluent source into ``(key, value)`` entries, in file order.

    Values keep their continuation lines (joined with newlines), so
    placeholder extraction sees select expressions whole. Duplicate
    keys stay in the list; callers decide how to report them.
    """
    entries: list[tuple[str, str]] = []
    current_key: str | None = None
    current_parts: list[str] = []

    def flush() -> None:
        if current_key is not None:
            entries.append((current_key, "\n".join(current_parts)))

    for line in text.splitlines():
        if line[:1] in (" ", "\t"):
            if current_key is not None:
                current_parts.append(line)
            continue
        if not line.strip():
            if current_key is not None:
                current_parts.append("")
            continue
        if line.startswith("#"):
            flush()
            current_key = None
            current_parts = []
            continue
        match = KEY_RE.match(line)
        if match is None:
            # A stray column-0 line ends the current entry.
            flush()
            current_key = None
            current_parts = []
            continue
        flush()
        current_key = match.group(1)
        current_parts = [match.group(2)]
    flush()
    return entries


def placeholders(value: str) -> list[str]:
    """Returns the sorted placeholder names used in one message value."""
    names = set(PLACEHOLDER_RE.findall(value))
    names.update(NUMERIC_RE.findall(value))
    return sorted(names)


class Bundle:
    """One parsed bundle: first value per key, plus defect lists."""

    def __init__(self, entries: list[tuple[str, str]]) -> None:
        self.values: dict[str, str] = {}
        seen: set[str] = set()
        duplicates: set[str] = set()
        empty: set[str] = set()
        for key, value in entries:
            if key in seen:
                duplicates.add(key)
                continue
            seen.add(key)
            self.values[key] = value
            if not value.strip():
                empty.add(key)
        self.keys = set(self.values)
        self.duplicates = sorted(duplicates)
        self.empty = sorted(empty)
        self.invalid = sorted(
            key for key in self.values if KEY_NAME_RE.match(key) is None
        )
        self.placeholders = {
            key: placeholders(value) for key, value in self.values.items()
        }


def check_locale(source: Bundle, locale: Bundle) -> dict:
    """Builds the per-locale report (missing/extra/dup/placeholders/empty)."""
    mismatches = []
    for key in sorted(source.keys & locale.keys):
        expected = source.placeholders[key]
        actual = locale.placeholders[key]
        if expected != actual:
            mismatches.append(
                {"key": key, "expected": expected, "actual": actual}
            )
    return {
        "missing": sorted(source.keys - locale.keys),
        "extra": sorted(locale.keys - source.keys),
        "duplicates": locale.duplicates,
        "invalid": locale.invalid,
        "placeholder_mismatches": mismatches,
        "empty": locale.empty,
    }


def find_locales_dir(root: Path) -> Path:
    """Resolves ``root`` to the locales folder.

    ``root`` may be the repository root or the locales folder itself.
    Raises :class:`FileNotFoundError` when neither shape is present.
    """
    if not root.exists():
        raise FileNotFoundError(f"root does not exist: {root}")
    nested = root / LOCALES_RELATIVE
    if nested.is_dir():
        return nested
    if root.is_dir() and any(root.rglob("*.ftl")):
        return root
    raise FileNotFoundError(
        f"no locale bundles under {root} "
        f"(expected {LOCALES_RELATIVE} or a folder of .ftl files)"
    )


def build_report(locales_dir: Path) -> tuple[dict, dict]:
    """Checks every bundle in ``locales_dir`` against ``en.ftl``.

    Returns the JSON report object plus human-report metadata (key
    count and any defects in the source bundle itself).
    """
    source_path = locales_dir / "en.ftl"
    if not source_path.is_file():
        raise FileNotFoundError(f"source bundle not found: {source_path}")
    source = Bundle(parse_ftl(source_path.read_text(encoding="utf-8-sig")))

    locale_files = sorted(
        path
        for path in locales_dir.rglob("*.ftl")
        if path != source_path
    )
    if not locale_files:
        raise FileNotFoundError(
            f"no locale bundles besides en.ftl in {locales_dir}"
        )

    locales: dict[str, dict] = {}
    for path in locale_files:
        bundle = Bundle(parse_ftl(path.read_text(encoding="utf-8-sig")))
        name = path.relative_to(locales_dir).with_suffix("").as_posix()
        locales[name] = check_locale(source, bundle)

    def clean(report: dict) -> bool:
        return not any(
            report[field]
            for field in (
                "missing",
                "extra",
                "duplicates",
                "invalid",
                "placeholder_mismatches",
                "empty",
            )
        )

    source_clean = not source.duplicates and not source.empty and not source.invalid
    report = {
        "source": "en.ftl",
        "locales": locales,
        "ok": source_clean and all(clean(item) for item in locales.values()),
    }
    meta = {
        "key_count": len(source.keys),
        "source_duplicates": source.duplicates,
        "source_invalid": source.invalid,
        "source_empty": source.empty,
    }
    return report, meta


def _names(names: list[str]) -> str:
    return ", ".join(names) if names else "(none)"


def format_human(report: dict, meta: dict) -> str:
    """Renders the grouped text report."""
    lines = []
    if report["ok"]:
        lines.append(
            f"i18n sync: OK ({len(report['locales'])} locales, "
            f"{meta['key_count']} keys against en.ftl)"
        )
        return "\n".join(lines)

    lines.append("i18n sync: DRIFT (against en.ftl)")
    if meta["source_duplicates"] or meta["source_empty"] or meta["source_invalid"]:
        lines.append("")
        lines.append("en.ftl (source):")
        if meta["source_duplicates"]:
            lines.append(
                f"  duplicates ({len(meta['source_duplicates'])}): "
                f"{_names(meta['source_duplicates'])}"
            )
        if meta["source_invalid"]:
            lines.append(
                f"  invalid ({len(meta['source_invalid'])}): "
                f"{_names(meta['source_invalid'])}"
            )
        if meta["source_empty"]:
            lines.append(
                f"  empty ({len(meta['source_empty'])}): "
                f"{_names(meta['source_empty'])}"
            )
    for name in sorted(report["locales"]):
        item = report["locales"][name]
        if not any(item[field] for field in item):
            continue
        lines.append("")
        lines.append(f"{name}:")
        if item["missing"]:
            lines.append(
                f"  missing ({len(item['missing'])}): {_names(item['missing'])}"
            )
        if item["extra"]:
            lines.append(
                f"  extra ({len(item['extra'])}): {_names(item['extra'])}"
            )
        if item["duplicates"]:
            lines.append(
                f"  duplicates ({len(item['duplicates'])}): "
                f"{_names(item['duplicates'])}"
            )
        if item["invalid"]:
            lines.append(
                f"  invalid ({len(item['invalid'])}): "
                f"{_names(item['invalid'])}"
            )
        if item["empty"]:
            lines.append(
                f"  empty ({len(item['empty'])}): {_names(item['empty'])}"
            )
        if item["placeholder_mismatches"]:
            lines.append(
                "  placeholder mismatches "
                f"({len(item['placeholder_mismatches'])}):"
            )
            for mismatch in item["placeholder_mismatches"]:
                lines.append(
                    f"    {mismatch['key']}: "
                    f"expected [{_names(mismatch['expected'])}], "
                    f"actual [{_names(mismatch['actual'])}]"
                )
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Check locale bundles stay in sync with en.ftl."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="repository root or locales folder "
        "(default: parent folder of this script)",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="emit the machine-readable JSON report",
    )
    args = parser.parse_args(argv)

    try:
        locales_dir = find_locales_dir(args.root)
        report, meta = build_report(locales_dir)
    except (OSError, UnicodeDecodeError) as error:
        print(f"check_i18n_keys: error: {error}", file=sys.stderr)
        return EXIT_USAGE

    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
    else:
        print(format_human(report, meta))
    return EXIT_OK if report["ok"] else EXIT_DRIFT


if __name__ == "__main__":
    sys.exit(main())
