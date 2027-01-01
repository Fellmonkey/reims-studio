#!/usr/bin/env python3
"""Host-side memory reclaim benchmark for the yav workspace (Gate 1).

Standard library only; runs on Windows and Linux hosts. It allocates an
anonymous buffer, faults every page in by writing to it, measures the current
process resident memory, invokes the platform reclaim primitive over the whole
buffer, and measures resident memory again. This is the host-side half of the
Gate 1 "elastic memory" plan: the guest balloon kext (YavBalloon) still has to
return pages through QEMU before a real VM working set can drop.

Primitives:

  windows / mem-reset (default)
      VirtualAlloc(addr, size, MEM_RESET, PAGE_READWRITE) followed by
      VirtualUnlock(addr, size). MEM_RESET alone only marks the pages as no
      longer needed; on Windows 11 it leaves the working set untouched. The
      paired VirtualUnlock call triggers the trim. VirtualUnlock returns
      FALSE/ERROR_NOT_LOCKED (158) for ranges that were not VirtualLock'ed
      (VirtualLock itself fails with ERROR_WORKING_SET_QUOTA for large
      buffers), yet the trim still happens; that return code is expected and
      recorded in the JSON. MEM_RESET leaves contents undefined (not zeroed).

  windows / discard
      DiscardVirtualMemory(addr, size) for comparison (Windows 8.1+).

  linux / madvise (default)
      mmap(MAP_PRIVATE|MAP_ANONYMOUS, PROT_READ|PROT_WRITE) and
      madvise(addr, size, MADV_DONTNEED) through Python's mmap.madvise().
      Pages are zapped immediately and read back as zero on next access.

The process working set / RSS drops; private (committed) bytes on Windows do
not, because MEM_RESET keeps the pages committed. Success requires the
reclaim API to report success, the buffer to remain usable afterwards, and the
median resident-memory drop across rounds to meet --min-drop-percent.

CLI:

    python yav/bench/reclaim_bench.py [bench] [--size-mb N] [--rounds N]
        [--min-drop-percent P] [--method NAME] [--json] [--list-primitives]

Exit codes: 0 reclaim succeeded and threshold met, 1 reclaim failed or
threshold not met (or runtime backend error), 2 usage/config error or
unsupported platform/primitive.

JSON schema: yav.bench.reclaim.v1
"""

from __future__ import annotations

import argparse
import ctypes
import json
import math
import mmap
import sys
from dataclasses import dataclass
from typing import Any

SCHEMA = "yav.bench.reclaim.v1"

DEFAULT_SIZE_MB = 32
MIN_SIZE_MB = 1
MAX_SIZE_MB = 256
DEFAULT_ROUNDS = 3
MAX_ROUNDS = 20
DEFAULT_MIN_DROP_PERCENT = 20.0

EXIT_OK = 0
EXIT_RECLAIM_FAILED = 1
EXIT_USAGE = 2

MIB = 1024 * 1024

METHOD_CHOICES = ("auto", "mem-reset", "discard", "madvise")


class UsageError(ValueError):
    """Invalid CLI usage or configuration (exit 2)."""


class UnsupportedEnvironmentError(RuntimeError):
    """Platform or primitive unavailable (exit 2)."""


class BackendError(RuntimeError):
    """Runtime failure while allocating, measuring or reclaiming (exit 1)."""


# ---------------------------------------------------------------------------
# Pure helpers (deterministic, cross-platform)
# ---------------------------------------------------------------------------


def detect_platform(sys_platform: str | None = None) -> str:
    value = sys.platform if sys_platform is None else sys_platform
    if value.startswith("win"):
        return "windows"
    if value.startswith("linux"):
        return "linux"
    raise UnsupportedEnvironmentError(
        f"unsupported platform: {value}; supported: linux, windows"
    )


def effective_size_mb(requested_mb: int) -> int:
    """Clamp a requested buffer size to [MIN_SIZE_MB, MAX_SIZE_MB]."""

    return max(MIN_SIZE_MB, min(MAX_SIZE_MB, int(requested_mb)))


def compute_drop(before_bytes: int, after_bytes: int) -> tuple[int, float]:
    """Return (dropped_bytes, percent) for a before/after resident reading."""

    dropped = int(before_bytes) - int(after_bytes)
    if before_bytes <= 0:
        return dropped, 0.0
    percent = round(dropped / before_bytes * 100.0, 2)
    return dropped, percent


