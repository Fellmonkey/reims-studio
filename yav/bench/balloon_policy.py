#!/usr/bin/env python3
"""Deterministic host-side balloon reclaim policy for Gate 1.

Standard library only; cross-platform. The guest balloon kext and QEMU
hand-off are not wired up yet, so this module locks the scheduler and budget
semantics behind a pure policy plus a deterministic scenario simulator that
can be tested and reviewed before integration.

Policy summary
--------------

The balloon ``inflated_bytes`` value is memory the host has reclaimed from
the guest (balloon inflate takes guest-free pages; balloon deflate returns
them). Reclaiming on every frame can stutter the guest, so the policy only
inflates on:

* **idle**: no input/frame activity for at least ``idle_threshold_ms``
  (default 15 s); reason ``idle``.
* **pressure**: host free ratio at or below ``pressure_free_ratio`` (default
  10%) or ``guest_pressure`` set; active only; reason ``pressure``. The
  guest pressure flag is a placeholder reclaim-eligibility signal until
  guest page-arrival reporting exists.
* **pre_stop**: an explicit pre-QMP-stop tick; reason ``pre_stop``. Before
  stop the host requests a bounded reclaim (inflate) of guest-free pages
  regardless of active state or cooldown, still capped per step and by the
  target ceiling. It is an ``inflate`` decision, not a deflate.
* **stutter kill-switch**: if any observed frame gap exceeds
  ``stutter_threshold_ms = max(2 * frame_interval_ms, stutter_min_gap_ms)``
  while the balloon is engaged (``inflated_bytes > 0``) or within
  ``stutter_window_ms`` of the last reclaim, the persistent restricted mode
  latches for the rest of the session. On a stutter gap while pages are held,
  the policy releases the whole balloon (``deflate`` reason ``stutter``).
  Restricted mode blocks active pressure inflates (hold reason
  ``stutter_restrict``) while idle and pre-stop inflates remain allowed.
  Only an explicit ``clear_stutter()`` or ``reset()`` clears the latch.

Budget rules: every inflate is capped by ``max_step_bytes`` and by the
remaining headroom to the target ceiling (``max_balloon_bytes``, or
``target_from_guest`` clamped to it) and must be at least ``cooldown_ms``
after the previous inflate. Pre-stop bypasses active/restricted/cooldown.
If ``target_from_guest`` is below the currently inflated size, the excess is
released immediately (``deflate`` reason ``guest_target``); otherwise it only
lowers/raises the per-tick ceiling and still needs a reclaim trigger. A
stutter release takes precedence over pre-stop and guest-target release on
the same tick.

Decision schema
---------------

``Decision(action, bytes, reason)`` serialized as
``{"action": "hold"|"inflate"|"deflate", "bytes": int, "reason": str}``.
Reasons: ``idle``, ``pressure``, ``pre_stop`` (inflate); ``stutter``,
``guest_target`` (deflate); ``active``, ``cooldown``, ``target_reached``,
``stutter_restrict`` (hold). ``hold`` always has ``bytes == 0``; inflate
bytes are > 0 and <= ``max_step_bytes``; deflate bytes are > 0 and never
exceed the currently inflated bytes. State is tracked across ticks; ticks
must be monotonically non-decreasing in ``now_ms``. ``reset()`` starts a new
session (zeroes balloon, counters, latch, activity and time tracking).

Activity/idle inputs: explicit ``idle_ms`` is authoritative unless
``active_frame`` is true (which forces idle 0 and refreshes activity).
Otherwise idle is ``now_ms - last_activity_ms`` using the latest of tracked
or supplied activity, anchoring the first tick as activity when none has
been reported yet. A tick with ``active_frame`` false and no activity is
active until the idle threshold is reached.

Simulation and CLI
------------------

Scenario JSON (input)::

    {"name": "optional",
     "config": {<BalloonConfig field overrides>},
     "ticks": [{"now_ms": 0, "active_frame": true, ...}, ...]}

Tick keys mirror ``TickInput``. Scenario/config/tick schema errors and
invalid CLI usage exit 2; policy input errors during simulation (for
example decreasing ``now_ms`` or out-of-range values) exit 1; success exits
0. Output schema: ``yav.bench.balloon_policy.v1`` with ``scenario``,
``config``, per-tick ``timeline`` entries (``tick``, ``now_ms``, ``action``,
``bytes``, ``reason``, ``inflated_bytes``, ``restricted``) and ``summary``
(``ticks``, ``inflate_count``, ``deflate_count``, ``hold_count``,
``total_inflated_bytes``, ``total_deflated_bytes``, ``final_inflated_bytes``,
``pressure_triggered_count``, ``idle_triggered_count``,
``pre_stop_triggered_count``, ``stutter_release_count``,
``guest_target_deflate_count``, ``stutter_blocked_count``,
``stutter_latched``, ``max_step_bytes``).

Usage::

    python yav/bench/balloon_policy.py --json
    python yav/bench/balloon_policy.py --builtin idle --json
    python yav/bench/balloon_policy.py --builtin all --json
    python yav/bench/balloon_policy.py --scenario scenario.json --json
"""

