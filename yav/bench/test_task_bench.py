#!/usr/bin/env python3
"""Tests for yav/bench/task_bench.py.

Run from the repository root:

    python -m unittest discover -s yav/bench -v

Fixtures mirror the JSON shapes emitted by the guest probe and synthetic
JSON-RPC MCP transcripts. All file I/O uses temporary directories.
"""

from __future__ import annotations

import copy
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import task_bench  # noqa: E402

SCRIPT_PATH = SCRIPTS / "task_bench.py"


def make_alias(**overrides):
    alias = {
        "ok": True,
        "metal_available": True,
        "cache_created": True,
        "samples": 3,
        "surfaces_present": 3,
        "surfaces_absent": 0,
        "alias_ok": 3,
        "alias_failed": 0,
        "unique_surfaces": 3,
        "ring_capacity": 3,
        "ring_evictions": 0,
        "pool_depth_target": 3,
        "max_concurrent_alias_textures": 3,
        "distinct_aliases": 3,
        "cpu_copy_performed": False,
        "cache_flushed": True,
        "failure_reasons": {},
        "primary_error": None,
    }
    alias.update(overrides)
    return alias


def make_capture(**overrides):
    payload = {
        "ok": True,
        "command": "capture-window",
        "requested_duration_seconds": 1,
        "screen_recording_preflight": True,
        "window": {"app_name": "Fixture", "pid": 42, "window_id": 7, "title": "Doc"},
        "stats": {
            "samples": 12,
            "frames": 12,
            "empty_samples": 0,
            "distinct_frame_checksums": 4,
            "checksum_tracking_capped": False,
            "gap_count": 0,
            "gap_threshold_ms": 100.0,
            "gaps": [],
            "wall_intervals_ms": {
                "count": 11,
                "min": 6.0,
                "max": 9.0,
                "mean": 7.0,
                "p50": 7.0,
                "p95": 8.25,
                "p99": 9.5,
                "sampled": 11,
            },
            "pts_intervals_ms": {
                "count": 11,
                "min": 16.6,
                "max": 17.0,
                "mean": 16.8,
                "p50": 16.7,
                "p95": 16.9,
                "p99": 17.0,
                "sampled": 11,
            },
            "alias": make_alias(),
            "observed": {"width": 1280, "height": 800, "pixel_format": "BGRA"},
        },
    }
    payload.update(overrides)
    return payload


def make_alias_payload(**overrides):
    payload = {
        "ok": True,
        "command": "alias-test",
        "frames": 3,
        "samples": 3,
        "empty_samples": 0,
        "alias": make_alias(),
        "alias_passed": True,
        "capture_completed": True,
        "requested_frames": 3,
        "error": None,
    }
    payload.update(overrides)
    return payload


def make_ax_dump(**overrides):
    payload = {
        "ok": True,
        "command": "ax-dump",
        "ax_trusted": True,
        "pid": 42,
        "bundle_id": "example.fixture",
        "app_name": "Fixture",
        "max_depth": 6,
        "max_nodes": 400,
        "node_count": 25,
        "truncated": False,
        "nodes": [{"index": 0, "slug": "root"}],
    }
    payload.update(overrides)
    return payload


def make_ax_menu(**overrides):
    payload = {
        "ok": True,
        "command": "ax-menu",
        "ax_trusted": True,
        "pid": 42,
        "menu_bar": {
            "role": "AXMenuBar",
            "child_count": 5,
            "menu_count": 5,
            "top_level_titles": ["File", "Edit", "View", "Window", "Help"],
            "max_depth": 4,
            "node_budget": 600,
            "nodes_used": 41,
            "truncated": False,
            "menus": [{}, {}, {}, {}, {}],
        },
    }
    payload.update(overrides)
    return payload


def make_ax_press(**overrides):
    payload = {
        "ok": True,
        "command": "ax-press",
        "ax_trusted": True,
        "pid": 42,
        "selector": {"role": "AXButton", "title": "OK"},
        "node_path": "0.1.0",
        "visited_nodes": 12,
        "matches_before_selected": 1,
        "truncated": False,
        "element": {"role": "AXButton"},
        "action": "AXPress",
        "supports_press": True,
        "performed": True,
        "ax_error": {"code": 0, "name": "success"},
        "effect_asserted": False,
    }
    payload.update(overrides)
    return payload


def make_ax_resize(**overrides):
    payload = {
        "ok": True,
        "command": "ax-resize",
        "ax_trusted": True,
        "pid": 42,
        "window_index": 0,
        "window_count": 1,
        "requested": {"width": 1000, "height": 500, "x": 10, "y": 10},
        "settable": {"position": True, "size": True},
        "set": {
            "size": {"ok": True, "ax_error": {"code": 0, "name": "success"}},
            "position": {"ok": True, "ax_error": {"code": 0, "name": "success"}},
        },
        "before": {"size": {"width": 800, "height": 500}},
        "after": {"size": {"width": 1000, "height": 500}},
        "effect_asserted": True,
    }
    payload.update(overrides)
    return payload


def make_bg_input(**overrides):
    payload = {
        "ok": True,
        "command": "bg-input",
        "available": True,
        "resolved": True,
        "called": True,
        "symbol": "SLEventPostToPid",
        "events_posted": 2,
        "event_kinds": ["key_down", "key_up"],
        "pid": 42,
        "kind": "key",
        "payload": {"keycode": 36, "flags": []},
        "effect_asserted": False,
        "ax_trusted": True,
        "post_event_preflight": True,
    }
    payload.update(overrides)
    return payload


def failure_payload(command, error, *, exit_code=1, message="failed", **extra):
    payload = {
        "ok": False,
        "command": command,
        "error": error,
        "message": message,
        "exit_code": exit_code,
        "timestamp_utc": "2027-01-01T00:00:00.000Z",
    }
    payload.update(extra)
    return payload


def transcript_lines(*entries):
    return "\n".join(json.dumps(entry, separators=(",", ":")) for entry in entries) + "\n"


def req(request_id, method, params=None, **meta):
    entry = {"jsonrpc": "2.0", "id": request_id, "method": method}
    if params is not None:
        entry["params"] = params
    entry.update(meta)
    return entry


def resp(request_id, result, **meta):
    entry = {"jsonrpc": "2.0", "id": request_id, "result": result}
    entry.update(meta)
    return entry


def error_resp(request_id, code, message, **meta):
    entry = {
        "jsonrpc": "2.0",
        "id": request_id,
        "error": {"code": code, "message": message},
    }
    entry.update(meta)
    return entry


def notice(method, params=None, **meta):
    entry = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        entry["params"] = params
    entry.update(meta)
    return entry


def run_cli(*args):
    return subprocess.run(
        [sys.executable, str(SCRIPT_PATH), *args],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )


