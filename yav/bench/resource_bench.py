#!/usr/bin/env python3
"""Resource measurement harness for the yav workspace.

Standard library only; runs on Windows and Linux hosts without a macOS guest.
Subcommands:

  parse-guest   normalize a directory of raw guest audit files into JSON
  compare       compare two normalized guest reports, optionally with checks
  host-sample   sample host process memory (Windows ctypes or Linux /proc)
  bench         sample the current Python process memory across intervals

Exit codes: 0 success, 1 runtime or check failure, 2 usage/config error.

Guest report schema: yav.bench.guest.v1
Compare report schema: yav.bench.compare.v1
Host sample schema: yav.bench.host.v1
Benchmark schema: yav.bench.bench.v1

Raw guest files (directory passed to parse-guest):
  vm_stat.txt          output of ``vm_stat`` (optional page-size header)
  sysctl.txt           output of ``sysctl hw.memsize vm.swapusage``
  ps.txt               output of ``ps -axo pid,rss,vsz,comm`` (KiB units)
  ioreg.txt            optional ``ioreg -l -w 0`` VRAM/GPU excerpts (total and vramFreeBytes)
  vmmap-cryptexd.txt   optional ``vmmap`` output for cryptexd
  vmmap-summary.txt    optional ``vmmap -summary`` output for the target PID
  disabled.txt         optional ``launchctl print-disabled system`` output

Check file format (passed to compare --check):
  {"checks": [
    {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "min_percent": 10},
    {"metric": "guest.memory.vram_bytes", "max": 4294967296}
  ]}

Check semantics:
  * ``min``/``max`` bound the after value (absolute target range).
  * With ``direction`` (``decrease`` or ``increase``), the movement must be in
    that direction; ``min_percent``/``max_percent`` and ``min_delta``/
    ``max_delta`` bound the progress magnitude in that direction (a 20% drop is
    progress 20 for ``decrease``; a 20% rise is progress 20 for ``increase``).
  * Without ``direction``, percent and delta bounds apply to the signed change
    (after - before) and signed percent change relative to |before|.
  * A metric missing from either report, or a non-numeric metric, fails the
    check with an explicit reason.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import math
import os
import re
import statistics
import sys
import time
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

SCHEMA_GUEST = "yav.bench.guest.v1"
SCHEMA_COMPARE = "yav.bench.compare.v1"
SCHEMA_HOST = "yav.bench.host.v1"
SCHEMA_BENCH = "yav.bench.bench.v1"

GUEST_FILE_ORDER = (
    "vm_stat.txt",
    "sysctl.txt",
    "ps.txt",
    "ioreg.txt",
    "vmmap-cryptexd.txt",
    "vmmap-summary.txt",
    "disabled.txt",
)
REQUIRED_GUEST_FILES = ("vm_stat.txt", "sysctl.txt", "ps.txt")

MAX_IOREG_ENTRIES = 64
MAX_IOREG_LINES = 32
MAX_IOREG_LINE_CHARS = 200
MAX_COMM_CHARS = 256


class BenchError(Exception):
    """Expected runtime/input error; main() prints it and returns 1."""


class UsageError(BenchError):
    """Invalid command-line value; main() prints it and returns 2."""


class CheckConfigError(BenchError):
    """Malformed check file; main() prints it and returns 2."""


def utc_now() -> str:
    """Return the current UTC time as an ISO-8601 string."""
    return datetime.now(UTC).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def dump_json(payload: Any) -> str:
    """Serialize payload deterministically."""
    return json.dumps(payload, indent=2, sort_keys=True)


def write_json_file(path: Path, payload: Any) -> None:
    """Write payload as pretty JSON, creating parent directories."""
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(dump_json(payload) + "\n", encoding="utf-8")
    except OSError as exc:
        raise BenchError(f"cannot write {path}: {exc}") from exc


# ---------------------------------------------------------------------------
# Size parsing shared by sysctl, ioreg and vmmap parsers


_SIZE_RE = re.compile(r"^\s*([+-]?(?:\d+(?:\.\d*)?|\.\d+))\s*([A-Za-z]*)\s*\.?\s*$")
_SIZE_UNITS: dict[str, int] = {
    "": 1,
    "b": 1,
    "byte": 1,
    "bytes": 1,
    "k": 1024,
    "kb": 1024,
    "kib": 1024,
    "m": 1024**2,
    "mb": 1024**2,
    "mib": 1024**2,
    "g": 1024**3,
    "gb": 1024**3,
    "gib": 1024**3,
    "t": 1024**4,
    "tb": 1024**4,
    "tib": 1024**4,
}


def parse_size(token: str) -> int | None:
    """Parse a byte size like ``512.50M``, ``32K``, ``1GiB`` or ``65536``.

    Bare numbers are bytes. K/M/G/T units are binary (1024-based). Returns
    None for unsupported units, negative values or non-numeric tokens.
    """
    if not isinstance(token, str):
        return None
    cleaned = token.strip().replace(",", "")
    match = _SIZE_RE.match(cleaned)
    if match is None:
        return None
    number_text, unit_text = match.groups()
    multiplier = _SIZE_UNITS.get(unit_text.lower())
    if multiplier is None:
        return None
    if multiplier == 1 and "." not in number_text and "e" not in number_text.lower():
        try:
            value = int(number_text)
        except ValueError:
            return None
    else:
        try:
            value = int(round(float(number_text) * multiplier))
        except (ValueError, OverflowError):
            return None
    if value < 0:
        return None
    return value


# ---------------------------------------------------------------------------
# Guest parsers


_VM_STAT_KEYS: dict[str, str] = {
    "pages free": "free",
    "pages active": "active",
    "pages inactive": "inactive",
    "pages speculative": "speculative",
    "pages throttled": "throttled",
    "pages wired down": "wired",
    "pages purgeable": "purgeable",
    "pages copy-on-write": "copy_on_write",
    "pages zero filled": "zero_filled",
    "pages reactivated": "reactivated",
    "pages purged": "purged",
    "file-backed pages": "file_backed",
    "anonymous pages": "anonymous",
    "pages stored in compressor": "compressor_stored",
    "pages occupied by compressor": "compressor",
    "translation faults": "translation_faults",
    "decompressions": "decompressions",
    "compressions": "compressions",
    "pageins": "pageins",
    "pageouts": "pageouts",
    "swapins": "swapins",
    "swapouts": "swapouts",
}
_VM_STAT_PAGE_FIELDS = (
    "free",
    "active",
    "inactive",
    "speculative",
    "throttled",
    "wired",
    "purgeable",
    "file_backed",
    "anonymous",
    "compressor_stored",
    "compressor",
)
_VM_STAT_PAGE_SIZE_RE = re.compile(r"page size of (\d+) bytes", re.IGNORECASE)
_VM_STAT_LINE_RE = re.compile(r'^\s*"?([^":]+?)"?\s*:\s*(.*?)\s*$')


def parse_vm_stat(text: str) -> tuple[dict[str, Any], list[str]]:
    """Parse macOS ``vm_stat`` output into page counts and byte metrics."""
    warnings: list[str] = []
    page_size: int | None = None
    pages: dict[str, int] = {}
    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line:
            continue
        size_match = _VM_STAT_PAGE_SIZE_RE.search(line)
        if size_match is not None:
            if page_size is None:
                page_size = int(size_match.group(1))
            continue
        if "page size" in line.lower():
            warnings.append(f"vm_stat.txt:{line_no}: malformed page size line skipped")
            continue
        match = _VM_STAT_LINE_RE.match(line)
        if match is None:
            continue
        raw_key = match.group(1).strip().strip('"').strip()
        raw_value = match.group(2).strip()
        key = _VM_STAT_KEYS.get(raw_key.lower())
        if key is None:
            continue
        value_text = raw_value.rstrip(".").strip().replace(",", "")
        try:
            value = int(value_text)
        except ValueError:
            warnings.append(
                f"vm_stat.txt:{line_no}: skipped malformed value for {raw_key!r}: {raw_value!r}"
            )
            continue
        if value < 0:
            warnings.append(
                f"vm_stat.txt:{line_no}: skipped negative value for {raw_key!r}: {raw_value!r}"
            )
            continue
        pages[key] = value

    if page_size is None:
        warnings.append("vm_stat.txt: page size line missing; byte metrics unavailable")
    if not pages:
        warnings.append("vm_stat.txt: no page count lines parsed")

    byte_values: dict[str, int] = {}
    if page_size is not None:
        for field in _VM_STAT_PAGE_FIELDS:
            if field in pages:
                byte_values[field] = pages[field] * page_size

    result: dict[str, Any] = {
        "page_size_bytes": page_size,
        "pages": pages,
        "bytes": byte_values,
        "free_bytes": byte_values.get("free"),
        "active_bytes": byte_values.get("active"),
        "inactive_bytes": byte_values.get("inactive"),
        "speculative_bytes": byte_values.get("speculative"),
        "wired_bytes": byte_values.get("wired"),
        "purgeable_bytes": byte_values.get("purgeable"),
        "compressed_bytes": byte_values.get("compressor"),
        "compressor_stored_bytes": byte_values.get("compressor_stored"),
    }
    return result, warnings


_SWAP_PAIR_RE = re.compile(r"([A-Za-z]+)\s*=\s*([^\s]+)")


def parse_sysctl(text: str) -> tuple[dict[str, Any], list[str]]:
    """Parse ``hw.memsize`` and ``vm.swapusage`` lines from sysctl output."""
    warnings: list[str] = []
    result: dict[str, Any] = {
        "hw_memsize_bytes": None,
        "swap_total_bytes": None,
        "swap_used_bytes": None,
        "swap_free_bytes": None,
    }
    seen_hw = False
    seen_swap = False
    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line or ":" not in line:
            continue
        key, _, value = line.partition(":")
        key = key.strip()
        value = value.strip()
        if key == "hw.memsize":
            seen_hw = True
            parsed = parse_size(value)
            if parsed is None:
                warnings.append(f"sysctl.txt:{line_no}: malformed hw.memsize value {value!r}")
            else:
                result["hw_memsize_bytes"] = parsed
        elif key == "vm.swapusage":
            seen_swap = True
            found_any = False
            for name, token in _SWAP_PAIR_RE.findall(value):
                lower_name = name.lower()
                if lower_name not in ("total", "used", "free"):
                    continue
                found_any = True
                parsed = parse_size(token)
                if parsed is None:
                    warnings.append(
                        f"sysctl.txt:{line_no}: malformed vm.swapusage {lower_name} value {token!r}"
                    )
                else:
                    result[f"swap_{lower_name}_bytes"] = parsed
            if not found_any:
                warnings.append(f"sysctl.txt:{line_no}: malformed vm.swapusage line skipped")
    if not seen_hw:
        warnings.append("sysctl.txt: hw.memsize line missing")
    if not seen_swap:
        warnings.append("sysctl.txt: vm.swapusage line missing")
    return result, warnings


def parse_ps(text: str, top_n: int = 10) -> tuple[dict[str, Any], list[str]]:
    """Parse ``ps -axo pid,rss,vsz,comm`` output (RSS/VSZ in KiB)."""
    warnings: list[str] = []
    rows: list[dict[str, Any]] = []
    header_found = False
    ncols = 4
    pid_idx, rss_idx, vsz_idx, comm_idx = 0, 1, 2, 3

    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        if not raw_line.strip():
            continue
        tokens = raw_line.split()
        lowered = [token.lower() for token in tokens]
        if (
            not header_found
            and "pid" in lowered
            and "rss" in lowered
            and "vsz" in lowered
        ):
            header_found = True
            pid_idx = lowered.index("pid")
            rss_idx = lowered.index("rss")
            vsz_idx = lowered.index("vsz")
            comm_idx = next(
                (lowered.index(name) for name in ("comm", "command", "args") if name in lowered),
                len(lowered),
            )
            ncols = max(len(lowered), comm_idx + 1)
            continue

        parts = raw_line.split(None, ncols - 1)
        needed = max(pid_idx, rss_idx, vsz_idx)
        if len(parts) <= needed:
            warnings.append(f"ps.txt:{line_no}: skipped malformed row: {raw_line.strip()!r}")
            continue

        def parse_field(token: str) -> int | None:
            cleaned = token.strip().rstrip(",")
            if not cleaned or not cleaned.isdigit():
                return None
            return int(cleaned)

        pid = parse_field(parts[pid_idx])
        rss_kib = parse_field(parts[rss_idx])
        vsz_kib = parse_field(parts[vsz_idx])
        if pid is None or rss_kib is None or vsz_kib is None:
            warnings.append(f"ps.txt:{line_no}: skipped malformed row: {raw_line.strip()!r}")
            continue
        comm = parts[comm_idx].strip() if comm_idx < len(parts) else ""
        if len(comm) > MAX_COMM_CHARS:
            comm = comm[:MAX_COMM_CHARS]
        rows.append(
            {
                "pid": pid,
                "rss_bytes": rss_kib * 1024,
                "vsz_bytes": vsz_kib * 1024,
                "comm": comm,
            }
        )

    if not rows:
        warnings.append("ps.txt: no process rows parsed")
        return {
            "process_count": None,
            "rss_sum_bytes": None,
            "vsz_sum_bytes": None,
            "top_rss": [],
        }, warnings

    top = sorted(rows, key=lambda row: (-row["rss_bytes"], row["pid"], row["comm"]))
    limit = max(0, top_n)
    result = {
        "process_count": len(rows),
        "rss_sum_bytes": sum(row["rss_bytes"] for row in rows),
        "vsz_sum_bytes": sum(row["vsz_bytes"] for row in rows),
        "top_rss": top[:limit],
    }
    return result, warnings


_IOREG_KV_RE = re.compile(r'"([^"]+)"\s*=\s*(.+?)\s*$')
_IOREG_NUM_RE = re.compile(r"^[+-]?(?:0[xX][0-9a-fA-F]+|\d+(?:\.\d+)?)\s*$")
_IOREG_VRAM_FREE_RE = re.compile(
    r'"vramFreeBytes"\s*=\s*([+-]?(?:0[xX][0-9a-fA-F]+|\d+(?:\.\d+)?))',
    re.IGNORECASE,
)


def _implied_size_unit(key: str) -> tuple[str | None, int | None]:
    lower = key.lower()
    for suffix, unit, multiplier in (
        ("bytes", "bytes", 1),
        ("byte", "bytes", 1),
        ("gib", "GiB", 1024**3),
        ("gb", "GiB", 1024**3),
        ("mib", "MiB", 1024**2),
        ("mb", "MiB", 1024**2),
        ("kib", "KiB", 1024),
        ("kb", "KiB", 1024),
    ):
        if lower.endswith(suffix):
            return unit, multiplier
    return None, None


def _parse_ioreg_number(raw_value: str) -> int | float | None:
    token = raw_value.strip().rstrip(",").strip()
    if not _IOREG_NUM_RE.match(token):
        return None
    unsigned = token.lstrip("+-").lower()
    sign = -1 if token.startswith("-") else 1
    try:
        if unsigned.startswith("0x"):
            return sign * int(unsigned, 16)
        if "." in token:
            return sign * float(unsigned)
        return sign * int(unsigned)
    except ValueError:
        return None


def parse_ioreg(text: str) -> tuple[dict[str, Any], list[str]]:
    """Parse numeric key = value lines from filtered ``ioreg`` output.

    VRAM totals come from top-level numeric VRAM keys; embedded metadata
    dictionaries are not parsed as top-level entries. ``vramFreeBytes`` may
    appear either as a top-level key or inside an embedded
    ``PerformanceStatistics`` dictionary, so it is scanned across each line.
    When multiple occurrences exist, the first numeric value is used and a
    warning is emitted if the values disagree. Used VRAM is derived from the
    selected total minus free only when both are present and non-negative.
    """
    warnings: list[str] = []
    entries: list[dict[str, Any]] = []
    matched_lines: list[str] = []
    vram_free_values: list[int] = []
    truncated_entries = False
    accelerator_present = "ioaccelerator" in text.lower()

    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line:
            continue
        if len(matched_lines) < MAX_IOREG_LINES:
            bounded = line
            if len(bounded) > MAX_IOREG_LINE_CHARS:
                bounded = bounded[: MAX_IOREG_LINE_CHARS - 3] + "..."
            matched_lines.append(bounded)
        for free_match in _IOREG_VRAM_FREE_RE.finditer(line):
            free_numeric = _parse_ioreg_number(free_match.group(1))
            if free_numeric is None:
                continue
            free_bytes = int(round(free_numeric))
            if free_bytes < 0:
                warnings.append(
                    f"ioreg.txt:{line_no}: negative vramFreeBytes value skipped"
                )
                continue
            vram_free_values.append(free_bytes)
        match = _IOREG_KV_RE.search(line)
        if match is None:
            continue
        key = match.group(1).strip()
        raw_value = match.group(2).strip()
        numeric = _parse_ioreg_number(raw_value)
        if numeric is None:
            lower_key = key.lower()
            if "vram" in lower_key or "totalmb" in lower_key or "totalbytes" in lower_key:
                warnings.append(
                    f"ioreg.txt:{line_no}: non-numeric value for key {key!r} skipped"
                )
            continue
        if len(entries) >= MAX_IOREG_ENTRIES:
            truncated_entries = True
            continue
        unit, multiplier = _implied_size_unit(key)
        byte_value = int(round(numeric * multiplier)) if multiplier is not None else None
        entries.append(
            {
                "key": key,
                "raw_value": raw_value,
                "numeric": numeric,
                "implied_unit": unit,
                "bytes": byte_value,
            }
        )

    if truncated_entries:
        warnings.append(
            f"ioreg.txt: numeric key/value entries capped at {MAX_IOREG_ENTRIES}"
        )
    if len(matched_lines) >= MAX_IOREG_LINES:
        warnings.append(f"ioreg.txt: raw matched lines capped at {MAX_IOREG_LINES}")

    vram_candidates: list[tuple[int, int, dict[str, Any]]] = []
    for order, entry in enumerate(entries):
        lower_key = entry["key"].lower()
        if "vram" not in lower_key or entry["bytes"] is None:
            continue
        if "totalbytes" in lower_key:
            priority = 0
        elif "totalmb" in lower_key:
            priority = 1
        elif "total" in lower_key:
            priority = 2
        elif "size" in lower_key:
            priority = 3
        else:
            continue
        vram_candidates.append((priority, order, entry))

    vram_bytes = None
    vram_source_key = None
    if vram_candidates:
        vram_candidates.sort(key=lambda item: (item[0], item[1]))
        selected = vram_candidates[0][2]
        vram_bytes = selected["bytes"]
        vram_source_key = selected["key"]
        distinct = {entry["bytes"] for _, _, entry in vram_candidates}
        if len(distinct) > 1:
            warnings.append(
                f"ioreg.txt: multiple distinct VRAM totals found; using {vram_source_key!r}"
            )
    else:
        warnings.append("ioreg.txt: no numeric VRAM total/size entry found")

    vram_free_bytes: int | None = None
    if vram_free_values:
        vram_free_bytes = vram_free_values[0]
        if len(set(vram_free_values)) > 1:
            warnings.append(
                "ioreg.txt: multiple distinct vramFreeBytes values found; "
                f"using first ({vram_free_bytes})"
            )

    vram_used_bytes: int | None = None
    if (
        vram_bytes is not None
        and vram_free_bytes is not None
        and vram_bytes >= 0
        and vram_free_bytes >= 0
    ):
        vram_used_bytes = vram_bytes - vram_free_bytes

    result: dict[str, Any] = {
        "accelerator_present": accelerator_present,
        "vram_bytes": vram_bytes,
        "vram_free_bytes": vram_free_bytes,
        "vram_used_bytes": vram_used_bytes,
        "vram_source_key": vram_source_key,
        "entries": entries,
        "entries_truncated": truncated_entries,
        "matched_lines": matched_lines,
    }
    return result, warnings


_BRACKET_RE = re.compile(r"\[([^\]]*)\]")
_SIZE_WITH_SPACE_RE = re.compile(
    r"(?<=\d)\s+(bytes|byte|KiB|MiB|GiB|KB|MB|GB|K|M|G|B)\b",
    re.IGNORECASE,
)


def parse_vmmap(text: str, filename: str = "vmmap.txt") -> tuple[dict[str, Any], list[str]]:
    """Parse ``__DATA_CONST`` sizes and cryptex references from vmmap output.

    Bracketed region lines use the third size column (virtual, resident,
    dirty, swapped) as dirty bytes. Unbracketed summary rows (for example
    ``vmmap -summary`` or the summary table at the end of full ``vmmap``
    output) use the third size column after the region label (virtual,
    resident, dirty, ...) and ignore the trailing region count. When a file
    contains both bracketed detail rows and an unbracketed summary row, only
    the detail rows are counted. The cryptex subset is always taken from
    bracketed cryptex detail rows.
    """
    warnings: list[str] = []
    detail_bytes = 0
    detail_lines = 0
    summary_bytes = 0
    summary_lines = 0
    cryptex_line_count = 0
    cryptex_detail_bytes = 0
    cryptex_detail_lines = 0

    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line:
            continue
        lower = line.lower()
        is_cryptex = "/system/cryptexes" in lower or "cryptex" in lower
        if is_cryptex:
            cryptex_line_count += 1
        if "__data_const" not in lower:
            continue

        parse_line = _SIZE_WITH_SPACE_RE.sub(r"\1", line)
        bracket = _BRACKET_RE.search(parse_line)
        if bracket is not None:
            tokens = bracket.group(1).split()
            if len(tokens) < 4:
                warnings.append(
                    f"{filename}:{line_no}: __DATA_CONST line has fewer than 4 size columns; skipped"
                )
                continue
            dirty = parse_size(tokens[2])
            if dirty is None:
                warnings.append(
                    f"{filename}:{line_no}: malformed __DATA_CONST dirty size {tokens[2]!r}; skipped"
                )
                continue
            detail_bytes += dirty
            detail_lines += 1
            if is_cryptex:
                cryptex_detail_bytes += dirty
                cryptex_detail_lines += 1
        else:
            tokens = parse_line.split()
            label_index = next(
                (index for index, token in enumerate(tokens) if "__data_const" in token.lower()),
                None,
            )
            if label_index is not None:
                tokens = tokens[label_index + 1 :]
            if len(tokens) < 3:
                warnings.append(
                    f"{filename}:{line_no}: __DATA_CONST summary line has fewer than 3 size columns; skipped"
                )
                continue
            dirty_token = tokens[2].strip(";()[]")
            dirty = parse_size(dirty_token)
            if dirty is None:
                warnings.append(
                    f"{filename}:{line_no}: malformed __DATA_CONST summary dirty size {tokens[2]!r}; skipped"
                )
                continue
            summary_bytes += dirty
            summary_lines += 1

    if detail_lines:
        data_const_bytes = detail_bytes
        data_const_lines = detail_lines
    elif summary_lines:
        data_const_bytes = summary_bytes
        data_const_lines = summary_lines
    else:
        data_const_bytes = None
        data_const_lines = 0
        warnings.append(f"{filename}: no __DATA_CONST sizes parsed")

    result: dict[str, Any] = {
        "present": True,
        "data_const_dirty_bytes": data_const_bytes,
        "data_const_line_count": data_const_lines,
        "cryptex_line_count": cryptex_line_count,
        "cryptex_data_const_dirty_bytes": (
            cryptex_detail_bytes if cryptex_detail_lines else (0 if data_const_lines else None)
        ),
        "cryptex_data_const_line_count": cryptex_detail_lines,
    }
    return result, warnings


_DISABLED_LINE_RE = re.compile(
    r'^\s*"?([^"=\s]+)"?\s*=>\s*"?(true|false|yes|no|enabled|disabled|1|0)"?\s*[;,]?\s*$',
    re.IGNORECASE,
)
_DISABLED_VALUES = {"true", "yes", "enabled", "disabled", "1"}


def parse_disabled(text: str) -> tuple[dict[str, Any], list[str]]:
    """Parse ``launchctl print-disabled system`` override entries."""
    warnings: list[str] = []
    entries = 0
    disabled_labels: list[str] = []
    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line or "=>" not in line:
            continue
        match = _DISABLED_LINE_RE.match(line)
        if match is None:
            warnings.append(f"disabled.txt:{line_no}: skipped malformed override line")
            continue
        entries += 1
        label = match.group(1)
        value = match.group(2).lower()
        if value in _DISABLED_VALUES:
            disabled_labels.append(label)
    if entries == 0:
        warnings.append("disabled.txt: no launchd override entries parsed")
    result: dict[str, Any] = {
        "disabled_count": len(disabled_labels),
        "entries_total": entries,
        "disabled_labels": sorted(set(disabled_labels)),
    }
    return result, warnings


def _empty_ioreg() -> dict[str, Any]:
    return {
        "accelerator_present": None,
        "vram_bytes": None,
        "vram_free_bytes": None,
        "vram_used_bytes": None,
        "vram_source_key": None,
        "entries": [],
        "entries_truncated": False,
        "matched_lines": [],
    }


def _empty_vmmap() -> dict[str, Any]:
    return {
        "present": False,
        "data_const_dirty_bytes": None,
        "data_const_line_count": 0,
        "cryptex_line_count": 0,
        "cryptex_data_const_dirty_bytes": None,
        "cryptex_data_const_line_count": 0,
    }


def parse_guest_directory(raw_dir: str | Path, top_n: int = 10) -> dict[str, Any]:
    """Normalize a directory of raw guest audit output into a JSON report."""
    base = Path(raw_dir)
    if not base.exists():
        raise BenchError(f"raw directory not found: {base}")
    if not base.is_dir():
        raise BenchError(f"raw path is not a directory: {base}")
    missing_required = [
        name for name in REQUIRED_GUEST_FILES if not (base / name).is_file()
    ]
    if missing_required:
        raise BenchError(
            "missing required guest file(s): " + ", ".join(missing_required)
        )

    warnings: list[str] = []
    raw_info: dict[str, dict[str, Any]] = {}
    texts: dict[str, str | None] = {}
    for name in GUEST_FILE_ORDER:
        path = base / name
        present = path.is_file()
        info: dict[str, Any] = {"present": present, "size_bytes": None}
        if present:
            try:
                data = path.read_bytes()
            except OSError as exc:
                if name in REQUIRED_GUEST_FILES:
                    raise BenchError(f"cannot read required guest file {name}: {exc}") from exc
                info["present"] = False
                warnings.append(f"{name}: cannot read file: {exc}")
                texts[name] = None
            else:
                info["size_bytes"] = len(data)
                texts[name] = data.decode("utf-8", errors="replace")
        else:
            texts[name] = None
            if name not in REQUIRED_GUEST_FILES:
                warnings.append(f"{name}: optional file missing")
        raw_info[name] = info

    vm_stat, vm_warnings = parse_vm_stat(texts["vm_stat.txt"] or "")
    warnings.extend(vm_warnings)
    sysctl, sysctl_warnings = parse_sysctl(texts["sysctl.txt"] or "")
    warnings.extend(sysctl_warnings)
    ps, ps_warnings = parse_ps(texts["ps.txt"] or "", top_n=top_n)
    warnings.extend(ps_warnings)

    if texts["ioreg.txt"] is not None:
        gpu, ioreg_warnings = parse_ioreg(texts["ioreg.txt"] or "")
        warnings.extend(ioreg_warnings)
    else:
        gpu = _empty_ioreg()

    vmmap_files: dict[str, dict[str, Any]] = {}
    for name in ("vmmap-cryptexd.txt", "vmmap-summary.txt"):
        content = texts[name]
        if content is not None:
            parsed, vmmap_warnings = parse_vmmap(content, filename=name)
            vmmap_files[name] = parsed
            warnings.extend(vmmap_warnings)
        else:
            vmmap_files[name] = _empty_vmmap()

    selected_vmmap: str | None = None
    for name in ("vmmap-cryptexd.txt", "vmmap-summary.txt"):
        entry = vmmap_files[name]
        if entry["present"] and entry["data_const_dirty_bytes"] is not None:
            selected_vmmap = name
            break
    parsed_sources = [
        name
        for name in ("vmmap-cryptexd.txt", "vmmap-summary.txt")
        if vmmap_files[name]["present"] and vmmap_files[name]["data_const_dirty_bytes"] is not None
    ]
    if selected_vmmap is None:
        data_const_bytes = None
        cryptex_data_const_bytes = None
        cryptex_line_count = sum(entry["cryptex_line_count"] for entry in vmmap_files.values())
        warnings.append("no vmmap input available for guest.cryptexd.data_const_dirty_bytes")
    else:
        selected = vmmap_files[selected_vmmap]
        data_const_bytes = selected["data_const_dirty_bytes"]
        cryptex_data_const_bytes = selected["cryptex_data_const_dirty_bytes"]
        cryptex_line_count = selected["cryptex_line_count"]
        if len(parsed_sources) > 1:
            warnings.append(
                "both vmmap files parsed; using "
                + selected_vmmap
                + " for guest.cryptexd.data_const_dirty_bytes"
            )
    cryptexd = {
        "data_const_dirty_bytes": data_const_bytes,
        "data_const_source": selected_vmmap,
        "cryptex_data_const_dirty_bytes": cryptex_data_const_bytes,
        "cryptex_line_count": cryptex_line_count,
        "files": vmmap_files,
    }

    if texts["disabled.txt"] is not None:
        launchd, disabled_warnings = parse_disabled(texts["disabled.txt"] or "")
        warnings.extend(disabled_warnings)
    else:
        launchd = {"disabled_count": None, "entries_total": None, "disabled_labels": []}

    memory = dict(sysctl)
    memory["vm_stat"] = vm_stat
    memory["vram_bytes"] = gpu["vram_bytes"]
    memory["vram_free_bytes"] = gpu["vram_free_bytes"]
    memory["vram_used_bytes"] = gpu["vram_used_bytes"]

    guest = {
        "memory": memory,
        "ps": ps,
        "gpu": gpu,
        "cryptexd": cryptexd,
        "launchd": launchd,
    }
    return {
        "schema": SCHEMA_GUEST,
        "generated_at": utc_now(),
        "raw": raw_info,
        "warnings": warnings,
        "guest": guest,
    }


# ---------------------------------------------------------------------------
# Compare reports and checks


def load_report(path: Path, label: str) -> dict[str, Any]:
    """Load a normalized guest report JSON file."""
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise BenchError(f"cannot read {label} report {path}: {exc}") from exc
    try:
        payload = json.loads(text)
    except json.JSONDecodeError as exc:
        raise BenchError(f"cannot parse {label} report {path}: {exc}") from exc
    if not isinstance(payload, dict):
        raise BenchError(f"{label} report {path} must be a JSON object")
    if not isinstance(payload.get("guest"), dict):
        raise BenchError(f"{label} report {path} has no 'guest' object")
    return payload


def load_checks(path: Path) -> list[dict[str, Any]]:
    """Load and validate a check/budget JSON file."""
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise BenchError(f"cannot read check file {path}: {exc}") from exc
    try:
        payload = json.loads(text)
    except json.JSONDecodeError as exc:
        raise CheckConfigError(f"cannot parse check file {path}: {exc}") from exc
    if not isinstance(payload, dict):
        raise CheckConfigError("check file must be a JSON object with a 'checks' list")
    checks = payload.get("checks")
    if not isinstance(checks, list):
        raise CheckConfigError("check file must contain a 'checks' list")
    return validate_checks(checks)


_ALLOWED_CHECK_KEYS = {
    "metric",
    "direction",
    "min_percent",
    "max_percent",
    "min_delta",
    "max_delta",
    "min",
    "max",
    "description",
    "name",
}
_NUMERIC_CHECK_KEYS = (
    "min_percent",
    "max_percent",
    "min_delta",
    "max_delta",
    "min",
    "max",
)


def validate_checks(checks: Any) -> list[dict[str, Any]]:
    """Validate check definitions; raise CheckConfigError on bad input."""
    if not isinstance(checks, list):
        raise CheckConfigError("'checks' must be a list")
    validated: list[dict[str, Any]] = []
    for index, check in enumerate(checks):
        if not isinstance(check, dict):
            raise CheckConfigError(f"check #{index} must be an object")
        unknown = sorted(set(check) - _ALLOWED_CHECK_KEYS)
        if unknown:
            raise CheckConfigError(
                f"check #{index} has unknown key(s): {', '.join(unknown)}"
            )
        metric = check.get("metric")
        if not isinstance(metric, str) or not metric.strip():
            raise CheckConfigError(f"check #{index} requires a non-empty 'metric'")
        direction = check.get("direction")
        if direction is not None and direction not in ("decrease", "increase"):
            raise CheckConfigError(
                f"check #{index} direction must be 'decrease' or 'increase'"
            )
        for key in _NUMERIC_CHECK_KEYS:
            if key not in check:
                continue
            value = check[key]
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise CheckConfigError(f"check #{index} '{key}' must be a number")
            if not math.isfinite(float(value)):
                raise CheckConfigError(f"check #{index} '{key}' must be finite")
        validated.append(check)
    return validated


def flatten_numeric_metrics(node: Any, prefix: str = "") -> dict[str, int | float]:
    """Flatten nested numeric values into dotted metric names."""
    result: dict[str, int | float] = {}
    if not isinstance(node, dict):
        return result
    for key, value in node.items():
        if not isinstance(key, str):
            continue
        full = f"{prefix}.{key}" if prefix else key
        if isinstance(value, dict):
            result.update(flatten_numeric_metrics(value, full))
        elif isinstance(value, bool):
            continue
        elif isinstance(value, (int, float)):
            result[full] = value
    return result


def _metric_delta(
    before: int | float | None, after: int | float | None
) -> dict[str, Any]:
    if before is None or after is None:
        return {
            "before": before,
            "after": after,
            "delta": None,
            "percent_change": None,
        }
    delta = after - before
    percent: float | None = None
    if before != 0:
        percent = round(delta / abs(before) * 100.0, 4)
    return {
        "before": before,
        "after": after,
        "delta": delta,
        "percent_change": percent,
    }


def _evaluate_check(
    check: dict[str, Any],
    before_metrics: dict[str, int | float],
    after_metrics: dict[str, int | float],
) -> dict[str, Any]:
    metric = check["metric"]
    reasons: list[str] = []
    missing_sides = []
    if metric not in before_metrics:
        missing_sides.append("before")
    if metric not in after_metrics:
        missing_sides.append("after")
    if missing_sides:
        side_text = " and ".join(missing_sides)
        reason = f"metric missing from {side_text} report (or not numeric)"
        return {
            "metric": metric,
            "check": check,
            "status": "fail",
            "passed": False,
            "reasons": [reason],
            "reason": reason,
            "before": before_metrics.get(metric),
            "after": after_metrics.get(metric),
            "delta": None,
            "percent_change": None,
        }

    before = before_metrics[metric]
    after = after_metrics[metric]
    delta = after - before
    percent = (delta / abs(before) * 100.0) if before != 0 else None
    direction = check.get("direction")

    if direction == "decrease":
        progress = -delta
        progress_percent = -percent if percent is not None else None
        if delta > 0:
            reasons.append(f"expected decrease but metric rose by {delta}")
    elif direction == "increase":
        progress = delta
        progress_percent = percent
        if delta < 0:
            reasons.append(f"expected increase but metric fell by {-delta}")
    else:
        progress = delta
        progress_percent = percent

    if "min_percent" in check:
        required = check["min_percent"]
        if percent is None:
            reasons.append("percent change undefined because before value is 0")
        elif progress_percent is not None and progress_percent + 1e-9 < required:
            reasons.append(
                f"percent movement {progress_percent:.4f}% below required {required}%"
            )
    if "max_percent" in check:
        allowed = check["max_percent"]
        if percent is None:
            reasons.append("percent change undefined because before value is 0")
        elif progress_percent is not None and progress_percent - 1e-9 > allowed:
            reasons.append(
                f"percent movement {progress_percent:.4f}% exceeds allowed {allowed}%"
            )
    if "min_delta" in check:
        required_delta = check["min_delta"]
        if progress + 1e-9 < required_delta:
            reasons.append(
                f"delta movement {progress} below required {required_delta}"
            )
    if "max_delta" in check:
        allowed_delta = check["max_delta"]
        if progress - 1e-9 > allowed_delta:
            reasons.append(
                f"delta movement {progress} exceeds allowed {allowed_delta}"
            )
    if "min" in check and after < check["min"]:
        reasons.append(f"after value {after} below minimum {check['min']}")
    if "max" in check and after > check["max"]:
        reasons.append(f"after value {after} exceeds maximum {check['max']}")

    status = "pass" if not reasons else "fail"
    return {
        "metric": metric,
        "check": check,
        "status": status,
        "passed": not reasons,
        "reasons": reasons,
        "reason": "; ".join(reasons) if reasons else "ok",
        "before": before,
        "after": after,
        "delta": delta,
        "percent_change": round(percent, 4) if percent is not None else None,
    }


def compare_reports(
    before: dict[str, Any],
    after: dict[str, Any],
    checks: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Compare two normalized guest reports and evaluate optional checks."""
    before_metrics = flatten_numeric_metrics(before.get("guest", {}), "guest")
    after_metrics = flatten_numeric_metrics(after.get("guest", {}), "guest")
    all_names = sorted(set(before_metrics) | set(after_metrics))
    metrics = {
        name: _metric_delta(before_metrics.get(name), after_metrics.get(name))
        for name in all_names
    }

    check_results: list[dict[str, Any]] = []
    if checks:
        validated = validate_checks(checks)
        check_results = [
            _evaluate_check(check, before_metrics, after_metrics) for check in validated
        ]
    passed = all(item["status"] == "pass" for item in check_results)
    return {
        "schema": SCHEMA_COMPARE,
        "generated_at": utc_now(),
        "before": {
            "schema": before.get("schema"),
            "generated_at": before.get("generated_at"),
        },
        "after": {
            "schema": after.get("schema"),
            "generated_at": after.get("generated_at"),
        },
        "metrics": metrics,
        "checks": check_results,
        "checks_evaluated": len(check_results),
        "passed": passed,
    }