from __future__ import annotations

import argparse
import copy
import json
import math
import sys
from dataclasses import dataclass, fields
from fractions import Fraction
from typing import Any

SCHEMA = "yav.bench.balloon_policy.v1"

MIB = 1024 * 1024
MAX_TICKS = 10_000
MAX_SCENARIO_BYTES = 4 * 1024 * 1024
MAX_SCENARIO_NAME_CHARS = 200

EXIT_OK = 0
EXIT_SIM_ERROR = 1
EXIT_USAGE = 2

ACTION_HOLD = "hold"
ACTION_INFLATE = "inflate"
ACTION_DEFLATE = "deflate"

REASON_IDLE = "idle"
REASON_PRESSURE = "pressure"
REASON_PRE_STOP = "pre_stop"
REASON_STUTTER = "stutter"
REASON_STUTTER_RESTRICT = "stutter_restrict"
REASON_GUEST_TARGET = "guest_target"
REASON_ACTIVE = "active"
REASON_COOLDOWN = "cooldown"
REASON_TARGET_REACHED = "target_reached"

BASELINE_SCENARIOS = ("idle", "pressure", "stutter", "pre_stop")
BUILTIN_SCENARIO_NAMES = ("demo", *BASELINE_SCENARIOS)


class UsageError(ValueError):
    """Invalid CLI usage, scenario schema or configuration (exit 2)."""


class PolicyInputError(ValueError):
    """Invalid policy tick input or state transition (exit 1 in CLI)."""


def _check_int(
    name: str,
    value: Any,
    *,
    minimum: int | None = None,
    error: type[ValueError] = ValueError,
) -> None:
    if isinstance(value, bool) or not isinstance(value, int):
        raise error(f"{name} must be an integer")
    if minimum is not None and value < minimum:
        raise error(f"{name} must be >= {minimum}")


def _check_number(name: str, value: Any, *, error: type[ValueError] = ValueError) -> None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise error(f"{name} must be a number")


@dataclass(frozen=True)
class BalloonConfig:
    """Explicit tunables; defaults are placeholders pending live measurement."""

    idle_threshold_ms: int = 15_000
    pressure_free_ratio: float = 0.10
    cooldown_ms: int = 10_000
    max_step_bytes: int = 64 * MIB
    balloonable_bytes: int = 512 * MIB
    max_balloon_bytes: int = 512 * MIB
    frame_interval_ms: int = 16
    stutter_min_gap_ms: int = 100
    stutter_window_ms: int = 10_000

    def __post_init__(self) -> None:
        _check_int("idle_threshold_ms", self.idle_threshold_ms, minimum=1)
        _check_number("pressure_free_ratio", self.pressure_free_ratio)
        ratio = float(self.pressure_free_ratio)
        if not math.isfinite(ratio) or ratio < 0.0 or ratio > 1.0:
            raise ValueError("pressure_free_ratio must be between 0 and 1")
        _check_int("cooldown_ms", self.cooldown_ms, minimum=0)
        _check_int("max_step_bytes", self.max_step_bytes, minimum=1)
        _check_int("balloonable_bytes", self.balloonable_bytes, minimum=1)
        _check_int("max_balloon_bytes", self.max_balloon_bytes, minimum=1)
        if self.max_balloon_bytes > self.balloonable_bytes:
            raise ValueError("max_balloon_bytes must not exceed balloonable_bytes")
        _check_int("frame_interval_ms", self.frame_interval_ms, minimum=1)
        _check_int("stutter_min_gap_ms", self.stutter_min_gap_ms, minimum=1)
        _check_int("stutter_window_ms", self.stutter_window_ms, minimum=0)

    @property
    def stutter_threshold_ms(self) -> int:
        return max(2 * self.frame_interval_ms, self.stutter_min_gap_ms)

    def to_dict(self) -> dict[str, Any]:
        return {
            "idle_threshold_ms": self.idle_threshold_ms,
            "pressure_free_ratio": float(self.pressure_free_ratio),
            "cooldown_ms": self.cooldown_ms,
            "max_step_bytes": self.max_step_bytes,
            "balloonable_bytes": self.balloonable_bytes,
            "max_balloon_bytes": self.max_balloon_bytes,
            "frame_interval_ms": self.frame_interval_ms,
            "stutter_min_gap_ms": self.stutter_min_gap_ms,
            "stutter_window_ms": self.stutter_window_ms,
        }


