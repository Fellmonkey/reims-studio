#!/usr/bin/env python3
"""Tests for yav/bench/reclaim_bench.py.

Run from the repository root:

    python -m unittest discover -s yav/bench -v

The unit tests use an injected fake backend and never touch the host reclaim
primitive. The live tests at the bottom run the real Windows or Linux primitive
on a small buffer and are skipped on other platforms.
"""

from __future__ import annotations

import contextlib
import io
import json
import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import reclaim_bench  # noqa: E402

SCRIPT_PATH = SCRIPTS / "reclaim_bench.py"
HOST_SUPPORTED = sys.platform == "win32" or sys.platform.startswith("linux")
MIB = 1024 * 1024


def make_sample(
    before: int,
    after: int,
    *,
    peak: int | None = None,
    reclaim_ok: bool = True,
    verify_ok: bool = True,
    round_index: int = 1,
) -> dict:
    dropped, percent = reclaim_bench.compute_drop(before, after)
    sample = {
        "round": round_index,
        "before_bytes": before,
        "after_bytes": after,
        "dropped_bytes": dropped,
        "percent": percent,
        "private_before_bytes": 0,
        "private_after_bytes": 0,
        "reclaim_ok": reclaim_ok,
        "verify_ok": verify_ok,
        "api": [{"api": "fake-reclaim", "ok": reclaim_ok}],
    }
    if peak is not None:
        sample["peak_bytes"] = peak
    return sample


class FakeBackend:
    """Deterministic in-memory model of a reclaim backend."""

    notes = ["fake backend for unit tests"]

    def __init__(
        self,
        *,
        platform: str = "linux",
        method: str = "madvise",
        primitive: str = "fake reclaim",
        baseline: int = 8 * MIB,
        baseline_private: int = 4 * MIB,
        size_delta: int = 0,
        residual_bytes: int = 0,
        reclaim_ok: bool = True,
        verify_ok: bool = True,
        fail_touch: bool = False,
        fail_allocate: bool = False,
    ) -> None:
        self.platform = platform
        self.method = method
        self.primitive = primitive
        self.baseline = baseline
        self.baseline_private = baseline_private
        self.size_delta = size_delta
        self.residual_bytes = residual_bytes
        self.reclaim_ok = reclaim_ok
        self.verify_ok = verify_ok
        self.fail_touch = fail_touch
        self.fail_allocate = fail_allocate
        self.resident_in_buffer = False
        self.allocation_size = 0
        self.peak = 0
        self.freed = False
        self.allocations = 0
        self.frees = 0
        self.touches = 0
        self.reclaims = 0
        self.verifies = 0
        self.measures = 0

    def allocate(self, size_bytes: int):
        if self.fail_allocate:
            raise reclaim_bench.BackendError("fake allocate failure")
        self.allocations += 1
        self.allocation_size = size_bytes
        self.resident_in_buffer = False
        return {"size": size_bytes}

    def touch(self, handle) -> None:
        self.touches += 1
        if self.fail_touch:
            raise reclaim_bench.BackendError("fake touch failure")
        self.resident_in_buffer = True
        self.peak = max(self.peak, self._resident())

    def _resident(self) -> int:
        if self.resident_in_buffer:
            return self.baseline + self.size_delta + handle_size(self)
        return self.baseline + self.residual_bytes

    def measure(self) -> dict:
        self.measures += 1
        resident = self._resident()
        self.peak = max(self.peak, resident)
        return {
            "resident_bytes": resident,
            "peak_resident_bytes": self.peak,
            "private_bytes": self.baseline_private + self.allocation_size,
        }

    def reclaim(self, handle) -> dict:
        self.reclaims += 1
        # Even when the API is configured to report failure, the fake drops the
        # buffer so gate logic (reclaim_ok vs threshold) can be tested alone.
        self.resident_in_buffer = False
        return {
            "ok": self.reclaim_ok,
            "api": [
                {
                    "api": "fake-reclaim",
                    "ok": self.reclaim_ok,
                    "error": 0 if self.reclaim_ok else 5,
                }
            ],
        }

    def verify(self, handle) -> bool:
        self.verifies += 1
        return self.verify_ok

    def free(self, handle) -> None:
        self.frees += 1
        self.freed = True


def handle_size(backend: FakeBackend) -> int:
    # The fake keeps the last allocated size on the backend after allocate().
    return backend.allocation_size