class ProbeParseTests(unittest.TestCase):
    def test_capture_no_gaps_real_shape(self):
        task = task_bench.summarize_probe(
            make_capture(), "capture", elapsed_ms=12.5, exit_code=0
        )
        self.assertTrue(task["passed"], task["failure_reasons"])
        self.assertEqual(task["task"], "capture")
        self.assertEqual(task["kind"], "capture")
        self.assertEqual(task["command"], "capture-window")
        self.assertEqual(task["ok"], True)
        self.assertEqual(task["exit_code"], 0)
        self.assertEqual(task["exit_code_source"], "supplied")
        self.assertEqual(task["elapsed_ms"], 12.5)
        self.assertEqual(task["error"], None)
        self.assertEqual(task["error_category"], None)
        self.assertEqual(task["failure_reasons"], [])
        metrics = task["metrics"]
        self.assertEqual(metrics["samples"], 12)
        self.assertEqual(metrics["frames"], 12)
        self.assertEqual(metrics["empty_samples"], 0)
        self.assertEqual(metrics["distinct_frame_checksums"], 4)
        self.assertEqual(metrics["gap_count"], 0)
        self.assertEqual(metrics["gap_threshold_ms"], 100.0)
        self.assertEqual(metrics["p50_ms"], 7.0)
        self.assertEqual(metrics["p95_ms"], 8.25)
        self.assertEqual(metrics["p99_ms"], 9.5)
        self.assertEqual(metrics["alias_ok"], 3)
        self.assertEqual(metrics["alias_failed"], 0)
        self.assertEqual(metrics["max_concurrent_alias_textures"], 3)
        self.assertEqual(metrics["pool_depth_target"], 3)
        details = task["details"]
        self.assertEqual(details["interval_source"], "wall_intervals_ms")
        self.assertEqual(details["gaps"], [])
        self.assertFalse(details["gaps_truncated"])
        self.assertEqual(details["elapsed_ms_source"], "supplied")
        alias = details["alias"]
        self.assertTrue(alias["present"])
        self.assertTrue(alias["ok"])
        self.assertEqual(alias["alias_ok_count"], 3)
        self.assertEqual(alias["alias_failed"], 0)
        self.assertFalse(alias["cpu_copy_performed"])
        self.assertEqual(alias["max_concurrent_alias_textures"], 3)
        self.assertEqual(alias["pool_depth_target"], 3)
        self.assertEqual(alias["ring_capacity"], 3)

    def test_capture_falls_back_to_pts_and_computes_list_intervals(self):
        payload = make_capture()
        payload["stats"]["wall_intervals_ms"] = {"count": 0}
        task = task_bench.summarize_probe(payload, "capture")
        self.assertTrue(task["passed"], task["failure_reasons"])
        self.assertEqual(task["details"]["interval_source"], "pts_intervals_ms")
        self.assertEqual(task["metrics"]["p50_ms"], 16.7)
        self.assertEqual(task["metrics"]["p95_ms"], 16.9)
        self.assertEqual(task["metrics"]["p99_ms"], 17.0)

        payload = make_capture()
        payload["stats"]["wall_intervals_ms"] = [6.0, 7.0, 8.0, 9.0, 10.0]
        task = task_bench.summarize_probe(payload, "capture")
        self.assertEqual(task["details"]["interval_source"], "wall_intervals_ms")
        self.assertEqual(task["metrics"]["p50_ms"], 8.0)
        self.assertEqual(task["metrics"]["p95_ms"], 9.8)
        self.assertEqual(task["metrics"]["p99_ms"], 9.96)

        payload = make_capture()
        payload["stats"]["wall_intervals_ms"] = {
            "count": 3,
            "values": [5.0, 6.0, 7.0],
        }
        task = task_bench.summarize_probe(payload, "capture")
        self.assertEqual(task["metrics"]["p50_ms"], 6.0)
        self.assertEqual(task["metrics"]["p95_ms"], 6.9)
        self.assertEqual(task["metrics"]["p99_ms"], 6.98)

        payload = make_capture()
        del payload["stats"]["wall_intervals_ms"]
        del payload["stats"]["pts_intervals_ms"]
        payload["stats"]["interval_stats"] = {"p50": 1.0, "p95": 2.0, "p99": 3.0}
        task = task_bench.summarize_probe(payload, "capture")
        self.assertEqual(task["details"]["interval_source"], "interval_stats")
        self.assertEqual(task["metrics"]["p50_ms"], 1.0)
        self.assertEqual(task["metrics"]["p95_ms"], 2.0)
        self.assertEqual(task["metrics"]["p99_ms"], 3.0)

    def test_capture_gaps_and_bounded_gap_records(self):
        payload = make_capture()
        gaps = [
            {"start_wall_ms": 10.0, "end_wall_ms": 150.0, "gap_ms": 140.0},
            {"start_wall_ms": 200.0, "end_wall_ms": 350.0, "gap_ms": 150.0},
        ]
        payload["stats"]["gap_count"] = 2
        payload["stats"]["gaps"] = gaps
        task = task_bench.summarize_probe(payload, "capture")
        self.assertTrue(task["passed"])
        self.assertEqual(task["metrics"]["gap_count"], 2)
        self.assertEqual(len(task["details"]["gaps"]), 2)
        self.assertEqual(task["details"]["gaps"][0]["gap_ms"], 140.0)
        self.assertFalse(task["details"]["gaps_truncated"])

        payload = make_capture()
        payload["stats"]["gap_count"] = 10
        payload["stats"]["gaps"] = [{"gap_ms": float(i)} for i in range(10)]
        task = task_bench.summarize_probe(payload, "capture")
        self.assertEqual(task["metrics"]["gap_count"], 10)
        self.assertEqual(len(task["details"]["gaps"]), task_bench.MAX_DETAIL_LIST)
        self.assertTrue(task["details"]["gaps_truncated"])

        payload = make_capture()
        del payload["stats"]["gap_count"]
        payload["stats"]["gaps"] = [{"gap_ms": 120.0}]
        task = task_bench.summarize_probe(payload, "capture")
        self.assertEqual(task["metrics"]["gap_count"], 1)

        payload = make_capture()
        del payload["stats"]["gap_count"]
        del payload["stats"]["gaps"]
        task = task_bench.summarize_probe(payload, "capture")
        self.assertFalse(task["passed"])
        self.assertIn("missing_gap_count", task["failure_reasons"])

    def test_capture_missing_keys_and_command_mismatch(self):
        payload = make_capture()
        payload["stats"] = {}
        task = task_bench.summarize_probe(payload, "capture")
        self.assertFalse(task["passed"])
        self.assertIn("missing_intervals", task["failure_reasons"])
        self.assertIn("missing_gap_count", task["failure_reasons"])
        self.assertIsNone(task["details"]["interval_source"])

        payload = make_capture()
        del payload["stats"]
        task = task_bench.summarize_probe(payload, "capture")
        self.assertFalse(task["passed"])
        self.assertIn("missing_stats", task["failure_reasons"])

        payload = make_capture(command="alias-test")
        task = task_bench.summarize_probe(payload, "capture")
        self.assertFalse(task["passed"])
        self.assertIn("command_mismatch:alias-test", task["failure_reasons"])

        payload = make_capture()
        del payload["ok"]
        task = task_bench.summarize_probe(payload, "capture")
        self.assertFalse(task["passed"])
        self.assertIn("missing_ok", task["failure_reasons"])
        self.assertIsNone(task["ok"])

        with self.assertRaises(task_bench.BenchError):
            task_bench.summarize_probe([], "capture")

    def test_alias_good_shape(self):
        task = task_bench.summarize_probe(make_alias_payload(), "alias", exit_code=0)
        self.assertTrue(task["passed"], task["failure_reasons"])
        self.assertEqual(task["failure_reasons"], [])
        self.assertEqual(task["metrics"]["frames"], 3)
        self.assertEqual(task["metrics"]["samples"], 3)
        self.assertEqual(task["metrics"]["empty_samples"], 0)
        self.assertEqual(task["metrics"]["alias_ok"], 3)
        self.assertEqual(task["metrics"]["alias_failed"], 0)
        self.assertEqual(task["metrics"]["max_concurrent_alias_textures"], 3)
        self.assertEqual(task["metrics"]["pool_depth_target"], 3)
        self.assertEqual(task["metrics"]["ring_capacity"], 3)
        alias = task["details"]["alias"]
        self.assertTrue(alias["present"])
        self.assertTrue(alias["ok"])
        self.assertEqual(alias["alias_ok_count"], 3)
        self.assertFalse(alias["cpu_copy_performed"])
        self.assertTrue(task["details"]["alias_passed"])
        self.assertTrue(task["details"]["capture_completed"])
        self.assertEqual(task["details"]["requested_frames"], 3)

        minimal = make_alias_payload(
            alias={
                "ok": True,
                "alias_ok": 2,
                "alias_failed": 0,
                "cpu_copy_performed": False,
                "max_concurrent_alias_textures": 2,
            }
        )
        task = task_bench.summarize_probe(minimal, "alias", exit_code=0)
        self.assertTrue(task["passed"], task["failure_reasons"])
        self.assertEqual(task["metrics"]["alias_ok"], 2)
        other = make_alias_payload(
            alias={
                "ok": True,
                "alias_ok": 2,
                "alias_failed": 0,
                "cpu_copy_performed": False,
                "max_concurrent_alias_textures": 2,
            }
        )
        minimal_report = task_bench.build_probe_report(
            [task_bench.summarize_probe(minimal, "alias", task="a", exit_code=0)]
        )
        other_report = task_bench.build_probe_report(
            [task_bench.summarize_probe(other, "alias", task="a", exit_code=0)]
        )
        self.assertTrue(task_bench.compare_reports(minimal_report, other_report)["passed"])

    def test_alias_bad_variants(self):
        cases = [
            (
                {"alias": make_alias(ok=False, alias_failed=1)},
                {"alias_not_ok", "alias_failed:1"},
            ),
            (
                {"alias": make_alias(cpu_copy_performed=True)},
                {"cpu_copy_performed"},
            ),
            (
                {"alias": make_alias(max_concurrent_alias_textures=4)},
                {"pool_depth_exceeded"},
            ),
            (
                {"alias": make_alias(pool_depth_target=4, ring_capacity=3)},
                {"pool_depth_mismatch"},
            ),
            (
                {"alias": make_alias(alias_ok=0)},
                {"alias_ok_zero"},
            ),
            (
                {"alias": make_alias(alias_failed=2)},
                {"alias_failed:2"},
            ),
            (
                {"ok": False, "error": "alias_failed"},
                {"not_ok", "probe_error:alias_failed"},
            ),
        ]
        for overrides, expected in cases:
            with self.subTest(expected=sorted(expected)):
                task = task_bench.summarize_probe(
                    make_alias_payload(**overrides), "alias", exit_code=0
                )
                self.assertFalse(task["passed"])
                self.assertTrue(expected.issubset(set(task["failure_reasons"])), task)

        payload = make_alias_payload()
        del payload["alias"]
        task = task_bench.summarize_probe(payload, "alias", exit_code=0)
        self.assertFalse(task["passed"])
        self.assertIn("missing_alias", task["failure_reasons"])
        self.assertFalse(task["details"]["alias"]["present"])

        payload = make_alias_payload(alias=make_alias(cpu_copy_performed=None))
        task = task_bench.summarize_probe(payload, "alias")
        self.assertIn("missing_cpu_copy_performed", task["failure_reasons"])

    def test_ax_success_fixtures(self):
        dump = task_bench.summarize_probe(
            make_ax_dump(), "ax-dump", elapsed_ms=14.0, exit_code=0
        )
        self.assertTrue(dump["passed"], dump["failure_reasons"])
        self.assertEqual(dump["metrics"], {"node_count": 25})
        self.assertTrue(dump["details"]["ax_trusted"])
        self.assertFalse(dump["details"]["truncated"])
        self.assertEqual(dump["details"]["max_depth"], 6)

        menu = task_bench.summarize_probe(make_ax_menu(), "ax-menu", exit_code=0)
        self.assertTrue(menu["passed"], menu["failure_reasons"])
        self.assertEqual(menu["metrics"]["menu_count"], 5)
        self.assertEqual(menu["metrics"]["child_count"], 5)
        self.assertEqual(menu["metrics"]["nodes_used"], 41)
        self.assertEqual(menu["details"]["node_budget"], 600)
        self.assertTrue(menu["details"]["ax_trusted"])

        press = task_bench.summarize_probe(make_ax_press(), "ax-press", exit_code=0)
        self.assertTrue(press["passed"], press["failure_reasons"])
        self.assertEqual(press["metrics"]["visited_nodes"], 12)
        self.assertEqual(press["metrics"]["matches_before_selected"], 1)
        self.assertTrue(press["details"]["performed"])
        self.assertTrue(press["details"]["supports_press"])
        self.assertEqual(press["details"]["ax_error"], {"code": 0, "name": "success"})

        resize = task_bench.summarize_probe(make_ax_resize(), "ax-resize", exit_code=0)
        self.assertTrue(resize["passed"], resize["failure_reasons"])
        self.assertEqual(resize["metrics"]["window_count"], 1)
        self.assertEqual(resize["metrics"]["set_size_ok"], 1)
        self.assertEqual(resize["metrics"]["set_position_ok"], 1)
        self.assertTrue(resize["details"]["set"]["size"]["ok"])
        self.assertTrue(resize["details"]["set"]["position"]["ok"])

        bg = task_bench.summarize_probe(make_bg_input(), "bg-input", exit_code=0)
        self.assertTrue(bg["passed"], bg["failure_reasons"])
        self.assertEqual(bg["metrics"]["events_posted"], 2)
        self.assertTrue(bg["details"]["available"])
        self.assertTrue(bg["details"]["called"])

        unavailable = make_bg_input(
            available=False,
            resolved=False,
            called=False,
            events_posted=None,
            error="symbol_not_found",
            message="could not resolve",
        )
        del unavailable["events_posted"]
        bg = task_bench.summarize_probe(unavailable, "bg-input", exit_code=0)
        self.assertTrue(bg["passed"], bg["failure_reasons"])
        self.assertFalse(bg["details"]["available"])
        self.assertNotIn("events_posted", bg["metrics"])

    def test_ax_failures_and_missing_keys(self):
        denied = failure_payload(
            "ax-dump",
            "accessibility_not_trusted",
            exit_code=3,
            message="Accessibility permission is not granted",
            ax_trusted=False,
        )
        task = task_bench.summarize_probe(denied, "ax-dump")
        self.assertFalse(task["passed"])
        self.assertEqual(task["exit_code"], 3)
        self.assertEqual(task["exit_code_source"], "payload")
        self.assertEqual(task["error_category"], "permission")
        self.assertIn("not_ok", task["failure_reasons"])
        self.assertIn("exit_code:3", task["failure_reasons"])
        self.assertIn("probe_error:accessibility_not_trusted", task["failure_reasons"])
        self.assertIn("ax_trusted_false", task["failure_reasons"])
        self.assertIn("missing_node_count", task["failure_reasons"])

        timeout = failure_payload(
            "ax-menu",
            "ax_timeout",
            exit_code=1,
            message="AX messaging timed out",
            ax_trusted=True,
        )
        task = task_bench.summarize_probe(timeout, "ax-menu")
        self.assertEqual(task["error_category"], "timeout")
        self.assertIn("ax_timeout", task["error"])

        task = task_bench.summarize_probe(
            make_ax_press(performed=False, supports_press=False, ax_error={"code": -25204}),
            "ax-press",
            exit_code=1,
        )
        self.assertFalse(task["passed"])
        self.assertIn("press_not_performed", task["failure_reasons"])
        self.assertIn("supports_press_false", task["failure_reasons"])
        self.assertIn("exit_code:1", task["failure_reasons"])

        payload = make_ax_press()
        del payload["performed"]
        task = task_bench.summarize_probe(payload, "ax-press", exit_code=0)
        self.assertIn("missing_performed", task["failure_reasons"])

        payload = make_ax_dump()
        del payload["ax_trusted"]
        task = task_bench.summarize_probe(payload, "ax-dump", exit_code=0)
        self.assertIn("ax_trusted_missing", task["failure_reasons"])

        payload = make_ax_dump()
        del payload["node_count"]
        payload["nodes"] = [{}, {}]
        task = task_bench.summarize_probe(payload, "ax-dump", exit_code=0)
        self.assertTrue(task["passed"], task["failure_reasons"])
        self.assertEqual(task["metrics"]["node_count"], 2)

        payload = make_ax_menu()
        del payload["menu_bar"]
        task = task_bench.summarize_probe(payload, "ax-menu", exit_code=0)
        self.assertIn("missing_menu_bar", task["failure_reasons"])

        payload = make_ax_menu()
        del payload["menu_bar"]["menu_count"]
        payload["menu_bar"]["menus"] = [{}, {}]
        task = task_bench.summarize_probe(payload, "ax-menu", exit_code=0)
        self.assertEqual(task["metrics"]["menu_count"], 2)

        payload = make_ax_resize()
        payload["set"]["size"] = {"ok": False, "ax_error": {"code": -25204}}
        task = task_bench.summarize_probe(payload, "ax-resize", exit_code=1)
        self.assertIn("size_set_failed", task["failure_reasons"])
        self.assertEqual(task["metrics"]["set_size_ok"], 0)

        payload = make_ax_resize()
        del payload["set"]
        task = task_bench.summarize_probe(payload, "ax-resize", exit_code=0)
        self.assertIn("missing_set_result", task["failure_reasons"])

        payload = make_ax_resize()
        payload["set"]["position"] = {"ok": False, "ax_error": {"code": -25204}}
        task = task_bench.summarize_probe(payload, "ax-resize", exit_code=0)
        self.assertIn("position_set_failed", task["failure_reasons"])

    def test_probe_sidecar_and_exit_code_precedence(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            probe_path = directory / "ax.json"
            probe_path.write_text(json.dumps(make_ax_dump()), encoding="utf-8")
            task = task_bench.parse_probe_file(probe_path, "ax-dump")
            self.assertIsNone(task["exit_code"])
            self.assertIsNone(task["exit_code_source"])
            self.assertTrue(task["passed"])

            sidecar = directory / "ax.json.exit"
            sidecar.write_text("exit=0\n", encoding="utf-8")
            task = task_bench.parse_probe_file(probe_path, "ax-dump")
            self.assertEqual(task["exit_code"], 0)
            self.assertEqual(task["exit_code_source"], "sidecar")

            sidecar.write_text("0\n", encoding="utf-8")
            task = task_bench.parse_probe_file(probe_path, "ax-dump")
            self.assertEqual(task["exit_code"], 0)
            self.assertEqual(task["exit_code_source"], "sidecar")

            sidecar.write_text(json.dumps({"exit_code": 1}), encoding="utf-8")
            task = task_bench.parse_probe_file(probe_path, "ax-dump")
            self.assertEqual(task["exit_code"], 1)
            self.assertFalse(task["passed"])
            self.assertIn("exit_code:1", task["failure_reasons"])

            task = task_bench.parse_probe_file(probe_path, "ax-dump", exit_code=0)
            self.assertEqual(task["exit_code"], 0)
            self.assertEqual(task["exit_code_source"], "supplied")
            self.assertTrue(task["passed"])

            sidecar.unlink()
            same_stem = directory / "ax.exit"
            same_stem.write_text("3", encoding="utf-8")
            task = task_bench.parse_probe_file(probe_path, "ax-dump")
            self.assertEqual(task["exit_code"], 3)
            self.assertEqual(task["exit_code_source"], "sidecar")
            self.assertFalse(task["passed"])

            same_stem.write_text("not-an-exit-code", encoding="utf-8")
            with self.assertRaises(task_bench.BenchError):
                task_bench.parse_probe_file(probe_path, "ax-dump")

            failure_path = directory / "failure.json"
            failure_path.write_text(
                json.dumps(failure_payload("ax-dump", "window_not_found", exit_code=1)),
                encoding="utf-8",
            )
            task = task_bench.parse_probe_file(failure_path, "ax-dump")
            self.assertEqual(task["exit_code"], 1)
            self.assertEqual(task["exit_code_source"], "payload")
            self.assertEqual(task["error"], "window_not_found")

    def test_probe_elapsed_payload_and_validation(self):
        payload = make_ax_dump(elapsed_ms=33.0)
        task = task_bench.summarize_probe(payload, "ax-dump", exit_code=0)
        self.assertEqual(task["elapsed_ms"], 33.0)
        self.assertEqual(task["details"]["elapsed_ms_source"], "payload")

        payload = make_ax_dump(wall_ms=44.0)
        task = task_bench.summarize_probe(payload, "ax-dump", exit_code=0)
        self.assertEqual(task["elapsed_ms"], 44.0)

        task = task_bench.summarize_probe(
            make_ax_dump(elapsed_ms=33.0), "ax-dump", elapsed_ms=12.0, exit_code=0
        )
        self.assertEqual(task["elapsed_ms"], 12.0)
        self.assertEqual(task["details"]["elapsed_ms_source"], "supplied")

        with self.assertRaises(task_bench.UsageError):
            task_bench.summarize_probe(make_ax_dump(), "ax-dump", elapsed_ms=-1)
        with self.assertRaises(task_bench.UsageError):
            task_bench.summarize_probe(make_ax_dump(), "ax-dump", elapsed_ms=float("nan"))
        with self.assertRaises(task_bench.UsageError):
            task_bench.summarize_probe(make_ax_dump(), "not-a-kind")

    def test_probe_report_order_summary_and_malformed_files(self):
        dump_a = task_bench.summarize_probe(
            make_ax_dump(), "ax-dump", task="z-task", elapsed_ms=10, exit_code=0
        )
        menu_b = task_bench.summarize_probe(
            make_ax_menu(), "ax-menu", task="a-task", exit_code=0
        )
        failed = task_bench.summarize_probe(
            failure_payload("ax-press", "timeout", exit_code=1, message="timed out"),
            "ax-press",
            task="m-task",
        )
        report = task_bench.build_probe_report([dump_a, menu_b, failed])
        self.assertEqual(report["schema"], "yav.bench.tasks.v1")
        self.assertEqual(report["kind"], "probe")
        self.assertEqual(
            [item["task"] for item in report["tasks"]], ["a-task", "m-task", "z-task"]
        )
        self.assertEqual(report["summary"]["task_count"], 3)
        self.assertEqual(report["summary"]["passed"], 2)
        self.assertEqual(report["summary"]["failed"], 1)
        self.assertEqual(report["summary"]["failed_tasks"], ["m-task"])
        self.assertEqual(report["summary"]["kinds"], {"ax-dump": 1, "ax-menu": 1, "ax-press": 1})
        self.assertEqual(list(report["summary"]["kinds"]), ["ax-dump", "ax-menu", "ax-press"])
        with self.assertRaises(task_bench.UsageError):
            task_bench.build_probe_report([dump_a, copy.deepcopy(dump_a)])

        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            bad = directory / "bad.json"
            bad.write_text("{not json", encoding="utf-8")
            with self.assertRaises(task_bench.BenchError):
                task_bench.parse_probe_file(bad, "ax-dump")
            with self.assertRaises(task_bench.BenchError):
                task_bench.parse_probe_file(directory / "missing.json", "ax-dump")


class McpParseTests(unittest.TestCase):
    def test_mcp_request_response_matching_notifications_and_tokens(self):
        result_two = {
            "content": [{"type": "text", "text": "h\u00e9llo"}],
            "isError": False,
        }
        text = transcript_lines(
            req(1, "initialize", {}),
            notice("notifications/initialized"),
            resp(1, {"protocolVersion": "fixture"}),
            req("two", "tools/call", {"name": "echo", "arguments": {"text": "hi"}}),
            resp("two", result_two),
        )
        report = task_bench.parse_mcp_transcript(text)
        self.assertEqual(report["schema"], "yav.bench.tasks.v1")
        self.assertEqual(report["kind"], "mcp")
        self.assertEqual(len(report["tasks"]), 1)
        task = report["tasks"][0]
        self.assertEqual(task["task"], "default")
        self.assertTrue(task["passed"], task["failure_reasons"])
        metrics = task["metrics"]
        self.assertEqual(metrics["request_count"], 2)
        self.assertEqual(metrics["response_count"], 2)
        self.assertEqual(metrics["notification_count"], 1)
        self.assertEqual(metrics["matched_response_count"], 2)
        self.assertEqual(metrics["unmatched_response_count"], 0)
        self.assertEqual(metrics["result_count"], 2)
        self.assertEqual(metrics["error_count"], 0)
        self.assertEqual(metrics["tool_error_count"], 0)
        self.assertEqual(metrics["failure_count"], 0)
        self.assertEqual(metrics["retry_count"], 0)
        self.assertEqual(metrics["pending_request_count"], 0)
        expected_chars = len(
            json.dumps(
                {"protocolVersion": "fixture"},
                sort_keys=True,
                separators=(",", ":"),
                ensure_ascii=False,
            )
        ) + len(
            json.dumps(
                result_two, sort_keys=True, separators=(",", ":"), ensure_ascii=False
            )
        )
        self.assertEqual(metrics["response_chars"], expected_chars)
        self.assertEqual(metrics["estimated_tokens"], (expected_chars + 3) // 4)
        self.assertNotIn("reported_tokens", metrics)
        self.assertIsNone(task["elapsed_ms"])
        self.assertIsNone(task["details"]["elapsed_ms_source"])
        summary = report["summary"]
        self.assertEqual(summary["task_count"], 1)
        self.assertEqual(summary["passed"], 1)
        self.assertEqual(summary["request_count"], 2)
        self.assertEqual(summary["notification_count"], 1)
        self.assertEqual(summary["estimated_tokens"], metrics["estimated_tokens"])
        self.assertEqual(summary["malformed_lines"], 0)
        self.assertEqual(summary["ignored_lines"], 0)

    def test_mcp_token_proxy_exact_ceil_and_text_forms(self):
        text = transcript_lines(
            req(1, "tools/call"),
            resp(1, "abcd"),
            req(2, "tools/call"),
            resp(2, "abcde"),
        )
        task = task_bench.parse_mcp_transcript(text)["tasks"][0]
        self.assertEqual(task["metrics"]["response_chars"], 9)
        self.assertEqual(task["metrics"]["estimated_tokens"], 3)
        self.assertTrue(task["details"]["errors"] == [])

        unicode_text = "h\u00e9ll"
        text = transcript_lines(
            req(1, "tools/call"),
            resp(1, unicode_text),
            req(2, "tools/call"),
            resp(2, {"text": unicode_text}),
        )
        task = task_bench.parse_mcp_transcript(text)["tasks"][0]
        expected = len(unicode_text) + len(
            json.dumps(
                {"text": unicode_text}, sort_keys=True, separators=(",", ":"), ensure_ascii=False
            )
        )
        self.assertEqual(task["metrics"]["response_chars"], expected)
        self.assertEqual(task["metrics"]["estimated_tokens"], (expected + 3) // 4)

        text = transcript_lines(req(1, "ping"), error_resp(1, -32000, "boom"))
        task = task_bench.parse_mcp_transcript(text)["tasks"][0]
        error_payload = json.dumps(
            {"code": -32000, "message": "boom"},
            sort_keys=True,
            separators=(",", ":"),
            ensure_ascii=False,
        )
        self.assertEqual(task["metrics"]["response_chars"], len(error_payload))
        self.assertEqual(task["metrics"]["estimated_tokens"], (len(error_payload) + 3) // 4)

    def test_mcp_error_response_unmatched_and_pending(self):
        text = transcript_lines(
            req(1, "missing/method"),
            error_resp(1, -32601, "Method not found"),
            req(2, "slow/method"),
            resp(99, {}),
        )
        report = task_bench.parse_mcp_transcript(text)
        task = report["tasks"][0]
        self.assertFalse(task["passed"])
        metrics = task["metrics"]
        self.assertEqual(metrics["request_count"], 2)
        self.assertEqual(metrics["response_count"], 2)
        self.assertEqual(metrics["matched_response_count"], 1)
        self.assertEqual(metrics["unmatched_response_count"], 1)
        self.assertEqual(metrics["result_count"], 1)
        self.assertEqual(metrics["error_count"], 1)
        self.assertEqual(metrics["tool_error_count"], 0)
        self.assertEqual(metrics["failure_count"], 1)
        self.assertEqual(metrics["pending_request_count"], 1)
        self.assertEqual(
            task["failure_reasons"],
            ["error_responses:1", "pending_requests:1", "unmatched_responses:1"],
        )
        errors = task["details"]["errors"]
        self.assertEqual(len(errors), 1)
        self.assertEqual(errors[0]["id"], 1)
        self.assertEqual(errors[0]["code"], -32601)
        self.assertEqual(errors[0]["message"], "Method not found")
        self.assertTrue(errors[0]["matched"])
        self.assertEqual(task["details"]["pending_methods"], ["slow/method"])
        self.assertEqual(report["summary"]["failure_count"], 1)

    def test_mcp_tool_error_and_retry_count(self):
        params = {"name": "echo", "arguments": {"text": "same"}}
        text = transcript_lines(
            req(1, "tools/call", params),
            resp(1, {"isError": True, "content": []}),
            req(2, "tools/call", params),
            resp(2, {"isError": False, "content": []}),
            req(3, "tools/call", {"name": "echo", "arguments": {"text": "other"}}),
            resp(3, {}),
        )
        task = task_bench.parse_mcp_transcript(text)["tasks"][0]
        self.assertFalse(task["passed"])
        metrics = task["metrics"]
        self.assertEqual(metrics["request_count"], 3)
        self.assertEqual(metrics["response_count"], 3)
        self.assertEqual(metrics["retry_count"], 1)
        self.assertEqual(metrics["tool_error_count"], 1)
        self.assertEqual(metrics["error_count"], 0)
        self.assertEqual(metrics["failure_count"], 1)
        self.assertEqual(metrics["pending_request_count"], 0)
        self.assertEqual(metrics["unmatched_response_count"], 0)
        self.assertEqual(task["failure_reasons"], ["tool_errors:1"])
        self.assertEqual(task["details"]["retried_methods"], ["tools/call"])

    def test_mcp_task_markers_timestamps_and_elapsed_precedence(self):
        text = transcript_lines(
            {"kind": "task_start", "task": "alpha", "ts_ms": 1000},
            req(1, "tools/list"),
            resp(1, {}),
            {"kind": "task_end", "task": "alpha", "ts_ms": 1250},
            {"kind": "task_start", "task": "beta", "ts_ms": 2000},
            req(2, "ping"),
            resp(2, "pong"),
            {"kind": "task_end", "task": "beta", "ts_ms": 2500, "elapsed_ms": 333},
            {"kind": "task_start", "task": "gamma", "ts_ms": 3000},
            {"kind": "task_meta", "task": "gamma", "elapsed_ms": 111},
            {"kind": "task_end", "task": "gamma", "ts_ms": 3500},
            {"kind": "task_start", "task": "delta", "ts_ms": 4000},
            {"kind": "task_end", "task": "delta"},
        )
        report = task_bench.parse_mcp_transcript(text)
        tasks = {task["task"]: task for task in report["tasks"]}
        self.assertEqual([task["task"] for task in report["tasks"]], ["alpha", "beta", "delta", "gamma"])
        self.assertEqual(tasks["alpha"]["elapsed_ms"], 250.0)
        self.assertEqual(tasks["alpha"]["details"]["elapsed_ms_source"], "timestamps")
        self.assertEqual(tasks["alpha"]["details"]["first_ts_ms"], 1000.0)
        self.assertEqual(tasks["alpha"]["details"]["last_ts_ms"], 1250.0)
        self.assertEqual(tasks["alpha"]["metrics"]["request_count"], 1)
        self.assertEqual(tasks["beta"]["elapsed_ms"], 333.0)
        self.assertEqual(tasks["beta"]["details"]["elapsed_ms_source"], "task_marker")
        self.assertEqual(tasks["gamma"]["elapsed_ms"], 111.0)
        self.assertEqual(tasks["gamma"]["details"]["elapsed_ms_source"], "task_marker")
        self.assertIsNone(tasks["delta"]["elapsed_ms"])
        self.assertIsNone(tasks["delta"]["details"]["elapsed_ms_source"])
        self.assertEqual(tasks["delta"]["metrics"]["request_count"], 0)
        self.assertTrue(all(task["passed"] for task in report["tasks"]))
        self.assertEqual(report["summary"]["task_count"], 4)

    def test_mcp_meta_wrappers_and_entry_elapsed_fallback(self):
        text = transcript_lines(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "ping",
                "_meta": {"task": "meta_task", "ts_ms": 100},
            },
            {
                "jsonrpc": "2.0",
                "id": 1,
                "result": "pong",
                "_meta": {"task": "meta_task", "ts_ms": 180},
            },
            {
                "kind": "rpc",
                "task": "wrapped",
                "message": {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
            },
            {
                "kind": "rpc",
                "task": "wrapped",
                "message": {"jsonrpc": "2.0", "id": 2, "result": {}},
            },
            req(3, "ping", elapsed_ms=12.5, task="timed"),
            resp(3, "pong", elapsed_ms=7.5, task="timed", ts_ms=10),
        )
        report = task_bench.parse_mcp_transcript(text)
        tasks = {task["task"]: task for task in report["tasks"]}
        self.assertEqual(tasks["meta_task"]["elapsed_ms"], 80.0)
        self.assertEqual(tasks["meta_task"]["details"]["elapsed_ms_source"], "timestamps")
        self.assertEqual(tasks["meta_task"]["metrics"]["request_count"], 1)
        self.assertEqual(tasks["meta_task"]["metrics"]["matched_response_count"], 1)
        self.assertEqual(tasks["wrapped"]["metrics"]["request_count"], 1)
        self.assertEqual(tasks["wrapped"]["metrics"]["matched_response_count"], 1)
        self.assertEqual(tasks["timed"]["elapsed_ms"], 20.0)
        self.assertEqual(tasks["timed"]["details"]["elapsed_ms_source"], "entry_elapsed")

    def test_mcp_force_task_and_elapsed_override(self):
        text = transcript_lines(
            {"kind": "task_start", "task": "alpha", "ts_ms": 1},
            req(1, "ping"),
            resp(1, "pong"),
            {"kind": "task_end", "task": "alpha", "ts_ms": 2},
            {"kind": "task_start", "task": "beta", "ts_ms": 3},
            req(2, "ping"),
            resp(2, "pong"),
            {"kind": "task_end", "task": "beta", "ts_ms": 4},
        )
        report = task_bench.parse_mcp_transcript(text, task="forced", elapsed_ms=99.5)
        self.assertEqual(len(report["tasks"]), 1)
        task = report["tasks"][0]
        self.assertEqual(task["task"], "forced")
        self.assertEqual(task["elapsed_ms"], 99.5)
        self.assertEqual(task["details"]["elapsed_ms_source"], "supplied")
        self.assertEqual(task["metrics"]["request_count"], 2)
        self.assertEqual(task["metrics"]["response_count"], 2)
        self.assertEqual(task["metrics"]["matched_response_count"], 2)

        with self.assertRaises(task_bench.UsageError):
            task_bench.parse_mcp_transcript(text, elapsed_ms=10)
        with self.assertRaises(task_bench.UsageError):
            task_bench.parse_mcp_transcript(text, task="  ")
        with self.assertRaises(task_bench.UsageError):
            task_bench.parse_mcp_transcript(text, task="forced", elapsed_ms=-1)

        single = transcript_lines(req(1, "ping"), resp(1, "pong"))
        task = task_bench.parse_mcp_transcript(single, elapsed_ms=5)["tasks"][0]
        self.assertEqual(task["elapsed_ms"], 5.0)

    def test_mcp_reported_tokens_sources(self):
        text = transcript_lines(
            req(1, "tools/call"),
            {
                "jsonrpc": "2.0",
                "id": 1,
                "result": {"content": []},
                "usage": {"output_tokens": 12},
            },
            req(2, "tools/call"),
            resp(2, {"content": [], "usage": {"total_tokens": 7}}),
        )
        report = task_bench.parse_mcp_transcript(text)
        task = report["tasks"][0]
        self.assertEqual(task["metrics"]["reported_tokens"], 19)
        self.assertEqual(report["summary"]["reported_tokens"], 19)
        self.assertIn("estimated_tokens", task["metrics"])
        self.assertNotEqual(task["metrics"]["estimated_tokens"], 19)

        text = transcript_lines(
            {"kind": "task_start", "task": "t", "ts_ms": 0},
            req(1, "ping"),
            resp(1, "pong"),
            {"kind": "task_meta", "task": "t", "tokens": 5},
            {"kind": "task_end", "task": "t", "elapsed_ms": 50, "tokens": 6},
        )
        task = task_bench.parse_mcp_transcript(text)["tasks"][0]
        self.assertEqual(task["metrics"]["reported_tokens"], 11)
        self.assertEqual(task["elapsed_ms"], 50.0)

        nested = transcript_lines(
            req(1, "tools/call"),
            resp(1, {"content": [], "usage": {"output_tokens": 3}}),
        )
        task = task_bench.parse_mcp_transcript(nested)["tasks"][0]
        self.assertEqual(task["metrics"]["reported_tokens"], 3)

    def test_mcp_malformed_ignored_batch_and_empty_transcripts(self):
        text = (
            "\n"
            + "not json\n"
            + "42\n"
            + transcript_lines(req(1, "ping"), resp(1, "pong"))
            + '{"foo":"bar"}\n'
            + '{"kind":"unknown","value":1}\n'
        )
        report = task_bench.parse_mcp_transcript(text)
        self.assertEqual(report["summary"]["malformed_lines"], 2)
        self.assertEqual(report["summary"]["ignored_lines"], 2)
        task = report["tasks"][0]
        self.assertEqual(task["metrics"]["request_count"], 1)
        self.assertEqual(task["metrics"]["matched_response_count"], 1)
        self.assertTrue(task["passed"])

        batch = json.dumps([req(1, "ping"), resp(1, "pong"), notice("progress")])
        report = task_bench.parse_mcp_transcript(batch)
        task = report["tasks"][0]
        self.assertEqual(task["metrics"]["request_count"], 1)
        self.assertEqual(task["metrics"]["response_count"], 1)
        self.assertEqual(task["metrics"]["notification_count"], 1)
        self.assertEqual(task["metrics"]["matched_response_count"], 1)

        for bad in (
            "",
            "not json\n",
            "42\n",
            '{"foo":"bar"}\n',
            '{"kind":"task_start"}\n' + '{"foo":"bar"}\n',
        ):
            with self.subTest(bad=bad), self.assertRaises(task_bench.BenchError):
                task_bench.parse_mcp_transcript(bad)

        only_notification = transcript_lines(notice("notifications/progress", {"n": 1}))
        task = task_bench.parse_mcp_transcript(only_notification)["tasks"][0]
        self.assertEqual(task["metrics"]["notification_count"], 1)
        self.assertEqual(task["metrics"]["request_count"], 0)
        self.assertTrue(task["passed"])

    def test_mcp_report_determinism_and_transcript_file(self):
        text = transcript_lines(
            {"kind": "task_start", "task": "z", "ts_ms": 0},
            req(1, "ping", _meta={"task": "z"}),
            resp(1, "pong", _meta={"task": "z"}),
            {"kind": "task_end", "task": "z", "ts_ms": 25},
            {"kind": "task_start", "task": "a", "ts_ms": 10},
            req(2, "ping"),
            resp(2, "pong"),
            {"kind": "task_end", "task": "a", "ts_ms": 15},
        )
        first = task_bench.parse_mcp_transcript(text)
        second = task_bench.parse_mcp_transcript(text)
        self.assertEqual(task_bench.dump_json(first), task_bench.dump_json(second))
        self.assertEqual([task["task"] for task in first["tasks"]], ["a", "z"])
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "transcript.jsonl"
            path.write_text(text, encoding="utf-8")
            report = task_bench.parse_mcp_transcript_file(path)
            self.assertEqual(task_bench.dump_json(report), task_bench.dump_json(first))
            path.write_text("not json\n", encoding="utf-8")
            with self.assertRaises(task_bench.BenchError):
                task_bench.parse_mcp_transcript_file(path)
            with self.assertRaises(task_bench.BenchError):
                task_bench.parse_mcp_transcript_file(Path(tmp) / "missing.jsonl")


class CompareTests(unittest.TestCase):
    def make_probe_report(self, tasks):
        return task_bench.build_probe_report(tasks)

    def probe_task(self, payload, kind, task, **kwargs):
        return task_bench.summarize_probe(payload, kind, task=task, **kwargs)

    def test_probe_compare_pass_and_ax_p50_boundary(self):
        base = self.make_probe_report(
            [self.probe_task(make_ax_dump(), "ax-dump", "dump", elapsed_ms=100, exit_code=0)]
        )
        at_boundary = self.make_probe_report(
            [self.probe_task(make_ax_dump(), "ax-dump", "dump", elapsed_ms=120, exit_code=0)]
        )
        result = task_bench.compare_reports(base, at_boundary)
        self.assertTrue(result["passed"], result["failures"])
        self.assertEqual(result["schema"], "yav.bench.tasks.v1")
        self.assertEqual(result["kind"], "compare")
        self.assertEqual(result["baseline_kind"], "probe")
        self.assertEqual(result["candidate_kind"], "probe")
        self.assertEqual(result["max_regression_percent"], 20.0)
        self.assertEqual(result["failures"], [])
        latency = [
            check for check in result["checks"] if check["check"] == "p50_elapsed_ms"
        ]
        self.assertEqual(len(latency), 1)
        self.assertTrue(latency[0]["passed"])
        self.assertEqual(latency[0]["delta_percent"], 20.0)
        self.assertEqual(latency[0]["kind"], "ax-dump")

        over = self.make_probe_report(
            [self.probe_task(make_ax_dump(), "ax-dump", "dump", elapsed_ms=120.01, exit_code=0)]
        )
        result = task_bench.compare_reports(base, over)
        self.assertFalse(result["passed"])
        self.assertTrue(
            any("p50_elapsed_ms" in failure for failure in result["failures"]),
            result["failures"],
        )
        self.assertGreater(result["summary"]["failed_checks"], 0)

        relaxed = task_bench.compare_reports(base, over, 25.0)
        self.assertTrue(relaxed["passed"], relaxed["failures"])

        multi_base = self.make_probe_report(
            [
                self.probe_task(make_ax_dump(), "ax-dump", "a", elapsed_ms=100, exit_code=0),
                self.probe_task(make_ax_dump(), "ax-dump", "b", elapsed_ms=200, exit_code=0),
            ]
        )
        multi_cand = self.make_probe_report(
            [
                self.probe_task(make_ax_dump(), "ax-dump", "a", elapsed_ms=180, exit_code=0),
                self.probe_task(make_ax_dump(), "ax-dump", "b", elapsed_ms=180, exit_code=0),
            ]
        )
        result = task_bench.compare_reports(multi_base, multi_cand)
        self.assertTrue(result["passed"], result["failures"])
        latency = [
            check for check in result["checks"] if check["check"] == "p50_elapsed_ms"
        ][0]
        self.assertEqual(latency["baseline"], 150.0)
        self.assertEqual(latency["candidate"], 180.0)

    def test_compare_capture_zero_gaps_and_p95_p99_budget(self):
        base_payload = make_capture()
        base = self.make_probe_report(
            [self.probe_task(base_payload, "capture", "cap", exit_code=0)]
        )
        candidate_payload = make_capture()
        candidate_payload["stats"]["wall_intervals_ms"]["p95"] = 9.9
        candidate_payload["stats"]["wall_intervals_ms"]["p99"] = 11.4
        candidate = self.make_probe_report(
            [self.probe_task(candidate_payload, "capture", "cap", exit_code=0)]
        )
        result = task_bench.compare_reports(base, candidate)
        self.assertTrue(result["passed"], result["failures"])

        candidate_payload["stats"]["wall_intervals_ms"]["p95"] = 9.91
        candidate = self.make_probe_report(
            [self.probe_task(candidate_payload, "capture", "cap", exit_code=0)]
        )
        result = task_bench.compare_reports(base, candidate)
        self.assertFalse(result["passed"])
        self.assertTrue(any("p95_ms" in failure for failure in result["failures"]))

        candidate_payload = make_capture()
        candidate_payload["stats"]["wall_intervals_ms"]["p99"] = 11.41
        candidate = self.make_probe_report(
            [self.probe_task(candidate_payload, "capture", "cap", exit_code=0)]
        )
        result = task_bench.compare_reports(base, candidate)
        self.assertFalse(result["passed"])
        self.assertTrue(any("p99_ms" in failure for failure in result["failures"]))

        gap_payload = make_capture()
        gap_payload["stats"]["gap_count"] = 1
        gap_payload["stats"]["gaps"] = [{"gap_ms": 140.0}]
        candidate = self.make_probe_report(
            [self.probe_task(gap_payload, "capture", "cap", exit_code=0)]
        )
        self.assertTrue(candidate["tasks"][0]["passed"])
        result = task_bench.compare_reports(base, candidate)
        self.assertFalse(result["passed"])
        zero = [check for check in result["checks"] if check["check"] == "zero_gaps"][0]
        self.assertFalse(zero["passed"])
        self.assertEqual(zero["candidate"], 1)
        self.assertTrue(any("gap_count=1" in failure for failure in result["failures"]))

        missing_gap = make_capture()
        del missing_gap["stats"]["gap_count"]
        del missing_gap["stats"]["gaps"]
        candidate = self.make_probe_report(
            [self.probe_task(missing_gap, "capture", "cap", exit_code=0)]
        )
        result = task_bench.compare_reports(base, candidate)
        self.assertFalse(result["passed"])
        zero = [check for check in result["checks"] if check["check"] == "zero_gaps"][0]
        self.assertIn("missing candidate gap_count", zero["reason"])

        p50_only = make_capture()
        p50_only["stats"]["wall_intervals_ms"]["p50"] = 50.0
        candidate = self.make_probe_report(
            [self.probe_task(p50_only, "capture", "cap", exit_code=0)]
        )
        result = task_bench.compare_reports(base, candidate)
        self.assertTrue(result["passed"], result["failures"])

        inconsistent = make_capture()
        inconsistent["stats"]["gap_count"] = 0
        inconsistent["stats"]["gaps"] = [{"gap_ms": 150.0}]
        candidate = self.make_probe_report(
            [self.probe_task(inconsistent, "capture", "cap", exit_code=0)]
        )
        result = task_bench.compare_reports(base, candidate)
        self.assertFalse(result["passed"])
        self.assertTrue(
            any("gap records despite gap_count=0" in failure for failure in result["failures"])
        )

    def test_compare_alias_enforcement(self):
        base = self.make_probe_report(
            [
                self.probe_task(make_alias_payload(), "alias", "alias", exit_code=0),
                self.probe_task(make_capture(), "capture", "cap", exit_code=0),
            ]
        )
        bad_copy = make_alias_payload(alias=make_alias(cpu_copy_performed=True))
        cand_alias = self.make_probe_report(
            [
                self.probe_task(bad_copy, "alias", "alias", exit_code=0),
                self.probe_task(make_capture(), "capture", "cap", exit_code=0),
            ]
        )
        result = task_bench.compare_reports(base, cand_alias)
        self.assertFalse(result["passed"])
        self.assertTrue(any("cpu_copy_performed" in failure for failure in result["failures"]))
        copy_check = [
            check
            for check in result["checks"]
            if check["task"] == "alias" and check["check"] == "cpu_copy_performed"
        ][0]
        self.assertFalse(copy_check["passed"])

        bad_count = self.make_probe_report(
            [
                self.probe_task(
                    make_alias_payload(alias=make_alias(ok=False, alias_failed=1)),
                    "alias",
                    "alias",
                    exit_code=0,
                ),
                self.probe_task(make_capture(), "capture", "cap", exit_code=0),
            ]
        )
        result = task_bench.compare_reports(base, bad_count)
        self.assertFalse(result["passed"])
        self.assertTrue(any("alias_failed=1" in failure for failure in result["failures"]))
        self.assertTrue(any("alias_not_ok" in failure for failure in result["failures"]))

        bad_depth = self.make_probe_report(
            [
                self.probe_task(
                    make_alias_payload(alias=make_alias(max_concurrent_alias_textures=4)),
                    "alias",
                    "alias",
                    exit_code=0,
                ),
                self.probe_task(make_capture(), "capture", "cap", exit_code=0),
            ]
        )
        result = task_bench.compare_reports(base, bad_depth)
        self.assertFalse(result["passed"])
        self.assertTrue(any("max_concurrent_alias_textures" in f for f in result["failures"]))

        changed_pool = make_alias_payload(
            alias=make_alias(pool_depth_target=4, ring_capacity=4)
        )
        cand_pool = self.make_probe_report(
            [
                self.probe_task(changed_pool, "alias", "alias", exit_code=0),
                self.probe_task(make_capture(), "capture", "cap", exit_code=0),
            ]
        )
        self.assertTrue(cand_pool["tasks"][0]["passed"])
        result = task_bench.compare_reports(base, cand_pool)
        self.assertFalse(result["passed"])
        self.assertTrue(any("pool_depth_target changed" in f for f in result["failures"]))

        missing_alias_payload = make_alias_payload()
        del missing_alias_payload["alias"]
        cand_missing = self.make_probe_report(
            [
                self.probe_task(missing_alias_payload, "alias", "alias", exit_code=0),
                self.probe_task(make_capture(), "capture", "cap", exit_code=0),
            ]
        )
        result = task_bench.compare_reports(base, cand_missing)
        self.assertFalse(result["passed"])
        self.assertTrue(any("missing candidate alias block" in f for f in result["failures"]))

        capture_bad_alias = make_capture()
        capture_bad_alias["stats"]["alias"]["cpu_copy_performed"] = True
        cand_capture_alias = self.make_probe_report(
            [
                self.probe_task(make_alias_payload(), "alias", "alias", exit_code=0),
                self.probe_task(capture_bad_alias, "capture", "cap", exit_code=0),
            ]
        )
        self.assertTrue(cand_capture_alias["tasks"][1]["passed"])
        result = task_bench.compare_reports(base, cand_capture_alias)
        self.assertFalse(result["passed"])
        self.assertTrue(any("cap: cpu_copy_performed" in f for f in result["failures"]))

    def test_compare_ax_permission_timeout_missing_kind_and_elapsed(self):
        base = self.make_probe_report(
            [
                self.probe_task(make_ax_dump(), "ax-dump", "dump", elapsed_ms=50, exit_code=0),
                self.probe_task(make_ax_menu(), "ax-menu", "menu", elapsed_ms=20, exit_code=0),
            ]
        )
        denied = failure_payload(
            "ax-dump",
            "accessibility_not_trusted",
            exit_code=3,
            message="Accessibility permission is not granted",
            ax_trusted=False,
        )
        candidate = self.make_probe_report(
            [
                self.probe_task(denied, "ax-dump", "dump", elapsed_ms=50),
                self.probe_task(make_ax_menu(), "ax-menu", "menu", elapsed_ms=20, exit_code=0),
            ]
        )
        result = task_bench.compare_reports(base, candidate)
        self.assertFalse(result["passed"])
        self.assertTrue(
            any("permission_regression" in failure for failure in result["failures"])
        )
        self.assertTrue(any("task_passed" in failure for failure in result["failures"]))

        timeout = failure_payload(
            "ax-menu",
            "ax_timeout",
            exit_code=1,
            message="AX messaging timed out",
            ax_trusted=True,
        )
        candidate = self.make_probe_report(
            [
                self.probe_task(make_ax_dump(), "ax-dump", "dump", elapsed_ms=50, exit_code=0),
                self.probe_task(timeout, "ax-menu", "menu", elapsed_ms=20),
            ]
        )
        result = task_bench.compare_reports(base, candidate)
        self.assertTrue(any("timeout_regression" in failure for failure in result["failures"]))

        same_failure_base = self.make_probe_report(
            [
                self.probe_task(denied, "ax-dump", "dump", elapsed_ms=50),
                self.probe_task(make_ax_menu(), "ax-menu", "menu", elapsed_ms=20, exit_code=0),
            ]
        )
        result = task_bench.compare_reports(same_failure_base, candidate)
        permission_check = [
            check
            for check in result["checks"]
            if check["task"] == "dump" and check["check"] == "permission_regression"
        ][0]
        self.assertTrue(permission_check["passed"])
        self.assertIn("candidate task failed", " ".join(result["failures"]))

        missing = self.make_probe_report(
            [self.probe_task(make_ax_dump(), "ax-dump", "dump", elapsed_ms=50, exit_code=0)]
        )
        result = task_bench.compare_reports(base, missing)
        self.assertFalse(result["passed"])
        self.assertTrue(any("missing candidate task 'menu'" in f for f in result["failures"]))
        self.assertEqual(result["summary"]["missing_candidate_tasks"], ["menu"])

        kind_mismatch = self.make_probe_report(
            [
                self.probe_task(make_ax_menu(), "ax-menu", "dump", elapsed_ms=50, exit_code=0),
                self.probe_task(make_ax_menu(), "ax-menu", "menu", elapsed_ms=20, exit_code=0),
            ]
        )
        result = task_bench.compare_reports(base, kind_mismatch)
        self.assertFalse(result["passed"])
        self.assertTrue(any("kind mismatch" in failure for failure in result["failures"]))

        no_elapsed = self.make_probe_report(
            [
                self.probe_task(make_ax_dump(), "ax-dump", "dump", exit_code=0),
                self.probe_task(make_ax_menu(), "ax-menu", "menu", elapsed_ms=20, exit_code=0),
            ]
        )
        result = task_bench.compare_reports(base, no_elapsed)
        self.assertFalse(result["passed"])
        self.assertTrue(
            any("missing candidate elapsed_ms for kind ax-dump" in f for f in result["failures"])
        )

    def mcp_report_for(self, result_text, elapsed_ms, *, usage=None, extra_lines=()):
        lines = [req(1, "tools/call")]
        response = resp(1, result_text)
        if usage is not None:
            response["usage"] = usage
        lines.append(response)
        lines.extend(extra_lines)
        text = transcript_lines(*lines)
        return task_bench.parse_mcp_transcript(text, task="task", elapsed_ms=elapsed_ms)

    def test_compare_mcp_time_and_token_budgets(self):
        base = self.mcp_report_for("x" * 40, 1000.0)
        at_boundary = self.mcp_report_for("x" * 48, 1200.0)
        result = task_bench.compare_reports(base, at_boundary)
        self.assertTrue(result["passed"], result["failures"])
        tokens_check = [
            check for check in result["checks"] if check["check"] == "estimated_tokens"
        ][0]
        self.assertEqual(tokens_check["baseline"], 10)
        self.assertEqual(tokens_check["candidate"], 12)
        self.assertEqual(tokens_check["delta_percent"], 20.0)

        slow = self.mcp_report_for("x" * 40, 1200.01)
        result = task_bench.compare_reports(base, slow)
        self.assertFalse(result["passed"])
        self.assertTrue(any("elapsed_ms" in failure for failure in result["failures"]))

        many_tokens = self.mcp_report_for("x" * 49, 1000.0)
        result = task_bench.compare_reports(base, many_tokens)
        self.assertFalse(result["passed"])
        self.assertTrue(any("estimated_tokens" in failure for failure in result["failures"]))

        no_elapsed = task_bench.parse_mcp_transcript(
            transcript_lines(req(1, "tools/call"), resp(1, "x" * 40)), task="task"
        )
        result = task_bench.compare_reports(base, no_elapsed)
        self.assertFalse(result["passed"])
        self.assertTrue(any("missing candidate value" in f for f in result["failures"]))

    def test_compare_mcp_reported_tokens_and_failure_retry_observation(self):
        base = self.mcp_report_for("x" * 40, 500.0, usage={"output_tokens": 100})
        cand_ok = self.mcp_report_for("x" * 40, 500.0, usage={"output_tokens": 120})
        result = task_bench.compare_reports(base, cand_ok)
        self.assertTrue(result["passed"], result["failures"])
        reported = [
            check for check in result["checks"] if check["check"] == "reported_tokens"
        ]
        self.assertEqual(len(reported), 1)
        self.assertTrue(reported[0]["passed"])

        cand_high = self.mcp_report_for("x" * 40, 500.0, usage={"output_tokens": 121})
        result = task_bench.compare_reports(base, cand_high)
        self.assertFalse(result["passed"])
        self.assertTrue(any("reported_tokens" in failure for failure in result["failures"]))

        noisy_lines = [
            req(2, "tools/call", {"name": "echo"}),
            resp(2, {"content": [], "isError": True}),
            req(3, "tools/call", {"name": "echo"}),
            resp(3, {"content": [], "isError": False}),
        ]
        noisy_base = self.mcp_report_for("x" * 400, 500.0)
        noisy = self.mcp_report_for("x" * 400, 500.0, extra_lines=noisy_lines)
        self.assertFalse(noisy["tasks"][0]["passed"])
        result = task_bench.compare_reports(noisy_base, noisy)
        self.assertTrue(result["passed"], result["failures"])
        self.assertEqual(result["observed"]["candidate_failure_count"], 1)
        self.assertEqual(result["observed"]["candidate_retry_count"], 1)
        self.assertEqual(result["observed"]["candidate_failed_tasks"], ["task"])

    def test_compare_validation_usage_errors(self):
        probe = self.make_probe_report(
            [self.probe_task(make_ax_dump(), "ax-dump", "dump", elapsed_ms=10, exit_code=0)]
        )
        mcp = task_bench.parse_mcp_transcript(
            transcript_lines(req(1, "ping"), resp(1, "pong")), task="t", elapsed_ms=5
        )
        with self.assertRaises(task_bench.UsageError):
            task_bench.compare_reports(probe, mcp)
        with self.assertRaises(task_bench.UsageError):
            task_bench.compare_reports(probe, probe, -1)
        bad_schema = copy.deepcopy(probe)
        bad_schema["schema"] = "wrong"
        with self.assertRaises(task_bench.UsageError):
            task_bench.compare_reports(bad_schema, probe)
        empty = copy.deepcopy(probe)
        empty["tasks"] = []
        with self.assertRaises(task_bench.UsageError):
            task_bench.compare_reports(empty, probe)
        duplicate = copy.deepcopy(probe)
        duplicate["tasks"].append(copy.deepcopy(duplicate["tasks"][0]))
        with self.assertRaises(task_bench.UsageError):
            task_bench.compare_reports(duplicate, probe)


class CliTests(unittest.TestCase):
    def test_cli_help_and_subcommand_help(self):
        for args in (
            ("--help",),
            ("probe", "--help"),
            ("mcp", "--help"),
            ("compare", "--help"),
        ):
            with self.subTest(args=args):
                result = run_cli(*args)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("usage: task_bench.py", result.stdout)
        self.assertIn("yav.bench.tasks.v1", run_cli("--help").stdout)
        self.assertIn("estimated_tokens", run_cli("--help").stdout)
        self.assertIn("capture", run_cli("probe", "--help").stdout)

    def test_cli_probe_single_json_text_out_and_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            capture_path = directory / "capture.json"
            capture_path.write_text(json.dumps(make_capture()), encoding="utf-8")
            result = run_cli(
                "probe",
                "--kind",
                "capture",
                "--file",
                str(capture_path),
                "--task",
                "cap",
                "--elapsed-ms",
                "15",
                "--json",
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(len(result.stdout.splitlines()), 1)
            report = json.loads(result.stdout)
            self.assertEqual(report["schema"], "yav.bench.tasks.v1")
            self.assertEqual(report["kind"], "probe")
            self.assertEqual(report["tasks"][0]["task"], "cap")
            self.assertEqual(report["tasks"][0]["elapsed_ms"], 15.0)
            self.assertTrue(report["tasks"][0]["passed"])

            text_result = run_cli(
                "probe", "--kind", "capture", "--file", str(capture_path), "--task", "cap"
            )
            self.assertEqual(text_result.returncode, 0, text_result.stderr)
            self.assertIn("probe report", text_result.stdout)
            self.assertIn("cap", text_result.stdout)

            out_path = directory / "report.json"
            out_result = run_cli(
                "probe",
                "--kind",
                "capture",
                "--file",
                str(capture_path),
                "--out",
                str(out_path),
            )
            self.assertEqual(out_result.returncode, 0, out_result.stderr)
            self.assertTrue(out_path.exists())
            self.assertEqual(
                json.loads(out_path.read_text(encoding="utf-8"))["kind"], "probe"
            )

            missing_args = run_cli("probe", "--file", str(capture_path))
            self.assertEqual(missing_args.returncode, 2)
            self.assertIn("task_bench.py: error:", missing_args.stderr)
            negative = run_cli(
                "probe",
                "--kind",
                "capture",
                "--file",
                str(capture_path),
                "--elapsed-ms",
                "-1",
                "--json",
            )
            self.assertEqual(negative.returncode, 2)
            self.assertIn("non-negative", negative.stderr)

            bad_json = directory / "bad.json"
            bad_json.write_text("{broken", encoding="utf-8")
            bad = run_cli("probe", "--kind", "ax-dump", "--file", str(bad_json), "--json")
            self.assertEqual(bad.returncode, 1)
            self.assertIn("task_bench.py: error:", bad.stderr)

            bad_kind = run_cli("probe", "--kind", "nope", "--file", str(capture_path))
            self.assertEqual(bad_kind.returncode, 2)

    def test_cli_probe_manifest_sidecar_and_ordering(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            (directory / "capture.json").write_text(
                json.dumps(make_capture()), encoding="utf-8"
            )
            (directory / "dump.json").write_text(
                json.dumps(make_ax_dump()), encoding="utf-8"
            )
            (directory / "dump.json.exit").write_text("0", encoding="utf-8")
            entries = [
                {
                    "task": "z-capture",
                    "kind": "capture",
                    "file": "capture.json",
                    "elapsed_ms": 14,
                },
                {"task": "a-dump", "kind": "ax-dump", "file": "dump.json"},
            ]
            manifest = directory / "runs.json"
            manifest.write_text(json.dumps(entries), encoding="utf-8")
            result = run_cli("probe", "--manifest", str(manifest), "--json")
            self.assertEqual(result.returncode, 0, result.stderr)
            report = json.loads(result.stdout)
            self.assertEqual(
                [task["task"] for task in report["tasks"]], ["a-dump", "z-capture"]
            )
            dump_task = report["tasks"][0]
            self.assertEqual(dump_task["exit_code"], 0)
            self.assertEqual(dump_task["exit_code_source"], "sidecar")
            capture_task = report["tasks"][1]
            self.assertEqual(capture_task["elapsed_ms"], 14.0)
            self.assertEqual(capture_task["details"]["elapsed_ms_source"], "supplied")
            self.assertEqual(report["summary"]["task_count"], 2)
            self.assertEqual(report["summary"]["passed"], 2)

            reversed_manifest = directory / "runs-reversed.json"
            reversed_manifest.write_text(json.dumps(list(reversed(entries))), encoding="utf-8")
            reversed_result = run_cli(
                "probe", "--manifest", str(reversed_manifest), "--json"
            )
            self.assertEqual(reversed_result.returncode, 0, reversed_result.stderr)
            self.assertEqual(result.stdout, reversed_result.stdout)

            manifest_with_exit = [
                {
                    "task": "a-dump",
                    "kind": "ax-dump",
                    "file": "dump.json",
                    "exit_code": 1,
                }
            ]
            manifest.write_text(json.dumps(manifest_with_exit), encoding="utf-8")
            result = run_cli("probe", "--manifest", str(manifest), "--json")
            self.assertEqual(result.returncode, 0, result.stderr)
            task = json.loads(result.stdout)["tasks"][0]
            self.assertEqual(task["exit_code"], 1)
            self.assertEqual(task["exit_code_source"], "supplied")
            self.assertFalse(task["passed"])

            duplicate_entries = [
                {"task": "dup", "kind": "capture", "file": "capture.json"},
                {"task": "dup", "kind": "ax-dump", "file": "dump.json"},
            ]
            manifest.write_text(json.dumps(duplicate_entries), encoding="utf-8")
            dup = run_cli("probe", "--manifest", str(manifest), "--json")
            self.assertEqual(dup.returncode, 2)

            manifest.write_text(json.dumps([{"kind": "capture", "file": "capture.json"}] * 0))
            empty = run_cli("probe", "--manifest", str(manifest), "--json")
            self.assertEqual(empty.returncode, 2)

            mixed = run_cli(
                "probe", "--manifest", str(manifest), "--file", "capture.json"
            )
            self.assertEqual(mixed.returncode, 2)

    def test_cli_mcp_single_manifest_and_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            transcript = directory / "one.jsonl"
            transcript.write_text(
                transcript_lines(
                    req(1, "tools/call"),
                    resp(1, "abcd"),
                    req(2, "tools/call"),
                    resp(2, "abcde"),
                ),
                encoding="utf-8",
            )
            result = run_cli(
                "mcp",
                "--file",
                str(transcript),
                "--task",
                "one",
                "--elapsed-ms",
                "50",
                "--json",
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(len(result.stdout.splitlines()), 1)
            report = json.loads(result.stdout)
            self.assertEqual(report["schema"], "yav.bench.tasks.v1")
            self.assertEqual(report["kind"], "mcp")
            task = report["tasks"][0]
            self.assertEqual(task["task"], "one")
            self.assertEqual(task["elapsed_ms"], 50.0)
            self.assertEqual(task["metrics"]["response_chars"], 9)
            self.assertEqual(task["metrics"]["estimated_tokens"], 3)

            human = run_cli("mcp", "--file", str(transcript), "--task", "one")
            self.assertEqual(human.returncode, 0, human.stderr)
            self.assertIn("mcp report", human.stdout)

            second = directory / "two.jsonl"
            second.write_text(
                "not json\n"
                + transcript_lines(
                    {"kind": "task_start", "task": "two", "ts_ms": 10},
                    req(1, "ping"),
                    resp(1, "pong"),
                    {"kind": "task_end", "task": "two", "ts_ms": 60},
                ),
                encoding="utf-8",
            )
            manifest = directory / "transcripts.json"
            manifest.write_text(
                json.dumps(
                    [
                        {"task": "one", "file": "one.jsonl", "elapsed_ms": 50},
                        {"file": "two.jsonl"},
                    ]
                ),
                encoding="utf-8",
            )
            combined = run_cli("mcp", "--manifest", str(manifest), "--json")
            self.assertEqual(combined.returncode, 0, combined.stderr)
            report = json.loads(combined.stdout)
            self.assertEqual([task["task"] for task in report["tasks"]], ["one", "two"])
            self.assertEqual(report["tasks"][1]["elapsed_ms"], 50.0)
            self.assertEqual(report["summary"]["malformed_lines"], 1)
            self.assertEqual(report["summary"]["task_count"], 2)

            dup_manifest = [
                {"task": "same", "file": "one.jsonl"},
                {"task": "same", "file": "two.jsonl"},
            ]
            manifest.write_text(json.dumps(dup_manifest), encoding="utf-8")
            dup = run_cli("mcp", "--manifest", str(manifest), "--json")
            self.assertEqual(dup.returncode, 2)

            multi = directory / "multi.jsonl"
            multi.write_text(
                transcript_lines(
                    {"kind": "task_start", "task": "a", "ts_ms": 0},
                    req(1, "ping"),
                    resp(1, "pong"),
                    {"kind": "task_end", "task": "a", "ts_ms": 5},
                    {"kind": "task_start", "task": "b", "ts_ms": 10},
                    req(2, "ping"),
                    resp(2, "pong"),
                    {"kind": "task_end", "task": "b", "ts_ms": 20},
                ),
                encoding="utf-8",
            )
            multi_elapsed = run_cli(
                "mcp", "--file", str(multi), "--elapsed-ms", "10", "--json"
            )
            self.assertEqual(multi_elapsed.returncode, 2)
            self.assertIn("single task", multi_elapsed.stderr)

            bad = directory / "bad.jsonl"
            bad.write_text("not json\n", encoding="utf-8")
            malformed = run_cli("mcp", "--file", str(bad), "--json")
            self.assertEqual(malformed.returncode, 1)
            self.assertIn("task_bench.py: error:", malformed.stderr)

            no_file = run_cli("mcp", "--json")
            self.assertEqual(no_file.returncode, 2)

    def test_cli_compare_exit_codes_and_json_contract(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            base_path = directory / "base.json"
            pass_path = directory / "pass.json"
            fail_path = directory / "fail.json"
            mcp_path = directory / "mcp.json"
            base = task_bench.build_probe_report(
                [
                    task_bench.summarize_probe(
                        make_ax_dump(), "ax-dump", task="dump", elapsed_ms=100, exit_code=0
                    )
                ]
            )
            passing = task_bench.build_probe_report(
                [
                    task_bench.summarize_probe(
                        make_ax_dump(), "ax-dump", task="dump", elapsed_ms=120, exit_code=0
                    )
                ]
            )
            failing = task_bench.build_probe_report(
                [
                    task_bench.summarize_probe(
                        make_ax_dump(), "ax-dump", task="dump", elapsed_ms=121, exit_code=0
                    )
                ]
            )
            base_path.write_text(task_bench.dump_json(base), encoding="utf-8")
            pass_path.write_text(task_bench.dump_json(passing), encoding="utf-8")
            fail_path.write_text(task_bench.dump_json(failing), encoding="utf-8")
            mcp = task_bench.parse_mcp_transcript(
                transcript_lines(req(1, "ping"), resp(1, "pong")), task="t", elapsed_ms=5
            )
            mcp_path.write_text(task_bench.dump_json(mcp), encoding="utf-8")

            passed = run_cli(
                "compare",
                "--baseline",
                str(base_path),
                "--candidate",
                str(pass_path),
                "--json",
            )
            self.assertEqual(passed.returncode, 0, passed.stderr)
            self.assertEqual(len(passed.stdout.splitlines()), 1)
            result = json.loads(passed.stdout)
            self.assertEqual(result["schema"], "yav.bench.tasks.v1")
            self.assertEqual(result["kind"], "compare")
            self.assertTrue(result["passed"])
            self.assertEqual(result["failures"], [])
            self.assertEqual(result["observed"]["candidate_failed_tasks"], [])

            failed = run_cli(
                "compare",
                "--baseline",
                str(base_path),
                "--candidate",
                str(fail_path),
                "--json",
            )
            self.assertEqual(failed.returncode, 1, failed.stderr)
            result = json.loads(failed.stdout)
            self.assertFalse(result["passed"])
            self.assertTrue(result["failures"])
            self.assertTrue(
                any("p50_elapsed_ms" in failure for failure in result["failures"])
            )

            failed_text = run_cli(
                "compare", "--baseline", str(base_path), "--candidate", str(fail_path)
            )
            self.assertEqual(failed_text.returncode, 1)
            self.assertIn("compare: FAIL", failed_text.stdout)
            self.assertIn("failures:", failed_text.stdout)

            repeated = run_cli(
                "compare",
                "--baseline",
                str(base_path),
                "--candidate",
                str(pass_path),
                "--json",
            )
            self.assertEqual(passed.stdout, repeated.stdout)
            self.assertEqual(run_cli("compare", "--help").returncode, 0)

            kind_mismatch = run_cli(
                "compare",
                "--baseline",
                str(base_path),
                "--candidate",
                str(mcp_path),
                "--json",
            )
            self.assertEqual(kind_mismatch.returncode, 2)
            self.assertIn("same kind", kind_mismatch.stderr)

            missing = run_cli(
                "compare",
                "--baseline",
                str(base_path),
                "--candidate",
                str(directory / "missing.json"),
                "--json",
            )
            self.assertEqual(missing.returncode, 2)

            bad_percent = run_cli(
                "compare",
                "--baseline",
                str(base_path),
                "--candidate",
                str(pass_path),
                "--max-regression-percent",
                "-5",
                "--json",
            )
            self.assertEqual(bad_percent.returncode, 2)
            self.assertIn("non-negative", bad_percent.stderr)

            bad_report = directory / "bad-report.json"
            bad_report.write_text('{"schema":"wrong"}', encoding="utf-8")
            invalid = run_cli(
                "compare",
                "--baseline",
                str(bad_report),
                "--candidate",
                str(pass_path),
                "--json",
            )
            self.assertEqual(invalid.returncode, 2)

            malformed_report = directory / "malformed-report.json"
            malformed_report.write_text("{broken", encoding="utf-8")
            malformed = run_cli(
                "compare",
                "--baseline",
                str(malformed_report),
                "--candidate",
                str(pass_path),
                "--json",
            )
            self.assertEqual(malformed.returncode, 2)

            out_path = directory / "compare.json"
            out_result = run_cli(
                "compare",
                "--baseline",
                str(base_path),
                "--candidate",
                str(pass_path),
                "--out",
                str(out_path),
            )
            self.assertEqual(out_result.returncode, 0, out_result.stderr)
            self.assertEqual(
                json.loads(out_path.read_text(encoding="utf-8"))["kind"], "compare"
            )

    def test_cli_determinism_probe_and_mcp(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            capture_path = directory / "capture.json"
            capture_path.write_text(json.dumps(make_capture()), encoding="utf-8")
            args = (
                "probe",
                "--kind",
                "capture",
                "--file",
                str(capture_path),
                "--elapsed-ms",
                "22.5",
                "--json",
            )
            first = run_cli(*args)
            second = run_cli(*args)
            self.assertEqual(first.returncode, 0, first.stderr)
            self.assertEqual(first.stdout, second.stdout)

            transcript = directory / "transcript.jsonl"
            transcript.write_text(
                transcript_lines(
                    {"kind": "task_start", "task": "t", "ts_ms": 100},
                    req(1, "ping"),
                    resp(1, "pong"),
                    {"kind": "task_end", "task": "t", "ts_ms": 160},
                ),
                encoding="utf-8",
            )
            first_mcp = run_cli("mcp", "--file", str(transcript), "--json")
            second_mcp = run_cli("mcp", "--file", str(transcript), "--json")
            self.assertEqual(first_mcp.returncode, 0, first_mcp.stderr)
            self.assertEqual(first_mcp.stdout, second_mcp.stdout)


if __name__ == "__main__":
    unittest.main()