def config_from_dict(data: Any) -> BalloonConfig:
    """Build a validated config from a scenario ``config`` object."""

    if data is None:
        return BalloonConfig()
    if not isinstance(data, dict):
        raise UsageError("scenario config must be an object")
    allowed = {field.name for field in fields(BalloonConfig)}
    unknown = sorted(set(data) - allowed)
    if unknown:
        raise UsageError(f"unknown config field '{unknown[0]}'")
    try:
        return BalloonConfig(**data)
    except ValueError as exc:
        raise UsageError(f"invalid config: {exc}") from exc


@dataclass(frozen=True)
class TickInput:
    """One policy tick; optional signals default to inactive/no observation."""

    now_ms: int
    active_frame: bool = False
    idle_ms: int | None = None
    last_activity_ms: int | None = None
    host_free_bytes: int | None = None
    host_total_bytes: int | None = None
    host_free_ratio: float | None = None
    guest_pressure: bool = False
    pre_stop: bool = False
    last_frame_gap_ms: int | None = None
    target_from_guest: int | None = None


@dataclass(frozen=True)
class Decision:
    action: str
    bytes: int
    reason: str

    @property
    def is_hold(self) -> bool:
        return self.action == ACTION_HOLD

    def to_dict(self) -> dict[str, Any]:
        return {"action": self.action, "bytes": self.bytes, "reason": self.reason}


_HOLD_ACTIVE = Decision(ACTION_HOLD, 0, REASON_ACTIVE)
_HOLD_COOLDOWN = Decision(ACTION_HOLD, 0, REASON_COOLDOWN)
_HOLD_TARGET = Decision(ACTION_HOLD, 0, REASON_TARGET_REACHED)
_HOLD_STUTTER = Decision(ACTION_HOLD, 0, REASON_STUTTER_RESTRICT)