def median_float(values: list[float] | list[int]) -> float:
    if not values:
        raise ValueError("median requires at least one value")
    ordered = sorted(values)
    count = len(ordered)
    mid = count // 2
    if count % 2:
        return float(ordered[mid])
    return (ordered[mid - 1] + ordered[mid]) / 2.0


def median_int(values: list[int]) -> int:
    return int(round(median_float(values)))


def summarize(samples: list[dict[str, Any]]) -> dict[str, Any]:
    """Aggregate per-round samples into bounded summary statistics."""

    if not samples:
        raise ValueError("summarize requires at least one sample")
    before = [int(sample["before_bytes"]) for sample in samples]
    after = [int(sample["after_bytes"]) for sample in samples]
    dropped = [int(sample["dropped_bytes"]) for sample in samples]
    percent = [float(sample["percent"]) for sample in samples]
    peaks = [sample.get("peak_bytes") for sample in samples]
    peak_values = [int(peak) for peak in peaks if peak is not None]
    median_peak = (
        median_int(peak_values) if len(peak_values) == len(samples) else None
    )
    return {
        "median_before_bytes": median_int(before),
        "median_after_bytes": median_int(after),
        "median_dropped_bytes": median_int(dropped),
        "median_percent": round(median_float(percent), 2),
        "min_percent": round(min(percent), 2),
        "max_percent": round(max(percent), 2),
        "median_peak_bytes": median_peak,
    }


def evaluate_result(
    samples: list[dict[str, Any]], min_drop_percent: float
) -> tuple[dict[str, Any], bool, bool]:
    """Return (summary, threshold_met, success)."""

    summary = summarize(samples)
    # Percent values are rounded to 2 decimals in samples; tolerate float noise
    # at the exact boundary so a 20.00% drop meets a 20% threshold.
    threshold_met = float(summary["median_percent"]) >= float(min_drop_percent) - 1e-9
    reclaim_ok = all(bool(sample.get("reclaim_ok")) for sample in samples)
    verify_ok = all(bool(sample.get("verify_ok")) for sample in samples)
    success = threshold_met and reclaim_ok and verify_ok
    return summary, threshold_met, success


# ---------------------------------------------------------------------------
# CLI parsing
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Options:
    command: str
    requested_size_mb: int
    size_mb: int
    size_bytes: int
    rounds: int
    min_drop_percent: float
    json_output: bool
    method: str
    list_primitives: bool


class _Parser(argparse.ArgumentParser):
    def error(self, message: str) -> None:  # type: ignore[override]
        raise UsageError(message)


def build_parser() -> argparse.ArgumentParser:
    parser = _Parser(
        prog="reclaim_bench.py",
        description=(
            "Host-side memory reclaim benchmark: fault an anonymous buffer in, "
            "reclaim it with the platform primitive, and report the resident "
            "memory drop as bounded JSON."
        ),
    )
    parser.add_argument(
        "command",
        nargs="?",
        default="bench",
        choices=("bench",),
        help="command to run (default: bench)",
    )
    parser.add_argument(
        "--size-mb",
        type=int,
        default=DEFAULT_SIZE_MB,
        metavar="N",
        help=(
            f"buffer size in MiB, clamped to {MAX_SIZE_MB} "
            f"(default: {DEFAULT_SIZE_MB})"
        ),
    )
    parser.add_argument(
        "--rounds",
        type=int,
        default=DEFAULT_ROUNDS,
        metavar="N",
        help=(
            f"rounds to run; each round re-faults the full buffer "
            f"(1-{MAX_ROUNDS}, default: {DEFAULT_ROUNDS})"
        ),
    )
    parser.add_argument(
        "--min-drop-percent",
        type=float,
        default=DEFAULT_MIN_DROP_PERCENT,
        metavar="P",
        help=(
            "minimum median resident-memory drop percent required for success; "
            f"use 0 for exploratory runs (default: {DEFAULT_MIN_DROP_PERCENT:g})"
        ),
    )
    parser.add_argument(
        "--method",
        choices=METHOD_CHOICES,
        default="auto",
        help=(
            "reclaim primitive: auto picks mem-reset on Windows and madvise on "
            "Linux; discard compares DiscardVirtualMemory (default: auto)"
        ),
    )
    parser.add_argument(
        "--json",
        action="store_true",
        dest="json_output",
        help="print a single compact JSON object",
    )
    parser.add_argument(
        "--list-primitives",
        action="store_true",
        help="print the primitives available on this platform as JSON and exit",
    )
    return parser


