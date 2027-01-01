#!/usr/bin/env python3
"""Tests for yav/bench/balloon_policy.py.

Run from the repository root:

    python -m unittest discover -s yav/bench -v
"""

from __future__ import annotations

import contextlib
import copy
import io
import json
import math
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import balloon_policy  # noqa: E402
from balloon_policy import (  # noqa: E402
    BalloonConfig,
    BalloonPolicy,
    Decision,
    PolicyInputError,
    TickInput,
    UsageError,
)

SCRIPT_PATH = SCRIPTS / "balloon_policy.py"
MIB = 1024 * 1024


def make_config(**overrides):
    values = {
        "idle_threshold_ms": 15_000,
        "pressure_free_ratio": 0.10,
        "cooldown_ms": 10_000,
        "max_step_bytes": 8 * MIB,
        "balloonable_bytes": 64 * MIB,
        "max_balloon_bytes": 32 * MIB,
        "frame_interval_ms": 16,
        "stutter_min_gap_ms": 100,
        "stutter_window_ms": 10_000,
    }
    values.update(overrides)
    return BalloonConfig(**values)


def make_policy(**overrides):
    return BalloonPolicy(make_config(**overrides))


def timeline_tuples(payload):
    return [
        (
            entry["action"],
            entry["reason"],
            entry["bytes"],
            entry["inflated_bytes"],
            entry["restricted"],
        )
        for entry in payload["timeline"]
    ]


class ConfigValidationTests(unittest.TestCase):
    def test_defaults(self):
        config = BalloonConfig()
        self.assertEqual(config.idle_threshold_ms, 15_000)
        self.assertEqual(config.pressure_free_ratio, 0.10)
        self.assertEqual(config.cooldown_ms, 10_000)
        self.assertEqual(config.max_step_bytes, 64 * MIB)
        self.assertEqual(config.balloonable_bytes, 512 * MIB)
        self.assertEqual(config.max_balloon_bytes, 512 * MIB)
        self.assertEqual(config.frame_interval_ms, 16)
        self.assertEqual(config.stutter_min_gap_ms, 100)
        self.assertEqual(config.stutter_window_ms, 10_000)
        self.assertEqual(config.stutter_threshold_ms, 100)
        self.assertEqual(
            config.to_dict(),
            {
                "idle_threshold_ms": 15_000,
                "pressure_free_ratio": 0.10,
                "cooldown_ms": 10_000,
                "max_step_bytes": 64 * MIB,
                "balloonable_bytes": 512 * MIB,
                "max_balloon_bytes": 512 * MIB,
                "frame_interval_ms": 16,
                "stutter_min_gap_ms": 100,
                "stutter_window_ms": 10_000,
            },
        )
        self.assertIsInstance(config.to_dict()["pressure_free_ratio"], float)

    def test_stutter_threshold_uses_max_of_double_interval_and_min_gap(self):
        self.assertEqual(
            make_config(frame_interval_ms=60, stutter_min_gap_ms=100)
            .stutter_threshold_ms,
            120,
        )
        self.assertEqual(
            make_config(frame_interval_ms=200, stutter_min_gap_ms=100)
            .stutter_threshold_ms,
            400,
        )

    def test_boundary_values_accepted(self):
        config = make_config(
            pressure_free_ratio=0.0,
            cooldown_ms=0,
            max_balloon_bytes=64 * MIB,
            balloonable_bytes=64 * MIB,
            stutter_window_ms=0,
        )
        self.assertEqual(config.pressure_free_ratio, 0.0)
        config = make_config(pressure_free_ratio=1, cooldown_ms=0)
        self.assertEqual(config.pressure_free_ratio, 1)
        self.assertEqual(
            make_config(pressure_free_ratio=1.0).to_dict()[
                "pressure_free_ratio"
            ],
            1.0,
        )

    def test_rejects_invalid_values(self):
        bad = [
            {"idle_threshold_ms": 0},
            {"idle_threshold_ms": -1},
            {"idle_threshold_ms": 1.5},
            {"idle_threshold_ms": True},
            {"pressure_free_ratio": -0.01},
            {"pressure_free_ratio": 1.01},
            {"pressure_free_ratio": math.nan},
            {"pressure_free_ratio": math.inf},
            {"pressure_free_ratio": "0.1"},
            {"pressure_free_ratio": True},
            {"cooldown_ms": -1},
            {"cooldown_ms": 1.5},
            {"cooldown_ms": False},
            {"max_step_bytes": 0},
            {"max_step_bytes": -8},
            {"max_step_bytes": True},
            {"balloonable_bytes": 0},
            {"max_balloon_bytes": 0},
            {"max_balloon_bytes": 65 * MIB, "balloonable_bytes": 64 * MIB},
            {"frame_interval_ms": 0},
            {"frame_interval_ms": 16.0},
            {"stutter_min_gap_ms": 0},
            {"stutter_window_ms": -1},
            {"stutter_window_ms": True},
        ]
        for overrides in bad:
            with (
                self.subTest(overrides=overrides),
                self.assertRaises(ValueError),
            ):
                make_config(**overrides)

    def test_config_from_dict(self):
        self.assertEqual(balloon_policy.config_from_dict(None), BalloonConfig())
        config = balloon_policy.config_from_dict({"max_step_bytes": 4 * MIB})
        self.assertEqual(config.max_step_bytes, 4 * MIB)
        self.assertEqual(config.max_balloon_bytes, 512 * MIB)
        bad = [
            [],
            {"bogus": 1},
            {"max_step_bytes": 0},
            {"max_step_bytes": "8"},
            {"max_balloon_bytes": 1024 * MIB},
        ]
        for raw in bad:
            with self.subTest(raw=raw), self.assertRaises(UsageError):
                balloon_policy.config_from_dict(raw)

    def test_policy_requires_config_instance(self):
        with self.assertRaises(TypeError):
            BalloonPolicy({"max_step_bytes": 1})  # type: ignore[arg-type]