class BalloonPolicy:
    """Pure deterministic balloon scheduler with explicit cross-tick state."""

    def __init__(self, config: BalloonConfig | None = None) -> None:
        if config is None:
            config = BalloonConfig()
        elif not isinstance(config, BalloonConfig):
            raise TypeError("config must be a BalloonConfig")
        self.config = config
        self._pressure_fraction = Fraction(str(float(config.pressure_free_ratio)))
        self.reset()

    def reset(self) -> None:
        """Start a new session: clear balloon, latch, time tracking, counters."""

        self.inflated_bytes = 0
        self.restricted = False
        self.last_reclaim_ms: int | None = None
        self.last_activity_ms: int | None = None
        self.last_tick_ms: int | None = None
        self.inflate_count = 0
        self.deflate_count = 0
        self.hold_count = 0
        self.total_inflated_bytes = 0
        self.total_deflated_bytes = 0
        self.pressure_triggered_count = 0
        self.idle_triggered_count = 0
        self.pre_stop_triggered_count = 0
        self.stutter_release_count = 0
        self.guest_target_deflate_count = 0
        self.stutter_blocked_count = 0
        self.max_step_bytes = 0

    def clear_stutter(self) -> None:
        """Explicitly clear the stutter latch without resetting the balloon."""

        self.restricted = False

    def summary(self) -> dict[str, Any]:
        return {
            "ticks": self.inflate_count + self.deflate_count + self.hold_count,
            "inflate_count": self.inflate_count,
            "deflate_count": self.deflate_count,
            "hold_count": self.hold_count,
            "total_inflated_bytes": self.total_inflated_bytes,
            "total_deflated_bytes": self.total_deflated_bytes,
            "final_inflated_bytes": self.inflated_bytes,
            "pressure_triggered_count": self.pressure_triggered_count,
            "idle_triggered_count": self.idle_triggered_count,
            "pre_stop_triggered_count": self.pre_stop_triggered_count,
            "stutter_release_count": self.stutter_release_count,
            "guest_target_deflate_count": self.guest_target_deflate_count,
            "stutter_blocked_count": self.stutter_blocked_count,
            "stutter_latched": self.restricted,
            "max_step_bytes": self.max_step_bytes,
        }

    def _validate_tick_input(self, inp: TickInput) -> None:
        if not isinstance(inp, TickInput):
            raise PolicyInputError("tick input must be a TickInput")
        _check_int("now_ms", inp.now_ms, minimum=0, error=PolicyInputError)
        for name in ("active_frame", "guest_pressure", "pre_stop"):
            if not isinstance(getattr(inp, name), bool):
                raise PolicyInputError(f"{name} must be a boolean")
        for name in (
            "idle_ms",
            "last_activity_ms",
            "host_free_bytes",
            "host_total_bytes",
            "last_frame_gap_ms",
            "target_from_guest",
        ):
            value = getattr(inp, name)
            if value is None:
                continue
            _check_int(name, value, minimum=0, error=PolicyInputError)
        if inp.host_total_bytes is not None and inp.host_total_bytes <= 0:
            raise PolicyInputError("host_total_bytes must be > 0")
        if (inp.host_free_bytes is None) != (inp.host_total_bytes is None):
            raise PolicyInputError(
                "host_free_bytes and host_total_bytes must be provided together"
            )
        if (
            inp.host_free_bytes is not None
            and inp.host_total_bytes is not None
            and inp.host_free_bytes > inp.host_total_bytes
        ):
            raise PolicyInputError("host_free_bytes must not exceed host_total_bytes")
        if inp.host_free_ratio is not None:
            _check_number("host_free_ratio", inp.host_free_ratio, error=PolicyInputError)
            ratio = float(inp.host_free_ratio)
            if not math.isfinite(ratio) or ratio < 0.0 or ratio > 1.0:
                raise PolicyInputError("host_free_ratio must be between 0 and 1")
        if inp.last_activity_ms is not None and inp.last_activity_ms > inp.now_ms:
            raise PolicyInputError("last_activity_ms must not exceed now_ms")
        if self.last_tick_ms is not None and inp.now_ms < self.last_tick_ms:
            raise PolicyInputError(
                f"now_ms {inp.now_ms} is earlier than previous tick {self.last_tick_ms}"
            )

    def _is_pressure(self, inp: TickInput) -> bool:
        if inp.host_free_ratio is not None:
            host_pressure = float(inp.host_free_ratio) <= float(
                self.config.pressure_free_ratio
            )
        elif inp.host_free_bytes is not None and inp.host_total_bytes is not None:
            host_pressure = Fraction(
                inp.host_free_bytes, inp.host_total_bytes
            ) <= self._pressure_fraction
        else:
            host_pressure = False
        return host_pressure or inp.guest_pressure

    def _inflate(self, amount: int, reason: str) -> Decision:
        return self._finish(Decision(ACTION_INFLATE, amount, reason))

    def _finish(self, decision: Decision) -> Decision:
        if decision.action == ACTION_INFLATE:
            if decision.bytes <= 0 or decision.bytes > self.config.max_step_bytes:
                raise PolicyInputError("internal inflate size out of bounds")
            self.inflated_bytes += decision.bytes
            if self.inflated_bytes > self.config.balloonable_bytes:
                raise PolicyInputError("inflate would exceed balloonable_bytes")
            self.last_reclaim_ms = self.last_tick_ms
            self.inflate_count += 1
            self.total_inflated_bytes += decision.bytes
            self.max_step_bytes = max(self.max_step_bytes, decision.bytes)
            if decision.reason == REASON_PRESSURE:
                self.pressure_triggered_count += 1
            elif decision.reason == REASON_IDLE:
                self.idle_triggered_count += 1
            elif decision.reason == REASON_PRE_STOP:
                self.pre_stop_triggered_count += 1
            else:
                raise PolicyInputError(f"unknown inflate reason {decision.reason!r}")
        elif decision.action == ACTION_DEFLATE:
            if decision.bytes <= 0 or decision.bytes > self.inflated_bytes:
                raise PolicyInputError("internal deflate size out of bounds")
            self.inflated_bytes -= decision.bytes
            self.deflate_count += 1
            self.total_deflated_bytes += decision.bytes
            if decision.reason == REASON_STUTTER:
                self.stutter_release_count += 1
            elif decision.reason == REASON_GUEST_TARGET:
                self.guest_target_deflate_count += 1
            else:
                raise PolicyInputError(f"unknown deflate reason {decision.reason!r}")
        elif decision.action == ACTION_HOLD:
            if decision.bytes != 0:
                raise PolicyInputError("hold decision must have zero bytes")
            self.hold_count += 1
            if decision.reason == REASON_STUTTER_RESTRICT:
                self.stutter_blocked_count += 1
        else:
            raise PolicyInputError(f"unknown decision action {decision.action!r}")
        return decision

    def tick(self, inp: TickInput) -> Decision:
        """Evaluate one tick, mutate cross-tick state and return the decision."""

        self._validate_tick_input(inp)
        now_ms = inp.now_ms
        self.last_tick_ms = now_ms

        if inp.last_activity_ms is not None and (
            self.last_activity_ms is None
            or inp.last_activity_ms > self.last_activity_ms
        ):
            self.last_activity_ms = inp.last_activity_ms
        if self.last_activity_ms is None and inp.idle_ms is None:
            # Anchor the session clock at the first tick until activity is
            # reported, so "no input ever" still reaches the idle threshold.
            self.last_activity_ms = now_ms
        if inp.active_frame:
            self.last_activity_ms = now_ms
            idle_ms = 0
        elif inp.idle_ms is not None:
            idle_ms = inp.idle_ms
        else:
            assert self.last_activity_ms is not None
            idle_ms = now_ms - self.last_activity_ms
        is_idle = idle_ms >= self.config.idle_threshold_ms
        pressure = self._is_pressure(inp)

        stutter_gap = (
            inp.last_frame_gap_ms is not None
            and inp.last_frame_gap_ms > self.config.stutter_threshold_ms
        )
        if stutter_gap and not self.restricted:
            attributed = self.inflated_bytes > 0 or (
                self.last_reclaim_ms is not None
                and now_ms - self.last_reclaim_ms <= self.config.stutter_window_ms
            )
            if attributed:
                self.restricted = True
        # The latch is persistent, but any stutter gap observed while pages
        # are still held releases the whole balloon immediately.
        if stutter_gap and self.restricted and self.inflated_bytes > 0:
            return self._finish(
                Decision(ACTION_DEFLATE, self.inflated_bytes, REASON_STUTTER)
            )

        ceiling = self.config.max_balloon_bytes
        if inp.target_from_guest is not None:
            ceiling = min(ceiling, inp.target_from_guest)
        if self.inflated_bytes > ceiling:
            return self._finish(
                Decision(
                    ACTION_DEFLATE,
                    self.inflated_bytes - ceiling,
                    REASON_GUEST_TARGET,
                )
            )

        headroom = ceiling - self.inflated_bytes
        if inp.pre_stop:
            if headroom <= 0:
                return self._finish(_HOLD_TARGET)
            return self._inflate(
                min(self.config.max_step_bytes, headroom), REASON_PRE_STOP
            )

        in_cooldown = (
            self.last_reclaim_ms is not None
            and now_ms - self.last_reclaim_ms < self.config.cooldown_ms
        )

        if is_idle:
            if headroom <= 0:
                return self._finish(_HOLD_TARGET)
            if in_cooldown:
                return self._finish(_HOLD_COOLDOWN)
            return self._inflate(
                min(self.config.max_step_bytes, headroom), REASON_IDLE
            )

        if pressure:
            if self.restricted:
                return self._finish(_HOLD_STUTTER)
            if headroom <= 0:
                return self._finish(_HOLD_TARGET)
            if in_cooldown:
                return self._finish(_HOLD_COOLDOWN)
            return self._inflate(
                min(self.config.max_step_bytes, headroom), REASON_PRESSURE
            )

        return self._finish(_HOLD_ACTIVE)