def parse_args(argv: list[str] | None = None) -> Options:
    parser = build_parser()
    namespace = parser.parse_args(argv)
    if namespace.size_mb < MIN_SIZE_MB:
        raise UsageError(f"--size-mb must be at least {MIN_SIZE_MB}")
    if namespace.rounds < 1 or namespace.rounds > MAX_ROUNDS:
        raise UsageError(f"--rounds must be between 1 and {MAX_ROUNDS}")
    percent = float(namespace.min_drop_percent)
    if not math.isfinite(percent) or percent < 0.0 or percent > 100.0:
        raise UsageError("--min-drop-percent must be between 0 and 100")
    requested_mb = int(namespace.size_mb)
    size_mb = effective_size_mb(requested_mb)
    return Options(
        command=str(namespace.command),
        requested_size_mb=requested_mb,
        size_mb=size_mb,
        size_bytes=size_mb * MIB,
        rounds=int(namespace.rounds),
        min_drop_percent=percent,
        json_output=bool(namespace.json_output),
        method=str(namespace.method),
        list_primitives=bool(namespace.list_primitives),
    )


def parse_proc_status(text: str) -> dict[str, Any]:
    """Extract resident, peak and anonymous-private bytes from /proc/self/status."""

    fields: dict[str, int] = {}
    for line in text.splitlines():
        key, sep, rest = line.partition(":")
        if not sep:
            continue
        parts = rest.split()
        if not parts:
            continue
        try:
            fields[key] = int(parts[0])
        except ValueError:
            continue
    if "VmRSS" not in fields or "VmHWM" not in fields:
        raise BackendError("/proc/self/status is missing VmRSS or VmHWM")
    kib = 1024
    return {
        "resident_bytes": fields["VmRSS"] * kib,
        "peak_resident_bytes": fields["VmHWM"] * kib,
        "private_bytes": (fields["RssAnon"] * kib if "RssAnon" in fields else None),
    }


# ---------------------------------------------------------------------------
# Backends
# ---------------------------------------------------------------------------


class LinuxBackend:
    """mmap + madvise(MADV_DONTNEED) and /proc/self/status measurements."""

    platform = "linux"
    method = "madvise"
    primitive = "madvise(MADV_DONTNEED)"

    def __init__(self) -> None:
        if (
            not hasattr(mmap.mmap, "madvise")
            or not hasattr(mmap, "MADV_DONTNEED")
            or not hasattr(mmap, "MAP_ANONYMOUS")
        ):
            raise UnsupportedEnvironmentError(
                "madvise(MADV_DONTNEED) is not available in this Python build"
            )
        self.notes = [
            "MADV_DONTNEED on private anonymous memory drops RSS immediately "
            "and zero-fills pages on next access.",
            "resident_bytes is VmRSS and peak_resident_bytes is VmHWM from "
            "/proc/self/status; private_bytes is RssAnon when present.",
        ]

    def allocate(self, size_bytes: int) -> _LinuxBuffer:
        try:
            buffer = mmap.mmap(
                -1,
                size_bytes,
                flags=mmap.MAP_PRIVATE | mmap.MAP_ANONYMOUS,
                prot=mmap.PROT_READ | mmap.PROT_WRITE,
            )
        except (OSError, ValueError) as exc:
            raise BackendError(
                f"mmap failed for {size_bytes} bytes: {exc}"
            ) from exc
        return _LinuxBuffer(buffer, size_bytes)

    def touch(self, handle: _LinuxBuffer) -> None:
        page = mmap.PAGESIZE
        chunk = b"\xab" * page
        view = handle.buffer
        offset = 0
        while offset < handle.size:
            length = min(page, handle.size - offset)
            view[offset : offset + length] = chunk[:length]
            offset += page

    def reclaim(self, handle: _LinuxBuffer) -> dict[str, Any]:
        try:
            handle.buffer.madvise(mmap.MADV_DONTNEED)
        except (OSError, ValueError) as exc:
            return {
                "ok": False,
                "api": [
                    {
                        "api": "madvise(MADV_DONTNEED)",
                        "ok": False,
                        "error": str(exc),
                    }
                ],
            }
        return {
            "ok": True,
            "api": [{"api": "madvise(MADV_DONTNEED)", "ok": True}],
        }

    def verify(self, handle: _LinuxBuffer) -> bool:
        page = mmap.PAGESIZE
        view = handle.buffer
        size = handle.size
        zeros = b"\x00" * page
        if bytes(view[0:page]) != zeros:
            return False
        if bytes(view[size - page : size]) != zeros:
            return False
        marker = b"YAVRCLM!"
        view[0 : len(marker)] = marker
        view[size - len(marker) : size] = marker
        return (
            bytes(view[0 : len(marker)]) == marker
            and bytes(view[size - len(marker) : size]) == marker
        )

    def measure(self) -> dict[str, Any]:
        try:
            with open("/proc/self/status", encoding="ascii", errors="replace") as fh:
                text = fh.read(65536)
        except OSError as exc:
            raise BackendError(f"cannot read /proc/self/status: {exc}") from exc
        return parse_proc_status(text)

    def free(self, handle: _LinuxBuffer) -> None:
        try:
            handle.buffer.close()
        except (OSError, BufferError) as exc:
            raise BackendError(f"munmap failed: {exc}") from exc