class IdleAndCooldownTests(unittest.TestCase):
    def test_idle_threshold_boundary_with_last_activity(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(TickInput(now_ms=0, active_frame=True)),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=5000, active_frame=True)),
            Decision("hold", 0, "active"),
        )
        # 5000 + 14999 = 19999 -> 1 ms short of the 15 s idle threshold.
        self.assertEqual(
            policy.tick(TickInput(now_ms=19999)),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(policy.inflated_bytes, 0)
        self.assertEqual(
            policy.tick(TickInput(now_ms=20000)),
            Decision("inflate", 8 * MIB, "idle"),
        )
        self.assertEqual(policy.inflated_bytes, 8 * MIB)

    def test_explicit_idle_ms_boundary(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(TickInput(now_ms=0, idle_ms=14999)),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=1, idle_ms=15000)),
            Decision("inflate", 8 * MIB, "idle"),
        )

    def test_active_frame_overrides_explicit_idle_ms(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(TickInput(now_ms=0, active_frame=True, idle_ms=60_000)),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(policy.inflated_bytes, 0)
        self.assertEqual(policy.last_activity_ms, 0)

    def test_first_tick_anchors_idle_clock(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(TickInput(now_ms=1000)), Decision("hold", 0, "active")
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=15999)), Decision("hold", 0, "active")
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=16000)),
            Decision("inflate", 8 * MIB, "idle"),
        )

    def test_explicit_last_activity_ms(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(TickInput(now_ms=100_000, last_activity_ms=90_000)),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=105_000)),
            Decision("inflate", 8 * MIB, "idle"),
        )

    def test_idle_cooldown_and_step_target_saturation(self):
        policy = make_policy(max_balloon_bytes=20 * MIB)
        self.assertEqual(
            policy.tick(TickInput(now_ms=0, active_frame=True)),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=15_000)),
            Decision("inflate", 8 * MIB, "idle"),
        )
        # 1 ms before cooldown expires.
        self.assertEqual(
            policy.tick(TickInput(now_ms=24_999)),
            Decision("hold", 0, "cooldown"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=25_000)),
            Decision("inflate", 8 * MIB, "idle"),
        )
        # Only 4 MiB headroom remains; step shrinks to the target ceiling.
        self.assertEqual(
            policy.tick(TickInput(now_ms=35_000)),
            Decision("inflate", 4 * MIB, "idle"),
        )
        # Headroom is checked before cooldown, so target_reached wins.
        self.assertEqual(
            policy.tick(TickInput(now_ms=35_001)),
            Decision("hold", 0, "target_reached"),
        )
        self.assertEqual(policy.inflated_bytes, 20 * MIB)
        self.assertEqual(policy.max_step_bytes, 8 * MIB)
        summary = policy.summary()
        self.assertEqual(summary["idle_triggered_count"], 3)
        self.assertEqual(summary["total_inflated_bytes"], 20 * MIB)
        self.assertEqual(summary["hold_count"], 3)
        self.assertEqual(summary["inflate_count"], 3)


class PressureTests(unittest.TestCase):
    def test_host_pressure_free_bytes_boundary(self):
        policy = make_policy()
        # 101/1000 = 10.1% free -> above the 10% threshold.
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=0,
                    active_frame=True,
                    host_free_bytes=101,
                    host_total_bytes=1000,
                )
            ),
            Decision("hold", 0, "active"),
        )
        # 100/1000 = exactly 10% free -> at threshold triggers pressure.
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=1000,
                    active_frame=True,
                    host_free_bytes=100,
                    host_total_bytes=1000,
                )
            ),
            Decision("inflate", 8 * MIB, "pressure"),
        )

    def test_host_pressure_explicit_ratio_boundary(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=0, active_frame=True, host_free_ratio=0.1001)
            ),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=1000, active_frame=True, host_free_ratio=0.10)
            ),
            Decision("inflate", 8 * MIB, "pressure"),
        )

    def test_guest_pressure_triggers_pressure(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=0, active_frame=True, guest_pressure=True)
            ),
            Decision("inflate", 8 * MIB, "pressure"),
        )
        summary = policy.summary()
        self.assertEqual(summary["pressure_triggered_count"], 1)
        self.assertEqual(summary["total_inflated_bytes"], 8 * MIB)

    def test_pressure_cooldown_and_target(self):
        policy = make_policy(max_balloon_bytes=16 * MIB)
        low = {"active_frame": True, "host_free_ratio": 0.05}
        self.assertEqual(
            policy.tick(TickInput(now_ms=0, **low)),
            Decision("inflate", 8 * MIB, "pressure"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=5000, **low)),
            Decision("hold", 0, "cooldown"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=10_000, **low)),
            Decision("inflate", 8 * MIB, "pressure"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=20_000, **low)),
            Decision("hold", 0, "target_reached"),
        )
        summary = policy.summary()
        self.assertEqual(summary["pressure_triggered_count"], 2)
        self.assertEqual(summary["total_inflated_bytes"], 16 * MIB)
        self.assertEqual(summary["max_step_bytes"], 8 * MIB)

    def test_idle_takes_precedence_over_pressure_reason(self):
        policy = make_policy()
        policy.tick(TickInput(now_ms=0, active_frame=True))
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=15_000,
                    host_free_ratio=0.01,
                    guest_pressure=True,
                )
            ),
            Decision("inflate", 8 * MIB, "idle"),
        )
        self.assertEqual(policy.summary()["pressure_triggered_count"], 0)
        self.assertEqual(policy.summary()["idle_triggered_count"], 1)

    def test_active_without_pressure_holds(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=0, active_frame=True, host_free_ratio=0.5)
            ),
            Decision("hold", 0, "active"),
        )