# ---------------------------------------------------------------------------
# Deterministic scenarios and simulation
# ---------------------------------------------------------------------------


def tick_from_dict(raw: Any, index: int) -> TickInput:
    """Validate one scenario tick object and convert it to TickInput."""

    if not isinstance(raw, dict):
        raise UsageError(f"tick {index}: must be an object")
    allowed = {field.name for field in fields(TickInput)}
    unknown = sorted(set(raw) - allowed)
    if unknown:
        raise UsageError(f"tick {index}: unknown field '{unknown[0]}'")
    if "now_ms" not in raw:
        raise UsageError(f"tick {index}: missing now_ms")
    bool_fields = {"active_frame", "guest_pressure", "pre_stop"}
    values: dict[str, Any] = {}
    for key, value in raw.items():
        if key in bool_fields:
            if not isinstance(value, bool):
                raise UsageError(f"tick {index}: {key} must be a boolean")
            values[key] = value
            continue
        if value is None:
            if key == "now_ms":
                raise UsageError(f"tick {index}: now_ms must be an integer")
            values[key] = None
            continue
        if key == "host_free_ratio":
            if isinstance(value, bool) or not isinstance(value, (int, float)):
                raise UsageError(f"tick {index}: host_free_ratio must be a number")
            values[key] = float(value)
            continue
        if isinstance(value, bool) or not isinstance(value, int):
            raise UsageError(f"tick {index}: {key} must be an integer")
        values[key] = value
    return TickInput(**values)