class FakeMmapModule:
    """Stand-in for the Linux mmap module so LinuxBackend can be tested anywhere."""

    PAGESIZE = 4096
    MAP_PRIVATE = 0x02
    MAP_ANONYMOUS = 0x20
    PROT_READ = 0x1
    PROT_WRITE = 0x2
    MADV_DONTNEED = 4

    class mmap:
        instances = []

        def __init__(
            self,
            fileno: int,
            length: int,
            *,
            flags: int = 0,
            prot: int = 0,
        ) -> None:
            self.fileno = fileno
            self.length = length
            self.flags = flags
            self.prot = prot
            self.storage = bytearray(length)
            self.closed = False
            self.madvise_calls = []
            type(self).instances.append(self)

        def __setitem__(self, key, value) -> None:
            self.storage[key] = value

        def __getitem__(self, key):
            if isinstance(key, slice):
                return bytes(self.storage[key])
            return self.storage[key]

        def madvise(self, option: int) -> None:
            self.madvise_calls.append(option)
            if option == FakeMmapModule.MADV_DONTNEED:
                self.storage[:] = bytes(len(self.storage))

        def close(self) -> None:
            self.closed = True


class FakeNoMadviseModule:
    class mmap:
        pass


class ReclaimPureTests(unittest.TestCase):
    def test_compute_drop_basic_and_rounding(self):
        self.assertEqual(reclaim_bench.compute_drop(1000, 400), (600, 60.0))
        self.assertEqual(reclaim_bench.compute_drop(300, 200), (100, 33.33))
        self.assertEqual(reclaim_bench.compute_drop(300, 100), (200, 66.67))

    def test_compute_drop_growth_and_zero_before(self):
        self.assertEqual(reclaim_bench.compute_drop(100, 130), (-30, -30.0))
        self.assertEqual(reclaim_bench.compute_drop(100, 100), (0, 0.0))
        self.assertEqual(reclaim_bench.compute_drop(0, 10), (-10, 0.0))

    def test_effective_size_mb_clamps_to_bounds(self):
        self.assertEqual(reclaim_bench.effective_size_mb(32), 32)
        self.assertEqual(reclaim_bench.effective_size_mb(1), 1)
        self.assertEqual(reclaim_bench.effective_size_mb(256), 256)
        self.assertEqual(reclaim_bench.effective_size_mb(512), 256)
        self.assertEqual(reclaim_bench.effective_size_mb(0), 1)
        self.assertEqual(reclaim_bench.effective_size_mb(-4), 1)

    def test_median_helpers(self):
        self.assertEqual(reclaim_bench.median_float([5]), 5.0)
        self.assertEqual(reclaim_bench.median_float([1, 3, 2]), 2.0)
        self.assertEqual(reclaim_bench.median_float([1, 2, 3, 4]), 2.5)
        self.assertEqual(reclaim_bench.median_int([1, 2, 300]), 2)
        self.assertEqual(reclaim_bench.median_int([10, 20]), 15)
        with self.assertRaises(ValueError):
            reclaim_bench.median_float([])

    def test_summarize_odd_and_even_samples(self):
        samples = [
            make_sample(1000, 600, peak=1100, round_index=1),
            make_sample(1000, 500, peak=1200, round_index=2),
            make_sample(1000, 400, peak=1300, round_index=3),
        ]
        summary = reclaim_bench.summarize(samples)
        self.assertEqual(summary["median_before_bytes"], 1000)
        self.assertEqual(summary["median_after_bytes"], 500)
        self.assertEqual(summary["median_dropped_bytes"], 500)
        self.assertEqual(summary["median_percent"], 50.0)
        self.assertEqual(summary["min_percent"], 40.0)
        self.assertEqual(summary["max_percent"], 60.0)
        self.assertEqual(summary["median_peak_bytes"], 1200)

        even = reclaim_bench.summarize(samples[:2])
        self.assertEqual(even["median_before_bytes"], 1000)
        self.assertEqual(even["median_after_bytes"], 550)
        self.assertEqual(even["median_dropped_bytes"], 450)
        self.assertEqual(even["median_percent"], 45.0)
        self.assertEqual(even["median_peak_bytes"], 1150)

    def test_summarize_without_peak_and_empty(self):
        sample = make_sample(800, 400)
        summary = reclaim_bench.summarize([sample])
        self.assertIsNone(summary["median_peak_bytes"])
        with self.assertRaises(ValueError):
            reclaim_bench.summarize([])

    def test_evaluate_threshold_boundary(self):
        # 20.00% exactly meets a 20% threshold.
        samples = [make_sample(1000, 800)]
        summary, threshold_met, success = reclaim_bench.evaluate_result(samples, 20.0)
        self.assertEqual(summary["median_percent"], 20.0)
        self.assertTrue(threshold_met)
        self.assertTrue(success)

        below = [make_sample(10000, 8001)]
        _, threshold_met, success = reclaim_bench.evaluate_result(below, 20.0)
        self.assertEqual(below[0]["percent"], 19.99)
        self.assertFalse(threshold_met)
        self.assertFalse(success)

    def test_evaluate_zero_threshold_exploratory(self):
        samples = [make_sample(1000, 1000)]
        _, threshold_met, success = reclaim_bench.evaluate_result(samples, 0.0)
        self.assertTrue(threshold_met)
        self.assertTrue(success)

    def test_evaluate_gates_success_on_reclaim_and_verify(self):
        dropped = [make_sample(1000, 200, round_index=1)]
        _, threshold_met, success = reclaim_bench.evaluate_result(
            [make_sample(1000, 200, reclaim_ok=False)], 20.0
        )
        self.assertTrue(threshold_met)
        self.assertFalse(success)

        _, threshold_met, success = reclaim_bench.evaluate_result(
            [make_sample(1000, 200, verify_ok=False)], 20.0
        )
        self.assertTrue(threshold_met)
        self.assertFalse(success)

        _, threshold_met, success = reclaim_bench.evaluate_result(dropped, 20.0)
        self.assertTrue(threshold_met)
        self.assertTrue(success)

        mixed = [
            make_sample(1000, 200, round_index=1),
            make_sample(1000, 200, verify_ok=False, round_index=2),
        ]
        _, threshold_met, success = reclaim_bench.evaluate_result(mixed, 20.0)
        self.assertTrue(threshold_met)
        self.assertFalse(success)

    def test_detect_platform(self):
        self.assertEqual(reclaim_bench.detect_platform("win32"), "windows")
        self.assertEqual(reclaim_bench.detect_platform("linux"), "linux")
        with self.assertRaises(reclaim_bench.UnsupportedEnvironmentError):
            reclaim_bench.detect_platform("darwin")
        with self.assertRaises(reclaim_bench.UnsupportedEnvironmentError):
            reclaim_bench.detect_platform("freebsd13")

    def test_resolve_method(self):
        self.assertEqual(reclaim_bench.resolve_method("windows", "auto"), "mem-reset")
        self.assertEqual(
            reclaim_bench.resolve_method("windows", "mem-reset"), "mem-reset"
        )
        self.assertEqual(reclaim_bench.resolve_method("windows", "discard"), "discard")
        self.assertEqual(reclaim_bench.resolve_method("linux", "auto"), "madvise")
        self.assertEqual(reclaim_bench.resolve_method("linux", "madvise"), "madvise")
        for platform_name, method in (
            ("windows", "madvise"),
            ("linux", "mem-reset"),
            ("linux", "discard"),
            ("darwin", "auto"),
        ):
            with (
                self.subTest(platform_name=platform_name, method=method),
                self.assertRaises(reclaim_bench.UnsupportedEnvironmentError),
            ):
                reclaim_bench.resolve_method(platform_name, method)

    def test_list_primitives(self):
        windows = reclaim_bench.list_primitives("windows")
        self.assertEqual([item["name"] for item in windows], ["mem-reset", "discard"])
        self.assertTrue(windows[0]["default"])
        self.assertIn("MEM_RESET", windows[0]["primitive"])
        linux = reclaim_bench.list_primitives("linux")
        self.assertEqual([item["name"] for item in linux], ["madvise"])
        self.assertEqual(linux[0]["primitive"], "madvise(MADV_DONTNEED)")
        self.assertTrue(linux[0]["default"])
        with self.assertRaises(reclaim_bench.UnsupportedEnvironmentError):
            reclaim_bench.list_primitives("darwin")


    def test_parse_proc_status(self):
        text = (
            "Name:\tpython\n"
            "VmHWM:\t   12345 kB\n"
            "VmRSS:\t   10000 kB\n"
            "RssAnon:\t    8000 kB\n"
        )
        self.assertEqual(
            reclaim_bench.parse_proc_status(text),
            {
                "resident_bytes": 10000 * 1024,
                "peak_resident_bytes": 12345 * 1024,
                "private_bytes": 8000 * 1024,
            },
        )
        without_anon = "VmHWM:\t 500 kB\nVmRSS:\t 400 kB\n"
        self.assertEqual(
            reclaim_bench.parse_proc_status(without_anon),
            {
                "resident_bytes": 400 * 1024,
                "peak_resident_bytes": 500 * 1024,
                "private_bytes": None,
            },
        )
        with self.assertRaises(reclaim_bench.BackendError):
            reclaim_bench.parse_proc_status("VmRSS:\t 400 kB\n")
        with self.assertRaises(reclaim_bench.BackendError):
            reclaim_bench.parse_proc_status("Name:\tpython\n")