def _format_value(value: Any) -> str:
    if value is None:
        return "n/a"
    return str(value)


def format_compare_human(result: dict[str, Any]) -> str:
    """Render a human-readable comparison summary."""
    lines = ["compare metrics:"]
    for name in sorted(result["metrics"]):
        item = result["metrics"][name]
        percent = item["percent_change"]
        percent_text = f"{percent:+.4f}%" if percent is not None else "n/a"
        lines.append(
            f"  {name}: {_format_value(item['before'])} -> "
            f"{_format_value(item['after'])} "
            f"(delta {_format_value(item['delta'])}, {percent_text})"
        )
    if result["checks"]:
        lines.append("checks:")
        for item in result["checks"]:
            status = item["status"].upper()
            lines.append(
                f"  {status} {item['metric']}: {item['reason']} "
                f"[before={_format_value(item['before'])}, "
                f"after={_format_value(item['after'])}]"
            )
        passed = sum(1 for item in result["checks"] if item["status"] == "pass")
        overall = "PASS" if result["passed"] else "FAIL"
        lines.append(f"result: {overall} ({passed}/{len(result['checks'])} checks passed)")
    else:
        lines.append("result: PASS (no checks)")
    return "\n".join(lines) + "\n"


# ---------------------------------------------------------------------------
# Host process memory sampling (Windows ctypes / Linux procfs)