def run_scenario(scenario: Any, *, default_name: str = "scenario") -> dict[str, Any]:
    """Simulate a scenario dict and return the timeline/summary payload."""

    if not isinstance(scenario, dict):
        raise UsageError("scenario must be a JSON object")
    allowed = {"name", "description", "config", "ticks"}
    unknown = sorted(set(scenario) - allowed)
    if unknown:
        raise UsageError(f"unknown scenario field '{unknown[0]}'")
    name = scenario.get("name", default_name)
    if not isinstance(name, str) or not name.strip():
        raise UsageError("scenario name must be a non-empty string")
    if len(name) > MAX_SCENARIO_NAME_CHARS:
        raise UsageError(
            f"scenario name must be at most {MAX_SCENARIO_NAME_CHARS} characters"
        )
    description = scenario.get("description")
    if description is not None and not isinstance(description, str):
        raise UsageError("scenario description must be a string")
    config = config_from_dict(scenario.get("config"))
    raw_ticks = scenario.get("ticks")
    if not isinstance(raw_ticks, list):
        raise UsageError("scenario ticks must be a list")
    if len(raw_ticks) > MAX_TICKS:
        raise UsageError(f"scenario must have at most {MAX_TICKS} ticks")

    policy = BalloonPolicy(config)
    timeline: list[dict[str, Any]] = []
    for index, raw_tick in enumerate(raw_ticks):
        tick = tick_from_dict(raw_tick, index)
        decision = policy.tick(tick)
        timeline.append(
            {
                "tick": index,
                "now_ms": tick.now_ms,
                "action": decision.action,
                "bytes": decision.bytes,
                "reason": decision.reason,
                "inflated_bytes": policy.inflated_bytes,
                "restricted": policy.restricted,
            }
        )
    return {
        "schema": SCHEMA,
        "scenario": name,
        "config": config.to_dict(),
        "timeline": timeline,
        "summary": policy.summary(),
    }


def _builtin_demo() -> dict[str, Any]:
    return {
        "name": "demo",
        "description": "Mixed active, pressure, stutter kill-switch, idle and pre-stop.",
        "config": {
            "idle_threshold_ms": 15_000,
            "cooldown_ms": 10_000,
            "max_step_bytes": 8 * MIB,
            "max_balloon_bytes": 24 * MIB,
            "balloonable_bytes": 64 * MIB,
            "pressure_free_ratio": 0.10,
            "frame_interval_ms": 16,
            "stutter_min_gap_ms": 100,
            "stutter_window_ms": 10_000,
        },
        "ticks": [
            {"now_ms": 0, "active_frame": True, "host_free_ratio": 0.30},
            {"now_ms": 1000, "active_frame": True, "host_free_ratio": 0.08},
            {
                "now_ms": 2000,
                "active_frame": True,
                "host_free_ratio": 0.08,
                "last_frame_gap_ms": 150,
            },
            {"now_ms": 3000, "active_frame": True, "host_free_ratio": 0.08},
            {"now_ms": 18000},
            {"now_ms": 28000},
            {"now_ms": 29000, "active_frame": True, "pre_stop": True},
            {"now_ms": 30000, "pre_stop": True},
        ],
    }


def _builtin_idle() -> dict[str, Any]:
    return {
        "name": "idle",
        "description": "Idle threshold, cooldown and per-step target saturation.",
        "config": {
            "idle_threshold_ms": 15_000,
            "cooldown_ms": 10_000,
            "max_step_bytes": 8 * MIB,
            "max_balloon_bytes": 32 * MIB,
            "balloonable_bytes": 64 * MIB,
        },
        "ticks": [
            {"now_ms": 0, "active_frame": True},
            {"now_ms": 5000, "active_frame": True},
            {"now_ms": 19999},
            {"now_ms": 20000},
            {"now_ms": 25000},
            {"now_ms": 30000},
            {"now_ms": 40000},
            {"now_ms": 50000},
            {"now_ms": 60000},
        ],
    }


def _builtin_pressure() -> dict[str, Any]:
    total = 10_000_000
    return {
        "name": "pressure",
        "description": "Active host pressure boundary, cooldown and target cap.",
        "config": {
            "idle_threshold_ms": 15_000,
            "cooldown_ms": 10_000,
            "max_step_bytes": 8 * MIB,
            "max_balloon_bytes": 24 * MIB,
            "balloonable_bytes": 64 * MIB,
            "pressure_free_ratio": 0.10,
        },
        "ticks": [
            {"now_ms": 0, "active_frame": True, "host_free_ratio": 0.20},
            {
                "now_ms": 5000,
                "active_frame": True,
                "host_free_bytes": total // 10,
                "host_total_bytes": total,
            },
            {
                "now_ms": 10000,
                "active_frame": True,
                "host_free_bytes": total // 20,
                "host_total_bytes": total,
            },
            {
                "now_ms": 15000,
                "active_frame": True,
                "host_free_bytes": total // 20,
                "host_total_bytes": total,
            },
            {
                "now_ms": 25000,
                "active_frame": True,
                "host_free_bytes": total // 20,
                "host_total_bytes": total,
            },
            {
                "now_ms": 35000,
                "active_frame": True,
                "host_free_bytes": total // 20,
                "host_total_bytes": total,
            },
        ],
    }