class ReclaimCliTests(unittest.TestCase):
    def test_parse_defaults(self):
        options = reclaim_bench.parse_args([])
        self.assertEqual(options.command, "bench")
        self.assertEqual(options.requested_size_mb, 32)
        self.assertEqual(options.size_mb, 32)
        self.assertEqual(options.size_bytes, 32 * MIB)
        self.assertEqual(options.rounds, 3)
        self.assertEqual(options.min_drop_percent, 20.0)
        self.assertFalse(options.json_output)
        self.assertEqual(options.method, "auto")
        self.assertFalse(options.list_primitives)

    def test_parse_explicit_and_clamped(self):
        options = reclaim_bench.parse_args(
            [
                "bench",
                "--size-mb",
                "512",
                "--rounds",
                "2",
                "--min-drop-percent",
                "0",
                "--method",
                "discard",
                "--json",
            ]
        )
        self.assertEqual(options.command, "bench")
        self.assertEqual(options.requested_size_mb, 512)
        self.assertEqual(options.size_mb, 256)
        self.assertEqual(options.size_bytes, 256 * MIB)
        self.assertEqual(options.rounds, 2)
        self.assertEqual(options.min_drop_percent, 0.0)
        self.assertEqual(options.method, "discard")
        self.assertTrue(options.json_output)

    def test_parse_rejects_invalid_values(self):
        bad_argv = [
            ["--size-mb", "0"],
            ["--size-mb", "-1"],
            ["--size-mb", "abc"],
            ["--size-mb", "16.5"],
            ["--rounds", "0"],
            ["--rounds", "21"],
            ["--rounds", "x"],
            ["--min-drop-percent", "-0.1"],
            ["--min-drop-percent", "100.1"],
            ["--min-drop-percent", "nan"],
            ["--min-drop-percent", "inf"],
            ["--method", "bogus"],
            ["nonsense"],
            ["--unknown"],
        ]
        for argv in bad_argv:
            with self.subTest(argv=argv), self.assertRaises(reclaim_bench.UsageError):
                reclaim_bench.parse_args(argv)

    def test_parse_help_exits_zero(self):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer), self.assertRaises(SystemExit) as caught:
            reclaim_bench.parse_args(["--help"])
        self.assertEqual(caught.exception.code, 0)
        self.assertIn("--min-drop-percent", buffer.getvalue())

    def test_linux_backend_with_fake_mmap(self):
        FakeMmapModule.mmap.instances = []
        with mock.patch.object(reclaim_bench, "mmap", FakeMmapModule):
            backend = reclaim_bench.LinuxBackend()
            self.assertEqual(backend.platform, "linux")
            self.assertEqual(backend.method, "madvise")
            self.assertEqual(backend.primitive, "madvise(MADV_DONTNEED)")
            handle = backend.allocate(3 * FakeMmapModule.PAGESIZE)
            mapping = FakeMmapModule.mmap.instances[0]
            self.assertEqual(mapping.storage, bytearray(3 * FakeMmapModule.PAGESIZE))
            backend.touch(handle)
            self.assertEqual(
                mapping.storage, bytearray(b"\xab" * (3 * FakeMmapModule.PAGESIZE))
            )
            result = backend.reclaim(handle)
            self.assertTrue(result["ok"])
            self.assertEqual(result["api"], [{"api": "madvise(MADV_DONTNEED)", "ok": True}])
            self.assertEqual(mapping.madvise_calls, [FakeMmapModule.MADV_DONTNEED])
            self.assertEqual(mapping.storage, bytearray(3 * FakeMmapModule.PAGESIZE))
            self.assertTrue(backend.verify(handle))
            self.assertEqual(mapping.storage[:8], b"YAVRCLM!")
            self.assertEqual(
                mapping.storage[-8:], b"YAVRCLM!"
            )
            backend.free(handle)
            self.assertTrue(mapping.closed)
        with (
            mock.patch.object(reclaim_bench, "mmap", FakeNoMadviseModule),
            self.assertRaises(reclaim_bench.UnsupportedEnvironmentError),
        ):
            reclaim_bench.LinuxBackend()

    def test_create_backend_unsupported_platform(self):
        with self.assertRaises(reclaim_bench.UnsupportedEnvironmentError):
            reclaim_bench.create_backend("darwin")
        with self.assertRaises(reclaim_bench.UnsupportedEnvironmentError):
            reclaim_bench.create_backend("linux", "discard")
        with self.assertRaises(reclaim_bench.UnsupportedEnvironmentError):
            reclaim_bench.create_backend("windows", "madvise")


