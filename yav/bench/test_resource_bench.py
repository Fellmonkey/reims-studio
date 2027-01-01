#!/usr/bin/env python3
"""Tests for yav/bench/resource_bench.py.

Run from the repository root:

    python -m unittest discover -s yav/bench -v
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import resource_bench  # noqa: E402

SCRIPT_PATH = SCRIPTS / "resource_bench.py"
HOST_SUPPORTED = sys.platform == "win32" or sys.platform.startswith("linux")

VM_STAT_TEXT = """Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                               12345.
Pages active:                           200000.
Pages inactive:                         100000.
Pages speculative:                        5000.
Pages throttled:                             0.
Pages wired down:                        50000.
Pages purgeable:                          2500.
"Translation faults":                  1234567.
Pages copy-on-write:                     98765.
Pages zero filled:                     2345678.
Pages reactivated:                        4321.
Pages purged:                             1111.
File-backed pages:                      120000.
Anonymous pages:                        185000.
Pages stored in compressor:              40000.
Pages occupied by compressor:            20000.
Decompressions:                           9000.
Compressions:                            12000.
Pageins:                                 34567.
Pageouts:                                  123.
Swapins:                                     0.
Swapouts:                                    0.
"""

SYSCTL_TEXT = """hw.memsize: 8589934592
vm.swapusage: total = 2048.00M  used = 512.50M  free = 1535.50M  (encrypted)
"""

PS_TEXT = """  PID   RSS      VSZ COMM
    1  4096   100000 /sbin/launchd
  100 10240  200000 /usr/libexec/WindowServer
  200  2048   50000 /usr/sbin/cryptexd
"""

IOREG_TEXT = """+-o IOGPUController <class IOGPUController, id 0x100000123, registered, matched, active, busy 0 (12 ms), retain 8>
  | |   "VRAM,totalMB" = 2048
  | |   "VRAM,totalBytes" = 2147483648
  | |   "IOAccelerator" = <class IOAccelerator>
  | |   "model" = <"Paravirtualized GPU">
"""

# Compact synthetic excerpt matching live filtered ioreg output: the real
# accelerator total appears twice, while embedded compatibility metadata
# carries a different total plus vramFreeBytes in two identical entries.
IOREG_LIVE_SHAPE_TEXT = """    | |   | |   "VRAM,totalMB" = 4218
    | |   | | |   "VRAM,totalMB" = 4218
    | | |   "Entries" = ({"IOName"="IOAccelerator","IOClass"="IOAccelerator","PerformanceStatistics"={"vramFreeBytes"=15728640},"VRAM,totalMB"=16384})
    | | |       "IOCompatibilityProperties" = {"IOName"="IOAccelerator","PerformanceStatistics"={"vramFreeBytes"=15728640},"VRAM,totalMB"=16384}
"""

VMMAP_CRYPTEXD_TEXT = """__DATA_CONST               10a100000-10a140000    [  256K   256K   32K    0K] r--/rw- SM=COW  /usr/lib/dyld
__DATA_CONST               10a140000-10a180000    [  256K   256K   16K    0K] r--/rw- SM=COW  /System/Cryptexes/OS/System/Library/Frameworks/Foo.framework/Foo
cryptex region             10a180000-10a1c0000    [  512K   512K   24K    0K] r--/rw- SM=COW  /System/Cryptexes/OS/usr/lib/libbar.dylib
"""

# Compact synthetic excerpt matching live vmmap output: bracketed detail rows
# plus the unbracketed summary row whose trailing 531 is a region count.
VMMAP_LIVE_COMBINED_TEXT = """__DATA_CONST                1030c7000-1030cd000    [   24K    24K     4K     0K] r--/rw- SM=COW          /usr/libexec/cryptexd
__DATA_CONST                10a100000-10a140000    [  256K   256K     0K     0K] r--/rw- SM=COW          /usr/lib/dyld
__DATA_CONST                      69.7M    33.3M       4K       0K       0K       0K       0K      531
"""

VMMAP_SUMMARY_TEXT = """REGION TYPE                        VIRTUAL SIZE
===========                        ============
__DATA_CONST                      69.7M    33.3M       4K       0K       0K       0K       0K      531
TOTAL                              1.5G   395.3M    1240K       0K       0K      20K       0K     2114
"""

DISABLED_TEXT = """disabled services = {
\t"com.apple.analyticsd" => true
\t"com.apple.apsd" => true
\t"com.apple.bird" => false
\t"com.apple.example.enabled" => enabled
}
"""


def run_main(argv: list[str]) -> tuple[int, str, str]:
    stdout = io.StringIO()
    stderr = io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        try:
            code = resource_bench.main(argv)
        except SystemExit as exc:
            if isinstance(exc.code, int):
                code = exc.code
            elif exc.code is None:
                code = 0
            else:
                code = 1
    return code, stdout.getvalue(), stderr.getvalue()


def write_files(base: Path, files: dict[str, str]) -> Path:
    base.mkdir(parents=True, exist_ok=True)
    for name, content in files.items():
        (base / name).write_text(content, encoding="utf-8")
    return base


def base_guest_files() -> dict[str, str]:
    return {
        "vm_stat.txt": VM_STAT_TEXT,
        "sysctl.txt": SYSCTL_TEXT,
        "ps.txt": PS_TEXT,
    }


def full_guest_files() -> dict[str, str]:
    files = base_guest_files()
    files.update(
        {
            "ioreg.txt": IOREG_TEXT,
            "vmmap-cryptexd.txt": VMMAP_CRYPTEXD_TEXT,
            "vmmap-summary.txt": VMMAP_SUMMARY_TEXT,
            "disabled.txt": DISABLED_TEXT,
        }
    )
    return files


class SizeParsingTests(unittest.TestCase):
    def test_parse_size_units_and_raw_bytes(self) -> None:
        self.assertEqual(resource_bench.parse_size("4096"), 4096)
        self.assertEqual(resource_bench.parse_size("65536"), 65536)
        self.assertEqual(resource_bench.parse_size("16K"), 16 * 1024)
        self.assertEqual(resource_bench.parse_size("16KiB"), 16 * 1024)
        self.assertEqual(resource_bench.parse_size("2M"), 2 * 1024**2)
        self.assertEqual(resource_bench.parse_size("1.5MiB"), int(1.5 * 1024**2))
        self.assertEqual(resource_bench.parse_size("2G"), 2 * 1024**3)
        self.assertEqual(resource_bench.parse_size("1GiB"), 1024**3)
        self.assertEqual(resource_bench.parse_size("512.50M"), 512.5 * 1024**2)
        self.assertEqual(resource_bench.parse_size("1,024K"), 1024 * 1024)
        self.assertEqual(resource_bench.parse_size("0K"), 0)
        self.assertEqual(resource_bench.parse_size("256K."), 256 * 1024)

    def test_parse_size_rejects_invalid_tokens(self) -> None:
        for token in ("", "nope", "-5M", "12XB", "1.2.3M", "abc123"):
            self.assertIsNone(resource_bench.parse_size(token), token)


class GuestParserTests(unittest.TestCase):
    def test_vm_stat_parses_pages_and_bytes(self) -> None:
        parsed, warnings = resource_bench.parse_vm_stat(VM_STAT_TEXT)
        self.assertEqual(warnings, [])
        self.assertEqual(parsed["page_size_bytes"], 16384)
        self.assertEqual(parsed["pages"]["free"], 12345)
        self.assertEqual(parsed["pages"]["active"], 200000)
        self.assertEqual(parsed["pages"]["inactive"], 100000)
        self.assertEqual(parsed["pages"]["wired"], 50000)
        self.assertEqual(parsed["pages"]["speculative"], 5000)
        self.assertEqual(parsed["pages"]["compressor"], 20000)
        self.assertEqual(parsed["pages"]["compressor_stored"], 40000)
        self.assertEqual(parsed["free_bytes"], 12345 * 16384)
        self.assertEqual(parsed["active_bytes"], 200000 * 16384)
        self.assertEqual(parsed["inactive_bytes"], 100000 * 16384)
        self.assertEqual(parsed["wired_bytes"], 50000 * 16384)
        self.assertEqual(parsed["speculative_bytes"], 5000 * 16384)
        self.assertEqual(parsed["compressed_bytes"], 20000 * 16384)
        self.assertEqual(parsed["bytes"]["wired"], 50000 * 16384)

    def test_vm_stat_malformed_lines_are_skipped_with_warnings(self) -> None:
        text = """Mach Virtual Memory Statistics: (page size of 4096 bytes)