def _builtin_stutter() -> dict[str, Any]:
    return {
        "name": "stutter",
        "description": "Stutter latch releases held pages and blocks active pressure.",
        "config": {
            "idle_threshold_ms": 15_000,
            "cooldown_ms": 10_000,
            "max_step_bytes": 8 * MIB,
            "max_balloon_bytes": 32 * MIB,
            "balloonable_bytes": 64 * MIB,
            "pressure_free_ratio": 0.10,
            "frame_interval_ms": 16,
            "stutter_min_gap_ms": 100,
            "stutter_window_ms": 10_000,
        },
        "ticks": [
            {"now_ms": 0, "active_frame": True, "host_free_ratio": 0.05},
            {
                "now_ms": 1000,
                "active_frame": True,
                "host_free_ratio": 0.05,
                "last_frame_gap_ms": 101,
            },
            {
                "now_ms": 2000,
                "active_frame": True,
                "host_free_ratio": 0.05,
                "last_frame_gap_ms": 16,
            },
            {
                "now_ms": 5000,
                "active_frame": True,
                "host_free_ratio": 0.05,
                "last_frame_gap_ms": 100,
            },
            {
                "now_ms": 15000,
                "active_frame": True,
                "host_free_ratio": 0.05,
                "last_frame_gap_ms": 16,
            },
            {"now_ms": 30000},
            {"now_ms": 40000},
            {"now_ms": 45000, "pre_stop": True},
        ],
    }


def _builtin_pre_stop() -> dict[str, Any]:
    return {
        "name": "pre_stop",
        "description": "Pre-QMP-stop reclaim inflates to target regardless activity.",
        "config": {
            "idle_threshold_ms": 15_000,
            "cooldown_ms": 10_000,
            "max_step_bytes": 8 * MIB,
            "max_balloon_bytes": 16 * MIB,
            "balloonable_bytes": 32 * MIB,
        },
        "ticks": [
            {"now_ms": 0, "active_frame": True},
            {"now_ms": 1000, "active_frame": True, "pre_stop": True},
            {"now_ms": 2000, "active_frame": True, "pre_stop": True},
            {"now_ms": 3000, "active_frame": True, "pre_stop": True},
        ],
    }


_BUILTIN_BUILDERS = {
    "demo": _builtin_demo,
    "idle": _builtin_idle,
    "pressure": _builtin_pressure,
    "stutter": _builtin_stutter,
    "pre_stop": _builtin_pre_stop,
}


def builtin_scenarios() -> dict[str, dict[str, Any]]:
    """Return fresh copies of every built-in scenario definition."""

    return {
        name: copy.deepcopy(_BUILTIN_BUILDERS[name]())
        for name in BUILTIN_SCENARIO_NAMES
    }


def get_builtin_scenario(name: str) -> dict[str, Any]:
    builder = _BUILTIN_BUILDERS.get(name)
    if builder is None:
        known = ", ".join(BUILTIN_SCENARIO_NAMES)
        raise UsageError(f"unknown builtin scenario '{name}'; available: {known}")
    return builder()


def run_builtin(name: str) -> dict[str, Any]:
    """Run one named built-in scenario."""

    return run_scenario(get_builtin_scenario(name), default_name=name)


def run_suite(names: tuple[str, ...] | list[str] = BASELINE_SCENARIOS) -> dict[str, Any]:
    """Run the baseline deterministic scenarios and return a suite payload."""

    return {
        "schema": SCHEMA,
        "suite": True,
        "scenarios": [run_builtin(name) for name in names],
    }


def load_scenario_file(path: str) -> Any:
    """Read and parse a bounded JSON scenario file."""

    try:
        with open(path, encoding="utf-8") as handle:
            text = handle.read(MAX_SCENARIO_BYTES + 1)
    except OSError as exc:
        raise UsageError(f"cannot read scenario file: {exc}") from exc
    if len(text) > MAX_SCENARIO_BYTES:
        raise UsageError(
            f"scenario file exceeds {MAX_SCENARIO_BYTES} bytes"
        )
    try:
        return json.loads(text)
    except json.JSONDecodeError as exc:
        raise UsageError(f"invalid scenario JSON: {exc}") from exc


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Options:
    command: str
    scenario_path: str | None
    builtin: str | None
    json_output: bool