class _LinuxBuffer:
    __slots__ = ("buffer", "size")

    def __init__(self, buffer: mmap.mmap, size: int) -> None:
        self.buffer = buffer
        self.size = size


class WindowsBackend:
    """VirtualAlloc(MEM_RESET) + VirtualUnlock, measured via psapi."""

    platform = "windows"

    MEM_COMMIT = 0x00001000
    MEM_RESERVE = 0x00002000
    MEM_RELEASE = 0x00008000
    MEM_RESET = 0x00080000
    PAGE_READWRITE = 0x04
    ERROR_NOT_LOCKED = 158

    def __init__(self, method: str = "mem-reset") -> None:
        if method not in ("mem-reset", "discard"):
            raise UnsupportedEnvironmentError(
                f"method {method!r} is not available on windows; "
                "available: mem-reset, discard"
            )
        self.method = method
        self.primitive = (
            "VirtualAlloc(MEM_RESET, PAGE_READWRITE) + VirtualUnlock"
            if method == "mem-reset"
            else "DiscardVirtualMemory"
        )
        if method == "mem-reset":
            self.notes = [
                "MEM_RESET marks pages as no longer needed but does not trim "
                "them from the working set by itself; the paired VirtualUnlock "
                "call triggers the trim.",
                "VirtualUnlock returns FALSE/ERROR_NOT_LOCKED (158) for pages "
                "that were not VirtualLock'ed (VirtualLock fails with "
                "ERROR_WORKING_SET_QUOTA for large buffers); the trim still "
                "occurs and this return code is recorded as expected.",
                "MEM_RESET leaves page contents undefined (not guaranteed "
                "zero), so reuse requires rewriting pages.",
                "Working set drops while private bytes (PagefileUsage, still "
                "committed) stay flat.",
            ]
        else:
            self.notes = [
                "Comparison primitive: DiscardVirtualMemory (Windows 8.1+); "
                "returns 0 on success and discards contents and working set.",
                "Working set drops while private bytes (PagefileUsage, still "
                "committed) stay flat.",
            ]
        self._init_win32()

    def _init_win32(self) -> None:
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

        self._pmc_type = PROCESS_MEMORY_COUNTERS
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        psapi = ctypes.WinDLL("psapi", use_last_error=True)

        virtual_alloc = kernel32.VirtualAlloc
        virtual_alloc.argtypes = [
            ctypes.c_void_p,
            ctypes.c_size_t,
            wintypes.DWORD,
            wintypes.DWORD,
        ]
        virtual_alloc.restype = ctypes.c_void_p
        virtual_free = kernel32.VirtualFree
        virtual_free.argtypes = [ctypes.c_void_p, ctypes.c_size_t, wintypes.DWORD]
        virtual_free.restype = wintypes.BOOL
        virtual_unlock = kernel32.VirtualUnlock
        virtual_unlock.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
        virtual_unlock.restype = wintypes.BOOL
        get_current_process = kernel32.GetCurrentProcess
        get_current_process.argtypes = []
        get_current_process.restype = wintypes.HANDLE
        get_process_memory_info = psapi.GetProcessMemoryInfo
        get_process_memory_info.argtypes = [
            wintypes.HANDLE,
            ctypes.POINTER(PROCESS_MEMORY_COUNTERS),
            wintypes.DWORD,
        ]
        get_process_memory_info.restype = wintypes.BOOL

        self._virtual_alloc = virtual_alloc
        self._virtual_free = virtual_free
        self._virtual_unlock = virtual_unlock
        self._get_process_memory_info = get_process_memory_info
        self._process = get_current_process()
        if not self._process:
            error_code = ctypes.get_last_error()
            raise BackendError(
                f"GetCurrentProcess failed: {self._format_error(error_code)}"
            )

        self._discard = None
        if self.method == "discard":
            discard = getattr(kernel32, "DiscardVirtualMemory", None)
            if discard is None:
                raise UnsupportedEnvironmentError(
                    "DiscardVirtualMemory is not exported by this kernel32"
                )
            discard.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
            discard.restype = wintypes.DWORD
            self._discard = discard

    @staticmethod
    def _format_error(error_code: int) -> str:
        message = ctypes.FormatError(error_code).strip()
        return f"{message} (error {error_code})"

    def allocate(self, size_bytes: int) -> _WindowsBuffer:
        ctypes.set_last_error(0)
        ptr = self._virtual_alloc(
            None,
            size_bytes,
            self.MEM_COMMIT | self.MEM_RESERVE,
            self.PAGE_READWRITE,
        )
        if not ptr:
            error_code = ctypes.get_last_error()
            raise BackendError(
                "VirtualAlloc(MEM_COMMIT|MEM_RESERVE) failed for "
                f"{size_bytes} bytes: {self._format_error(error_code)}"
            )
        return _WindowsBuffer(int(ptr), size_bytes)

    def touch(self, handle: _WindowsBuffer) -> None:
        ctypes.memset(handle.ptr, 0xA5, handle.size)

    def reclaim(self, handle: _WindowsBuffer) -> dict[str, Any]:
        if self.method == "discard":
            ctypes.set_last_error(0)
            code = int(self._discard(ctypes.c_void_p(handle.ptr), handle.size))
            return {
                "ok": code == 0,
                "api": [
                    {
                        "api": "DiscardVirtualMemory",
                        "ok": code == 0,
                        "error": code,
                    }
                ],
            }

        ctypes.set_last_error(0)
        reset = self._virtual_alloc(
            ctypes.c_void_p(handle.ptr),
            handle.size,
            self.MEM_RESET,
            self.PAGE_READWRITE,
        )
        reset_error = 0 if reset else ctypes.get_last_error()
        ctypes.set_last_error(0)
        unlocked = self._virtual_unlock(ctypes.c_void_p(handle.ptr), handle.size)
        unlock_error = 0 if unlocked else ctypes.get_last_error()
        expected_not_locked = bool(
            not unlocked and unlock_error == self.ERROR_NOT_LOCKED
        )
        api = [
            {
                "api": "VirtualAlloc(MEM_RESET, PAGE_READWRITE)",
                "ok": bool(reset),
                "error": int(reset_error),
            },
            {
                "api": "VirtualUnlock",
                "ok": bool(unlocked),
                "error": int(unlock_error),
                "expected_not_locked": expected_not_locked,
            },
        ]
        # VirtualUnlock trims the working set even when it reports
        # ERROR_NOT_LOCKED for a range that was never VirtualLock'ed; any other
        # failure is treated as a reclaim failure.
        ok = bool(reset) and (bool(unlocked) or expected_not_locked)
        return {"ok": ok, "api": api}

    def verify(self, handle: _WindowsBuffer) -> bool:
        ptr = handle.ptr
        size = handle.size
        # MEM_RESET contents are undefined, so only verify read/write reuse.
        ctypes.memset(ptr, 0x5A, 16)
        if ctypes.string_at(ptr, 16) != b"\x5a" * 16:
            return False
        tail = ptr + size - 16
        ctypes.memset(tail, 0x3C, 16)
        return ctypes.string_at(tail, 16) == b"<" * 16

    def measure(self) -> dict[str, Any]:
        counters = self._pmc_type()
        counters.cb = ctypes.sizeof(self._pmc_type)
        if not self._get_process_memory_info(
            self._process, ctypes.byref(counters), counters.cb
        ):
            error_code = ctypes.get_last_error()
            raise BackendError(
                f"GetProcessMemoryInfo failed: {self._format_error(error_code)}"
            )
        return {
            "resident_bytes": int(counters.WorkingSetSize),
            "peak_resident_bytes": int(counters.PeakWorkingSetSize),
            "private_bytes": int(counters.PagefileUsage),
        }

    def free(self, handle: _WindowsBuffer) -> None:
        ctypes.set_last_error(0)
        if not self._virtual_free(ctypes.c_void_p(handle.ptr), 0, self.MEM_RELEASE):
            error_code = ctypes.get_last_error()
            raise BackendError(
                f"VirtualFree failed: {self._format_error(error_code)}"
            )