Pages free: notanumber.
Pages active: 100.
Pages negative: -3.
"""
        parsed, warnings = resource_bench.parse_vm_stat(text)
        self.assertEqual(parsed["page_size_bytes"], 4096)
        self.assertIsNone(parsed["free_bytes"])
        self.assertEqual(parsed["active_bytes"], 100 * 4096)
        self.assertTrue(any("malformed value" in item for item in warnings))
        self.assertTrue(any("Pages free" in item for item in warnings))

    def test_vm_stat_missing_page_size_disables_bytes(self) -> None:
        parsed, warnings = resource_bench.parse_vm_stat("Pages free: 10.\n")
        self.assertIsNone(parsed["page_size_bytes"])
        self.assertIsNone(parsed["free_bytes"])
        self.assertEqual(parsed["pages"]["free"], 10)
        self.assertTrue(any("page size" in item for item in warnings))

    def test_sysctl_parses_memory_and_swap_units(self) -> None:
        parsed, warnings = resource_bench.parse_sysctl(SYSCTL_TEXT)
        self.assertEqual(warnings, [])
        self.assertEqual(parsed["hw_memsize_bytes"], 8589934592)
        self.assertEqual(parsed["swap_total_bytes"], 2048 * 1024**2)
        self.assertEqual(parsed["swap_used_bytes"], int(512.5 * 1024**2))
        self.assertEqual(parsed["swap_free_bytes"], int(1535.5 * 1024**2))

    def test_sysctl_supports_k_m_g_and_raw_units(self) -> None:
        text = (
            "hw.memsize: 4G\n"
            "vm.swapusage: total = 512K  used = 1048576  free = 1.25G  (encrypted)\n"
        )
        parsed, warnings = resource_bench.parse_sysctl(text)
        self.assertEqual(warnings, [])
        self.assertEqual(parsed["hw_memsize_bytes"], 4 * 1024**3)
        self.assertEqual(parsed["swap_total_bytes"], 512 * 1024)
        self.assertEqual(parsed["swap_used_bytes"], 1048576)
        self.assertEqual(parsed["swap_free_bytes"], int(1.25 * 1024**3))

    def test_sysctl_malformed_values_and_missing_lines(self) -> None:
        text = "hw.memsize: bogus\nvm.swapusage: total = 1G used = nope\n"
        parsed, warnings = resource_bench.parse_sysctl(text)
        self.assertIsNone(parsed["hw_memsize_bytes"])
        self.assertEqual(parsed["swap_total_bytes"], 1024**3)
        self.assertIsNone(parsed["swap_used_bytes"])
        self.assertTrue(any("hw.memsize" in item for item in warnings))
        self.assertTrue(any("swapusage used" in item for item in warnings))
        empty, missing_warnings = resource_bench.parse_sysctl("")
        self.assertIsNone(empty["hw_memsize_bytes"])
        self.assertIsNone(empty["swap_used_bytes"])
        self.assertTrue(any("hw.memsize line missing" in item for item in missing_warnings))
        self.assertTrue(any("vm.swapusage line missing" in item for item in missing_warnings))

    def test_ps_sums_rss_vsz_and_reports_top(self) -> None:
        parsed, warnings = resource_bench.parse_ps(PS_TEXT)
        self.assertEqual(warnings, [])
        self.assertEqual(parsed["process_count"], 3)
        self.assertEqual(parsed["rss_sum_bytes"], (4096 + 10240 + 2048) * 1024)
        self.assertEqual(parsed["vsz_sum_bytes"], (100000 + 200000 + 50000) * 1024)
        top = parsed["top_rss"]
        self.assertEqual([item["pid"] for item in top], [100, 1, 200])
        self.assertEqual(top[0]["comm"], "/usr/libexec/WindowServer")
        self.assertEqual(top[0]["rss_bytes"], 10240 * 1024)

    def test_ps_skips_malformed_rows_and_handles_spaces_in_comm(self) -> None:
        text = """  PID   RSS      VSZ COMM
    1  4096   100000 /sbin/launchd
    2    abc   100000 /bad/rss
    3   1024      xxx /bad/vsz
    4   2048    80000 /ok/two words