class _Parser(argparse.ArgumentParser):
    def error(self, message: str) -> None:  # type: ignore[override]
        raise UsageError(message)


def build_parser() -> argparse.ArgumentParser:
    parser = _Parser(
        prog="balloon_policy.py",
        description=(
            "Simulate the deterministic host-side balloon reclaim policy "
            "(idle/pressure/pre-stop triggers, stutter kill-switch, cooldown "
            "and per-step/target budgets)."
        ),
    )
    parser.add_argument(
        "command",
        nargs="?",
        default="simulate",
        choices=("simulate",),
        help="command to run (default: simulate)",
    )
    parser.add_argument(
        "--scenario",
        metavar="FILE",
        help=(
            "path to a JSON scenario file; cannot be combined with --builtin"
        ),
    )
    parser.add_argument(
        "--builtin",
        choices=(*BUILTIN_SCENARIO_NAMES, "all"),
        help=(
            "built-in synthetic scenario to run (default: demo; 'all' runs "
            "the baseline idle/pressure/stutter/pre_stop suite)"
        ),
    )
    parser.add_argument(
        "--json",
        action="store_true",
        dest="json_output",
        help="print a single compact JSON object",
    )
    return parser


def parse_args(argv: list[str] | None = None) -> Options:
    parser = build_parser()
    namespace = parser.parse_args(argv)
    if namespace.scenario and namespace.builtin:
        raise UsageError("--scenario and --builtin cannot be combined")
    builtin = namespace.builtin
    if namespace.scenario is None and builtin is None:
        builtin = "demo"
    return Options(
        command=str(namespace.command),
        scenario_path=namespace.scenario,
        builtin=builtin,
        json_output=bool(namespace.json_output),
    )


def _build_payload(options: Options) -> dict[str, Any]:
    if options.scenario_path is not None:
        return run_scenario(load_scenario_file(options.scenario_path))
    if options.builtin == "all":
        return run_suite()
    assert options.builtin is not None
    return run_builtin(options.builtin)


def format_text(payload: dict[str, Any]) -> str:
    if payload.get("suite"):
        return "\n".join(format_text(item) for item in payload["scenarios"])
    config = payload["config"]
    lines = [
        f"scenario: {payload['scenario']}",
        (
            "config: "
            f"idle_threshold_ms={config['idle_threshold_ms']} "
            f"pressure_free_ratio={config['pressure_free_ratio']:g} "
            f"cooldown_ms={config['cooldown_ms']} "
            f"max_step_bytes={config['max_step_bytes']} "
            f"max_balloon_bytes={config['max_balloon_bytes']}"
        ),
    ]
    for entry in payload["timeline"]:
        lines.append(
            f"{entry['tick']}: t={entry['now_ms']}ms "
            f"{entry['action']} {entry['reason']} bytes={entry['bytes']} "
            f"inflated={entry['inflated_bytes']} "
            f"restricted={str(entry['restricted']).lower()}"
        )
    summary = payload["summary"]
    lines.append(
        "summary: "
        f"ticks={summary['ticks']} "
        f"inflated={summary['total_inflated_bytes']} "
        f"deflated={summary['total_deflated_bytes']} "
        f"pressure={summary['pressure_triggered_count']} "
        f"idle={summary['idle_triggered_count']} "
        f"pre_stop={summary['pre_stop_triggered_count']} "
        f"stutter_latched={str(summary['stutter_latched']).lower()} "
        f"max_step={summary['max_step_bytes']}"
    )
    return "\n".join(lines)


def main(
    argv: list[str] | None = None,
    *,
    stdout: Any = None,
    stderr: Any = None,
) -> int:
    out = sys.stdout if stdout is None else stdout
    err = sys.stderr if stderr is None else stderr
    try:
        options = parse_args(argv)
    except UsageError as exc:
        print(f"balloon_policy: error: {exc}", file=err)
        return EXIT_USAGE
    except SystemExit as exc:  # --help exits through argparse
        code = exc.code
        if code is None:
            return EXIT_OK
        return code if isinstance(code, int) else EXIT_USAGE

    try:
        payload = _build_payload(options)
    except UsageError as exc:
        print(f"balloon_policy: error: {exc}", file=err)
        return EXIT_USAGE
    except PolicyInputError as exc:
        print(f"balloon_policy: simulation error: {exc}", file=err)
        return EXIT_SIM_ERROR

    if options.json_output:
        print(json.dumps(payload, separators=(",", ":")), file=out)
    else:
        print(format_text(payload), file=out)
    return EXIT_OK


if __name__ == "__main__":
    sys.exit(main())