def _name_matches(candidate: str, wanted: str) -> bool:
    left = candidate.strip().lower()
    right = wanted.strip().replace("\\", "/").rsplit("/", 1)[-1].lower()
    if not left or not right:
        return False
    if left == right:
        return True
    if left == right + ".exe" or right == left + ".exe":
        return True
    # Allow version-suffixed interpreter names such as python3 / python3.13.
    if left.startswith(right) and len(left) > len(right):
        next_char = left[len(right)]
        if next_char.isdigit() or next_char == ".":
            return True
    return False


def _list_processes_windows() -> list[tuple[int, str]]:
    import ctypes
    from ctypes import wintypes

    class PROCESSENTRY32W(ctypes.Structure):
        _fields_ = [
            ("dwSize", wintypes.DWORD),
            ("cntUsage", wintypes.DWORD),
            ("th32ProcessID", wintypes.DWORD),
            ("th32DefaultHeapID", ctypes.c_size_t),
            ("th32ModuleID", wintypes.DWORD),
            ("cntThreads", wintypes.DWORD),
            ("th32ParentProcessID", wintypes.DWORD),
            ("pcPriClassBase", wintypes.LONG),
            ("dwFlags", wintypes.DWORD),
            ("szExeFile", wintypes.WCHAR * 260),
        ]

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    CreateToolhelp32Snapshot = kernel32.CreateToolhelp32Snapshot
    CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
    CreateToolhelp32Snapshot.restype = wintypes.HANDLE
    Process32FirstW = kernel32.Process32FirstW
    Process32FirstW.argtypes = [wintypes.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
    Process32FirstW.restype = wintypes.BOOL
    Process32NextW = kernel32.Process32NextW
    Process32NextW.argtypes = [wintypes.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
    Process32NextW.restype = wintypes.BOOL
    CloseHandle = kernel32.CloseHandle
    CloseHandle.argtypes = [wintypes.HANDLE]
    CloseHandle.restype = wintypes.BOOL

    snapshot = CreateToolhelp32Snapshot(0x00000002, 0)
    invalid_handle = ctypes.c_void_p(-1).value
    if not snapshot or snapshot == invalid_handle:
        error_code = ctypes.get_last_error()
        raise OSError(
            f"CreateToolhelp32Snapshot failed: {ctypes.FormatError(error_code).strip()}"
        )
    processes: list[tuple[int, str]] = []
    try:
        entry = PROCESSENTRY32W()
        entry.dwSize = ctypes.sizeof(PROCESSENTRY32W)
        if Process32FirstW(snapshot, ctypes.byref(entry)):
            while True:
                processes.append((int(entry.th32ProcessID), str(entry.szExeFile)))
                if not Process32NextW(snapshot, ctypes.byref(entry)):
                    break
    finally:
        CloseHandle(snapshot)
    return processes


def _list_processes_linux() -> list[tuple[int, str, str]]:
    """Return (pid, comm, exe basename) for every readable proc entry."""
    processes: list[tuple[int, str, str]] = []
    proc = Path("/proc")
    try:
        entries = list(proc.iterdir())
    except OSError as exc:
        raise OSError(f"cannot enumerate /proc: {exc}") from exc
    for entry in entries:
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        comm = ""
        exe_name = ""
        with contextlib.suppress(OSError):
            comm = (entry / "comm").read_text(encoding="utf-8", errors="replace").strip()
        with contextlib.suppress(OSError):
            exe_name = Path(os.readlink(entry / "exe")).name
        if comm or exe_name:
            processes.append((pid, comm or exe_name, exe_name))
    return processes


def _host_process_table() -> dict[int, dict[str, Any]]:
    table: dict[int, dict[str, Any]] = {}
    if sys.platform == "win32":
        for pid, exe in _list_processes_windows():
            table[pid] = {"name": exe, "aliases": [exe]}
    elif sys.platform.startswith("linux"):
        for pid, comm, exe_name in _list_processes_linux():
            aliases = [alias for alias in (comm, exe_name) if alias]
            table[pid] = {"name": comm or exe_name, "aliases": aliases}
    else:
        raise BenchError(
            "host memory sampling is supported on Windows and Linux only"
        )
    return table


def _windows_process_memory(pid: int) -> dict[str, int]:
    import ctypes
    from ctypes import wintypes

    class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
        _fields_ = [
            ("cb", wintypes.DWORD),
            ("PageFaultCount", wintypes.DWORD),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
        ]

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    psapi = ctypes.WinDLL("psapi", use_last_error=True)
    OpenProcess = kernel32.OpenProcess
    OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    OpenProcess.restype = wintypes.HANDLE
    CloseHandle = kernel32.CloseHandle
    CloseHandle.argtypes = [wintypes.HANDLE]
    CloseHandle.restype = wintypes.BOOL
    GetProcessMemoryInfo = psapi.GetProcessMemoryInfo
    GetProcessMemoryInfo.argtypes = [
        wintypes.HANDLE,
        ctypes.POINTER(PROCESS_MEMORY_COUNTERS),
        wintypes.DWORD,
    ]
    GetProcessMemoryInfo.restype = wintypes.BOOL

    handle = OpenProcess(0x1000 | 0x0010, False, pid)
    if not handle:
        error_code = ctypes.get_last_error()
        message = ctypes.FormatError(error_code).strip()
        raise OSError(f"OpenProcess failed for pid {pid}: {message} (error {error_code})")
    try:
        counters = PROCESS_MEMORY_COUNTERS()
        counters.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS)
        if not GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
            error_code = ctypes.get_last_error()
            message = ctypes.FormatError(error_code).strip()
            raise OSError(
                f"GetProcessMemoryInfo failed for pid {pid}: {message} (error {error_code})"
            )
        return {
            "working_set_bytes": int(counters.WorkingSetSize),
            "peak_working_set_bytes": int(counters.PeakWorkingSetSize),
            "private_bytes": int(counters.PagefileUsage),
            "page_fault_count": int(counters.PageFaultCount),
        }
    finally:
        CloseHandle(handle)


def _linux_process_memory(pid: int) -> dict[str, int]:
    path = Path(f"/proc/{pid}/status")
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError as exc:
        raise OSError(f"cannot read {path}: {exc}") from exc
    fields: dict[str, int] = {}
    for line in text.splitlines():
        if ":" not in line:
            continue
        key, _, rest = line.partition(":")
        parts = rest.split()
        if not parts:
            continue
        try:
            value = int(parts[0])
        except ValueError:
            continue
        fields[key.strip()] = value

    def kib_bytes(name: str) -> int | None:
        value = fields.get(name)
        return None if value is None else value * 1024

    metrics: dict[str, int] = {}
    mapping = (
        ("VmRSS", "working_set_bytes"),
        ("VmHWM", "peak_working_set_bytes"),
        ("RssAnon", "private_bytes"),
        ("VmSize", "virtual_bytes"),
        ("RssFile", "file_bytes"),
        ("VmSwap", "swap_bytes"),
    )
    for source, target in mapping:
        value = kib_bytes(source)
        if value is not None:
            metrics[target] = value
    if "working_set_bytes" not in metrics and not metrics:
        raise OSError(f"no recognized memory fields in {path}")
    return metrics


def sample_process(pid: int) -> dict[str, int]:
    """Sample one process's memory counters in bytes."""
    if sys.platform == "win32":
        metrics = _windows_process_memory(pid)
    elif sys.platform.startswith("linux"):
        metrics = _linux_process_memory(pid)
    else:
        raise OSError("host memory sampling is supported on Windows and Linux only")
    if "working_set_bytes" in metrics:
        metrics["rss_bytes"] = metrics["working_set_bytes"]
    return metrics


def summarize_values(values: list[int | float]) -> dict[str, Any] | None:
    """Compute median/mean/min/max statistics for a non-empty sample list."""
    if not values:
        return None
    return {
        "samples": list(values),
        "count": len(values),
        "min": min(values),
        "max": max(values),
        "median": statistics.median(values),
        "mean": round(sum(values) / len(values), 3),
    }


def _platform_name() -> str:
    if sys.platform == "win32":
        return "windows"
    if sys.platform.startswith("linux"):
        return "linux"
    return sys.platform


def host_sample(
    pids: list[int] | None = None,
    names: list[str] | None = None,
    samples: int = 1,
    interval: float = 0.0,
) -> dict[str, Any]:
    """Sample host process memory for selected pids/names or the current pid."""
    if samples < 1:
        raise UsageError("--samples must be >= 1")
    if not math.isfinite(float(interval)) or interval < 0:
        raise UsageError("--interval must be a non-negative finite number")
    pids = list(pids or [])
    names = list(names or [])
    for pid in pids:
        if pid <= 0:
            raise UsageError("--pid values must be positive integers")

    table = _host_process_table()
    selected: list[tuple[int, str | None]] = []
    seen: set[int] = set()

    if not pids and not names:
        pids = [os.getpid()]
    for pid in pids:
        if pid in seen:
            continue
        seen.add(pid)
        info = table.get(pid)
        selected.append((pid, info["name"] if info else None))
    for raw_name in names:
        if not str(raw_name).strip():
            raise UsageError("--name must not be empty")
        matches = sorted(
            pid
            for pid, info in table.items()
            if any(_name_matches(alias, str(raw_name)) for alias in info["aliases"])
        )
        if not matches:
            raise BenchError(f"no running process matches name {raw_name!r}")
        for pid in matches:
            if pid in seen:
                continue
            seen.add(pid)
            selected.append((pid, table[pid]["name"]))

    per_process_values: dict[int, dict[str, list[int | float]]] = {
        pid: {} for pid, _ in selected
    }
    per_process_errors: dict[int, list[str]] = {pid: [] for pid, _ in selected}
    successful_samples: dict[int, int] = {pid: 0 for pid, _ in selected}
    sample_records: list[dict[str, Any]] = []

    for index in range(samples):
        if index > 0 and interval > 0:
            time.sleep(interval)
        timestamp = utc_now()
        process_records: list[dict[str, Any]] = []
        for pid, name in selected:
            metrics: dict[str, int] = {}
            error: str | None = None
            try:
                metrics = sample_process(pid)
            except OSError as exc:
                error = str(exc)
                per_process_errors[pid].append(error)
            else:
                successful_samples[pid] += 1
                for key, value in metrics.items():
                    if isinstance(value, (int, float)) and not isinstance(value, bool):
                        per_process_values[pid].setdefault(key, []).append(value)
            process_records.append(
                {"pid": pid, "name": name, "metrics": metrics, "error": error}
            )
        sample_records.append(
            {"index": index, "timestamp": timestamp, "processes": process_records}
        )

    processes: list[dict[str, Any]] = []
    any_success = False
    for pid, name in selected:
        metric_stats: dict[str, Any] = {}
        for metric_name in sorted(per_process_values[pid]):
            stats = summarize_values(per_process_values[pid][metric_name])
            if stats is not None:
                metric_stats[metric_name] = stats
                any_success = True
        processes.append(
            {
                "pid": pid,
                "name": name,
                "successful_samples": successful_samples[pid],
                "metrics": metric_stats,
                "errors": per_process_errors[pid],
            }
        )
    if not any_success:
        first_error = next(
            (error for errors in per_process_errors.values() for error in errors),
            "unknown error",
        )
        raise BenchError(f"no memory samples collected: {first_error}")

    metric_names = sorted(
        {
            metric_name
            for values in per_process_values.values()
            for metric_name in values
        }
    )
    summary: dict[str, Any] = {}
    for metric_name in metric_names:
        totals: list[int | float] = []
        for record in sample_records:
            total: int | float = 0
            count = 0
            for process_record in record["processes"]:
                value = process_record["metrics"].get(metric_name)
                if isinstance(value, (int, float)) and not isinstance(value, bool):
                    total += value
                    count += 1
            if count > 0:
                totals.append(total)
        stats = summarize_values(totals)
        if stats is not None:
            summary[metric_name] = stats

    return {
        "schema": SCHEMA_HOST,
        "generated_at": utc_now(),
        "platform": _platform_name(),
        "samples_requested": samples,
        "sample_count": len(sample_records),
        "interval_seconds": interval,
        "samples": sample_records,
        "summary": summary,
        "processes": processes,
    }


def run_bench(samples: int = 5, interval: float = 0.2) -> dict[str, Any]:
    """Benchmark the current Python process memory over multiple samples."""
    result = host_sample(pids=[os.getpid()], names=[], samples=samples, interval=interval)
    result["schema"] = SCHEMA_BENCH
    result["command"] = "bench"
    return result


def format_host_human(result: dict[str, Any]) -> str:
    """Render host-sample/bench results as human-readable text."""
    lines = [
        f"{result.get('schema', 'host')} ({result.get('platform', 'unknown')}), "
        f"{result.get('sample_count', len(result.get('samples', [])))} sample(s)"
    ]
    for process in result.get("processes", []):
        name = process.get("name") or "?"
        lines.append(f"pid {process['pid']} ({name}):")
        for metric_name, stats in sorted(process.get("metrics", {}).items()):
            lines.append(
                f"  {metric_name}: median={stats['median']} mean={stats['mean']} "
                f"max={stats['max']} min={stats['min']} (n={stats['count']})"
            )
        errors = process.get("errors", [])
        if errors:
            lines.append(f"  errors: {len(errors)} (first: {errors[0]})")
    lines.append("summary:")
    for metric_name, stats in sorted(result.get("summary", {}).items()):
        lines.append(
            f"  {metric_name}: median={stats['median']} mean={stats['mean']} "
            f"max={stats['max']} min={stats['min']} (n={stats['count']})"
        )
    return "\n".join(lines) + "\n"


# ---------------------------------------------------------------------------
# CLI


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="resource_bench.py",
        description=(
            "Resource-consumption measurement harness for guest audit files "
            "and host process memory."
        ),
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    guest = subparsers.add_parser(
        "parse-guest",
        help="normalize a raw guest snapshot directory into JSON",
        description=(
            "Parse raw guest audit files (vm_stat.txt, sysctl.txt, ps.txt and "
            "optional ioreg.txt, vmmap-cryptexd.txt, vmmap-summary.txt, "
            "disabled.txt) into a normalized JSON report."
        ),
    )
    guest.add_argument("--raw", type=Path, required=True, help="raw snapshot directory")
    guest.add_argument("--out", type=Path, help="write JSON to FILE instead of stdout")
    guest.add_argument(
        "--top",
        type=int,
        default=10,
        help="number of top-RSS processes to include (default: 10)",
    )

    compare = subparsers.add_parser(
        "compare",
        help="compare two normalized guest reports and optional checks",
        description=(
            "Compute deltas and percent changes between two parse-guest reports "
            "and evaluate an optional budget/check JSON file."
        ),
    )
    compare.add_argument("--before", type=Path, required=True, help="baseline JSON report")
    compare.add_argument("--after", type=Path, required=True, help="changed JSON report")
    compare.add_argument("--check", type=Path, help="optional check/budget JSON file")
    compare.add_argument("--json", action="store_true", help="emit JSON instead of text")

    host = subparsers.add_parser(
        "host-sample",
        help="sample host process memory (Windows ctypes / Linux procfs)",
        description=(
            "Sample working set, private bytes and related memory counters for "
            "the current process, explicit pids, or processes matched by name."
        ),
    )
    host.add_argument(
        "--pid",
        type=int,
        action="append",
        default=[],
        help="process id to sample (repeatable)",
    )
    host.add_argument(
        "--name",
        action="append",
        default=[],
        help="executable name to match, case-insensitive (repeatable)",
    )
    host.add_argument(
        "--samples", type=int, default=3, help="number of samples (default: 3)"
    )
    host.add_argument(
        "--interval",
        type=float,
        default=1.0,
        help="seconds between samples (default: 1.0)",
    )
    host.add_argument("--json", action="store_true", help="emit JSON instead of text")

    bench = subparsers.add_parser(
        "bench",
        help="sample the current Python process memory across intervals",
        description="Convenience benchmark that samples the current process memory.",
    )
    bench.add_argument(
        "--samples", type=int, default=5, help="number of samples (default: 5)"
    )
    bench.add_argument(
        "--interval",
        type=float,
        default=0.2,
        help="seconds between samples (default: 0.2)",
    )
    bench.add_argument("--json", action="store_true", help="emit JSON instead of text")
    return parser


def _validate_sampling_args(samples: int, interval: float) -> None:
    if samples < 1:
        raise UsageError("--samples must be >= 1")
    if not math.isfinite(interval) or interval < 0:
        raise UsageError("--interval must be a non-negative finite number")


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.command == "parse-guest":
            if args.top < 1:
                raise UsageError("--top must be >= 1")
            report = parse_guest_directory(args.raw, top_n=args.top)
            if args.out is not None:
                write_json_file(args.out, report)
            else:
                sys.stdout.write(dump_json(report) + "\n")
            return 0
        if args.command == "compare":
            before = load_report(args.before, "before")
            after = load_report(args.after, "after")
            checks = load_checks(args.check) if args.check is not None else None
            result = compare_reports(before, after, checks)
            if args.json:
                sys.stdout.write(dump_json(result) + "\n")
            else:
                sys.stdout.write(format_compare_human(result))
            return 0 if result["passed"] else 1
        if args.command == "host-sample":
            _validate_sampling_args(args.samples, args.interval)
            result = host_sample(
                pids=args.pid,
                names=args.name,
                samples=args.samples,
                interval=args.interval,
            )
            if args.json:
                sys.stdout.write(dump_json(result) + "\n")
            else:
                sys.stdout.write(format_host_human(result))
            return 0
        if args.command == "bench":
            _validate_sampling_args(args.samples, args.interval)
            result = run_bench(samples=args.samples, interval=args.interval)
            if args.json:
                sys.stdout.write(dump_json(result) + "\n")
            else:
                sys.stdout.write(format_host_human(result))
            return 0
    except UsageError as exc:
        print(f"resource_bench.py: error: {exc}", file=sys.stderr)
        return 2
    except CheckConfigError as exc:
        print(f"resource_bench.py: error: {exc}", file=sys.stderr)
        return 2
    except BenchError as exc:
        print(f"resource_bench.py: error: {exc}", file=sys.stderr)
        return 1
    parser.error(f"unknown command: {args.command}")
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