class _WindowsBuffer:
    __slots__ = ("ptr", "size")

    def __init__(self, ptr: int, size: int) -> None:
        self.ptr = ptr
        self.size = size


def resolve_method(platform_name: str, method: str) -> str:
    if platform_name == "windows":
        if method == "auto":
            return "mem-reset"
        if method in ("mem-reset", "discard"):
            return method
        raise UnsupportedEnvironmentError(
            f"method {method!r} is not available on windows; "
            "available: mem-reset, discard"
        )
    if platform_name == "linux":
        if method in ("auto", "madvise"):
            return "madvise"
        raise UnsupportedEnvironmentError(
            f"method {method!r} is not available on linux; available: madvise"
        )
    raise UnsupportedEnvironmentError(
        f"unsupported platform: {platform_name}; supported: linux, windows"
    )


def create_backend(
    platform_name: str | None = None,
    method: str = "auto",
    sys_platform: str | None = None,
) -> Any:
    resolved_platform = (
        detect_platform(sys_platform) if platform_name is None else platform_name
    )
    resolved_method = resolve_method(resolved_platform, method)
    if resolved_platform == "windows":
        return WindowsBackend(resolved_method)
    return LinuxBackend()


def list_primitives(platform_name: str) -> list[dict[str, Any]]:
    if platform_name == "windows":
        return [
            {
                "name": "mem-reset",
                "primitive": "VirtualAlloc(MEM_RESET, PAGE_READWRITE) + VirtualUnlock",
                "default": True,
                "description": (
                    "Marks pages as no longer needed and trims them from the "
                    "working set via VirtualUnlock; contents undefined."
                ),
            },
            {
                "name": "discard",
                "primitive": "DiscardVirtualMemory",
                "default": False,
                "description": "Comparison primitive (Windows 8.1+).",
            },
        ]
    if platform_name == "linux":
        return [
            {
                "name": "madvise",
                "primitive": "madvise(MADV_DONTNEED)",
                "default": True,
                "description": (
                    "Drops private anonymous pages immediately; pages read as "
                    "zero on next access."
                ),
            }
        ]
    raise UnsupportedEnvironmentError(
        f"unsupported platform: {platform_name}; supported: linux, windows"
    )