"""
        parsed, warnings = resource_bench.parse_ps(text)
        self.assertEqual(parsed["process_count"], 2)
        self.assertEqual(parsed["rss_sum_bytes"], (4096 + 2048) * 1024)
        top = parsed["top_rss"]
        self.assertEqual([item["pid"] for item in top], [1, 4])
        self.assertEqual(top[1]["comm"], "/ok/two words")
        self.assertEqual(len(warnings), 2)

    def test_ps_without_header_or_valid_rows(self) -> None:
        parsed, warnings = resource_bench.parse_ps(
            "  7  1024  4096 /usr/bin/tool\n", top_n=5
        )
        self.assertEqual(parsed["process_count"], 1)
        self.assertEqual(parsed["rss_sum_bytes"], 1024 * 1024)
        self.assertEqual(parsed["top_rss"][0]["comm"], "/usr/bin/tool")
        self.assertEqual(warnings, [])

        empty, empty_warnings = resource_bench.parse_ps("")
        self.assertIsNone(empty["process_count"])
        self.assertIsNone(empty["rss_sum_bytes"])
        self.assertEqual(empty["top_rss"], [])
        self.assertTrue(any("no process rows" in item for item in empty_warnings))

    def test_ioreg_extracts_vram_and_accelerator_presence(self) -> None:
        parsed, warnings = resource_bench.parse_ioreg(IOREG_TEXT)
        self.assertEqual(warnings, [])
        self.assertTrue(parsed["accelerator_present"])
        self.assertEqual(parsed["vram_bytes"], 2147483648)
        self.assertIsNone(parsed["vram_free_bytes"])
        self.assertIsNone(parsed["vram_used_bytes"])
        self.assertEqual(parsed["vram_source_key"], "VRAM,totalBytes")
        self.assertEqual(len(parsed["entries"]), 2)
        by_key = {entry["key"]: entry for entry in parsed["entries"]}
        self.assertEqual(by_key["VRAM,totalMB"]["implied_unit"], "MiB")
        self.assertEqual(by_key["VRAM,totalMB"]["bytes"], 2048 * 1024**2)
        self.assertEqual(by_key["VRAM,totalBytes"]["implied_unit"], "bytes")
        self.assertEqual(by_key["VRAM,totalBytes"]["bytes"], 2147483648)
        self.assertTrue(parsed["matched_lines"])
        self.assertLessEqual(len(parsed["matched_lines"]), resource_bench.MAX_IOREG_LINES)

    def test_ioreg_totalmb_only_and_hex_and_malformed_warning(self) -> None:
        text = """  | |   "VRAM,totalMB" = 512
  | |   "VRAM,totalBytes" = <data>
  | |   "IOAccelerator" = <class IOAccelerator>
"""
        parsed, warnings = resource_bench.parse_ioreg(text)
        self.assertEqual(parsed["vram_bytes"], 512 * 1024**2)
        self.assertEqual(parsed["vram_source_key"], "VRAM,totalMB")
        self.assertTrue(parsed["accelerator_present"])
        self.assertTrue(any("non-numeric" in item for item in warnings))

        hex_parsed, _ = resource_bench.parse_ioreg(
            '  | |   "VRAM,totalBytes" = 0x80000000\n'
        )
        self.assertEqual(hex_parsed["vram_bytes"], 0x80000000)
        self.assertFalse(hex_parsed["accelerator_present"])

        missing, missing_warnings = resource_bench.parse_ioreg(
            '  | |   "IOAccelerator" = <class IOAccelerator>\n'
        )
        self.assertIsNone(missing["vram_bytes"])
        self.assertIsNone(missing["vram_free_bytes"])
        self.assertIsNone(missing["vram_used_bytes"])
        self.assertTrue(any("no numeric VRAM" in item for item in missing_warnings))

    def test_ioreg_live_shape_vram_free_and_used(self) -> None:
        parsed, warnings = resource_bench.parse_ioreg(IOREG_LIVE_SHAPE_TEXT)
        self.assertEqual(warnings, [])
        total = 4218 * 1024**2
        self.assertEqual(parsed["vram_bytes"], total)
        self.assertEqual(parsed["vram_source_key"], "VRAM,totalMB")
        self.assertEqual(parsed["vram_free_bytes"], 15728640)
        self.assertEqual(parsed["vram_used_bytes"], total - 15728640)
        # Embedded metadata total (16384) must not replace the accelerator total.
        self.assertNotEqual(parsed["vram_bytes"], 16384 * 1024**2)

    def test_ioreg_vram_free_distinct_values_warn_and_first_wins(self) -> None:
        text = """  | |   "VRAM,totalMB" = 512
  | |   "PerformanceStatistics" = {"vramFreeBytes"=1048576}
  | |   "PerformanceStatistics" = {"vramFreeBytes"=2097152}
"""
        parsed, warnings = resource_bench.parse_ioreg(text)
        self.assertEqual(parsed["vram_bytes"], 512 * 1024**2)
        self.assertEqual(parsed["vram_free_bytes"], 1048576)
        self.assertEqual(parsed["vram_used_bytes"], 512 * 1024**2 - 1048576)
        self.assertTrue(any("multiple distinct vramFreeBytes" in item for item in warnings))

        only_free, _ = resource_bench.parse_ioreg('  | |   "vramFreeBytes" = 4096\n')
        self.assertEqual(only_free["vram_free_bytes"], 4096)
        self.assertIsNone(only_free["vram_used_bytes"])

    def test_vmmap_bracketed_dirty_column_and_cryptex_subset(self) -> None:
        parsed, warnings = resource_bench.parse_vmmap(
            VMMAP_CRYPTEXD_TEXT, filename="vmmap-cryptexd.txt"
        )
        self.assertEqual(warnings, [])
        self.assertEqual(parsed["data_const_dirty_bytes"], (32 + 16) * 1024)
        self.assertEqual(parsed["data_const_line_count"], 2)
        self.assertEqual(parsed["cryptex_line_count"], 2)
        self.assertEqual(parsed["cryptex_data_const_dirty_bytes"], 16 * 1024)
        self.assertEqual(parsed["cryptex_data_const_line_count"], 1)

    def test_vmmap_summary_and_mixed_units_and_malformed(self) -> None:
        parsed, warnings = resource_bench.parse_vmmap(
            VMMAP_SUMMARY_TEXT, filename="vmmap-summary.txt"
        )
        self.assertEqual(warnings, [])
        self.assertEqual(parsed["data_const_dirty_bytes"], 4 * 1024)
        self.assertEqual(parsed["data_const_line_count"], 1)
        self.assertEqual(parsed["cryptex_data_const_dirty_bytes"], 0)

        mixed = """__DATA_CONST 1000-2000 [ 2M 2M 0.5M 0K] r--/rw- /usr/lib/foo