class ReclaimRunTests(unittest.TestCase):
    def make_options(self, *extra: str):
        argv = ["--size-mb", "16", "--rounds", "3", "--min-drop-percent", "20"]
        argv.extend(extra)
        return reclaim_bench.parse_args(argv)

    def test_run_bench_fake_success(self):
        backend = FakeBackend(baseline=8 * MIB, baseline_private=4 * MIB)
        options = self.make_options()
        payload = reclaim_bench.run_bench(options, backend)

        self.assertEqual(payload["schema"], "yav.bench.reclaim.v1")
        self.assertEqual(payload["platform"], "linux")
        self.assertEqual(payload["method"], "madvise")
        self.assertEqual(payload["primitive"], "fake reclaim")
        self.assertEqual(payload["size_bytes"], 16 * MIB)
        self.assertEqual(payload["requested_size_mb"], 16)
        self.assertEqual(payload["size_mb"], 16)
        self.assertFalse(payload["clamped"])
        self.assertEqual(payload["rounds"], 3)
        self.assertEqual(len(payload["samples"]), 3)
        self.assertEqual(payload["min_drop_percent"], 20.0)
        for index, sample in enumerate(payload["samples"], start=1):
            self.assertEqual(sample["round"], index)
            self.assertEqual(sample["before_bytes"], 24 * MIB)
            self.assertEqual(sample["after_bytes"], 8 * MIB)
            self.assertEqual(sample["dropped_bytes"], 16 * MIB)
            self.assertEqual(sample["percent"], 66.67)
            self.assertEqual(sample["peak_bytes"], 24 * MIB)
            self.assertEqual(sample["private_before_bytes"], 20 * MIB)
            self.assertEqual(sample["private_after_bytes"], 20 * MIB)
            self.assertTrue(sample["reclaim_ok"])
            self.assertTrue(sample["verify_ok"])
            self.assertEqual(sample["api"][0]["ok"], True)
        self.assertEqual(payload["summary"]["median_before_bytes"], 24 * MIB)
        self.assertEqual(payload["summary"]["median_after_bytes"], 8 * MIB)
        self.assertEqual(payload["summary"]["median_dropped_bytes"], 16 * MIB)
        self.assertEqual(payload["summary"]["median_percent"], 66.67)
        self.assertEqual(payload["summary"]["median_peak_bytes"], 24 * MIB)
        self.assertTrue(payload["threshold_met"])
        self.assertTrue(payload["success"])
        self.assertEqual(payload["exit_code"], 0)
        self.assertEqual(payload["notes"], ["fake backend for unit tests"])
        self.assertEqual(backend.allocations, 1)
        self.assertEqual(backend.frees, 1)
        self.assertTrue(backend.freed)
        self.assertEqual(backend.touches, 3)
        self.assertEqual(backend.reclaims, 3)
        self.assertEqual(backend.verifies, 3)
        self.assertEqual(backend.measures, 6)

    def test_run_bench_refaults_full_buffer_each_round(self):
        backend = FakeBackend(baseline=8 * MIB)
        payload = reclaim_bench.run_bench(
            reclaim_bench.parse_args(["--size-mb", "16", "--rounds", "5"]), backend
        )
        self.assertEqual(payload["rounds"], 5)
        self.assertEqual(backend.touches, 5)
        for sample in payload["samples"]:
            self.assertEqual(sample["before_bytes"], 24 * MIB)
            self.assertEqual(sample["after_bytes"], 8 * MIB)

    def test_run_bench_threshold_not_met(self):
        # before = 8 + 16 = 24 MiB, after = 8 + 13 = 21 MiB -> 12.5% drop.
        backend = FakeBackend(baseline=8 * MIB, residual_bytes=13 * MIB)
        payload = reclaim_bench.run_bench(self.make_options(), backend)
        self.assertEqual(payload["samples"][0]["percent"], 12.5)
        self.assertFalse(payload["threshold_met"])
        self.assertFalse(payload["success"])
        self.assertEqual(payload["exit_code"], 1)
        self.assertTrue(backend.freed)

    def test_run_bench_reclaim_failure_flag_gates_success(self):
        backend = FakeBackend(baseline=8 * MIB, reclaim_ok=False)
        payload = reclaim_bench.run_bench(self.make_options(), backend)
        self.assertFalse(payload["samples"][0]["reclaim_ok"])
        self.assertTrue(payload["threshold_met"])
        self.assertFalse(payload["success"])
        self.assertEqual(payload["exit_code"], 1)

    def test_run_bench_verify_failure_gates_success(self):
        backend = FakeBackend(baseline=8 * MIB, verify_ok=False)
        payload = reclaim_bench.run_bench(self.make_options(), backend)
        self.assertFalse(payload["samples"][0]["verify_ok"])
        self.assertTrue(payload["threshold_met"])
        self.assertFalse(payload["success"])
        self.assertEqual(payload["exit_code"], 1)

    def test_run_bench_zero_threshold_exploratory(self):
        # before = 24 MiB, after = 24 MiB -> 0.0% drop, still passes threshold 0.
        backend = FakeBackend(baseline=8 * MIB, residual_bytes=16 * MIB)
        options = reclaim_bench.parse_args(
            ["--size-mb", "16", "--rounds", "1", "--min-drop-percent", "0"]
        )
        payload = reclaim_bench.run_bench(options, backend)
        self.assertEqual(payload["samples"][0]["percent"], 0.0)
        self.assertTrue(payload["threshold_met"])
        self.assertTrue(payload["success"])
        self.assertEqual(payload["exit_code"], 0)

    def test_run_bench_frees_buffer_on_touch_failure(self):
        backend = FakeBackend(baseline=8 * MIB, fail_touch=True)
        with self.assertRaises(reclaim_bench.BackendError):
            reclaim_bench.run_bench(self.make_options(), backend)
        self.assertEqual(backend.allocations, 1)
        self.assertEqual(backend.frees, 1)
        self.assertTrue(backend.freed)

    def test_run_bench_median_of_three_rounds(self):
        class VaryingBackend(FakeBackend):
            def __init__(self):
                super().__init__(baseline=8 * MIB)
                self.after_values = [5 * MIB, 8 * MIB, 7 * MIB]
                self.round = 0

            def touch(self, handle) -> None:
                self.round += 1
                super().touch(handle)

            def _resident(self) -> int:
                if self.resident_in_buffer:
                    return self.baseline + self.size_delta + handle_size(self)
                return self.after_values[min(self.round, len(self.after_values)) - 1]

        # Round before: 24 MiB; after: 5, 8, 7 MiB -> drops 19, 16, 17 MiB.
        payload = reclaim_bench.run_bench(self.make_options(), VaryingBackend())
        percent = [sample["percent"] for sample in payload["samples"]]
        self.assertEqual(percent, [79.17, 66.67, 70.83])
        self.assertEqual(payload["summary"]["median_percent"], 70.83)
        self.assertEqual(payload["summary"]["min_percent"], 66.67)
        self.assertEqual(payload["summary"]["max_percent"], 79.17)
        self.assertEqual(payload["summary"]["median_after_bytes"], 7 * MIB)
        self.assertTrue(payload["success"])

    def test_main_json_output_and_exit_zero(self):
        backend = FakeBackend(baseline=8 * MIB)
        out = io.StringIO()
        err = io.StringIO()
        code = reclaim_bench.main(
            ["--json", "--size-mb", "16", "--rounds", "2"],
            backend=backend,
            stdout=out,
            stderr=err,
        )
        self.assertEqual(code, 0)
        self.assertEqual(err.getvalue(), "")
        text = out.getvalue().strip()
        self.assertEqual(len(text.splitlines()), 1)
        payload = json.loads(text)
        self.assertEqual(payload["schema"], "yav.bench.reclaim.v1")
        self.assertTrue(payload["success"])
        self.assertEqual(payload["exit_code"], 0)
        self.assertEqual(payload["rounds"], 2)
        self.assertEqual(len(payload["samples"]), 2)
        self.assertFalse(payload["clamped"])

    def test_main_clamped_size_reported(self):
        backend = FakeBackend(baseline=8 * MIB)
        out = io.StringIO()
        code = reclaim_bench.main(
            ["--json", "--size-mb", "999", "--rounds", "1", "--min-drop-percent", "0"],
            backend=backend,
            stdout=out,
            stderr=io.StringIO(),
        )
        self.assertEqual(code, 0)
        payload = json.loads(out.getvalue())
        self.assertTrue(payload["clamped"])
        self.assertEqual(payload["requested_size_mb"], 999)
        self.assertEqual(payload["size_mb"], 256)
        self.assertEqual(payload["size_bytes"], 256 * MIB)
        self.assertEqual(backend.allocation_size, 256 * MIB)

    def test_main_threshold_failure_exit_one(self):
        backend = FakeBackend(baseline=8 * MIB, residual_bytes=13 * MIB)
        out = io.StringIO()
        code = reclaim_bench.main(
            ["--json", "--size-mb", "16", "--rounds", "1"],
            backend=backend,
            stdout=out,
            stderr=io.StringIO(),
        )
        self.assertEqual(code, 1)
        payload = json.loads(out.getvalue())
        self.assertFalse(payload["success"])
        self.assertFalse(payload["threshold_met"])
        self.assertEqual(payload["exit_code"], 1)

    def test_main_usage_error_exit_two(self):
        out = io.StringIO()
        err = io.StringIO()
        code = reclaim_bench.main(
            ["--size-mb", "0"], backend=FakeBackend(), stdout=out, stderr=err
        )
        self.assertEqual(code, 2)
        self.assertEqual(out.getvalue(), "")
        self.assertIn("reclaim_bench: error:", err.getvalue())
        self.assertIn("--size-mb", err.getvalue())

    def test_main_backend_allocate_error_exit_one(self):
        out = io.StringIO()
        err = io.StringIO()
        code = reclaim_bench.main(
            ["--json", "--size-mb", "16", "--rounds", "1"],
            backend=FakeBackend(fail_allocate=True),
            stdout=out,
            stderr=err,
        )
        self.assertEqual(code, 1)
        self.assertEqual(out.getvalue(), "")
        self.assertIn("fake allocate failure", err.getvalue())

    def test_main_injected_method_mismatch_exit_two(self):
        err = io.StringIO()
        code = reclaim_bench.main(
            ["--method", "discard", "--rounds", "1"],
            backend=FakeBackend(method="madvise"),
            stdout=io.StringIO(),
            stderr=err,
        )
        self.assertEqual(code, 2)
        self.assertIn("does not match", err.getvalue())

    def test_main_unsupported_platform_exit_two(self):
        out = io.StringIO()
        err = io.StringIO()
        error = reclaim_bench.UnsupportedEnvironmentError(
            "unsupported platform: darwin; supported: linux, windows"
        )
        with mock.patch.object(reclaim_bench, "create_backend", side_effect=error):
            code = reclaim_bench.main(["--json"], stdout=out, stderr=err)
        self.assertEqual(code, 2)
        self.assertEqual(out.getvalue(), "")
        self.assertIn("unsupported platform: darwin", err.getvalue())

    def test_main_text_output(self):
        backend = FakeBackend(baseline=8 * MIB, platform="windows", method="mem-reset")
        out = io.StringIO()
        code = reclaim_bench.main(
            ["--size-mb", "16", "--rounds", "2"],
            backend=backend,
            stdout=out,
            stderr=io.StringIO(),
        )
        self.assertEqual(code, 0)
        text = out.getvalue()
        self.assertIn("platform: windows  method: mem-reset", text)
        self.assertIn("primitive: fake reclaim", text)
        self.assertIn("round 2:", text)
        self.assertIn("median:", text)
        self.assertIn("note: fake backend for unit tests", text)

    def test_main_list_primitives(self):
        out = io.StringIO()
        code = reclaim_bench.main(
            ["--list-primitives"],
            backend=FakeBackend(platform="windows"),
            stdout=out,
            stderr=io.StringIO(),
        )
        self.assertEqual(code, 0)
        payload = json.loads(out.getvalue())
        self.assertEqual(payload["schema"], "yav.bench.reclaim.v1")
        self.assertEqual(payload["platform"], "windows")
        self.assertEqual(
            [item["name"] for item in payload["primitives"]], ["mem-reset", "discard"]
        )

    def test_main_list_primitives_unsupported_platform(self):
        err = io.StringIO()
        code = reclaim_bench.main(
            ["--list-primitives"],
            backend=FakeBackend(platform="darwin"),
            stdout=io.StringIO(),
            stderr=err,
        )
        self.assertEqual(code, 2)
        self.assertIn("unsupported platform", err.getvalue())

    def test_cli_subprocess_help(self):
        result = subprocess.run(
            [sys.executable, str(SCRIPT_PATH), "--help"],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("usage: reclaim_bench.py", result.stdout)
        self.assertIn("--min-drop-percent", result.stdout)

    def test_cli_subprocess_invalid_usage_exits_two(self):
        result = subprocess.run(
            [sys.executable, str(SCRIPT_PATH), "--rounds", "0"],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("reclaim_bench: error:", result.stderr)


@unittest.skipUnless(
    HOST_SUPPORTED, "live reclaim requires a Windows or Linux host"
)
class ReclaimLiveTests(unittest.TestCase):
    def run_live_json(self, extra: list[str]) -> tuple[int, dict]:
        out = io.StringIO()
        err = io.StringIO()
        code = reclaim_bench.main(extra, stdout=out, stderr=err)
        text = out.getvalue().strip()
        self.assertTrue(text, err.getvalue())
        self.assertEqual(len(text.splitlines()), 1)
        self.assertLess(len(text), 16384)
        return code, json.loads(text)

    def test_live_reclaim_drops_resident_memory_over_rounds(self):
        try:
            backend = reclaim_bench.create_backend()
        except reclaim_bench.UnsupportedEnvironmentError as exc:
            self.skipTest(str(exc))
        code, payload = self.run_live_json(
            [
                "bench",
                "--size-mb",
                "16",
                "--rounds",
                "3",
                "--min-drop-percent",
                "20",
                "--json",
            ]
        )
        self.assertEqual(code, 0, payload)
        self.assertEqual(payload["schema"], "yav.bench.reclaim.v1")
        self.assertEqual(payload["platform"], backend.platform)
        self.assertEqual(payload["primitive"], backend.primitive)
        self.assertEqual(payload["rounds"], 3)
        self.assertEqual(len(payload["samples"]), 3)
        self.assertTrue(payload["success"])
        self.assertTrue(payload["threshold_met"])
        self.assertEqual(payload["exit_code"], 0)
        minimum_drop = int(16 * MIB * 0.20)
        for sample in payload["samples"]:
            self.assertTrue(sample["reclaim_ok"], sample)
            self.assertTrue(sample["verify_ok"], sample)
            self.assertGreaterEqual(sample["dropped_bytes"], minimum_drop, sample)
            self.assertGreaterEqual(sample["percent"], 20.0, sample)
        self.assertGreaterEqual(
            payload["summary"]["median_dropped_bytes"], minimum_drop
        )
        self.assertGreaterEqual(payload["summary"]["median_percent"], 20.0)
        # Every round must fault the buffer back in before measuring.
        for sample in payload["samples"]:
            self.assertGreaterEqual(sample["before_bytes"], 16 * MIB, sample)
        if backend.platform == "windows":
            self.assertIsNotNone(payload["samples"][0]["private_before_bytes"])
            self.assertEqual(
                payload["samples"][0]["private_before_bytes"],
                payload["samples"][0]["private_after_bytes"],
            )

    @unittest.skipUnless(sys.platform == "win32", "Windows-only comparison primitive")
    def test_live_discard_primitive_drops_resident_memory(self):
        try:
            backend = reclaim_bench.create_backend(method="discard")
        except reclaim_bench.UnsupportedEnvironmentError as exc:
            self.skipTest(str(exc))
        code, payload = self.run_live_json(
            [
                "--method",
                "discard",
                "--size-mb",
                "16",
                "--rounds",
                "1",
                "--min-drop-percent",
                "20",
                "--json",
            ]
        )
        self.assertEqual(code, 0, payload)
        self.assertEqual(payload["primitive"], "DiscardVirtualMemory")
        self.assertEqual(payload["method"], "discard")
        self.assertTrue(payload["success"])
        self.assertTrue(payload["samples"][0]["reclaim_ok"])
        self.assertTrue(payload["samples"][0]["verify_ok"])
        self.assertGreaterEqual(payload["samples"][0]["percent"], 20.0)
        self.assertEqual(backend.platform, "windows")


if __name__ == "__main__":
    unittest.main()