# ---------------------------------------------------------------------------
# Benchmark runner
# ---------------------------------------------------------------------------


def run_bench(options: Options, backend: Any) -> dict[str, Any]:
    size_bytes = options.size_bytes
    handle = backend.allocate(size_bytes)
    samples: list[dict[str, Any]] = []
    try:
        for round_index in range(1, options.rounds + 1):
            backend.touch(handle)
            before = backend.measure()
            reclaim = backend.reclaim(handle)
            reclaim_ok = bool(reclaim.get("ok"))
            after = backend.measure()
            verify_ok = bool(backend.verify(handle))
            dropped, percent = compute_drop(
                int(before["resident_bytes"]), int(after["resident_bytes"])
            )
            peak = max(
                int(before.get("peak_resident_bytes") or 0),
                int(after.get("peak_resident_bytes") or 0),
            )
            private_before = before.get("private_bytes")
            private_after = after.get("private_bytes")
            samples.append(
                {
                    "round": round_index,
                    "before_bytes": int(before["resident_bytes"]),
                    "after_bytes": int(after["resident_bytes"]),
                    "dropped_bytes": int(dropped),
                    "percent": percent,
                    "peak_bytes": peak,
                    "private_before_bytes": (
                        None if private_before is None else int(private_before)
                    ),
                    "private_after_bytes": (
                        None if private_after is None else int(private_after)
                    ),
                    "reclaim_ok": reclaim_ok,
                    "verify_ok": verify_ok,
                    "api": list(reclaim.get("api", [])),
                }
            )
    finally:
        backend.free(handle)

    summary, threshold_met, success = evaluate_result(samples, options.min_drop_percent)
    exit_code = EXIT_OK if success else EXIT_RECLAIM_FAILED
    return {
        "schema": SCHEMA,
        "platform": backend.platform,
        "method": backend.method,
        "primitive": backend.primitive,
        "size_bytes": size_bytes,
        "requested_size_mb": options.requested_size_mb,
        "size_mb": options.size_mb,
        "clamped": options.requested_size_mb != options.size_mb,
        "rounds": len(samples),
        "min_drop_percent": float(options.min_drop_percent),
        "samples": samples,
        "summary": summary,
        "threshold_met": threshold_met,
        "success": success,
        "exit_code": exit_code,
        "notes": list(getattr(backend, "notes", [])),
    }