class PreStopAndGuestTargetTests(unittest.TestCase):
    def test_pre_stop_bypasses_active_and_cooldown_but_caps_target(self):
        policy = make_policy(max_balloon_bytes=16 * MIB)
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=0, active_frame=True, pre_stop=True)
            ),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )
        # 100 ms later, still active: pre-stop bypasses cooldown.
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=100, active_frame=True, pre_stop=True)
            ),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=200, active_frame=True, pre_stop=True)
            ),
            Decision("hold", 0, "target_reached"),
        )
        summary = policy.summary()
        self.assertEqual(summary["pre_stop_triggered_count"], 2)
        self.assertEqual(summary["final_inflated_bytes"], 16 * MIB)
        self.assertEqual(summary["max_step_bytes"], 8 * MIB)

    def test_pre_stop_clamps_to_remaining_headroom(self):
        policy = make_policy(max_balloon_bytes=10 * MIB)
        self.assertEqual(
            policy.tick(TickInput(now_ms=0, pre_stop=True)),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=1000, pre_stop=True)),
            Decision("inflate", 2 * MIB, "pre_stop"),
        )
        self.assertEqual(policy.inflated_bytes, 10 * MIB)
        self.assertEqual(policy.max_step_bytes, 8 * MIB)
        self.assertEqual(policy.summary()["total_inflated_bytes"], 10 * MIB)

    def test_pre_stop_allowed_after_stutter_latch(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=0, active_frame=True, host_free_ratio=0.05
                )
            ),
            Decision("inflate", 8 * MIB, "pressure"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=1000,
                    active_frame=True,
                    host_free_ratio=0.05,
                    last_frame_gap_ms=101,
                )
            ),
            Decision("deflate", 8 * MIB, "stutter"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=2000,
                    active_frame=True,
                    pre_stop=True,
                    host_free_ratio=0.05,
                )
            ),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )
        self.assertTrue(policy.restricted)
        self.assertEqual(policy.inflated_bytes, 8 * MIB)
        summary = policy.summary()
        self.assertEqual(summary["stutter_release_count"], 1)
        self.assertTrue(summary["stutter_latched"])

    def test_stutter_release_takes_precedence_over_pre_stop(self):
        policy = make_policy()
        policy.tick(TickInput(now_ms=0, pre_stop=True))
        self.assertEqual(policy.inflated_bytes, 8 * MIB)
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=1000, pre_stop=True, last_frame_gap_ms=150)
            ),
            Decision("deflate", 8 * MIB, "stutter"),
        )
        self.assertTrue(policy.restricted)
        self.assertEqual(policy.inflated_bytes, 0)
        self.assertEqual(
            policy.tick(TickInput(now_ms=2000, pre_stop=True)),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )

    def test_guest_target_deflates_excess(self):
        policy = make_policy()
        policy.tick(TickInput(now_ms=0, pre_stop=True))
        policy.tick(TickInput(now_ms=1000, pre_stop=True))
        self.assertEqual(policy.inflated_bytes, 16 * MIB)
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=2000,
                    active_frame=True,
                    target_from_guest=4 * MIB,
                )
            ),
            Decision("deflate", 12 * MIB, "guest_target"),
        )
        self.assertEqual(policy.inflated_bytes, 4 * MIB)
        self.assertEqual(
            policy.tick(TickInput(now_ms=3000, active_frame=True)),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(policy.inflated_bytes, 4 * MIB)
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=4000, target_from_guest=0, active_frame=True)
            ),
            Decision("deflate", 4 * MIB, "guest_target"),
        )
        summary = policy.summary()
        self.assertEqual(summary["guest_target_deflate_count"], 2)
        self.assertEqual(summary["total_deflated_bytes"], 16 * MIB)
        self.assertEqual(summary["final_inflated_bytes"], 0)

    def test_guest_target_bounds_inflate_ceiling(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=0, pre_stop=True, target_from_guest=10 * MIB
                )
            ),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=1000, pre_stop=True, target_from_guest=10 * MIB
                )
            ),
            Decision("inflate", 2 * MIB, "pre_stop"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=2000, pre_stop=True, target_from_guest=10 * MIB
                )
            ),
            Decision("hold", 0, "target_reached"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=3000, pre_stop=True, target_from_guest=16 * MIB
                )
            ),
            Decision("inflate", 6 * MIB, "pre_stop"),
        )
        self.assertEqual(policy.inflated_bytes, 16 * MIB)

    def test_guest_target_cannot_exceed_max_balloon_bytes(self):
        policy = make_policy(max_balloon_bytes=16 * MIB)
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=0, pre_stop=True, target_from_guest=100 * MIB
                )
            ),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=1000, pre_stop=True, target_from_guest=100 * MIB
                )
            ),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=2000, pre_stop=True, target_from_guest=100 * MIB
                )
            ),
            Decision("hold", 0, "target_reached"),
        )
        self.assertEqual(policy.inflated_bytes, 16 * MIB)

    def test_guest_target_deflate_precedes_pre_stop_inflate(self):
        policy = make_policy()
        policy.tick(TickInput(now_ms=0, pre_stop=True))
        policy.tick(TickInput(now_ms=1000, pre_stop=True))
        self.assertEqual(policy.inflated_bytes, 16 * MIB)
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=2000, pre_stop=True, target_from_guest=0
                )
            ),
            Decision("deflate", 16 * MIB, "guest_target"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=3000, pre_stop=True, target_from_guest=0
                )
            ),
            Decision("hold", 0, "target_reached"),
        )