__DATA_CONST 2000-3000 [ 1G 1G 1G 0K] r--/rw- /System/Cryptexes/foo
__DATA_CONST 3000-4000 [ 64K 64K 65536 0K] r--/rw- /usr/lib/raw
__DATA_CONST 4000-5000 [ 64K 64K nope 0K] r--/rw- /usr/lib/bad
__DATA_CONST 5000-6000 [ 64K 0K] r--/rw- /usr/lib/short
__DATA_CONST 6000-7000 [ 64K 64K 2 MiB 0K] r--/rw- /usr/lib/spaced
"""
        parsed, warnings = resource_bench.parse_vmmap(mixed, filename="mixed.txt")
        expected = int(0.5 * 1024**2) + 1024**3 + 65536 + 2 * 1024**2
        self.assertEqual(parsed["data_const_dirty_bytes"], expected)
        self.assertEqual(parsed["data_const_line_count"], 4)
        self.assertEqual(parsed["cryptex_data_const_dirty_bytes"], 1024**3)
        self.assertEqual(len(warnings), 2)
        self.assertTrue(any("malformed" in item for item in warnings))
        self.assertTrue(any("fewer than 4" in item for item in warnings))

        empty, empty_warnings = resource_bench.parse_vmmap("", filename="empty.txt")
        self.assertIsNone(empty["data_const_dirty_bytes"])
        self.assertTrue(any("no __DATA_CONST sizes parsed" in item for item in empty_warnings))

    def test_vmmap_combined_detail_and_summary_prefers_detail(self) -> None:
        parsed, warnings = resource_bench.parse_vmmap(
            VMMAP_LIVE_COMBINED_TEXT, filename="vmmap-cryptexd.txt"
        )
        self.assertEqual(warnings, [])
        self.assertEqual(parsed["data_const_dirty_bytes"], 4096)
        self.assertEqual(parsed["data_const_line_count"], 2)
        self.assertEqual(parsed["cryptex_data_const_dirty_bytes"], 4096)
        self.assertEqual(parsed["cryptex_data_const_line_count"], 1)
        self.assertEqual(parsed["cryptex_line_count"], 1)

    def test_vmmap_summary_only_ignores_region_count_and_warns_malformed(self) -> None:
        text = """__DATA_CONST                      69.7M    33.3M       4K       0K       0K       0K       0K      531