def format_text(payload: dict[str, Any]) -> str:
    lines = [
        f"platform: {payload['platform']}  method: {payload['method']}",
        f"primitive: {payload['primitive']}",
        (
            f"size: {payload['size_bytes']} bytes "
            f"({payload['size_bytes'] / MIB:.1f} MiB), "
            f"rounds: {payload['rounds']}, "
            f"min drop: {payload['min_drop_percent']:.1f}%"
        ),
    ]
    for sample in payload["samples"]:
        lines.append(
            f"round {sample['round']}: before={sample['before_bytes']} "
            f"after={sample['after_bytes']} dropped={sample['dropped_bytes']} "
            f"({sample['percent']:.2f}%) reclaim_ok={sample['reclaim_ok']} "
            f"verify_ok={sample['verify_ok']}"
        )
    summary = payload["summary"]
    lines.append(
        f"median: dropped={summary['median_dropped_bytes']} bytes "
        f"({summary['median_percent']:.2f}%) "
        f"threshold_met={payload['threshold_met']} success={payload['success']}"
    )
    for note in payload["notes"]:
        lines.append(f"note: {note}")
    return "\n".join(lines)


def main(
    argv: list[str] | None = None,
    *,
    backend: Any = None,
    stdout: Any = None,
    stderr: Any = None,
) -> int:
    out = sys.stdout if stdout is None else stdout
    err = sys.stderr if stderr is None else stderr
    try:
        options = parse_args(argv)
    except UsageError as exc:
        print(f"reclaim_bench: error: {exc}", file=err)
        return EXIT_USAGE
    except SystemExit as exc:  # --help exits through argparse
        code = exc.code
        return code if isinstance(code, int) else 0

    if options.list_primitives:
        try:
            platform_name = (
                backend.platform if backend is not None else detect_platform()
            )
            primitives = list_primitives(platform_name)
        except UnsupportedEnvironmentError as exc:
            print(f"reclaim_bench: error: {exc}", file=err)
            return EXIT_USAGE
        print(
            json.dumps(
                {
                    "schema": SCHEMA,
                    "platform": platform_name,
                    "primitives": primitives,
                },
                separators=(",", ":"),
            ),
            file=out,
        )
        return EXIT_OK

    try:
        if backend is None:
            backend = create_backend(method=options.method)
        elif options.method != "auto" and options.method != backend.method:
            raise UnsupportedEnvironmentError(
                f"method {options.method!r} does not match the injected "
                f"backend method {backend.method!r}"
            )
    except UnsupportedEnvironmentError as exc:
        print(f"reclaim_bench: error: {exc}", file=err)
        return EXIT_USAGE

    try:
        payload = run_bench(options, backend)
    except BackendError as exc:
        print(f"reclaim_bench: error: {exc}", file=err)
        return EXIT_RECLAIM_FAILED

    if options.json_output:
        print(json.dumps(payload, separators=(",", ":")), file=out)
    else:
        print(format_text(payload), file=out)
    return int(payload["exit_code"])


if __name__ == "__main__":
    sys.exit(main())