class StutterKillSwitchTests(unittest.TestCase):
    def test_gap_at_threshold_does_not_latch_and_above_releases(self):
        policy = make_policy()
        low = {"active_frame": True, "host_free_ratio": 0.05}
        self.assertEqual(
            policy.tick(TickInput(now_ms=0, **low)),
            Decision("inflate", 8 * MIB, "pressure"),
        )
        # Gap equal to the 100 ms threshold is not a stutter.
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=1000, last_frame_gap_ms=100, **low)
            ),
            Decision("hold", 0, "cooldown"),
        )
        self.assertFalse(policy.restricted)
        self.assertEqual(policy.inflated_bytes, 8 * MIB)
        # 101 ms exceeds the threshold -> latch and release held pages.
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=2000, last_frame_gap_ms=101, **low)
            ),
            Decision("deflate", 8 * MIB, "stutter"),
        )
        self.assertTrue(policy.restricted)
        self.assertEqual(policy.inflated_bytes, 0)
        summary = policy.summary()
        self.assertEqual(summary["stutter_release_count"], 1)
        self.assertEqual(summary["total_deflated_bytes"], 8 * MIB)
        self.assertTrue(summary["stutter_latched"])

    def test_custom_frame_interval_threshold(self):
        policy = make_policy(frame_interval_ms=60)
        low = {"active_frame": True, "host_free_ratio": 0.05}
        policy.tick(TickInput(now_ms=0, **low))
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=100, last_frame_gap_ms=120, **low)
            ),
            Decision("hold", 0, "cooldown"),
        )
        self.assertFalse(policy.restricted)
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=200, last_frame_gap_ms=121, **low)
            ),
            Decision("deflate", 8 * MIB, "stutter"),
        )
        self.assertTrue(policy.restricted)

    def test_restricted_blocks_active_pressure_but_allows_idle_and_pre_stop(self):
        policy = make_policy()
        low = {"active_frame": True, "host_free_ratio": 0.05}
        policy.tick(TickInput(now_ms=0, **low))  # pressure 8 MiB
        policy.tick(
            TickInput(now_ms=1000, last_frame_gap_ms=101, **low)
        )  # latch+release
        self.assertEqual(
            policy.tick(TickInput(now_ms=2000, **low)),
            Decision("hold", 0, "stutter_restrict"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=15_000, **low)),
            Decision("hold", 0, "stutter_restrict"),
        )
        # Idle 15 s after t=15000: idle reclaim stays allowed under restriction.
        self.assertEqual(
            policy.tick(TickInput(now_ms=30_000)),
            Decision("inflate", 8 * MIB, "idle"),
        )
        self.assertTrue(policy.restricted)
        self.assertEqual(policy.inflated_bytes, 8 * MIB)
        # Active pressure remains blocked even though cooldown has elapsed.
        self.assertEqual(
            policy.tick(TickInput(now_ms=31_000, **low)),
            Decision("hold", 0, "stutter_restrict"),
        )
        self.assertEqual(policy.inflated_bytes, 8 * MIB)
        # Pre-stop is allowed under restriction and bypasses cooldown.
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=32_000,
                    active_frame=True,
                    pre_stop=True,
                    host_free_ratio=0.05,
                )
            ),
            Decision("inflate", 8 * MIB, "pre_stop"),
        )
        summary = policy.summary()
        self.assertEqual(summary["pressure_triggered_count"], 1)
        self.assertEqual(summary["idle_triggered_count"], 1)
        self.assertEqual(summary["pre_stop_triggered_count"], 1)
        self.assertEqual(summary["stutter_blocked_count"], 3)
        self.assertEqual(summary["stutter_release_count"], 1)
        self.assertTrue(summary["stutter_latched"])

    def test_latch_persists_until_explicit_clear(self):
        policy = make_policy()
        low = {"active_frame": True, "host_free_ratio": 0.05}
        policy.tick(TickInput(now_ms=0, **low))
        policy.tick(TickInput(now_ms=1000, last_frame_gap_ms=101, **low))
        self.assertTrue(policy.restricted)
        # Far beyond the stutter window, the latch still blocks pressure.
        self.assertEqual(
            policy.tick(TickInput(now_ms=1_000_000, **low)),
            Decision("hold", 0, "stutter_restrict"),
        )
        self.assertTrue(policy.restricted)
        policy.clear_stutter()
        self.assertFalse(policy.restricted)
        self.assertEqual(
            policy.tick(TickInput(now_ms=1_000_001, **low)),
            Decision("inflate", 8 * MIB, "pressure"),
        )

    def test_reset_clears_session_state_and_counters(self):
        policy = make_policy()
        low = {"active_frame": True, "host_free_ratio": 0.05}
        policy.tick(TickInput(now_ms=0, **low))
        policy.tick(TickInput(now_ms=1000, last_frame_gap_ms=101, **low))
        policy.tick(TickInput(now_ms=30_000))
        self.assertTrue(policy.restricted)
        self.assertEqual(policy.inflated_bytes, 8 * MIB)
        self.assertGreater(policy.summary()["total_inflated_bytes"], 0)
        policy.reset()
        self.assertEqual(policy.inflated_bytes, 0)
        self.assertFalse(policy.restricted)
        self.assertIsNone(policy.last_reclaim_ms)
        self.assertIsNone(policy.last_activity_ms)
        self.assertIsNone(policy.last_tick_ms)
        summary = policy.summary()
        self.assertEqual(summary["ticks"], 0)
        self.assertEqual(summary["total_inflated_bytes"], 0)
        self.assertEqual(summary["total_deflated_bytes"], 0)
        self.assertEqual(summary["stutter_blocked_count"], 0)
        self.assertFalse(summary["stutter_latched"])
        self.assertEqual(summary["max_step_bytes"], 0)
        # A new session may start earlier than the old one's last tick.
        self.assertEqual(
            policy.tick(TickInput(now_ms=0, **low)),
            Decision("inflate", 8 * MIB, "pressure"),
        )

    def test_gap_without_reclaim_or_held_pages_does_not_latch(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=0, active_frame=True, last_frame_gap_ms=500)
            ),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=1000, active_frame=True, last_frame_gap_ms=500)
            ),
            Decision("hold", 0, "active"),
        )
        self.assertFalse(policy.restricted)

    def test_gap_within_window_after_reclaim_latches_even_when_deflated(self):
        policy = make_policy()
        policy.tick(TickInput(now_ms=0, pre_stop=True))
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=1000,
                    active_frame=True,
                    target_from_guest=0,
                )
            ),
            Decision("deflate", 8 * MIB, "guest_target"),
        )
        self.assertEqual(policy.inflated_bytes, 0)
        # 5 s after the last reclaim, inside the 10 s stutter window.
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=5000, active_frame=True, last_frame_gap_ms=101)
            ),
            Decision("hold", 0, "active"),
        )
        self.assertTrue(policy.restricted)
        self.assertEqual(policy.summary()["stutter_release_count"], 0)
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=6000, active_frame=True, host_free_ratio=0.05
                )
            ),
            Decision("hold", 0, "stutter_restrict"),
        )

    def test_gap_after_window_with_no_held_pages_does_not_latch(self):
        policy = make_policy()
        policy.tick(TickInput(now_ms=0, pre_stop=True))
        policy.tick(
            TickInput(now_ms=1000, active_frame=True, target_from_guest=0)
        )
        # 20 s after the last reclaim, outside the 10 s stutter window.
        self.assertEqual(
            policy.tick(
                TickInput(now_ms=20_000, active_frame=True, last_frame_gap_ms=101)
            ),
            Decision("hold", 0, "active"),
        )
        self.assertFalse(policy.restricted)

    def test_gap_while_restricted_and_holding_releases_again(self):
        policy = make_policy()
        low = {"active_frame": True, "host_free_ratio": 0.05}
        policy.tick(TickInput(now_ms=0, **low))
        policy.tick(TickInput(now_ms=1000, last_frame_gap_ms=101, **low))
        self.assertTrue(policy.restricted)
        policy.tick(TickInput(now_ms=30_000))  # idle 8 MiB while restricted
        self.assertEqual(policy.inflated_bytes, 8 * MIB)
        self.assertEqual(
            policy.tick(
                TickInput(
                    now_ms=31_000,
                    active_frame=True,
                    last_frame_gap_ms=101,
                    host_free_ratio=0.05,
                )
            ),
            Decision("deflate", 8 * MIB, "stutter"),
        )
        self.assertEqual(policy.inflated_bytes, 0)
        self.assertTrue(policy.restricted)
        self.assertEqual(policy.summary()["stutter_release_count"], 2)

    def test_restricted_idle_reclaim_still_respects_cooldown(self):
        policy = make_policy()
        low = {"active_frame": True, "host_free_ratio": 0.05}
        policy.tick(TickInput(now_ms=0, **low))
        policy.tick(TickInput(now_ms=1000, last_frame_gap_ms=101, **low))
        self.assertEqual(
            policy.tick(TickInput(now_ms=30_000)),
            Decision("inflate", 8 * MIB, "idle"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=35_000)),
            Decision("hold", 0, "cooldown"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=40_000)),
            Decision("inflate", 8 * MIB, "idle"),
        )
        self.assertTrue(policy.restricted)
        self.assertEqual(policy.inflated_bytes, 16 * MIB)