__DATA_CONST                      69.7M    33.3M     bogus       0K       0K       0K       0K      531
__DATA_CONST                      69.7M    33.3M
__DATA_CONST                               4K
"""
        parsed, warnings = resource_bench.parse_vmmap(
            text, filename="vmmap-summary.txt"
        )
        self.assertEqual(parsed["data_const_dirty_bytes"], 4096)
        self.assertEqual(parsed["data_const_line_count"], 1)
        self.assertEqual(parsed["cryptex_data_const_dirty_bytes"], 0)
        self.assertEqual(len(warnings), 3)
        self.assertTrue(any("malformed" in item for item in warnings))
        self.assertTrue(any("fewer than 3" in item for item in warnings))

    def test_disabled_counts_boolean_and_word_styles(self) -> None:
        parsed, warnings = resource_bench.parse_disabled(DISABLED_TEXT)
        self.assertEqual(warnings, [])
        self.assertEqual(parsed["entries_total"], 4)
        self.assertEqual(parsed["disabled_count"], 3)
        self.assertEqual(
            parsed["disabled_labels"],
            ["com.apple.analyticsd", "com.apple.apsd", "com.apple.example.enabled"],
        )

        text = (
            'disabled services = {\n'
            '  "com.apple.one" => true;\n'
            '  com.apple.two => disabled\n'
            '  "com.apple.three" => enabled\n'
            '  "com.apple.four" => false\n'
            '  "com.apple.bad" => maybe\n'
            '}\n'
        )
        parsed, warnings = resource_bench.parse_disabled(text)
        self.assertEqual(parsed["entries_total"], 4)
        self.assertEqual(parsed["disabled_count"], 3)
        self.assertEqual(len(warnings), 1)

        empty, empty_warnings = resource_bench.parse_disabled(
            "disabled services = {\n}\n"
        )
        self.assertEqual(empty["disabled_count"], 0)
        self.assertEqual(empty["entries_total"], 0)
        self.assertTrue(any("no launchd override" in item for item in empty_warnings))

    def test_parse_guest_directory_full_fixture(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            raw = write_files(Path(tmp) / "raw", full_guest_files())
            report = resource_bench.parse_guest_directory(raw)
        self.assertEqual(report["schema"], "yav.bench.guest.v1")
        self.assertIn("generated_at", report)
        # Both vmmap files are present, so precedence is recorded as a warning.
        self.assertEqual(len(report["warnings"]), 1)
        self.assertIn("both vmmap files parsed", report["warnings"][0])
        self.assertIn("vmmap-cryptexd.txt", report["warnings"][0])
        for name in resource_bench.GUEST_FILE_ORDER:
            self.assertTrue(report["raw"][name]["present"], name)
            self.assertIsInstance(report["raw"][name]["size_bytes"], int)
        guest = report["guest"]
        self.assertEqual(guest["memory"]["vm_stat"]["free_bytes"], 12345 * 16384)
        self.assertEqual(guest["memory"]["swap_used_bytes"], int(512.5 * 1024**2))
        self.assertEqual(guest["memory"]["hw_memsize_bytes"], 8589934592)
        self.assertEqual(guest["memory"]["vram_bytes"], 2147483648)
        self.assertIsNone(guest["memory"]["vram_free_bytes"])
        self.assertIsNone(guest["memory"]["vram_used_bytes"])
        self.assertEqual(guest["ps"]["process_count"], 3)
        self.assertEqual(guest["ps"]["rss_sum_bytes"], (4096 + 10240 + 2048) * 1024)
        self.assertIsInstance(guest["ps"]["top_rss"], list)
        self.assertEqual(guest["gpu"]["vram_bytes"], 2147483648)
        self.assertIsNone(guest["gpu"]["vram_free_bytes"])
        self.assertIsNone(guest["gpu"]["vram_used_bytes"])
        self.assertTrue(guest["gpu"]["accelerator_present"])
        self.assertEqual(guest["cryptexd"]["data_const_dirty_bytes"], (32 + 16) * 1024)
        self.assertEqual(guest["cryptexd"]["data_const_source"], "vmmap-cryptexd.txt")
        self.assertEqual(
            guest["cryptexd"]["cryptex_data_const_dirty_bytes"], 16 * 1024
        )
        self.assertEqual(guest["cryptexd"]["files"]["vmmap-summary.txt"]["data_const_dirty_bytes"], 4 * 1024)
        self.assertEqual(guest["launchd"]["disabled_count"], 3)

    def test_parse_guest_live_shape_vram_and_combined_vmmap(self) -> None:
        files = base_guest_files()
        files.update(
            {
                "ioreg.txt": IOREG_LIVE_SHAPE_TEXT,
                "vmmap-cryptexd.txt": VMMAP_LIVE_COMBINED_TEXT,
                "vmmap-summary.txt": VMMAP_SUMMARY_TEXT,
                "disabled.txt": DISABLED_TEXT,
            }
        )
        with tempfile.TemporaryDirectory() as tmp:
            raw = write_files(Path(tmp) / "raw", files)
            report = resource_bench.parse_guest_directory(raw)
        self.assertEqual(len(report["warnings"]), 1)
        self.assertIn("both vmmap files parsed", report["warnings"][0])
        guest = report["guest"]
        total = 4218 * 1024**2
        self.assertEqual(guest["gpu"]["vram_bytes"], total)
        self.assertEqual(guest["gpu"]["vram_free_bytes"], 15728640)
        self.assertEqual(guest["gpu"]["vram_used_bytes"], total - 15728640)
        self.assertEqual(guest["memory"]["vram_bytes"], total)
        self.assertEqual(guest["memory"]["vram_free_bytes"], 15728640)
        self.assertEqual(guest["memory"]["vram_used_bytes"], total - 15728640)
        self.assertEqual(guest["cryptexd"]["data_const_dirty_bytes"], 4096)
        self.assertEqual(guest["cryptexd"]["data_const_source"], "vmmap-cryptexd.txt")
        self.assertEqual(guest["cryptexd"]["cryptex_data_const_dirty_bytes"], 4096)
        self.assertEqual(
            guest["cryptexd"]["files"]["vmmap-summary.txt"]["data_const_dirty_bytes"],
            4096,
        )

    def test_parse_guest_summary_fallback_when_cryptexd_file_missing(self) -> None:
        files = base_guest_files()
        files["vmmap-summary.txt"] = VMMAP_SUMMARY_TEXT
        with tempfile.TemporaryDirectory() as tmp:
            raw = write_files(Path(tmp) / "raw", files)
            report = resource_bench.parse_guest_directory(raw)
        self.assertEqual(report["guest"]["cryptexd"]["data_const_dirty_bytes"], 4 * 1024)
        self.assertEqual(
            report["guest"]["cryptexd"]["data_const_source"], "vmmap-summary.txt"
        )
        self.assertEqual(report["guest"]["cryptexd"]["cryptex_data_const_dirty_bytes"], 0)
        warnings = "\n".join(report["warnings"])
        self.assertIn("vmmap-cryptexd.txt: optional file missing", warnings)
        self.assertIn("ioreg.txt: optional file missing", warnings)
        self.assertIn("disabled.txt: optional file missing", warnings)

    def test_parse_guest_missing_optional_files_warns_and_nulls(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            raw = write_files(Path(tmp) / "raw", base_guest_files())
            report = resource_bench.parse_guest_directory(raw)
        self.assertEqual(report["guest"]["memory"]["vm_stat"]["free_bytes"], 12345 * 16384)
        self.assertEqual(report["guest"]["ps"]["process_count"], 3)
        self.assertIsNone(report["guest"]["gpu"]["vram_bytes"])
        self.assertIsNone(report["guest"]["gpu"]["vram_free_bytes"])
        self.assertIsNone(report["guest"]["gpu"]["vram_used_bytes"])
        self.assertIsNone(report["guest"]["gpu"]["accelerator_present"])
        self.assertIsNone(report["guest"]["memory"]["vram_bytes"])
        self.assertIsNone(report["guest"]["memory"]["vram_free_bytes"])
        self.assertIsNone(report["guest"]["memory"]["vram_used_bytes"])
        self.assertIsNone(report["guest"]["cryptexd"]["data_const_dirty_bytes"])
        self.assertIsNone(report["guest"]["cryptexd"]["data_const_source"])
        self.assertIsNone(report["guest"]["launchd"]["disabled_count"])
        self.assertFalse(report["raw"]["ioreg.txt"]["present"])
        self.assertFalse(report["raw"]["vmmap-cryptexd.txt"]["present"])
        self.assertFalse(report["raw"]["disabled.txt"]["present"])
        joined = "\n".join(report["warnings"])
        self.assertIn("ioreg.txt", joined)
        self.assertIn("vmmap-cryptexd.txt", joined)
        self.assertIn("vmmap-summary.txt", joined)
        self.assertIn("disabled.txt", joined)
        self.assertIn("no vmmap input available", joined)

    def test_parse_guest_malformed_lines_skipped(self) -> None:
        files = {
            "vm_stat.txt": (
                "Mach Virtual Memory Statistics: (page size of 4096 bytes)\n"
                "Pages free: bogus.\n"
                "Pages active: 100.\n"
            ),
            "sysctl.txt": "hw.memsize: nope\nvm.swapusage: total = 1G used = bad\n",
            "ps.txt": (
                "  PID   RSS      VSZ COMM\n"
                "    1  4096   100000 /sbin/launchd\n"
                "    2    bad   100000 /bad/row\n"
            ),
            "ioreg.txt": '  | |   "VRAM,totalBytes" = notanumber\n',
            "disabled.txt": '"broken" => maybe\n',
        }
        with tempfile.TemporaryDirectory() as tmp:
            raw = write_files(Path(tmp) / "raw", files)
            report = resource_bench.parse_guest_directory(raw)
        guest = report["guest"]
        self.assertIsNone(guest["memory"]["vm_stat"]["free_bytes"])
        self.assertEqual(guest["memory"]["vm_stat"]["active_bytes"], 100 * 4096)
        self.assertIsNone(guest["memory"]["hw_memsize_bytes"])
        self.assertEqual(guest["memory"]["swap_total_bytes"], 1024**3)
        self.assertIsNone(guest["memory"]["swap_used_bytes"])
        self.assertEqual(guest["ps"]["process_count"], 1)
        self.assertEqual(guest["ps"]["rss_sum_bytes"], 4096 * 1024)
        self.assertIsNone(guest["gpu"]["vram_bytes"])
        self.assertEqual(guest["launchd"]["disabled_count"], 0)
        self.assertTrue(report["warnings"])
        joined = "\n".join(report["warnings"])
        for token in ("vm_stat.txt", "sysctl.txt", "ps.txt", "ioreg.txt", "disabled.txt"):
            self.assertIn(token, joined)

    def test_parse_guest_directory_errors(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            missing_dir = Path(tmp) / "does-not-exist"
            with self.assertRaises(resource_bench.BenchError):
                resource_bench.parse_guest_directory(missing_dir)
            empty_dir = write_files(Path(tmp) / "empty", {})
            with self.assertRaises(resource_bench.BenchError) as ctx:
                resource_bench.parse_guest_directory(empty_dir)
            message = str(ctx.exception)
            self.assertIn("vm_stat.txt", message)
            self.assertIn("sysctl.txt", message)
            self.assertIn("ps.txt", message)

    def test_parse_guest_cli_writes_file_and_stdout(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            raw = write_files(Path(tmp) / "raw", full_guest_files())
            out_file = Path(tmp) / "out" / "guest.json"
            code, stdout, stderr = run_main(
                ["parse-guest", "--raw", str(raw), "--out", str(out_file)]
            )
            self.assertEqual(code, 0, stderr)
            self.assertEqual(stdout, "")
            report = json.loads(out_file.read_text(encoding="utf-8"))
            self.assertEqual(report["schema"], "yav.bench.guest.v1")
            self.assertEqual(report["guest"]["ps"]["process_count"], 3)

            code, stdout, stderr = run_main(["parse-guest", "--raw", str(raw)])
            self.assertEqual(code, 0, stderr)
            self.assertEqual(json.loads(stdout)["schema"], "yav.bench.guest.v1")

    def test_parse_guest_cli_errors(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            code, _, stderr = run_main(
                ["parse-guest", "--raw", str(Path(tmp) / "missing")]
            )
            self.assertNotEqual(code, 0)
            self.assertIn("raw directory not found", stderr)
            empty = Path(tmp) / "empty"
            empty.mkdir()
            code, _, stderr = run_main(["parse-guest", "--raw", str(empty)])
            self.assertNotEqual(code, 0)
            self.assertIn("missing required guest file", stderr)

        code, _, stderr = run_main(["parse-guest", "--raw", "whatever", "--top", "0"])
        self.assertEqual(code, 2)
        self.assertIn("--top", stderr)


class CompareTests(unittest.TestCase):
    def setUp(self) -> None:
        self.before = {
            "schema": "yav.bench.guest.v1",
            "generated_at": "2027-01-01T00:00:00.000Z",
            "guest": {
                "memory": {"vram_bytes": 500, "swap_used_bytes": 0},
                "ps": {
                    "rss_sum_bytes": 1000,
                    "process_count": 100,
                    "top_rss": [{"pid": 1, "rss_bytes": 10}],
                },
                "gpu": {"vram_bytes": 500},
                "launchd": {"disabled_count": 5},
            },
        }
        self.after = {
            "schema": "yav.bench.guest.v1",
            "generated_at": "2027-01-01T00:01:00.000Z",
            "guest": {
                "memory": {"vram_bytes": 600, "swap_used_bytes": 0},
                "ps": {
                    "rss_sum_bytes": 800,
                    "process_count": 90,
                    "top_rss": [{"pid": 1, "rss_bytes": 8}],
                },
                "gpu": {"vram_bytes": 600},
                "launchd": {"disabled_count": 12},
            },
        }

    def evaluate(self, checks: list[dict[str, object]]) -> dict[str, object]:
        return resource_bench.compare_reports(self.before, self.after, checks)

    def test_compare_metrics_deltas_and_percent(self) -> None:
        result = resource_bench.compare_reports(self.before, self.after, None)
        self.assertEqual(result["schema"], "yav.bench.compare.v1")
        self.assertTrue(result["passed"])
        self.assertEqual(result["checks"], [])
        rss = result["metrics"]["guest.ps.rss_sum_bytes"]
        self.assertEqual(rss["before"], 1000)
        self.assertEqual(rss["after"], 800)
        self.assertEqual(rss["delta"], -200)
        self.assertAlmostEqual(rss["percent_change"], -20.0)
        vram = result["metrics"]["guest.gpu.vram_bytes"]
        self.assertEqual(vram["delta"], 100)
        self.assertAlmostEqual(vram["percent_change"], 20.0)
        memory_vram = result["metrics"]["guest.memory.vram_bytes"]
        self.assertEqual(memory_vram["delta"], 100)
        swap = result["metrics"]["guest.memory.swap_used_bytes"]
        self.assertEqual(swap["delta"], 0)
        self.assertIsNone(swap["percent_change"])
        self.assertIn("guest.launchd.disabled_count", result["metrics"])
        self.assertNotIn("guest.ps.top_rss", result["metrics"])

    def test_pass_rules(self) -> None:
        checks = [
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "min_percent": 10},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "min_percent": 20},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "max_percent": 25},
            {"metric": "guest.gpu.vram_bytes", "direction": "increase", "min_percent": 15},
            {"metric": "guest.gpu.vram_bytes", "direction": "increase", "max_percent": 25},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "min_delta": 150},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "max_delta": 250},
            {"metric": "guest.gpu.vram_bytes", "direction": "increase", "min_delta": 50},
            {"metric": "guest.gpu.vram_bytes", "direction": "increase", "max_delta": 150},
            {"metric": "guest.memory.vram_bytes", "max": 600},
            {"metric": "guest.memory.vram_bytes", "min": 550},
            {"metric": "guest.ps.rss_sum_bytes", "max": 800},
            {"metric": "guest.launchd.disabled_count", "direction": "increase", "min_percent": 100},
            {"metric": "guest.ps.rss_sum_bytes", "min_delta": -300, "max_delta": -100},
            {"metric": "guest.ps.rss_sum_bytes", "max_percent": -10},
            {"metric": "guest.memory.swap_used_bytes", "max": 0},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "name": "rss"},
        ]
        result = self.evaluate(checks)
        self.assertTrue(result["passed"])
        self.assertEqual(len(result["checks"]), len(checks))
        for item in result["checks"]:
            self.assertEqual(item["status"], "pass", item["reason"])

    def test_fail_rules(self) -> None:
        checks = [
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "min_percent": 25},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "max_percent": 10},
            {"metric": "guest.gpu.vram_bytes", "direction": "increase", "min_percent": 25},
            {"metric": "guest.gpu.vram_bytes", "direction": "increase", "max_percent": 10},
            {"metric": "guest.gpu.vram_bytes", "direction": "decrease", "min_percent": 10},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "increase", "min_percent": 10},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "min_delta": 250},
            {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "max_delta": 150},
            {"metric": "guest.gpu.vram_bytes", "direction": "increase", "min_delta": 150},
            {"metric": "guest.memory.vram_bytes", "max": 550},
            {"metric": "guest.memory.vram_bytes", "min": 650},
            {"metric": "guest.launchd.disabled_count", "direction": "decrease", "min_percent": 5},
            {"metric": "guest.launchd.disabled_count", "direction": "increase", "min_percent": 150},
            {"metric": "guest.ps.rss_sum_bytes", "min_delta": -100},
            {"metric": "guest.ps.rss_sum_bytes", "max_percent": -25},
        ]
        result = self.evaluate(checks)
        self.assertFalse(result["passed"])
        for item in result["checks"]:
            self.assertEqual(item["status"], "fail", item["metric"])
            self.assertTrue(item["reasons"])
            self.assertNotEqual(item["reason"], "ok")

    def test_missing_and_non_numeric_metric_fail_cleanly(self) -> None:
        checks = [
            {"metric": "guest.ps.missing_metric", "max": 10},
            {"metric": "guest.ps.top_rss", "max": 10},
        ]
        result = self.evaluate(checks)
        self.assertFalse(result["passed"])
        for item in result["checks"]:
            self.assertEqual(item["status"], "fail")
            self.assertIn("missing", item["reason"])
            self.assertIsNone(item["delta"])

        partial_before = json.loads(json.dumps(self.before))
        partial_before["guest"]["extra"] = {"only_before": 5}
        partial = resource_bench.compare_reports(
            partial_before, self.after, [{"metric": "guest.extra.only_before", "max": 10}]
        )
        self.assertFalse(partial["passed"])
        self.assertIn("after report", partial["checks"][0]["reason"])

    def test_zero_baseline_percent_rule_fails_cleanly(self) -> None:
        result = self.evaluate(
            [
                {
                    "metric": "guest.memory.swap_used_bytes",
                    "direction": "decrease",
                    "min_percent": 1,
                }
            ]
        )
        self.assertFalse(result["passed"])
        reason = result["checks"][0]["reason"]
        self.assertIn("before value is 0", reason)
        self.assertIsNone(result["checks"][0]["percent_change"])

    def test_compare_cli_json_and_exit_codes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            before_path = root / "before.json"
            after_path = root / "after.json"
            before_path.write_text(json.dumps(self.before), encoding="utf-8")
            after_path.write_text(json.dumps(self.after), encoding="utf-8")
            passing = root / "pass.json"
            passing.write_text(
                json.dumps(
                    {
                        "checks": [
                            {
                                "metric": "guest.ps.rss_sum_bytes",
                                "direction": "decrease",
                                "min_percent": 10,
                            },
                            {"metric": "guest.memory.vram_bytes", "max": 700},
                        ]
                    }
                ),
                encoding="utf-8",
            )
            failing = root / "fail.json"
            failing.write_text(
                json.dumps(
                    {
                        "checks": [
                            {
                                "metric": "guest.ps.rss_sum_bytes",
                                "direction": "decrease",
                                "min_percent": 10,
                            },
                            {"metric": "guest.ps.rss_sum_bytes", "max": 700},
                            {"metric": "guest.no.such.metric", "max": 1},
                        ]
                    }
                ),
                encoding="utf-8",
            )

            code, stdout, stderr = run_main(
                [
                    "compare",
                    "--before",
                    str(before_path),
                    "--after",
                    str(after_path),
                    "--json",
                ]
            )
            self.assertEqual(code, 0, stderr)
            payload = json.loads(stdout)
            self.assertTrue(payload["passed"])
            self.assertEqual(payload["metrics"]["guest.ps.rss_sum_bytes"]["delta"], -200)

            code, stdout, stderr = run_main(
                [
                    "compare",
                    "--before",
                    str(before_path),
                    "--after",
                    str(after_path),
                    "--check",
                    str(passing),
                    "--json",
                ]
            )
            self.assertEqual(code, 0, stderr)
            payload = json.loads(stdout)
            self.assertTrue(payload["passed"])
            self.assertEqual([item["status"] for item in payload["checks"]], ["pass", "pass"])

            code, stdout, _ = run_main(
                [
                    "compare",
                    "--before",
                    str(before_path),
                    "--after",
                    str(after_path),
                    "--check",
                    str(failing),
                ]
            )
            self.assertEqual(code, 1)
            self.assertIn("FAIL", stdout)
            self.assertIn("PASS", stdout)
            self.assertIn("guest.no.such.metric", stdout)

            code, stdout, _ = run_main(
                [
                    "compare",
                    "--before",
                    str(before_path),
                    "--after",
                    str(after_path),
                    "--check",
                    str(failing),
                    "--json",
                ]
            )
            self.assertEqual(code, 1)
            payload = json.loads(stdout)
            self.assertFalse(payload["passed"])
            self.assertEqual(
                [item["status"] for item in payload["checks"]],
                ["pass", "fail", "fail"],
            )
            self.assertIn("missing", payload["checks"][2]["reason"])

    def test_compare_cli_invalid_inputs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            valid = root / "valid.json"
            valid.write_text(json.dumps(self.before), encoding="utf-8")
            bad_report = root / "bad.json"
            bad_report.write_text(json.dumps({"schema": "x"}), encoding="utf-8")
            bad_json = root / "bad.json.txt"
            bad_json.write_text("{not json", encoding="utf-8")
            bad_check = root / "bad-check.json"
            bad_check.write_text(
                json.dumps({"checks": [{"metric": "m", "direction": "sideways"}]}),
                encoding="utf-8",
            )
            bad_schema = root / "bad-schema.json"
            bad_schema.write_text(json.dumps({"no_checks": []}), encoding="utf-8")

            code, _, stderr = run_main(
                ["compare", "--before", str(root / "missing.json"), "--after", str(valid)]
            )
            self.assertEqual(code, 1)
            self.assertIn("cannot read before report", stderr)

            code, _, stderr = run_main(
                ["compare", "--before", str(bad_report), "--after", str(valid)]
            )
            self.assertEqual(code, 1)
            self.assertIn("no 'guest' object", stderr)

            code, _, stderr = run_main(
                ["compare", "--before", str(bad_json), "--after", str(valid)]
            )
            self.assertEqual(code, 1)
            self.assertIn("cannot parse before report", stderr)

            code, _, stderr = run_main(
                [
                    "compare",
                    "--before",
                    str(valid),
                    "--after",
                    str(valid),
                    "--check",
                    str(bad_check),
                ]
            )
            self.assertEqual(code, 2)
            self.assertIn("direction", stderr)

            code, _, stderr = run_main(
                [
                    "compare",
                    "--before",
                    str(valid),
                    "--after",
                    str(valid),
                    "--check",
                    str(bad_schema),
                ]
            )
            self.assertEqual(code, 2)
            self.assertIn("checks", stderr)

    def test_compare_reports_round_trip_from_guest_parser(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            before_raw = write_files(root / "raw-before", full_guest_files())
            trimmed_files = full_guest_files()
            trimmed_files["disabled.txt"] = DISABLED_TEXT + '\t"com.apple.extra" => true\n'
            trimmed_files["ps.txt"] = PS_TEXT.replace("10240", "8192")
            after_raw = write_files(root / "raw-after", trimmed_files)
            before = resource_bench.parse_guest_directory(before_raw)
            after = resource_bench.parse_guest_directory(after_raw)
            result = resource_bench.compare_reports(
                before,
                after,
                [
                    {
                        "metric": "guest.launchd.disabled_count",
                        "direction": "increase",
                        "min_delta": 1,
                    },
                    {
                        "metric": "guest.ps.rss_sum_bytes",
                        "direction": "decrease",
                        "min_percent": 10,
                    },
                ],
            )
        self.assertTrue(result["passed"])
        self.assertIn("guest.ps.rss_sum_bytes", result["metrics"])
        self.assertAlmostEqual(
            result["metrics"]["guest.ps.rss_sum_bytes"]["delta"], -2048 * 1024
        )


@unittest.skipUnless(HOST_SUPPORTED, "host sampling requires Windows or Linux")
class HostSampleTests(unittest.TestCase):
    def test_host_sample_current_process_json(self) -> None:
        code, stdout, stderr = run_main(
            [
                "host-sample",
                "--pid",
                str(os.getpid()),
                "--samples",
                "2",
                "--interval",
                "0.01",
                "--json",
            ]
        )
        self.assertEqual(code, 0, stderr)
        payload = json.loads(stdout)
        self.assertEqual(payload["schema"], "yav.bench.host.v1")
        self.assertEqual(payload["sample_count"], 2)
        self.assertEqual(len(payload["samples"]), 2)
        self.assertEqual(payload["samples_requested"], 2)
        self.assertEqual(len(payload["processes"]), 1)
        process = payload["processes"][0]
        self.assertEqual(process["pid"], os.getpid())
        self.assertEqual(process["errors"], [])
        for metric in ("working_set_bytes", "rss_bytes", "private_bytes"):
            self.assertIn(metric, payload["summary"], metric)
            stats = payload["summary"][metric]
            self.assertEqual(stats["count"], 2)
            self.assertEqual(len(stats["samples"]), 2)
            self.assertGreater(stats["median"], 0)
            self.assertGreater(stats["max"], 0)
            self.assertGreaterEqual(stats["max"], stats["median"])
            self.assertGreaterEqual(stats["median"], stats["min"])
            self.assertAlmostEqual(stats["mean"], sum(stats["samples"]) / 2, places=2)
        self.assertEqual(
            payload["summary"]["rss_bytes"]["median"],
            payload["summary"]["working_set_bytes"]["median"],
        )
        self.assertIn("peak_working_set_bytes", payload["summary"])

    def test_host_sample_defaults_to_current_process(self) -> None:
        code, stdout, stderr = run_main(
            ["host-sample", "--samples", "1", "--interval", "0", "--json"]
        )
        self.assertEqual(code, 0, stderr)
        payload = json.loads(stdout)
        self.assertEqual(len(payload["processes"]), 1)
        self.assertEqual(payload["processes"][0]["pid"], os.getpid())
        self.assertGreater(payload["summary"]["working_set_bytes"]["median"], 0)

    def test_host_sample_name_filter_finds_python(self) -> None:
        name = os.path.basename(sys.executable)
        if not name:
            self.skipTest("interpreter executable name is unavailable")
        code, stdout, stderr = run_main(
            [
                "host-sample",
                "--name",
                name,
                "--samples",
                "1",
                "--interval",
                "0",
                "--json",
            ]
        )
        if code != 0 and sys.platform.startswith("linux"):
            self.skipTest(f"name filter did not find interpreter on this host: {stderr}")
        self.assertEqual(code, 0, stderr)
        payload = json.loads(stdout)
        pids = [item["pid"] for item in payload["processes"]]
        self.assertIn(os.getpid(), pids)
        current = next(item for item in payload["processes"] if item["pid"] == os.getpid())
        self.assertGreater(current["metrics"]["working_set_bytes"]["median"], 0)

    def test_host_sample_human_output(self) -> None:
        code, stdout, stderr = run_main(
            ["host-sample", "--samples", "1", "--interval", "0"]
        )
        self.assertEqual(code, 0, stderr)
        self.assertIn("summary:", stdout)
        self.assertIn("working_set_bytes", stdout)

    def test_host_sample_missing_pid_fails_cleanly(self) -> None:
        code, _, stderr = run_main(
            [
                "host-sample",
                "--pid",
                "2147483647",
                "--samples",
                "1",
                "--interval",
                "0",
                "--json",
            ]
        )
        self.assertEqual(code, 1)
        self.assertIn("no memory samples collected", stderr)

    def test_host_sample_usage_errors(self) -> None:
        code, _, stderr = run_main(["host-sample", "--samples", "0"])
        self.assertEqual(code, 2)
        self.assertIn("--samples", stderr)
        code, _, stderr = run_main(["host-sample", "--interval", "-1"])
        self.assertEqual(code, 2)
        self.assertIn("--interval", stderr)
        code, _, stderr = run_main(["host-sample", "--pid", "0"])
        self.assertEqual(code, 2)
        self.assertIn("positive", stderr)

    def test_bench_returns_valid_json(self) -> None:
        code, stdout, stderr = run_main(
            ["bench", "--samples", "2", "--interval", "0.01", "--json"]
        )
        self.assertEqual(code, 0, stderr)
        payload = json.loads(stdout)
        self.assertEqual(payload["schema"], "yav.bench.bench.v1")
        self.assertEqual(payload["command"], "bench")
        self.assertEqual(len(payload["samples"]), 2)
        self.assertGreater(payload["summary"]["working_set_bytes"]["median"], 0)
        self.assertEqual(payload["processes"][0]["pid"], os.getpid())

    def test_bench_human_output(self) -> None:
        code, stdout, stderr = run_main(["bench", "--samples", "1", "--interval", "0"])
        self.assertEqual(code, 0, stderr)
        self.assertIn("summary:", stdout)
        self.assertIn("working_set_bytes", stdout)


class CliHelpTests(unittest.TestCase):
    def test_help_lists_subcommands(self) -> None:
        result = subprocess.run(
            [sys.executable, str(SCRIPT_PATH), "--help"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        for command in ("parse-guest", "compare", "host-sample", "bench"):
            self.assertIn(command, result.stdout)

    def test_subcommand_help_all_exit_zero(self) -> None:
        for command in ("parse-guest", "compare", "host-sample", "bench"):
            code, stdout, _ = run_main([command, "--help"])
            self.assertEqual(code, 0, command)
            self.assertIn("usage:", stdout)


if __name__ == "__main__":
    unittest.main()