class InputValidationTests(unittest.TestCase):
    def test_decreasing_now_ms_rejected_and_equal_allowed(self):
        policy = make_policy()
        self.assertEqual(
            policy.tick(TickInput(now_ms=100, active_frame=True)),
            Decision("hold", 0, "active"),
        )
        self.assertEqual(
            policy.tick(TickInput(now_ms=100, active_frame=True)),
            Decision("hold", 0, "active"),
        )
        with self.assertRaises(PolicyInputError):
            policy.tick(TickInput(now_ms=99, active_frame=True))

    def test_invalid_tick_values_rejected(self):
        bad = [
            TickInput(now_ms=-1),
            TickInput(now_ms=True),  # type: ignore[arg-type]
            TickInput(now_ms=0, idle_ms=-1),
            TickInput(now_ms=50, last_activity_ms=100),
            TickInput(now_ms=0, host_free_bytes=10),
            TickInput(now_ms=0, host_total_bytes=10),
            TickInput(now_ms=0, host_free_bytes=0, host_total_bytes=0),
            TickInput(now_ms=0, host_free_bytes=11, host_total_bytes=10),
            TickInput(now_ms=0, host_free_ratio=-0.1),
            TickInput(now_ms=0, host_free_ratio=1.1),
            TickInput(now_ms=0, host_free_ratio=math.nan),
            TickInput(now_ms=0, host_free_ratio=math.inf),
            TickInput(now_ms=0, host_free_ratio=True),  # type: ignore[arg-type]
            TickInput(now_ms=0, last_frame_gap_ms=-1),
            TickInput(now_ms=0, target_from_guest=-1),
            TickInput(now_ms=0, active_frame=1),  # type: ignore[arg-type]
            TickInput(now_ms=0, guest_pressure="yes"),  # type: ignore[arg-type]
            TickInput(now_ms=0, pre_stop=1),  # type: ignore[arg-type]
            TickInput(now_ms=0, host_free_bytes="10"),  # type: ignore[arg-type]
        ]
        for inp in bad:
            with self.subTest(inp=inp), self.assertRaises(PolicyInputError):
                make_policy().tick(inp)

    def test_tick_requires_tick_input_instance(self):
        with self.assertRaises(PolicyInputError):
            make_policy().tick({"now_ms": 0})  # type: ignore[arg-type]


class ScenarioSimulationTests(unittest.TestCase):
    def test_builtin_idle_exact_timeline_and_summary(self):
        payload = balloon_policy.run_builtin("idle")
        self.assertEqual(payload["schema"], "yav.bench.balloon_policy.v1")
        self.assertEqual(payload["scenario"], "idle")
        expected = [
            ("hold", "active", 0, 0, False),
            ("hold", "active", 0, 0, False),
            ("hold", "active", 0, 0, False),
            ("inflate", "idle", 8 * MIB, 8 * MIB, False),
            ("hold", "cooldown", 0, 8 * MIB, False),
            ("inflate", "idle", 8 * MIB, 16 * MIB, False),
            ("inflate", "idle", 8 * MIB, 24 * MIB, False),
            ("inflate", "idle", 8 * MIB, 32 * MIB, False),
            ("hold", "target_reached", 0, 32 * MIB, False),
        ]
        self.assertEqual(timeline_tuples(payload), expected)
        self.assertEqual(
            payload["summary"],
            {
                "ticks": 9,
                "inflate_count": 4,
                "deflate_count": 0,
                "hold_count": 5,
                "total_inflated_bytes": 32 * MIB,
                "total_deflated_bytes": 0,
                "final_inflated_bytes": 32 * MIB,
                "pressure_triggered_count": 0,
                "idle_triggered_count": 4,
                "pre_stop_triggered_count": 0,
                "stutter_release_count": 0,
                "guest_target_deflate_count": 0,
                "stutter_blocked_count": 0,
                "stutter_latched": False,
                "max_step_bytes": 8 * MIB,
            },
        )

    def test_builtin_pressure_exact_timeline_and_summary(self):
        payload = balloon_policy.run_builtin("pressure")
        expected = [
            ("hold", "active", 0, 0, False),
            ("inflate", "pressure", 8 * MIB, 8 * MIB, False),
            ("hold", "cooldown", 0, 8 * MIB, False),
            ("inflate", "pressure", 8 * MIB, 16 * MIB, False),
            ("inflate", "pressure", 8 * MIB, 24 * MIB, False),
            ("hold", "target_reached", 0, 24 * MIB, False),
        ]
        self.assertEqual(timeline_tuples(payload), expected)
        self.assertEqual(
            payload["summary"],
            {
                "ticks": 6,
                "inflate_count": 3,
                "deflate_count": 0,
                "hold_count": 3,
                "total_inflated_bytes": 24 * MIB,
                "total_deflated_bytes": 0,
                "final_inflated_bytes": 24 * MIB,
                "pressure_triggered_count": 3,
                "idle_triggered_count": 0,
                "pre_stop_triggered_count": 0,
                "stutter_release_count": 0,
                "guest_target_deflate_count": 0,
                "stutter_blocked_count": 0,
                "stutter_latched": False,
                "max_step_bytes": 8 * MIB,
            },
        )

    def test_builtin_stutter_exact_timeline_and_summary(self):
        payload = balloon_policy.run_builtin("stutter")
        expected = [
            ("inflate", "pressure", 8 * MIB, 8 * MIB, False),
            ("deflate", "stutter", 8 * MIB, 0, True),
            ("hold", "stutter_restrict", 0, 0, True),
            ("hold", "stutter_restrict", 0, 0, True),
            ("hold", "stutter_restrict", 0, 0, True),
            ("inflate", "idle", 8 * MIB, 8 * MIB, True),
            ("inflate", "idle", 8 * MIB, 16 * MIB, True),
            ("inflate", "pre_stop", 8 * MIB, 24 * MIB, True),
        ]
        self.assertEqual(timeline_tuples(payload), expected)
        self.assertEqual(
            payload["summary"],
            {
                "ticks": 8,
                "inflate_count": 4,
                "deflate_count": 1,
                "hold_count": 3,
                "total_inflated_bytes": 32 * MIB,
                "total_deflated_bytes": 8 * MIB,
                "final_inflated_bytes": 24 * MIB,
                "pressure_triggered_count": 1,
                "idle_triggered_count": 2,
                "pre_stop_triggered_count": 1,
                "stutter_release_count": 1,
                "guest_target_deflate_count": 0,
                "stutter_blocked_count": 3,
                "stutter_latched": True,
                "max_step_bytes": 8 * MIB,
            },
        )

    def test_builtin_pre_stop_exact_timeline_and_summary(self):
        payload = balloon_policy.run_builtin("pre_stop")
        expected = [
            ("hold", "active", 0, 0, False),
            ("inflate", "pre_stop", 8 * MIB, 8 * MIB, False),
            ("inflate", "pre_stop", 8 * MIB, 16 * MIB, False),
            ("hold", "target_reached", 0, 16 * MIB, False),
        ]
        self.assertEqual(timeline_tuples(payload), expected)
        self.assertEqual(
            payload["summary"],
            {
                "ticks": 4,
                "inflate_count": 2,
                "deflate_count": 0,
                "hold_count": 2,
                "total_inflated_bytes": 16 * MIB,
                "total_deflated_bytes": 0,
                "final_inflated_bytes": 16 * MIB,
                "pressure_triggered_count": 0,
                "idle_triggered_count": 0,
                "pre_stop_triggered_count": 2,
                "stutter_release_count": 0,
                "guest_target_deflate_count": 0,
                "stutter_blocked_count": 0,
                "stutter_latched": False,
                "max_step_bytes": 8 * MIB,
            },
        )

    def test_builtin_demo_exact_timeline_and_summary(self):
        payload = balloon_policy.run_builtin("demo")
        expected = [
            ("hold", "active", 0, 0, False),
            ("inflate", "pressure", 8 * MIB, 8 * MIB, False),
            ("deflate", "stutter", 8 * MIB, 0, True),
            ("hold", "stutter_restrict", 0, 0, True),
            ("inflate", "idle", 8 * MIB, 8 * MIB, True),
            ("inflate", "idle", 8 * MIB, 16 * MIB, True),
            ("inflate", "pre_stop", 8 * MIB, 24 * MIB, True),
            ("hold", "target_reached", 0, 24 * MIB, True),
        ]
        self.assertEqual(timeline_tuples(payload), expected)
        summary = payload["summary"]
        self.assertEqual(summary["ticks"], 8)
        self.assertEqual(summary["total_inflated_bytes"], 32 * MIB)
        self.assertEqual(summary["total_deflated_bytes"], 8 * MIB)
        self.assertEqual(summary["final_inflated_bytes"], 24 * MIB)
        self.assertEqual(summary["pressure_triggered_count"], 1)
        self.assertEqual(summary["idle_triggered_count"], 2)
        self.assertEqual(summary["pre_stop_triggered_count"], 1)
        self.assertEqual(summary["stutter_release_count"], 1)
        self.assertEqual(summary["stutter_blocked_count"], 1)
        self.assertTrue(summary["stutter_latched"])
        self.assertEqual(summary["max_step_bytes"], 8 * MIB)

    def test_builtin_scenarios_are_deterministic_and_fresh(self):
        scenarios = balloon_policy.builtin_scenarios()
        self.assertEqual(
            tuple(scenarios),
            ("demo", "idle", "pressure", "stutter", "pre_stop"),
        )
        first = balloon_policy.run_builtin("stutter")
        second = balloon_policy.run_builtin("stutter")
        self.assertEqual(first, second)
        scenarios["stutter"]["ticks"].clear()
        self.assertEqual(
            len(balloon_policy.get_builtin_scenario("stutter")["ticks"]), 8
        )
        with self.assertRaises(UsageError):
            balloon_policy.get_builtin_scenario("nope")
        with self.assertRaises(UsageError):
            balloon_policy.run_builtin("nope")

    def test_run_suite_baseline(self):
        suite = balloon_policy.run_suite()
        self.assertEqual(
            suite["schema"], "yav.bench.balloon_policy.v1"
        )
        self.assertTrue(suite["suite"])
        names = [item["scenario"] for item in suite["scenarios"]]
        self.assertEqual(names, ["idle", "pressure", "stutter", "pre_stop"])
        for item in suite["scenarios"]:
            self.assertEqual(item, balloon_policy.run_builtin(item["scenario"]))
        subset = balloon_policy.run_suite(["idle"])
        self.assertEqual(
            [item["scenario"] for item in subset["scenarios"]], ["idle"]
        )

    def test_builtin_invariants(self):
        for name in balloon_policy.BUILTIN_SCENARIO_NAMES:
            payload = balloon_policy.run_builtin(name)
            config = payload["config"]
            previous = 0
            max_inflate = 0
            seen_restricted = False
            inflated_sum = 0
            deflated_sum = 0
            for entry in payload["timeline"]:
                with self.subTest(scenario=name, tick=entry["tick"]):
                    self.assertEqual(
                        entry["bytes"] > 0,
                        entry["action"] != "hold",
                    )
                    if entry["action"] == "inflate":
                        self.assertLessEqual(
                            entry["bytes"], config["max_step_bytes"]
                        )
                        self.assertEqual(
                            entry["inflated_bytes"], previous + entry["bytes"]
                        )
                        max_inflate = max(max_inflate, entry["bytes"])
                        inflated_sum += entry["bytes"]
                    elif entry["action"] == "deflate":
                        self.assertLessEqual(entry["bytes"], previous)
                        self.assertEqual(
                            entry["inflated_bytes"], previous - entry["bytes"]
                        )
                        deflated_sum += entry["bytes"]
                    else:
                        self.assertEqual(entry["bytes"], 0)
                        self.assertEqual(entry["inflated_bytes"], previous)
                    self.assertLessEqual(
                        entry["inflated_bytes"], config["max_balloon_bytes"]
                    )
                    if seen_restricted:
                        self.assertTrue(entry["restricted"])
                    seen_restricted = seen_restricted or entry["restricted"]
                    previous = entry["inflated_bytes"]
            summary = payload["summary"]
            self.assertEqual(summary["ticks"], len(payload["timeline"]))
            self.assertEqual(summary["total_inflated_bytes"], inflated_sum)
            self.assertEqual(summary["total_deflated_bytes"], deflated_sum)
            self.assertEqual(summary["final_inflated_bytes"], previous)
            self.assertEqual(summary["max_step_bytes"], max_inflate)
            self.assertEqual(summary["stutter_latched"], seen_restricted)
            self.assertEqual(
                summary["ticks"],
                summary["inflate_count"]
                + summary["deflate_count"]
                + summary["hold_count"],
            )

    def test_run_scenario_custom_without_mutation(self):
        raw = {
            "name": "custom",
            "description": "two ticks",
            "config": {
                "max_step_bytes": 4 * MIB,
                "max_balloon_bytes": 8 * MIB,
                "balloonable_bytes": 8 * MIB,
            },
            "ticks": [
                {"now_ms": 0, "active_frame": True, "pre_stop": True},
                {"now_ms": 100, "pre_stop": True, "target_from_guest": None},
                {"now_ms": 200, "pre_stop": True},
            ],
        }
        before = copy.deepcopy(raw)
        payload = balloon_policy.run_scenario(raw)
        self.assertEqual(raw, before)
        self.assertEqual(
            set(payload),
            {"schema", "scenario", "config", "timeline", "summary"},
        )
        self.assertEqual(
            payload["schema"], "yav.bench.balloon_policy.v1"
        )
        self.assertEqual(payload["scenario"], "custom")
        self.assertEqual(
            payload["config"],
            {
                "idle_threshold_ms": 15_000,
                "pressure_free_ratio": 0.10,
                "cooldown_ms": 10_000,
                "max_step_bytes": 4 * MIB,
                "balloonable_bytes": 8 * MIB,
                "max_balloon_bytes": 8 * MIB,
                "frame_interval_ms": 16,
                "stutter_min_gap_ms": 100,
                "stutter_window_ms": 10_000,
            },
        )
        self.assertEqual(
            timeline_tuples(payload),
            [
                ("inflate", "pre_stop", 4 * MIB, 4 * MIB, False),
                ("inflate", "pre_stop", 4 * MIB, 8 * MIB, False),
                ("hold", "target_reached", 0, 8 * MIB, False),
            ],
        )
        self.assertEqual(
            set(payload["timeline"][0]),
            {
                "tick",
                "now_ms",
                "action",
                "bytes",
                "reason",
                "inflated_bytes",
                "restricted",
            },
        )
        self.assertEqual(
            [entry["tick"] for entry in payload["timeline"]], [0, 1, 2]
        )
        self.assertEqual(
            payload["summary"]["pre_stop_triggered_count"], 2
        )

    def test_run_scenario_default_name_and_empty_ticks(self):
        payload = balloon_policy.run_scenario({"ticks": []})
        self.assertEqual(payload["scenario"], "scenario")
        self.assertEqual(payload["timeline"], [])
        summary = payload["summary"]
        self.assertEqual(summary["ticks"], 0)
        self.assertEqual(summary["total_inflated_bytes"], 0)
        self.assertEqual(summary["total_deflated_bytes"], 0)
        self.assertEqual(summary["final_inflated_bytes"], 0)
        self.assertEqual(summary["max_step_bytes"], 0)
        self.assertFalse(summary["stutter_latched"])
        payload = balloon_policy.run_scenario(
            {"ticks": []}, default_name="fallback"
        )
        self.assertEqual(payload["scenario"], "fallback")

    def test_run_scenario_accepts_explicit_null_optionals(self):
        payload = balloon_policy.run_scenario(
            {
                "ticks": [
                    {
                        "now_ms": 0,
                        "active_frame": False,
                        "idle_ms": None,
                        "last_activity_ms": None,
                        "host_free_bytes": None,
                        "host_total_bytes": None,
                        "host_free_ratio": None,
                        "guest_pressure": False,
                        "pre_stop": False,
                        "last_frame_gap_ms": None,
                        "target_from_guest": None,
                    }
                ]
            }
        )
        self.assertEqual(
            timeline_tuples(payload),
            [("hold", "active", 0, 0, False)],
        )

    def test_scenario_schema_errors_raise_usage_error(self):
        bad = [
            [],
            "scenario",
            {"unknown": 1},
            {"name": ""},
            {"name": 5},
            {"name": "x" * 201},
            {"description": 5},
            {"config": []},
            {"config": {"bogus": 1}},
            {"config": {"max_step_bytes": 0}},
            {"ticks": {}},
            {"ticks": None},
            {"ticks": "x"},
            {"ticks": ["x"]},
            {"ticks": [{}]},
            {"ticks": [{"now_ms": 0, "bogus": 1}]},
            {"ticks": [{"now_ms": "0"}]},
            {"ticks": [{"now_ms": True}]},
            {"ticks": [{"now_ms": None}]},
            {"ticks": [{"now_ms": 0, "active_frame": 1}]},
            {"ticks": [{"now_ms": 0, "guest_pressure": "yes"}]},
            {"ticks": [{"now_ms": 0, "pre_stop": None}]},
            {"ticks": [{"now_ms": 0, "idle_ms": "x"}]},
            {"ticks": [{"now_ms": 0, "last_activity_ms": 1.5}]},
            {"ticks": [{"now_ms": 0, "target_from_guest": False}]},
            {"ticks": [{"now_ms": 0, "host_free_ratio": "0.1"}]},
            {"ticks": [{"now_ms": 0, "host_free_ratio": True}]},
            {"ticks": [{"now_ms": 0}] * (balloon_policy.MAX_TICKS + 1)},
        ]
        for raw in bad:
            with self.subTest(raw=str(raw)[:80]), self.assertRaises(UsageError):
                balloon_policy.run_scenario(raw)

    def test_scenario_policy_input_errors_propagate(self):
        raw = {
            "ticks": [
                {"now_ms": 100, "active_frame": True},
                {"now_ms": 50, "active_frame": True},
            ]
        }
        with self.assertRaises(PolicyInputError):
            balloon_policy.run_scenario(raw)
        with self.assertRaises(PolicyInputError):
            balloon_policy.run_scenario(
                {"ticks": [{"now_ms": 0, "last_frame_gap_ms": -1}]}
            )
        with self.assertRaises(PolicyInputError):
            balloon_policy.run_scenario(
                {"ticks": [{"now_ms": 0, "host_free_ratio": 1.5}]}
            )


class CliTests(unittest.TestCase):
    def test_parse_defaults(self):
        options = balloon_policy.parse_args([])
        self.assertEqual(options.command, "simulate")
        self.assertIsNone(options.scenario_path)
        self.assertEqual(options.builtin, "demo")
        self.assertFalse(options.json_output)
        options = balloon_policy.parse_args(["--json"])
        self.assertEqual(options.builtin, "demo")
        self.assertTrue(options.json_output)
        options = balloon_policy.parse_args(["simulate", "--builtin", "all"])
        self.assertEqual(options.command, "simulate")
        self.assertEqual(options.builtin, "all")
        options = balloon_policy.parse_args(["--scenario", "scenario.json"])
        self.assertIsNone(options.builtin)
        self.assertEqual(options.scenario_path, "scenario.json")

    def test_parse_errors(self):
        bad = [
            ["--scenario", "x.json", "--builtin", "idle"],
            ["bench"],
            ["--nope"],
            ["--builtin", "bogus"],
        ]
        for argv in bad:
            with self.subTest(argv=argv), self.assertRaises(UsageError):
                balloon_policy.parse_args(argv)

    def test_parse_help_exits_zero(self):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer), self.assertRaises(
            SystemExit
        ) as caught:
            balloon_policy.parse_args(["--help"])
        self.assertEqual(caught.exception.code, 0)
        text = buffer.getvalue()
        self.assertIn("--scenario", text)
        self.assertIn("--builtin", text)
        self.assertIn("--json", text)

    def test_main_json_default_demo_single_line(self):
        out = io.StringIO()
        err = io.StringIO()
        code = balloon_policy.main(["--json"], stdout=out, stderr=err)
        self.assertEqual(code, 0)
        self.assertEqual(err.getvalue(), "")
        text = out.getvalue().strip()
        self.assertEqual(len(text.splitlines()), 1)
        self.assertLess(len(text), 16384)
        payload = json.loads(text)
        self.assertEqual(
            payload, balloon_policy.run_builtin("demo")
        )
        self.assertEqual(payload["schema"], "yav.bench.balloon_policy.v1")

    def test_main_builtin_idle_json(self):
        out = io.StringIO()
        err = io.StringIO()
        code = balloon_policy.main(
            ["--builtin", "idle", "--json"], stdout=out, stderr=err
        )
        self.assertEqual(code, 0)
        self.assertEqual(err.getvalue(), "")
        text = out.getvalue().strip()
        self.assertEqual(len(text.splitlines()), 1)
        payload = json.loads(text)
        self.assertEqual(payload, balloon_policy.run_builtin("idle"))
        self.assertEqual(payload["summary"]["idle_triggered_count"], 4)

    def test_main_builtin_all_json(self):
        out = io.StringIO()
        err = io.StringIO()
        code = balloon_policy.main(
            ["--builtin", "all", "--json"], stdout=out, stderr=err
        )
        self.assertEqual(code, 0)
        self.assertEqual(err.getvalue(), "")
        payload = json.loads(out.getvalue())
        self.assertTrue(payload["suite"])
        self.assertEqual(
            [item["scenario"] for item in payload["scenarios"]],
            ["idle", "pressure", "stutter", "pre_stop"],
        )

    def test_main_text_output(self):
        out = io.StringIO()
        err = io.StringIO()
        code = balloon_policy.main(
            ["--builtin", "idle"], stdout=out, stderr=err
        )
        self.assertEqual(code, 0)
        self.assertEqual(err.getvalue(), "")
        text = out.getvalue()
        self.assertIn("scenario: idle", text)
        self.assertIn("inflate idle bytes=8388608", text)
        self.assertIn("summary:", text)
        self.assertIn("stutter_latched=false", text)
        self.assertIn("max_step=8388608", text)
        out = io.StringIO()
        code = balloon_policy.main(
            ["--builtin", "all"], stdout=out, stderr=io.StringIO()
        )
        self.assertEqual(code, 0)
        self.assertIn("scenario: idle", out.getvalue())
        self.assertIn("scenario: pre_stop", out.getvalue())

    def test_main_scenario_file(self):
        scenario = {
            "name": "file-run",
            "config": {"max_step_bytes": 2 * MIB, "max_balloon_bytes": 4 * MIB,
                       "balloonable_bytes": 4 * MIB},
            "ticks": [
                {"now_ms": 0, "active_frame": True, "host_free_ratio": 0.05},
                {"now_ms": 1000, "active_frame": True, "host_free_ratio": 0.05},
            ],
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "scenario.json"
            path.write_text(json.dumps(scenario), encoding="utf-8")
            out = io.StringIO()
            err = io.StringIO()
            code = balloon_policy.main(
                ["--scenario", str(path), "--json"], stdout=out, stderr=err
            )
        self.assertEqual(code, 0)
        self.assertEqual(err.getvalue(), "")
        payload = json.loads(out.getvalue())
        self.assertEqual(payload["scenario"], "file-run")
        self.assertEqual(
            timeline_tuples(payload),
            [
                ("inflate", "pressure", 2 * MIB, 2 * MIB, False),
                ("hold", "cooldown", 0, 2 * MIB, False),
            ],
        )

    def test_main_scenario_file_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            missing = tmp_path / "missing.json"
            out = io.StringIO()
            err = io.StringIO()
            code = balloon_policy.main(
                ["--scenario", str(missing), "--json"],
                stdout=out,
                stderr=err,
            )
            self.assertEqual(code, 2)
            self.assertEqual(out.getvalue(), "")
            self.assertIn("balloon_policy: error:", err.getvalue())
            self.assertIn("cannot read scenario file", err.getvalue())

            malformed = tmp_path / "malformed.json"
            malformed.write_text("{not json", encoding="utf-8")
            out = io.StringIO()
            err = io.StringIO()
            code = balloon_policy.main(
                ["--scenario", str(malformed), "--json"],
                stdout=out,
                stderr=err,
            )
            self.assertEqual(code, 2)
            self.assertIn("invalid scenario JSON", err.getvalue())

            invalid_schema = tmp_path / "schema.json"
            invalid_schema.write_text(
                json.dumps({"config": {"bogus": 1}, "ticks": []}),
                encoding="utf-8",
            )
            err = io.StringIO()
            code = balloon_policy.main(
                ["--scenario", str(invalid_schema), "--json"],
                stdout=io.StringIO(),
                stderr=err,
            )
            self.assertEqual(code, 2)
            self.assertIn("unknown config field", err.getvalue())

            invalid_policy = tmp_path / "policy.json"
            invalid_policy.write_text(
                json.dumps(
                    {
                        "ticks": [
                            {"now_ms": 100},
                            {"now_ms": 50},
                        ]
                    }
                ),
                encoding="utf-8",
            )
            out = io.StringIO()
            err = io.StringIO()
            code = balloon_policy.main(
                ["--scenario", str(invalid_policy), "--json"],
                stdout=out,
                stderr=err,
            )
            self.assertEqual(code, 1)
            self.assertEqual(out.getvalue(), "")
            self.assertIn("balloon_policy: simulation error:", err.getvalue())
            self.assertIn("earlier than previous tick", err.getvalue())

    def test_main_conflict_exit_two(self):
        out = io.StringIO()
        err = io.StringIO()
        code = balloon_policy.main(
            ["--scenario", "x.json", "--builtin", "idle"],
            stdout=out,
            stderr=err,
        )
        self.assertEqual(code, 2)
        self.assertEqual(out.getvalue(), "")
        self.assertIn("--scenario and --builtin cannot be combined", err.getvalue())

    def test_main_help_returns_zero(self):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = balloon_policy.main(["--help"])
        self.assertEqual(code, 0)
        self.assertIn("usage: balloon_policy.py", buffer.getvalue())

    def test_cli_subprocess_help(self):
        result = subprocess.run(
            [sys.executable, str(SCRIPT_PATH), "--help"],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("usage: balloon_policy.py", result.stdout)
        self.assertIn("--scenario", result.stdout)
        self.assertIn("--builtin", result.stdout)

    def test_cli_subprocess_json_and_error_exit_codes(self):
        result = subprocess.run(
            [sys.executable, str(SCRIPT_PATH), "--builtin", "stutter", "--json"],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(result.stdout.strip().splitlines()), 1)
        payload = json.loads(result.stdout)
        self.assertEqual(payload["scenario"], "stutter")
        self.assertTrue(payload["summary"]["stutter_latched"])

        result = subprocess.run(
            [sys.executable, str(SCRIPT_PATH), "--builtin", "bogus"],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("balloon_policy: error:", result.stderr)


if __name__ == "__main__":
    unittest.main()
