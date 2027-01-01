#!/usr/bin/env python3
"""Task-level benchmark harness for the yav workspace (Gate 2).

Standard library only; runs on Windows, Linux and other Python 3.11 hosts.
It normalizes probe JSON, MCP JSON-RPC stdio transcripts and compares
candidate runs against a baseline. No probe binary is invoked here: the
harness parses recorded artifacts and optional externally measured wall time
(manifest/CLI ``--elapsed-ms``) or a ``*.exit`` sidecar for exit codes.

Commands
--------

    python yav/bench/task_bench.py probe --kind KIND --file FILE
        [--task LABEL] [--elapsed-ms N] [--exit-code N] [--out FILE] [--json]
    python yav/bench/task_bench.py probe --manifest RUNS.json
        [--out FILE] [--json]
    python yav/bench/task_bench.py mcp --file TRANSCRIPT.jsonl
        [--task NAME] [--elapsed-ms N] [--out FILE] [--json]
    python yav/bench/task_bench.py mcp --manifest TRANSCRIPTS.json
        [--out FILE] [--json]
    python yav/bench/task_bench.py compare --baseline BASE.json
        --candidate CAND.json [--max-regression-percent 20]
        [--out FILE] [--json]

``--kind`` is one of ``capture``, ``alias``, ``ax-dump``, ``ax-menu``,
``ax-press``, ``ax-resize``, ``bg-input``. A probe manifest is a JSON list of
objects ``{task, kind, file, elapsed_ms, exit_code}`` (``task`` defaults to
``kind``, other fields optional). An MCP manifest is a JSON list of objects
``{task, file, elapsed_ms}`` (``task`` forces a single label for that
transcript, ``elapsed_ms`` overrides wall time when it resolves to one task).

Exit codes: ``0`` success / comparison pass, ``1`` runtime/input failure or
comparison budget failure, ``2`` usage or invalid configuration.

Schemas
-------

All JSON reports use schema ``yav.bench.tasks.v1``.

Probe report (``kind: "probe"``)::

    {"schema": "yav.bench.tasks.v1", "kind": "probe",
     "tasks": [TASK, ...], "summary": {...}}

Each probe TASK has: ``task``, ``kind``, ``command``, ``ok``, ``passed``,
``exit_code``, ``exit_code_source``, ``elapsed_ms``, ``error``,
``error_category`` (``permission``, ``timeout``, ``error`` or ``null``),
``failure_reasons`` (sorted list), ``metrics`` (flat numeric counters and
latency statistics) and ``details`` (bounded kind-specific summary).

* capture: metrics ``samples``, ``frames``, ``empty_samples``,
  ``distinct_frame_checksums``, ``gap_count``, ``gap_threshold_ms``,
  ``p50_ms``/``p95_ms``/``p99_ms``, alias counters when present. Percentiles
  come from ``stats.wall_intervals_ms`` (preferred) or
  ``stats.pts_intervals_ms`` (``stats.pt_intervals_ms`` and
  ``stats.interval_stats`` are accepted fallbacks); each may be the probe's
  summary object (``p50``/``p95``/``p99``) or a numeric list (percentiles
  computed with linear interpolation and rounded to 3 decimals).
  ``details`` holds ``interval_source``, bounded ``gaps`` records and an
  ``alias`` object.
* alias: metrics ``frames``, ``samples``, ``empty_samples``, ``alias_ok``,
  ``alias_failed``, ``max_concurrent_alias_textures``,
  ``pool_depth_target``, ``ring_capacity``, ``distinct_aliases``. ``passed``
  requires probe ``ok``/exit 0 plus ``alias.ok == true``,
  ``alias_failed == 0`` and ``cpu_copy_performed == false``; when reported,
  a positive ``alias_ok`` count and pool depth within target are also
  required. ``details.alias`` has
  bounded fields ``present``, ``ok``, ``alias_ok_count``, ``alias_failed``,
  ``cpu_copy_performed``, ``max_concurrent_alias_textures``,
  ``pool_depth_target``, ``ring_capacity``, ``distinct_aliases``,
  ``unique_surfaces`` and ``primary_error``.
* ax-dump: metrics ``node_count``; details include ``ax_trusted``,
  ``truncated``, ``max_depth``, ``max_nodes``.
* ax-menu: metrics ``menu_count``, ``child_count``, ``nodes_used``; details
  include ``ax_trusted``, ``node_budget``, ``max_depth``, ``truncated``.
* ax-press: metrics ``visited_nodes``, ``matches_before_selected``; details
  include ``ax_trusted``, ``performed``, ``supports_press``, ``truncated``,
  ``ax_error``.
* ax-resize: metric ``window_count``; details include ``ax_trusted``,
  ``settable`` and ``set.size``/``set.position`` outcomes.
* bg-input: metric ``events_posted``; details include ``available``,
  ``resolved``, ``called``, ``post_event_preflight``, ``ax_trusted``.
  ``available: false`` with ``ok: true`` and exit 0 is a successful probe
  run. ``command_mismatch``, missing required probe fields, nonzero exit
  codes and probe errors are reported in ``failure_reasons``.
* AX kinds require ``ax_trusted == true`` for ``passed``.

``exit_code`` precedence: supplied/manifest, then a sidecar file named
``FILE.exit`` or the same stem with ``.exit`` (``exit=N``, plain integer or
JSON object with ``exit_code``), then an ``exit_code`` field inside a failure
payload.
``elapsed_ms`` precedence: supplied/manifest, then payload ``elapsed_ms`` or
``wall_ms``.

MCP report (``kind: "mcp"``)::

    {"schema": "yav.bench.tasks.v1", "kind": "mcp",
     "tasks": [TASK, ...], "summary": {...}}

Each MCP TASK has common fields (``task``, ``kind: "mcp"``, ``passed``,
``elapsed_ms``, ``error``, ``error_category``, ``failure_reasons``,
``metrics``, ``details``). Metrics are ``request_count``, ``response_count``,
``notification_count``, ``matched_response_count``,
``unmatched_response_count``, ``result_count``, ``error_count``,
``tool_error_count``, ``failure_count``, ``retry_count``,
``pending_request_count``, ``response_chars``, ``estimated_tokens`` and
optional ``reported_tokens``.

Transcript lines are JSON objects (or arrays of objects) per line:
JSON-RPC requests have ``method`` and ``id``; notifications have ``method``
without ``id``; responses have ``id`` and ``result`` or non-null ``error``.
Requests are matched to responses by ``id``. A request whose
``(method, params)`` repeats in a task counts as a retry. A result with
``isError: true`` counts as a tool error; ``failure_count`` is
``error_count + tool_error_count``. ``passed`` requires no failures, no
pending requests and no unmatched responses.

Task grouping uses optional wrapper metadata on any line: ``task`` and/or
``_meta.task``, ``ts_ms``/``_meta.ts_ms`` and
``elapsed_ms``/``_meta.elapsed_ms``. Wrapper entries are objects with
``kind`` in ``task_start|start|task_begin``,
``task_end|end|task_finish`` or
``task_meta|meta|task|summary|task_summary``; messages may also be wrapped
under ``message``. ``--task NAME`` forces the whole transcript into one task.
Without markers all messages belong to task ``default``.

Task wall time precedence: supplied ``--elapsed-ms``/manifest value, then
task-end/meta ``elapsed_ms``, then the ``ts_ms`` span when at least two
timestamps exist, then the sum of per-message ``elapsed_ms`` values, else
``null``. Supplied elapsed time is rejected when it would apply to multiple
tasks.

Token proxy: ``response_chars`` is the sum of character lengths of each
response's payload text -- a string result or error string counts as-is,
anything else counts as canonical compact JSON (sorted keys,
``ensure_ascii=False``). ``estimated_tokens = ceil(response_chars / 4)``,
computed as ``(response_chars + 3) // 4``. When a line or response records
explicit token usage (``tokens``, ``token_count``, ``output_tokens``,
``total_tokens`` or ``usage`` on the wrapper, ``_meta`` or response), the
first such value per line is summed into ``reported_tokens``; it is omitted
when no line records usage. A malformed JSON line increments
``summary.malformed_lines``; unrecognized entries increment
``summary.ignored_lines``; a transcript with no valid message or marker is
an input error.

Comparison report (``kind: "compare"``)::

    {"schema": "yav.bench.tasks.v1", "kind": "compare",
     "passed": bool, "baseline_kind": "probe"|"mcp",
     "candidate_kind": "probe"|"mcp", "max_regression_percent": 20.0,
     "checks": [{"task": ..., "check": ..., "passed": bool, ...}],
     "failures": [...], "observed": {...}, "summary": {...}}

Both inputs must be probe reports or both MCP reports with unique task
names; tasks are matched by ``task``. Candidate tasks must pass; candidate
permission/timeout errors that the baseline did not have fail.
Probe capture tasks require candidate ``gap_count == 0``, and candidate
``p95_ms``/``p99_ms`` within +max% of baseline; alias objects (alias tasks,
and capture tasks when either side has them) must report ``ok: true``,
``alias_failed: 0``, ``cpu_copy_performed: false``; when a pool depth target
is reported, max concurrent textures must fit it and the target must match
the baseline. AX/input kinds
compare the p50 of ``elapsed_ms`` per kind against +max%. MCP tasks compare
``elapsed_ms``, ``estimated_tokens`` and, when both sides recorded it,
``reported_tokens`` against +max%; failures and retries are reported under
``observed`` rather than folded into the time/token budget.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path
from typing import Any

SCHEMA = "yav.bench.tasks.v1"
REPORT_KINDS = ("probe", "mcp")
PROBE_KINDS = (
    "capture",
    "alias",
    "ax-dump",
    "ax-menu",
    "ax-press",
    "ax-resize",
    "bg-input",
)
AX_TRUSTED_KINDS = ("ax-dump", "ax-menu", "ax-press", "ax-resize")
LATENCY_KINDS = ("ax-dump", "ax-menu", "ax-press", "ax-resize", "bg-input")
EXPECTED_COMMANDS = {
    "capture": "capture-window",
    "alias": "alias-test",
    "ax-dump": "ax-dump",
    "ax-menu": "ax-menu",
    "ax-press": "ax-press",
    "ax-resize": "ax-resize",
    "bg-input": "bg-input",
}
DEFAULT_MAX_REGRESSION_PERCENT = 20.0
MAX_DETAIL_LIST = 8
MCP_START_KINDS = ("task_start", "start", "task_begin")
MCP_END_KINDS = ("task_end", "end", "task_finish")
MCP_META_KINDS = ("task_meta", "meta", "task", "summary", "task_summary")
MCP_TOKEN_KEYS = ("tokens", "token_count", "output_tokens", "total_tokens")
MCP_USAGE_KEYS = ("output_tokens", "total_tokens", "tokens", "token_count")


class BenchError(RuntimeError):
    """Runtime or input failure; main() prints it and returns 1."""


class UsageError(BenchError):
    """Invalid CLI usage or configuration; main() prints it and returns 2."""


# ---------------------------------------------------------------------------
# Generic helpers
# ---------------------------------------------------------------------------


def _is_number(value: Any) -> bool:
    return (
        isinstance(value, (int, float))
        and not isinstance(value, bool)
        and math.isfinite(float(value))
    )


def _num_or_none(value: Any) -> int | float | None:
    return value if _is_number(value) else None


def _int_or_none(value: Any) -> int | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    if isinstance(value, int):
        return value
    if math.isfinite(value) and value.is_integer():
        return int(value)
    return None


def _bool_or_none(value: Any) -> bool | None:
    return value if isinstance(value, bool) else None


def _str_or_none(value: Any) -> str | None:
    if isinstance(value, str):
        text = value.strip()
        if text:
            return text
    return None


def _truncate(value: str, limit: int = 160) -> str:
    return value if len(value) <= limit else value[: limit - 3] + "..."


def _validate_elapsed(value: Any, label: str = "--elapsed-ms") -> float | None:
    if value is None:
        return None
    if not _is_number(value) or float(value) < 0:
        raise UsageError(f"{label} must be a non-negative finite number")
    return float(value)


def _validate_max_percent(value: Any) -> float:
    if not _is_number(value) or float(value) < 0:
        raise UsageError("--max-regression-percent must be a non-negative finite number")
    return float(value)


def canonical_json(value: Any) -> str:
    """Compact canonical JSON used for deterministic text/token measurement."""

    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def dump_json(payload: Any) -> str:
    """Serialize a report as deterministic compact single-line JSON."""

    return json.dumps(payload, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def write_json_file(path: Path, payload: Any) -> None:
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(dump_json(payload) + "\n", encoding="utf-8")
    except OSError as exc:
        raise BenchError(f"cannot write {path}: {exc}") from exc


def _read_text(path: Path, label: str) -> str:
    try:
        return path.read_text(encoding="utf-8")
    except OSError as exc:
        raise BenchError(f"cannot read {label} {path}: {exc}") from exc


def _load_json_file(path: Path, label: str) -> Any:
    text = _read_text(path, label)
    try:
        return json.loads(text)
    except json.JSONDecodeError as exc:
        raise BenchError(f"cannot parse {label} {path}: {exc}") from exc


def percentile(values: list[float], quantile: float) -> float | None:
    """Linear-interpolation percentile (deterministic, copies input)."""

    ordered = sorted(float(v) for v in values)
    if not ordered:
        return None
    if len(ordered) == 1:
        return ordered[0]
    rank = (len(ordered) - 1) * quantile
    low = int(math.floor(rank))
    high = int(math.ceil(rank))
    if low == high:
        return ordered[low]
    fraction = rank - low
    return ordered[low] + (ordered[high] - ordered[low]) * fraction


def _percentiles_from_list(value: Any) -> dict[str, float]:
    if not isinstance(value, list):
        return {}
    numbers = [float(v) for v in value if _is_number(v)]
    if not numbers:
        return {}
    result: dict[str, float] = {}
    for key, quantile in (("p50", 0.50), ("p95", 0.95), ("p99", 0.99)):
        computed = percentile(numbers, quantile)
        if computed is not None:
            result[key] = round(computed, 3)
    return result


def _interval_percentiles(value: Any) -> dict[str, float]:
    if isinstance(value, dict):
        reported: dict[str, float] = {}
        for key in ("p50", "p95", "p99"):
            number = _num_or_none(value.get(key))
            if number is not None:
                reported[key] = number
        if reported:
            return reported
        for list_key in ("values", "intervals_ms", "samples"):
            computed = _percentiles_from_list(value.get(list_key))
            if computed:
                return computed
        return {}
    return _percentiles_from_list(value)


def _select_intervals(stats: dict[str, Any]) -> tuple[str | None, dict[str, float]]:
    candidates: list[tuple[str, dict[str, float]]] = []
    for key in ("wall_intervals_ms", "pts_intervals_ms", "pt_intervals_ms"):
        if key in stats:
            computed = _interval_percentiles(stats.get(key))
            if computed:
                candidates.append((key, computed))
    if candidates:
        best_label, best_values = candidates[0]
        for label, values in candidates[1:]:
            if len(values) > len(best_values):
                best_label, best_values = label, values
        return best_label, best_values
    fallback = _interval_percentiles(stats.get("interval_stats"))
    if fallback:
        return "interval_stats", fallback
    return None, {}


def _regression_outcome(
    baseline: int | float, candidate: int | float, max_percent: float
) -> tuple[bool, float | None, str | None]:
    if baseline < 0 or candidate < 0:
        return False, None, "negative metric value"
    if baseline == 0:
        if candidate == 0:
            return True, 0.0, None
        return False, None, f"baseline is 0 and candidate increased to {candidate}"
    delta = (float(candidate) - float(baseline)) / float(baseline) * 100.0
    rounded = round(delta, 4)
    if delta <= max_percent + 1e-9:
        return True, rounded, None
    return (
        False,
        rounded,
        f"regressed {rounded:g}% (baseline {baseline}, candidate {candidate}, "
        f"max +{max_percent:g}%)",
    )


# ---------------------------------------------------------------------------
# Probe parsing
# ---------------------------------------------------------------------------

_ALIAS_FIELD_KEYS = (
    "present",
    "ok",
    "alias_ok_count",
    "alias_failed",
    "cpu_copy_performed",
    "max_concurrent_alias_textures",
    "pool_depth_target",
    "ring_capacity",
    "distinct_aliases",
    "unique_surfaces",
    "primary_error",
)


def _extract_alias(alias: Any) -> dict[str, Any]:
    details: dict[str, Any] = {key: None for key in _ALIAS_FIELD_KEYS}
    details["present"] = isinstance(alias, dict)
    if not isinstance(alias, dict):
        return details
    details["ok"] = _bool_or_none(alias.get("ok"))
    details["alias_ok_count"] = _int_or_none(alias.get("alias_ok"))
    details["alias_failed"] = _int_or_none(alias.get("alias_failed"))
    details["cpu_copy_performed"] = _bool_or_none(alias.get("cpu_copy_performed"))
    details["max_concurrent_alias_textures"] = _int_or_none(
        alias.get("max_concurrent_alias_textures")
    )
    details["pool_depth_target"] = _int_or_none(alias.get("pool_depth_target"))
    details["ring_capacity"] = _int_or_none(alias.get("ring_capacity"))
    details["distinct_aliases"] = _int_or_none(alias.get("distinct_aliases"))
    details["unique_surfaces"] = _int_or_none(alias.get("unique_surfaces"))
    primary = _str_or_none(alias.get("primary_error"))
    details["primary_error"] = _truncate(primary, 120) if primary else None
    return details


def _alias_metrics(details: dict[str, Any]) -> dict[str, int]:
    metrics: dict[str, int] = {}
    mapping = (
        ("alias_ok_count", "alias_ok"),
        ("alias_failed", "alias_failed"),
        ("max_concurrent_alias_textures", "max_concurrent_alias_textures"),
        ("pool_depth_target", "pool_depth_target"),
        ("ring_capacity", "ring_capacity"),
    )
    for source, target in mapping:
        value = details.get(source)
        if value is not None:
            metrics[target] = value
    return metrics


def _alias_check_reasons(details: dict[str, Any], *, require_counts: bool) -> list[str]:
    if not details.get("present"):
        return ["missing_alias"]
    reasons: list[str] = []
    if details.get("ok") is not True:
        reasons.append("alias_not_ok")
    failed = details.get("alias_failed")
    if failed is None:
        reasons.append("missing_alias_failed")
    elif failed != 0:
        reasons.append(f"alias_failed:{failed}")
    copy = details.get("cpu_copy_performed")
    if copy is None:
        reasons.append("missing_cpu_copy_performed")
    elif copy is not False:
        reasons.append("cpu_copy_performed")
    if require_counts:
        ok_count = details.get("alias_ok_count")
        if ok_count is not None and ok_count <= 0:
            reasons.append("alias_ok_zero")
    max_concurrent = details.get("max_concurrent_alias_textures")
    target = details.get("pool_depth_target")
    capacity = details.get("ring_capacity")
    if target is not None:
        if target <= 0:
            reasons.append("pool_depth_invalid")
        elif max_concurrent is not None and max_concurrent > target:
            reasons.append("pool_depth_exceeded")
        if capacity is not None and capacity != target:
            reasons.append("pool_depth_mismatch")
    return reasons


def _extract_capture(
    payload: dict[str, Any], reasons: list[str]
) -> tuple[dict[str, Any], dict[str, Any]]:
    metrics: dict[str, Any] = {}
    details: dict[str, Any] = {
        "interval_source": None,
        "gaps": [],
        "gaps_truncated": False,
        "alias": _extract_alias(None),
    }
    stats = payload.get("stats")
    if not isinstance(stats, dict):
        reasons.append("missing_stats")
        return metrics, details
    for key in ("samples", "frames", "empty_samples", "distinct_frame_checksums"):
        value = _int_or_none(stats.get(key))
        if value is not None:
            metrics[key] = value
    source, intervals = _select_intervals(stats)
    if source is None:
        reasons.append("missing_intervals")
    else:
        details["interval_source"] = source
        for key in ("p50", "p95", "p99"):
            value = intervals.get(key)
            if value is not None:
                metrics[f"{key}_ms"] = value
    gap_count = _int_or_none(stats.get("gap_count"))
    gaps_raw = stats.get("gaps")
    if gap_count is None and isinstance(gaps_raw, list):
        gap_count = len(gaps_raw)
    if gap_count is None:
        reasons.append("missing_gap_count")
    else:
        metrics["gap_count"] = gap_count
    threshold = _num_or_none(stats.get("gap_threshold_ms"))
    if threshold is not None:
        metrics["gap_threshold_ms"] = threshold
    if isinstance(gaps_raw, list):
        records: list[dict[str, Any]] = []
        for item in gaps_raw[:MAX_DETAIL_LIST]:
            if isinstance(item, dict):
                record: dict[str, Any] = {}
                for key in ("gap_ms", "start_wall_ms", "end_wall_ms"):
                    value = _num_or_none(item.get(key))
                    if value is not None:
                        record[key] = value
                records.append(record)
            elif _is_number(item):
                records.append({"gap_ms": item})
        details["gaps"] = records
        details["gaps_truncated"] = len(gaps_raw) > MAX_DETAIL_LIST
    alias = _extract_alias(stats.get("alias"))
    details["alias"] = alias
    if alias["present"]:
        metrics.update(_alias_metrics(alias))
    observed = stats.get("observed")
    if isinstance(observed, dict):
        bounded: dict[str, Any] = {}
        for key in ("width", "height", "pixel_format"):
            value = observed.get(key)
            if isinstance(value, (str, int, float)) and not isinstance(value, bool):
                bounded[key] = value
        if bounded:
            details["observed"] = bounded
    return metrics, details


def _extract_alias_kind(
    payload: dict[str, Any], reasons: list[str]
) -> tuple[dict[str, Any], dict[str, Any]]:
    metrics: dict[str, Any] = {}
    for key in ("frames", "samples", "empty_samples"):
        value = _int_or_none(payload.get(key))
        if value is not None:
            metrics[key] = value
    alias = _extract_alias(payload.get("alias"))
    if alias["present"]:
        metrics.update(_alias_metrics(alias))
    reasons.extend(_alias_check_reasons(alias, require_counts=True))
    details: dict[str, Any] = {
        "alias": alias,
        "capture_completed": _bool_or_none(payload.get("capture_completed")),
        "alias_passed": _bool_or_none(payload.get("alias_passed")),
    }
    requested = _int_or_none(payload.get("requested_frames"))
    if requested is not None:
        details["requested_frames"] = requested
    return metrics, details


def _require_ax_trusted(payload: dict[str, Any], reasons: list[str]) -> bool | None:
    trusted = _bool_or_none(payload.get("ax_trusted"))
    if trusted is not True:
        reasons.append("ax_trusted_false" if trusted is False else "ax_trusted_missing")
    return trusted


def _extract_ax_error(value: Any) -> dict[str, Any] | None:
    if isinstance(value, dict):
        record: dict[str, Any] = {}
        code = _int_or_none(value.get("code"))
        if code is not None:
            record["code"] = code
        name = value.get("name")
        if isinstance(name, str):
            record["name"] = _truncate(name, 80)
        return record or None
    text = _str_or_none(value)
    if text:
        return {"name": _truncate(text, 80)}
    return None


def _extract_ax_dump(
    payload: dict[str, Any], reasons: list[str]
) -> tuple[dict[str, Any], dict[str, Any]]:
    trusted = _require_ax_trusted(payload, reasons)
    nodes = payload.get("nodes")
    node_count = _int_or_none(payload.get("node_count"))
    if node_count is None and isinstance(nodes, list):
        node_count = len(nodes)
    if node_count is None:
        reasons.append("missing_node_count")
    metrics: dict[str, Any] = {}
    if node_count is not None:
        metrics["node_count"] = node_count
    details = {
        "ax_trusted": trusted,
        "truncated": _bool_or_none(payload.get("truncated")),
        "max_depth": _int_or_none(payload.get("max_depth")),
        "max_nodes": _int_or_none(payload.get("max_nodes")),
        "node_count": node_count,
    }
    return metrics, details


def _extract_ax_menu(
    payload: dict[str, Any], reasons: list[str]
) -> tuple[dict[str, Any], dict[str, Any]]:
    trusted = _require_ax_trusted(payload, reasons)
    menu_bar = payload.get("menu_bar")
    metrics: dict[str, Any] = {}
    if not isinstance(menu_bar, dict):
        reasons.append("missing_menu_bar")
        details = {"ax_trusted": trusted, "menu_bar_present": False}
        return metrics, details
    menus = menu_bar.get("menus")
    menu_count = _int_or_none(menu_bar.get("menu_count"))
    if menu_count is None and isinstance(menus, list):
        menu_count = len(menus)
    if menu_count is None:
        reasons.append("missing_menu_count")
    child_count = _int_or_none(menu_bar.get("child_count"))
    nodes_used = _int_or_none(menu_bar.get("nodes_used"))
    for key, value in (
        ("menu_count", menu_count),
        ("child_count", child_count),
        ("nodes_used", nodes_used),
    ):
        if value is not None:
            metrics[key] = value
    details = {
        "ax_trusted": trusted,
        "menu_bar_present": True,
        "menu_count": menu_count,
        "child_count": child_count,
        "nodes_used": nodes_used,
        "node_budget": _int_or_none(menu_bar.get("node_budget")),
        "max_depth": _int_or_none(menu_bar.get("max_depth")),
        "truncated": _bool_or_none(menu_bar.get("truncated")),
    }
    role = _str_or_none(menu_bar.get("role"))
    if role:
        details["role"] = _truncate(role, 80)
    return metrics, details


def _extract_ax_press(
    payload: dict[str, Any], reasons: list[str]
) -> tuple[dict[str, Any], dict[str, Any]]:
    trusted = _require_ax_trusted(payload, reasons)
    performed = _bool_or_none(payload.get("performed"))
    if performed is not True:
        reasons.append("missing_performed" if performed is None else "press_not_performed")
    supports = _bool_or_none(payload.get("supports_press"))
    if supports is False:
        reasons.append("supports_press_false")
    visited = _int_or_none(payload.get("visited_nodes"))
    matches = _int_or_none(payload.get("matches_before_selected"))
    metrics: dict[str, Any] = {}
    if visited is not None:
        metrics["visited_nodes"] = visited
    if matches is not None:
        metrics["matches_before_selected"] = matches
    details = {
        "ax_trusted": trusted,
        "performed": performed,
        "supports_press": supports,
        "truncated": _bool_or_none(payload.get("truncated")),
        "visited_nodes": visited,
        "matches_before_selected": matches,
        "ax_error": _extract_ax_error(payload.get("ax_error")),
        "node_path": _str_or_none(payload.get("node_path")),
    }
    return metrics, details


def _extract_ax_resize(
    payload: dict[str, Any], reasons: list[str]
) -> tuple[dict[str, Any], dict[str, Any]]:
    trusted = _require_ax_trusted(payload, reasons)
    set_info = payload.get("set")
    metrics: dict[str, Any] = {}
    window_count = _int_or_none(payload.get("window_count"))
    if window_count is not None:
        metrics["window_count"] = window_count
    details: dict[str, Any] = {
        "ax_trusted": trusted,
        "window_count": window_count,
        "window_index": _int_or_none(payload.get("window_index")),
        "settable": {},
        "set": {},
        "effect_asserted": _bool_or_none(payload.get("effect_asserted")),
    }
    settable = payload.get("settable")
    if isinstance(settable, dict):
        bounded = {
            key: _bool_or_none(value)
            for key, value in settable.items()
            if isinstance(key, str) and isinstance(value, bool)
        }
        details["settable"] = bounded
    if not isinstance(set_info, dict):
        reasons.append("missing_set_result")
        return metrics, details
    size_out = set_info.get("size")
    size_ok: bool | None = None
    size_error: dict[str, Any] | None = None
    if isinstance(size_out, dict):
        size_ok = _bool_or_none(size_out.get("ok"))
        size_error = _extract_ax_error(size_out.get("ax_error"))
        if size_ok is not True:
            reasons.append("size_set_failed")
    else:
        reasons.append("size_set_failed")
    details["set"]["size"] = {"ok": size_ok, "ax_error": size_error}
    if size_ok is not None:
        metrics["set_size_ok"] = 1 if size_ok else 0
    if "position" in set_info:
        pos_out = set_info.get("position")
        pos_ok: bool | None = None
        pos_error: dict[str, Any] | None = None
        if isinstance(pos_out, dict):
            pos_ok = _bool_or_none(pos_out.get("ok"))
            pos_error = _extract_ax_error(pos_out.get("ax_error"))
            if pos_ok is not True:
                reasons.append("position_set_failed")
        else:
            reasons.append("position_set_failed")
        details["set"]["position"] = {"ok": pos_ok, "ax_error": pos_error}
        if pos_ok is not None:
            metrics["set_position_ok"] = 1 if pos_ok else 0
    return metrics, details


def _extract_bg_input(
    payload: dict[str, Any], reasons: list[str]
) -> tuple[dict[str, Any], dict[str, Any]]:
    del reasons
    events = _int_or_none(payload.get("events_posted"))
    metrics: dict[str, Any] = {}
    if events is not None:
        metrics["events_posted"] = events
    details = {
        "available": _bool_or_none(payload.get("available")),
        "resolved": _bool_or_none(payload.get("resolved")),
        "called": _bool_or_none(payload.get("called")),
        "events_posted": events,
        "post_event_preflight": _bool_or_none(payload.get("post_event_preflight")),
        "ax_trusted": _bool_or_none(payload.get("ax_trusted")),
        "kind": _str_or_none(payload.get("kind")),
        "symbol": _str_or_none(payload.get("symbol")),
    }
    return metrics, details


def _error_string(value: Any) -> str | None:
    if isinstance(value, str):
        text = value.strip()
        return _truncate(text, 120) if text else None
    if value is None:
        return None
    if isinstance(value, dict):
        code = _int_or_none(value.get("code"))
        name = _str_or_none(value.get("name")) or _str_or_none(value.get("message"))
        if name and code is not None:
            return _truncate(f"{name}:{code}", 120)
        if name:
            return _truncate(name, 120)
    return _truncate(str(value), 120)


def _classify_error(
    error: str | None, message: str | None, exit_code: int | None
) -> str | None:
    text = " ".join(part for part in (error, message) if part).lower()
    if (
        exit_code == 3
        or "not_trusted" in text
        or "not_authorized" in text
        or "permission" in text
        or "screen_recording" in text
        or "accessibility" in text
    ):
        return "permission"
    if "timeout" in text or "timed out" in text or "timed_out" in text:
        return "timeout"
    if error or message:
        return "error"
    if exit_code not in (None, 0):
        return "error"
    return None


def summarize_probe(
    payload: Any,
    kind: str,
    *,
    task: str | None = None,
    elapsed_ms: int | float | None = None,
    exit_code: int | None = None,
    exit_code_source: str | None = None,
) -> dict[str, Any]:
    """Normalize one probe payload into a probe report task object."""

    if kind not in PROBE_KINDS:
        raise UsageError(f"unknown probe kind: {kind}")
    if not isinstance(payload, dict):
        raise BenchError("probe payload must be a JSON object")
    label = task if isinstance(task, str) and task.strip() else kind
    label = _truncate(label.strip(), 160)
    supplied_elapsed = _validate_elapsed(elapsed_ms)
    reasons: list[str] = []
    resolved_exit = _int_or_none(exit_code)
    resolved_source = exit_code_source if resolved_exit is not None else None
    if resolved_exit is not None:
        if resolved_source is None:
            resolved_source = "supplied"
    else:
        payload_exit = _int_or_none(payload.get("exit_code"))
        if payload_exit is not None:
            resolved_exit = payload_exit
            resolved_source = "payload"
    resolved_elapsed = supplied_elapsed
    elapsed_source: str | None = "supplied" if supplied_elapsed is not None else None
    if resolved_elapsed is None:
        for key in ("elapsed_ms", "wall_ms"):
            value = _num_or_none(payload.get(key))
            if value is not None and value >= 0:
                resolved_elapsed = float(value)
                elapsed_source = "payload"
                break
    ok = _bool_or_none(payload.get("ok"))
    error = _error_string(payload.get("error"))
    message_text = _str_or_none(payload.get("message"))
    message = _truncate(message_text, 200) if message_text else None
    command = _str_or_none(payload.get("command"))
    if command is not None and command != EXPECTED_COMMANDS[kind]:
        reasons.append(f"command_mismatch:{command}")
    if ok is not True:
        reasons.append("not_ok" if ok is False else "missing_ok")
    if resolved_exit is not None and resolved_exit != 0:
        reasons.append(f"exit_code:{resolved_exit}")
    if ok is not True and error:
        reasons.append(f"probe_error:{error}")

    if kind == "capture":
        metrics, details = _extract_capture(payload, reasons)
    elif kind == "alias":
        metrics, details = _extract_alias_kind(payload, reasons)
    elif kind == "ax-dump":
        metrics, details = _extract_ax_dump(payload, reasons)
    elif kind == "ax-menu":
        metrics, details = _extract_ax_menu(payload, reasons)
    elif kind == "ax-press":
        metrics, details = _extract_ax_press(payload, reasons)
    elif kind == "ax-resize":
        metrics, details = _extract_ax_resize(payload, reasons)
    else:
        metrics, details = _extract_bg_input(payload, reasons)

    details["elapsed_ms_source"] = elapsed_source
    category = _classify_error(error, message, resolved_exit)
    unique_reasons = sorted(set(reasons))
    return {
        "task": label,
        "kind": kind,
        "command": command,
        "ok": ok,
        "passed": not unique_reasons,
        "exit_code": resolved_exit,
        "exit_code_source": resolved_source,
        "elapsed_ms": resolved_elapsed,
        "error": error,
        "error_category": category,
        "failure_reasons": unique_reasons,
        "metrics": metrics,
        "details": details,
    }


def _read_exit_sidecar(path: Path) -> tuple[int | None, Path | None]:
    candidates = [path.with_name(path.name + ".exit"), path.with_suffix(".exit")]
    seen: set[Path] = set()
    for candidate in candidates:
        if candidate in seen:
            continue
        seen.add(candidate)
        if not candidate.exists():
            continue
        text = _read_text(candidate, "exit sidecar").strip()
        if not text:
            raise BenchError(f"empty exit sidecar {candidate}")
        compact = text
        lowered = compact.lower()
        for prefix in ("exit=", "exit:"):
            if lowered.startswith(prefix):
                compact = compact[len(prefix) :].strip()
                break
        try:
            value: Any = int(compact)
        except ValueError:
            try:
                parsed = json.loads(text)
            except json.JSONDecodeError as exc:
                raise BenchError(f"invalid exit sidecar {candidate}: {exc}") from exc
            if not isinstance(parsed, dict) or _int_or_none(parsed.get("exit_code")) is None:
                raise BenchError(
                    f"invalid exit sidecar {candidate}: expected exit=N, integer or JSON exit_code"
                ) from None
            value = _int_or_none(parsed.get("exit_code"))
        return int(value), candidate
    return None, None


def parse_probe_file(
    path: Path,
    kind: str,
    *,
    task: str | None = None,
    elapsed_ms: int | float | None = None,
    exit_code: int | None = None,
) -> dict[str, Any]:
    payload = _load_json_file(path, "probe file")
    resolved_exit = _int_or_none(exit_code)
    resolved_source: str | None = "supplied" if resolved_exit is not None else None
    if resolved_exit is None:
        sidecar_exit, _ = _read_exit_sidecar(path)
        if sidecar_exit is not None:
            resolved_exit = sidecar_exit
            resolved_source = "sidecar"
    return summarize_probe(
        payload,
        kind,
        task=task,
        elapsed_ms=elapsed_ms,
        exit_code=resolved_exit,
        exit_code_source=resolved_source,
    )


def _probe_summary(tasks: list[dict[str, Any]]) -> dict[str, Any]:
    kinds: dict[str, int] = {}
    for task in tasks:
        kinds[task["kind"]] = kinds.get(task["kind"], 0) + 1
    failed = sorted(task["task"] for task in tasks if not task["passed"])
    return {
        "task_count": len(tasks),
        "passed": len(tasks) - len(failed),
        "failed": len(failed),
        "failed_tasks": failed,
        "kinds": {key: kinds[key] for key in sorted(kinds)},
    }


def build_probe_report(tasks: list[dict[str, Any]]) -> dict[str, Any]:
    ordered = sorted(tasks, key=lambda item: (item["task"], item["kind"]))
    names = [item["task"] for item in ordered]
    if len(set(names)) != len(names):
        raise UsageError("probe tasks must have unique task labels")
    return {
        "schema": SCHEMA,
        "kind": "probe",
        "tasks": ordered,
        "summary": _probe_summary(ordered),
    }


def _manifest_entries(path: Path, label: str, keys: tuple[str, ...]) -> list[Any]:
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise UsageError(f"cannot read {label} manifest {path}: {exc}") from exc
    try:
        payload = json.loads(text)
    except json.JSONDecodeError as exc:
        raise UsageError(f"cannot parse {label} manifest {path}: {exc}") from exc
    if isinstance(payload, dict):
        for key in keys:
            if key in payload:
                payload = payload[key]
                break
    if not isinstance(payload, list):
        raise UsageError(f"{label} manifest {path} must be a JSON list")
    if not payload:
        raise UsageError(f"{label} manifest {path} must contain at least one entry")
    for index, entry in enumerate(payload):
        if not isinstance(entry, dict):
            raise UsageError(f"{label} manifest entry {index} must be an object")
    return payload


def _resolve_manifest_file(base: Path, value: Any, label: str, index: int) -> Path:
    if not isinstance(value, str) or not value.strip():
        raise UsageError(f"{label} manifest entry {index} needs a non-empty 'file'")
    candidate = Path(value)
    if not candidate.is_absolute():
        candidate = base / candidate
    return candidate


def load_probe_manifest(path: Path) -> list[dict[str, Any]]:
    raw_entries = _manifest_entries(path, "probe", ("runs", "tasks"))
    specs: list[dict[str, Any]] = []
    seen: set[str] = set()
    for index, entry in enumerate(raw_entries):
        kind = entry.get("kind")
        if not isinstance(kind, str) or kind not in PROBE_KINDS:
            raise UsageError(f"probe manifest entry {index} has invalid kind: {kind!r}")
        file_path = _resolve_manifest_file(path.parent, entry.get("file"), "probe", index)
        task = entry.get("task", kind)
        if not isinstance(task, str) or not task.strip():
            raise UsageError(f"probe manifest entry {index} has invalid task label")
        task = task.strip()
        if task in seen:
            raise UsageError(f"probe manifest has duplicate task label: {task}")
        seen.add(task)
        elapsed = _validate_elapsed(entry.get("elapsed_ms"), f"manifest entry {index} elapsed_ms")
        exit_raw = entry.get("exit_code")
        exit_code: int | None = None
        if exit_raw is not None:
            if isinstance(exit_raw, bool) or _int_or_none(exit_raw) is None:
                raise UsageError(f"probe manifest entry {index} exit_code must be an integer")
            exit_code = _int_or_none(exit_raw)
        specs.append(
            {
                "task": task,
                "kind": kind,
                "file": file_path,
                "elapsed_ms": elapsed,
                "exit_code": exit_code,
            }
        )
    return specs


# ---------------------------------------------------------------------------
# MCP transcript parsing
# ---------------------------------------------------------------------------


def _entry_containers(entry: dict[str, Any], msg: Any) -> list[dict[str, Any]]:
    containers: list[dict[str, Any]] = []
    seen: set[int] = set()

    def add(value: Any) -> None:
        if isinstance(value, dict) and id(value) not in seen:
            seen.add(id(value))
            containers.append(value)

    add(entry)
    add(entry.get("_meta"))
    if isinstance(msg, dict) and msg is not entry:
        add(msg)
        add(msg.get("_meta"))
    return containers


def _metadata_field(entry: dict[str, Any], msg: Any, key: str) -> Any:
    for container in _entry_containers(entry, msg):
        if key in container and container[key] is not None:
            return container[key]
    return None


def _extract_rpc_message(entry: dict[str, Any]) -> dict[str, Any] | None:
    if "message" in entry:
        message = entry.get("message")
        return message if isinstance(message, dict) else None
    if "method" in entry or ("id" in entry and ("result" in entry or "error" in entry)):
        return entry
    return None


def _classify_rpc(msg: dict[str, Any]) -> str | None:
    method = msg.get("method")
    if isinstance(method, str):
        return "request" if "id" in msg else "notification"
    if "method" in msg:
        return None
    if "id" in msg and "error" in msg and msg.get("error") is not None:
        return "response_error"
    if "id" in msg and "result" in msg:
        return "response_result"
    return None


def _response_payload_text(msg: dict[str, Any]) -> str:
    payload = msg.get("error") if msg.get("error") is not None else msg.get("result")
    if isinstance(payload, str):
        return payload
    return canonical_json(payload)


def _tokens_from_usage(usage: Any) -> int | None:
    if not isinstance(usage, dict):
        return None
    for key in MCP_USAGE_KEYS:
        value = _int_or_none(usage.get(key))
        if value is not None and value >= 0:
            return value
    return None


def _tokens_from_container(container: Any) -> int | None:
    if not isinstance(container, dict):
        return None
    found = _tokens_from_usage(container.get("usage"))
    if found is not None:
        return found
    for key in MCP_TOKEN_KEYS:
        value = _int_or_none(container.get(key))
        if value is not None and value >= 0:
            return value
    return None


def _extract_reported_tokens(
    entry: dict[str, Any], msg: dict[str, Any] | None, is_response: bool
) -> int | None:
    for container in _entry_containers(entry, msg):
        found = _tokens_from_container(container)
        if found is not None:
            return found
    if is_response and isinstance(msg, dict):
        result = msg.get("result")
        if isinstance(result, dict):
            found = _tokens_from_usage(result.get("usage"))
            if found is not None:
                return found
            meta = result.get("_meta")
            if isinstance(meta, dict):
                found = _tokens_from_container(meta)
                if found is not None:
                    return found
    return None


def _new_task_state() -> dict[str, Any]:
    return {
        "requests": 0,
        "responses": 0,
        "notifications": 0,
        "matched_responses": 0,
        "unmatched_responses": 0,
        "result_count": 0,
        "error_count": 0,
        "tool_error_count": 0,
        "retry_count": 0,
        "response_chars": 0,
        "reported_tokens": None,
        "pending": {},
        "seen_requests": set(),
        "retried_methods": set(),
        "errors": [],
        "ts_min": None,
        "ts_max": None,
        "ts_count": 0,
        "explicit_elapsed_ms": None,
        "message_elapsed_sum": 0.0,
        "saw_message_elapsed": False,
    }


def _ensure_task(state: dict[str, Any], name: str) -> dict[str, Any]:
    tasks: dict[str, dict[str, Any]] = state["tasks"]
    if name not in tasks:
        tasks[name] = _new_task_state()
    return tasks[name]


def _apply_ts(task: dict[str, Any], value: Any) -> None:
    ts = _num_or_none(value)
    if ts is None or ts < 0:
        return
    ts_float = float(ts)
    task["ts_count"] += 1
    if task["ts_min"] is None or ts_float < task["ts_min"]:
        task["ts_min"] = ts_float
    if task["ts_max"] is None or ts_float > task["ts_max"]:
        task["ts_max"] = ts_float


def _apply_explicit_elapsed(task: dict[str, Any], value: Any) -> None:
    elapsed = _num_or_none(value)
    if elapsed is not None and elapsed >= 0:
        task["explicit_elapsed_ms"] = float(elapsed)


def _apply_message_elapsed(task: dict[str, Any], value: Any) -> None:
    elapsed = _num_or_none(value)
    if elapsed is not None and elapsed >= 0:
        task["message_elapsed_sum"] += float(elapsed)
        task["saw_message_elapsed"] = True


def _apply_reported_tokens(task: dict[str, Any], value: int | None) -> None:
    if value is None:
        return
    current = task["reported_tokens"]
    task["reported_tokens"] = value if current is None else current + value


def _resolve_task_name(
    state: dict[str, Any],
    entry: dict[str, Any],
    msg: dict[str, Any] | None,
    *,
    allow_current: bool = True,
    allow_default: bool = True,
) -> str | None:
    forced = state["force_task"]
    if forced:
        return forced
    explicit = _metadata_field(entry, msg, "task")
    if isinstance(explicit, str) and explicit.strip():
        return _truncate(explicit.strip(), 160)
    if allow_current and state["current_task"] is not None:
        return state["current_task"]
    if allow_default:
        return "default"
    return None


def _control_kind(entry: dict[str, Any]) -> str | None:
    kind = entry.get("kind")
    if not isinstance(kind, str):
        return None
    normalized = kind.strip().lower()
    if normalized in MCP_START_KINDS:
        return "start"
    if normalized in MCP_END_KINDS:
        return "end"
    if normalized in MCP_META_KINDS:
        return "meta"
    return None


def _looks_like_meta_entry(state: dict[str, Any], entry: dict[str, Any]) -> bool:
    meta = entry.get("_meta")
    has_timing_or_tokens = (
        any(key in entry for key in ("elapsed_ms", "ts_ms", "tokens", "token_count", "usage"))
        or isinstance(meta, dict)
    )
    if not has_timing_or_tokens:
        return False
    return (
        isinstance(entry.get("task"), str)
        or isinstance(meta, dict)
        or bool(state["force_task"])
        or state["current_task"] is not None
    )


def _record_error(task: dict[str, Any], msg: dict[str, Any], matched: bool) -> None:
    error = msg.get("error")
    record: dict[str, Any] = {"matched": matched}
    response_id = msg.get("id")
    if isinstance(response_id, (str, int, float, bool)) or response_id is None:
        record["id"] = response_id
    else:
        record["id"] = _truncate(canonical_json(response_id), 80)
    if isinstance(error, dict):
        code = error.get("code")
        if isinstance(code, int) and not isinstance(code, bool):
            record["code"] = code
        elif isinstance(code, str):
            record["code"] = _truncate(code, 40)
        message = error.get("message")
        if isinstance(message, str):
            record["message"] = _truncate(message, 160)
        elif error.get("name") is not None:
            record["message"] = _truncate(str(error.get("name")), 160)
    elif isinstance(error, str):
        record["message"] = _truncate(error, 160)
    else:
        record["message"] = _truncate(canonical_json(error), 160)
    if len(task["errors"]) < MAX_DETAIL_LIST:
        task["errors"].append(record)


def _process_control(
    state: dict[str, Any],
    entry: dict[str, Any],
    control: str,
) -> bool:
    if control == "start":
        name = _resolve_task_name(
            state, entry, None, allow_current=False, allow_default=False
        )
        if name is None:
            return False
        task = _ensure_task(state, name)
        if not state["force_task"]:
            state["current_task"] = name
        _apply_ts(task, _metadata_field(entry, None, "ts_ms"))
        _apply_reported_tokens(task, _extract_reported_tokens(entry, None, False))
        state["valid_entries"] += 1
        return True
    if control == "end":
        name = _resolve_task_name(
            state, entry, None, allow_current=True, allow_default=False
        )
        if name is None:
            return False
        task = _ensure_task(state, name)
        _apply_ts(task, _metadata_field(entry, None, "ts_ms"))
        _apply_explicit_elapsed(task, _metadata_field(entry, None, "elapsed_ms"))
        _apply_reported_tokens(task, _extract_reported_tokens(entry, None, False))
        if state["current_task"] == name and not state["force_task"]:
            state["current_task"] = None
        state["valid_entries"] += 1
        return True
    name = _resolve_task_name(
        state, entry, None, allow_current=True, allow_default=True
    )
    if name is None:
        return False
    task = _ensure_task(state, name)
    _apply_ts(task, _metadata_field(entry, None, "ts_ms"))
    _apply_explicit_elapsed(task, _metadata_field(entry, None, "elapsed_ms"))
    _apply_reported_tokens(task, _extract_reported_tokens(entry, None, False))
    state["valid_entries"] += 1
    return True


def _process_rpc(state: dict[str, Any], entry: dict[str, Any], msg: dict[str, Any]) -> bool:
    rpc_kind = _classify_rpc(msg)
    if rpc_kind is None:
        return False
    name = _resolve_task_name(state, entry, msg)
    if name is None:
        return False
    task = _ensure_task(state, name)
    _apply_ts(task, _metadata_field(entry, msg, "ts_ms"))
    is_response = rpc_kind in ("response_error", "response_result")
    _apply_message_elapsed(task, _metadata_field(entry, msg, "elapsed_ms"))
    _apply_reported_tokens(task, _extract_reported_tokens(entry, msg, is_response))
    if rpc_kind == "request":
        task["requests"] += 1
        method = msg["method"]
        id_key = canonical_json(msg.get("id"))
        task["pending"][id_key] = method
        signature = method + "|" + canonical_json(msg.get("params"))
        if signature in task["seen_requests"]:
            task["retry_count"] += 1
            task["retried_methods"].add(method)
        else:
            task["seen_requests"].add(signature)
    elif rpc_kind == "notification":
        task["notifications"] += 1
    else:
        task["responses"] += 1
        task["response_chars"] += len(_response_payload_text(msg))
        id_key = canonical_json(msg.get("id"))
        matched = id_key in task["pending"]
        if matched:
            task["pending"].pop(id_key, None)
            task["matched_responses"] += 1
        else:
            task["unmatched_responses"] += 1
        if rpc_kind == "response_error":
            task["error_count"] += 1
            _record_error(task, msg, matched)
        else:
            task["result_count"] += 1
            result = msg.get("result")
            if isinstance(result, dict) and result.get("isError") is True:
                task["tool_error_count"] += 1
    state["valid_entries"] += 1
    return True


def _process_entry(state: dict[str, Any], entry: dict[str, Any]) -> None:
    control = _control_kind(entry)
    if control is not None:
        if not _process_control(state, entry, control):
            state["ignored_lines"] += 1
        return
    msg = _extract_rpc_message(entry)
    if msg is not None and _classify_rpc(msg) is not None:
        if not _process_rpc(state, entry, msg):
            state["ignored_lines"] += 1
        return
    if _looks_like_meta_entry(state, entry):
        if not _process_control(state, entry, "meta"):
            state["ignored_lines"] += 1
        return
    state["ignored_lines"] += 1


def _finalize_mcp_task(
    name: str,
    task: dict[str, Any],
    *,
    elapsed_override: float | None = None,
) -> dict[str, Any]:
    elapsed: float | None = None
    source: str | None = None
    if elapsed_override is not None:
        elapsed = elapsed_override
        source = "supplied"
    elif task["explicit_elapsed_ms"] is not None:
        elapsed = round(task["explicit_elapsed_ms"], 3)
        source = "task_marker"
    elif task["ts_count"] >= 2 and task["ts_min"] is not None and task["ts_max"] is not None:
        elapsed = round(task["ts_max"] - task["ts_min"], 3)
        source = "timestamps"
    elif task["saw_message_elapsed"]:
        elapsed = round(task["message_elapsed_sum"], 3)
        source = "entry_elapsed"
    error_count = task["error_count"]
    tool_error_count = task["tool_error_count"]
    failure_count = error_count + tool_error_count
    pending_count = len(task["pending"])
    unmatched = task["unmatched_responses"]
    reasons: list[str] = []
    if error_count:
        reasons.append(f"error_responses:{error_count}")
    if tool_error_count:
        reasons.append(f"tool_errors:{tool_error_count}")
    if pending_count:
        reasons.append(f"pending_requests:{pending_count}")
    if unmatched:
        reasons.append(f"unmatched_responses:{unmatched}")
    response_chars = task["response_chars"]
    metrics: dict[str, Any] = {
        "request_count": task["requests"],
        "response_count": task["responses"],
        "notification_count": task["notifications"],
        "matched_response_count": task["matched_responses"],
        "unmatched_response_count": unmatched,
        "result_count": task["result_count"],
        "error_count": error_count,
        "tool_error_count": tool_error_count,
        "failure_count": failure_count,
        "retry_count": task["retry_count"],
        "pending_request_count": pending_count,
        "response_chars": response_chars,
        "estimated_tokens": (response_chars + 3) // 4,
    }
    if task["reported_tokens"] is not None:
        metrics["reported_tokens"] = task["reported_tokens"]
    details = {
        "elapsed_ms_source": source,
        "first_ts_ms": task["ts_min"],
        "last_ts_ms": task["ts_max"],
        "errors": task["errors"],
        "retried_methods": sorted(task["retried_methods"])[:MAX_DETAIL_LIST],
        "pending_methods": sorted(task["pending"].values())[:MAX_DETAIL_LIST],
    }
    return {
        "task": name,
        "kind": "mcp",
        "passed": not reasons,
        "elapsed_ms": elapsed,
        "error": None,
        "error_category": None,
        "failure_reasons": sorted(reasons),
        "metrics": metrics,
        "details": details,
    }


def _mcp_summary(
    tasks: list[dict[str, Any]],
    *,
    malformed_lines: int,
    ignored_lines: int,
) -> dict[str, Any]:
    total_keys = (
        "request_count",
        "response_count",
        "notification_count",
        "matched_response_count",
        "unmatched_response_count",
        "result_count",
        "error_count",
        "tool_error_count",
        "failure_count",
        "retry_count",
        "pending_request_count",
        "response_chars",
        "estimated_tokens",
    )
    totals = {key: 0 for key in total_keys}
    reported_total = 0
    has_reported = False
    for task in tasks:
        metrics = task["metrics"]
        for key in total_keys:
            totals[key] += int(metrics.get(key, 0))
        if "reported_tokens" in metrics:
            has_reported = True
            reported_total += int(metrics["reported_tokens"])
    failed = sorted(task["task"] for task in tasks if not task["passed"])
    summary: dict[str, Any] = {
        "task_count": len(tasks),
        "passed": len(tasks) - len(failed),
        "failed": len(failed),
        "failed_tasks": failed,
        "malformed_lines": malformed_lines,
        "ignored_lines": ignored_lines,
    }
    summary.update(totals)
    if has_reported:
        summary["reported_tokens"] = reported_total
    return summary


def build_mcp_report(
    tasks: list[dict[str, Any]],
    *,
    malformed_lines: int = 0,
    ignored_lines: int = 0,
) -> dict[str, Any]:
    ordered = sorted(tasks, key=lambda item: item["task"])
    names = [item["task"] for item in ordered]
    if len(set(names)) != len(names):
        raise UsageError("MCP tasks must have unique task labels")
    return {
        "schema": SCHEMA,
        "kind": "mcp",
        "tasks": ordered,
        "summary": _mcp_summary(
            ordered, malformed_lines=malformed_lines, ignored_lines=ignored_lines
        ),
    }


def parse_mcp_transcript(
    text: str,
    *,
    task: str | None = None,
    elapsed_ms: int | float | None = None,
) -> dict[str, Any]:
    """Parse JSONL transcript text into an MCP report."""

    force_task: str | None = None
    if task is not None:
        if not isinstance(task, str) or not task.strip():
            raise UsageError("--task must be a non-empty string")
        force_task = _truncate(task.strip(), 160)
    override_elapsed = _validate_elapsed(elapsed_ms)
    state: dict[str, Any] = {
        "tasks": {},
        "current_task": None,
        "force_task": force_task,
        "valid_entries": 0,
        "ignored_lines": 0,
    }
    malformed = 0
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        try:
            payload = json.loads(line)
        except json.JSONDecodeError:
            malformed += 1
            continue
        if isinstance(payload, list):
            if not payload:
                state["ignored_lines"] += 1
                continue
            for item in payload:
                if isinstance(item, dict):
                    _process_entry(state, item)
                else:
                    malformed += 1
            continue
        if isinstance(payload, dict):
            _process_entry(state, payload)
        else:
            malformed += 1
    if state["valid_entries"] == 0:
        raise BenchError("transcript contains no valid JSON-RPC messages or task entries")
    tasks_raw: dict[str, dict[str, Any]] = state["tasks"]
    if override_elapsed is not None and len(tasks_raw) != 1:
        raise UsageError("--elapsed-ms requires the transcript to resolve to a single task")
    tasks = [
        _finalize_mcp_task(name, tasks_raw[name], elapsed_override=override_elapsed)
        for name in sorted(tasks_raw)
    ]
    return build_mcp_report(
        tasks,
        malformed_lines=malformed,
        ignored_lines=state["ignored_lines"],
    )


def parse_mcp_transcript_file(
    path: Path,
    *,
    task: str | None = None,
    elapsed_ms: int | float | None = None,
) -> dict[str, Any]:
    text = _read_text(path, "transcript")
    try:
        return parse_mcp_transcript(text, task=task, elapsed_ms=elapsed_ms)
    except BenchError as exc:
        if isinstance(exc, UsageError):
            raise
        raise BenchError(f"{path}: {exc}") from exc


def load_mcp_manifest(path: Path) -> list[dict[str, Any]]:
    raw_entries = _manifest_entries(path, "mcp", ("transcripts", "runs", "tasks"))
    specs: list[dict[str, Any]] = []
    seen_explicit: set[str] = set()
    for index, entry in enumerate(raw_entries):
        file_path = _resolve_manifest_file(path.parent, entry.get("file"), "mcp", index)
        task_raw = entry.get("task")
        task_name: str | None = None
        if task_raw is not None:
            if not isinstance(task_raw, str) or not task_raw.strip():
                raise UsageError(f"mcp manifest entry {index} has invalid task label")
            task_name = _truncate(task_raw.strip(), 160)
            if task_name in seen_explicit:
                raise UsageError(f"mcp manifest has duplicate task label: {task_name}")
            seen_explicit.add(task_name)
        elapsed = _validate_elapsed(entry.get("elapsed_ms"), f"manifest entry {index} elapsed_ms")
        specs.append({"file": file_path, "task": task_name, "elapsed_ms": elapsed})
    return specs


# ---------------------------------------------------------------------------
# Comparison
# ---------------------------------------------------------------------------


def _add_check(
    checks: list[dict[str, Any]],
    failures: list[str],
    task: str,
    check: str,
    passed: bool,
    reason: str | None = None,
    **fields: Any,
) -> None:
    item: dict[str, Any] = {"task": task, "check": check, "passed": bool(passed)}
    item.update(fields)
    if reason:
        item["reason"] = reason
        failures.append(f"{task}: {check}: {reason}")
    elif not passed:
        failures.append(f"{task}: {check}")
    checks.append(item)


def _check_regression(
    checks: list[dict[str, Any]],
    failures: list[str],
    task: str,
    check: str,
    baseline: Any,
    candidate: Any,
    max_percent: float,
    **extra_fields: Any,
) -> None:
    base_value = _num_or_none(baseline)
    cand_value = _num_or_none(candidate)
    if base_value is None:
        _add_check(
            checks,
            failures,
            task,
            check,
            False,
            f"missing baseline value ({baseline!r})",
            baseline=None,
            candidate=cand_value,
            max_percent=max_percent,
            **extra_fields,
        )
        return
    if cand_value is None:
        _add_check(
            checks,
            failures,
            task,
            check,
            False,
            "missing candidate value",
            baseline=base_value,
            candidate=None,
            max_percent=max_percent,
            **extra_fields,
        )
        return
    passed, delta, reason = _regression_outcome(base_value, cand_value, max_percent)
    _add_check(
        checks,
        failures,
        task,
        check,
        passed,
        reason,
        baseline=base_value,
        candidate=cand_value,
        delta_percent=delta,
        max_percent=max_percent,
        **extra_fields,
    )


def _compare_alias_details(
    checks: list[dict[str, Any]],
    failures: list[str],
    task: str,
    baseline_alias: dict[str, Any],
    candidate_alias: dict[str, Any],
) -> None:
    candidate_present = bool(candidate_alias.get("present"))
    baseline_present = bool(baseline_alias.get("present"))
    if not candidate_present:
        _add_check(
            checks,
            failures,
            task,
            "alias_present",
            False,
            "missing candidate alias block",
            baseline=baseline_present,
            candidate=False,
        )
        return
    ok_value = candidate_alias.get("ok")
    _add_check(
        checks,
        failures,
        task,
        "alias_ok",
        ok_value is True,
        None if ok_value is True else "candidate alias ok is not true",
        baseline=baseline_alias.get("ok"),
        candidate=ok_value,
    )
    failed = candidate_alias.get("alias_failed")
    if failed is None:
        _add_check(
            checks,
            failures,
            task,
            "alias_failed",
            False,
            "missing candidate alias_failed",
            baseline=baseline_alias.get("alias_failed"),
            candidate=None,
        )
    else:
        _add_check(
            checks,
            failures,
            task,
            "alias_failed",
            failed == 0,
            None if failed == 0 else f"candidate alias_failed={failed} (must be 0)",
            baseline=baseline_alias.get("alias_failed"),
            candidate=failed,
        )
    copy_value = candidate_alias.get("cpu_copy_performed")
    if copy_value is None:
        _add_check(
            checks,
            failures,
            task,
            "cpu_copy_performed",
            False,
            "missing candidate cpu_copy_performed",
            baseline=baseline_alias.get("cpu_copy_performed"),
            candidate=None,
        )
    else:
        _add_check(
            checks,
            failures,
            task,
            "cpu_copy_performed",
            copy_value is False,
            None if copy_value is False else "candidate cpu_copy_performed is true",
            baseline=baseline_alias.get("cpu_copy_performed"),
            candidate=copy_value,
        )
    max_concurrent = candidate_alias.get("max_concurrent_alias_textures")
    target = candidate_alias.get("pool_depth_target")
    baseline_target = baseline_alias.get("pool_depth_target")
    if target is not None:
        if max_concurrent is None:
            pool_reason: str | None = "missing candidate max_concurrent_alias_textures"
            pool_ok = False
        elif target <= 0:
            pool_reason = f"candidate pool_depth_target={target} must be positive"
            pool_ok = False
        elif max_concurrent > target:
            pool_reason = (
                f"max_concurrent_alias_textures={max_concurrent} exceeds "
                f"pool_depth_target={target}"
            )
            pool_ok = False
        else:
            pool_reason = None
            pool_ok = True
        _add_check(
            checks,
            failures,
            task,
            "alias_max_concurrent",
            pool_ok,
            pool_reason,
            baseline=baseline_alias.get("max_concurrent_alias_textures"),
            candidate=max_concurrent,
            pool_depth_target=target,
        )
        capacity = candidate_alias.get("ring_capacity")
        depth_reason: str | None = None
        if baseline_target is not None and target != baseline_target:
            depth_reason = f"pool_depth_target changed from {baseline_target} to {target}"
        elif capacity is not None and capacity != target:
            depth_reason = f"ring_capacity={capacity} differs from pool_depth_target={target}"
        _add_check(
            checks,
            failures,
            task,
            "alias_pool_depth",
            depth_reason is None,
            depth_reason,
            baseline=baseline_target,
            candidate=target,
        )
    elif baseline_target is not None:
        _add_check(
            checks,
            failures,
            task,
            "alias_pool_depth",
            False,
            "missing candidate pool_depth_target",
            baseline=baseline_target,
            candidate=None,
        )


def validate_task_report(report: Any, label: str) -> dict[str, Any]:
    if not isinstance(report, dict):
        raise UsageError(f"{label} report must be a JSON object")
    if report.get("schema") != SCHEMA:
        raise UsageError(f"{label} report schema must be {SCHEMA}")
    kind = report.get("kind")
    if kind not in REPORT_KINDS:
        raise UsageError(f"{label} report kind must be 'probe' or 'mcp'")
    tasks = report.get("tasks")
    if not isinstance(tasks, list) or not tasks:
        raise UsageError(f"{label} report must contain a non-empty 'tasks' list")
    seen: set[str] = set()
    for index, task in enumerate(tasks):
        if not isinstance(task, dict):
            raise UsageError(f"{label} report task {index} must be an object")
        name = task.get("task")
        if not isinstance(name, str) or not name:
            raise UsageError(f"{label} report task {index} has no task label")
        if name in seen:
            raise UsageError(f"{label} report has duplicate task label: {name}")
        seen.add(name)
        task_kind = task.get("kind")
        if kind == "probe" and task_kind not in PROBE_KINDS:
            raise UsageError(f"{label} report task {name} has invalid kind: {task_kind!r}")
        if kind == "mcp" and task_kind != "mcp":
            raise UsageError(f"{label} report task {name} has invalid kind: {task_kind!r}")
        if not isinstance(task.get("metrics"), dict):
            raise UsageError(f"{label} report task {name} is missing metrics")
        if not isinstance(task.get("details"), dict):
            raise UsageError(f"{label} report task {name} is missing details")
    return report


def _compare_probe(
    baseline: dict[str, Any],
    candidate: dict[str, Any],
    max_percent: float,
) -> tuple[list[dict[str, Any]], list[str], dict[str, Any], dict[str, Any]]:
    checks: list[dict[str, Any]] = []
    failures: list[str] = []
    base_by = {task["task"]: task for task in baseline["tasks"]}
    cand_by = {task["task"]: task for task in candidate["tasks"]}
    matched = 0
    missing: list[str] = []

    for name in sorted(cand_by):
        cand_task = cand_by[name]
        base_task = base_by.get(name)
        base_category = base_task.get("error_category") if base_task else None
        cand_category = cand_task.get("error_category")
        for category in ("permission", "timeout"):
            regressed = cand_category == category and base_category != category
            reason = (
                f"candidate {category} error: {cand_task.get('error') or 'unknown'}"
                if regressed
                else None
            )
            _add_check(
                checks,
                failures,
                name,
                f"{category}_regression",
                not regressed,
                reason,
                baseline=base_category,
                candidate=cand_category,
            )

    matched_pairs: list[tuple[dict[str, Any], dict[str, Any]]] = []
    for name in sorted(base_by):
        base_task = base_by[name]
        if name not in cand_by:
            missing.append(name)
            _add_check(
                checks,
                failures,
                name,
                "task_present",
                False,
                f"missing candidate task '{name}'",
            )
            continue
        cand_task = cand_by[name]
        matched += 1
        if base_task["kind"] != cand_task["kind"]:
            _add_check(
                checks,
                failures,
                name,
                "kind_match",
                False,
                f"kind mismatch baseline={base_task['kind']} candidate={cand_task['kind']}",
                baseline=base_task["kind"],
                candidate=cand_task["kind"],
            )
            continue
        _add_check(
            checks,
            failures,
            name,
            "kind_match",
            True,
            baseline=base_task["kind"],
            candidate=cand_task["kind"],
        )
        passed_value = cand_task.get("passed") is True
        reason = None
        if not passed_value:
            reasons = cand_task.get("failure_reasons") or []
            reason = "candidate task failed"
            if reasons:
                reason += ": " + ", ".join(str(item) for item in reasons)
        _add_check(checks, failures, name, "task_passed", passed_value, reason)
        matched_pairs.append((base_task, cand_task))

    for base_task, cand_task in matched_pairs:
        name = base_task["task"]
        kind = base_task["kind"]
        base_metrics = base_task.get("metrics", {})
        cand_metrics = cand_task.get("metrics", {})
        base_details = base_task.get("details", {})
        cand_details = cand_task.get("details", {})
        if kind == "capture":
            for metric in ("p95_ms", "p99_ms"):
                _check_regression(
                    checks,
                    failures,
                    name,
                    metric,
                    base_metrics.get(metric),
                    cand_metrics.get(metric),
                    max_percent,
                )
            base_gap = _int_or_none(base_metrics.get("gap_count"))
            cand_gap = _int_or_none(cand_metrics.get("gap_count"))
            if cand_gap is None:
                _add_check(
                    checks,
                    failures,
                    name,
                    "zero_gaps",
                    False,
                    "missing candidate gap_count",
                    baseline=base_gap,
                    candidate=None,
                )
            elif cand_gap != 0:
                _add_check(
                    checks,
                    failures,
                    name,
                    "zero_gaps",
                    False,
                    f"candidate gap_count={cand_gap} (must be 0)",
                    baseline=base_gap,
                    candidate=cand_gap,
                )
            elif cand_details.get("gaps"):
                _add_check(
                    checks,
                    failures,
                    name,
                    "zero_gaps",
                    False,
                    "candidate reported gap records despite gap_count=0",
                    baseline=base_gap,
                    candidate=cand_gap,
                )
            else:
                _add_check(
                    checks,
                    failures,
                    name,
                    "zero_gaps",
                    True,
                    baseline=base_gap,
                    candidate=cand_gap,
                )
            base_alias = base_details.get("alias", {})
            cand_alias = cand_details.get("alias", {})
            if not isinstance(base_alias, dict):
                base_alias = {"present": False}
            if not isinstance(cand_alias, dict):
                cand_alias = {"present": False}
            if base_alias.get("present") or cand_alias.get("present"):
                _compare_alias_details(checks, failures, name, base_alias, cand_alias)
        elif kind == "alias":
            base_alias = base_details.get("alias", {})
            cand_alias = cand_details.get("alias", {})
            if not isinstance(base_alias, dict):
                base_alias = {"present": False}
            if not isinstance(cand_alias, dict):
                cand_alias = {"present": False}
            _compare_alias_details(checks, failures, name, base_alias, cand_alias)

    base_kinds: dict[str, list[dict[str, Any]]] = {}
    cand_kinds: dict[str, list[dict[str, Any]]] = {}
    for task in baseline["tasks"]:
        base_kinds.setdefault(task["kind"], []).append(task)
    for task in candidate["tasks"]:
        cand_kinds.setdefault(task["kind"], []).append(task)
    for kind in LATENCY_KINDS:
        if kind not in base_kinds:
            continue
        label = f"kind:{kind}"
        base_values = [
            float(value)
            for value in (_num_or_none(task.get("elapsed_ms")) for task in base_kinds[kind])
            if value is not None and value >= 0
        ]
        cand_values = [
            float(value)
            for value in (
                _num_or_none(task.get("elapsed_ms")) for task in cand_kinds.get(kind, [])
            )
            if value is not None and value >= 0
        ]
        if not base_values:
            _add_check(
                checks,
                failures,
                label,
                "p50_elapsed_ms",
                False,
                f"missing baseline elapsed_ms for kind {kind}",
                baseline=None,
                candidate=None,
                max_percent=max_percent,
                kind=kind,
            )
            continue
        if not cand_values:
            _add_check(
                checks,
                failures,
                label,
                "p50_elapsed_ms",
                False,
                f"missing candidate elapsed_ms for kind {kind}",
                baseline=round(percentile(base_values, 0.50) or 0.0, 3),
                candidate=None,
                max_percent=max_percent,
                kind=kind,
            )
            continue
        base_p50 = round(percentile(base_values, 0.50) or 0.0, 3)
        cand_p50 = round(percentile(cand_values, 0.50) or 0.0, 3)
        _check_regression(
            checks,
            failures,
            label,
            "p50_elapsed_ms",
            base_p50,
            cand_p50,
            max_percent,
            kind=kind,
        )

    observed = {
        "baseline_failed_tasks": sorted(
            task["task"] for task in baseline["tasks"] if not task.get("passed")
        ),
        "candidate_failed_tasks": sorted(
            task["task"] for task in candidate["tasks"] if not task.get("passed")
        ),
    }
    summary = {
        "matched_tasks": matched,
        "missing_candidate_tasks": sorted(missing),
        "check_count": len(checks),
        "failed_checks": len(failures),
    }
    return checks, failures, observed, summary


def _compare_mcp(
    baseline: dict[str, Any],
    candidate: dict[str, Any],
    max_percent: float,
) -> tuple[list[dict[str, Any]], list[str], dict[str, Any], dict[str, Any]]:
    checks: list[dict[str, Any]] = []
    failures: list[str] = []
    base_by = {task["task"]: task for task in baseline["tasks"]}
    cand_by = {task["task"]: task for task in candidate["tasks"]}
    matched = 0
    missing: list[str] = []
    for name in sorted(base_by):
        base_task = base_by[name]
        if name not in cand_by:
            missing.append(name)
            _add_check(
                checks,
                failures,
                name,
                "task_present",
                False,
                f"missing candidate task '{name}'",
            )
            continue
        cand_task = cand_by[name]
        matched += 1
        _add_check(checks, failures, name, "task_present", True)
        _check_regression(
            checks,
            failures,
            name,
            "elapsed_ms",
            base_task.get("elapsed_ms"),
            cand_task.get("elapsed_ms"),
            max_percent,
        )
        base_metrics = base_task.get("metrics", {})
        cand_metrics = cand_task.get("metrics", {})
        _check_regression(
            checks,
            failures,
            name,
            "estimated_tokens",
            base_metrics.get("estimated_tokens"),
            cand_metrics.get("estimated_tokens"),
            max_percent,
        )
        if "reported_tokens" in base_metrics and "reported_tokens" in cand_metrics:
            _check_regression(
                checks,
                failures,
                name,
                "reported_tokens",
                base_metrics.get("reported_tokens"),
                cand_metrics.get("reported_tokens"),
                max_percent,
            )
    base_total = baseline.get("summary", {})
    cand_total = candidate.get("summary", {})
    observed = {
        "baseline_failure_count": base_total.get("failure_count"),
        "candidate_failure_count": cand_total.get("failure_count"),
        "baseline_retry_count": base_total.get("retry_count"),
        "candidate_retry_count": cand_total.get("retry_count"),
        "candidate_failed_tasks": sorted(
            task["task"] for task in candidate["tasks"] if not task.get("passed")
        ),
    }
    summary = {
        "matched_tasks": matched,
        "missing_candidate_tasks": sorted(missing),
        "check_count": len(checks),
        "failed_checks": len(failures),
    }
    return checks, failures, observed, summary


def compare_reports(
    baseline: Any,
    candidate: Any,
    max_regression_percent: float = DEFAULT_MAX_REGRESSION_PERCENT,
) -> dict[str, Any]:
    max_percent = _validate_max_percent(max_regression_percent)
    base_report = validate_task_report(baseline, "baseline")
    cand_report = validate_task_report(candidate, "candidate")
    if base_report["kind"] != cand_report["kind"]:
        raise UsageError(
            "baseline and candidate reports must have the same kind "
            f"(baseline={base_report['kind']}, candidate={cand_report['kind']})"
        )
    if base_report["kind"] == "probe":
        checks, failures, observed, summary = _compare_probe(
            base_report, cand_report, max_percent
        )
    else:
        checks, failures, observed, summary = _compare_mcp(
            base_report, cand_report, max_percent
        )
    return {
        "schema": SCHEMA,
        "kind": "compare",
        "passed": not failures,
        "baseline_kind": base_report["kind"],
        "candidate_kind": cand_report["kind"],
        "max_regression_percent": max_percent,
        "checks": checks,
        "failures": failures,
        "observed": observed,
        "summary": summary,
    }


def _load_compare_report(path: Path, label: str) -> dict[str, Any]:
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise UsageError(f"cannot read {label} report {path}: {exc}") from exc
    try:
        payload = json.loads(text)
    except json.JSONDecodeError as exc:
        raise UsageError(f"cannot parse {label} report {path}: {exc}") from exc
    return validate_task_report(payload, label)


# ---------------------------------------------------------------------------
# Human-readable output
# ---------------------------------------------------------------------------


def _format_metric_value(value: Any) -> str:
    if isinstance(value, float):
        if value.is_integer():
            return str(int(value))
        return f"{value:.6g}"
    return str(value)


def format_probe_human(report: dict[str, Any]) -> str:
    summary = report["summary"]
    lines = [
        f"probe report ({report['schema']}): {summary['task_count']} task(s), "
        f"{summary['passed']} passed, {summary['failed']} failed"
    ]
    for task in report["tasks"]:
        state = "passed" if task["passed"] else "failed"
        parts = [f"task {task['task']} [{task['kind']}] {state}"]
        if task.get("elapsed_ms") is not None:
            parts.append(f"elapsed_ms={_format_metric_value(task['elapsed_ms'])}")
        if task.get("exit_code") is not None:
            parts.append(f"exit={task['exit_code']}")
        lines.append(" ".join(parts))
        metrics = task.get("metrics", {})
        if metrics:
            metric_text = " ".join(
                f"{key}={_format_metric_value(metrics[key])}" for key in sorted(metrics)
            )
            lines.append(f"  metrics: {metric_text}")
        reasons = task.get("failure_reasons") or []
        if reasons:
            lines.append("  reasons: " + ", ".join(str(item) for item in reasons))
    return "\n".join(lines) + "\n"


def format_mcp_human(report: dict[str, Any]) -> str:
    summary = report["summary"]
    lines = [
        f"mcp report ({report['schema']}): {summary['task_count']} task(s), "
        f"{summary['passed']} passed, {summary['failed']} failed, "
        f"requests={summary['request_count']} responses={summary['response_count']} "
        f"estimated_tokens={summary['estimated_tokens']}"
    ]
    if summary.get("malformed_lines"):
        lines.append(f"malformed_lines: {summary['malformed_lines']}")
    for task in report["tasks"]:
        state = "passed" if task["passed"] else "failed"
        metrics = task.get("metrics", {})
        elapsed = task.get("elapsed_ms")
        elapsed_text = (
            _format_metric_value(elapsed) + "ms" if elapsed is not None else "unmeasured"
        )
        lines.append(
            f"task {task['task']} [mcp] {state} elapsed={elapsed_text} "
            f"requests={metrics.get('request_count', 0)} "
            f"responses={metrics.get('response_count', 0)} "
            f"failures={metrics.get('failure_count', 0)} "
            f"retries={metrics.get('retry_count', 0)} "
            f"estimated_tokens={metrics.get('estimated_tokens', 0)}"
        )
        reasons = task.get("failure_reasons") or []
        if reasons:
            lines.append("  reasons: " + ", ".join(str(item) for item in reasons))
    return "\n".join(lines) + "\n"


def format_compare_human(result: dict[str, Any]) -> str:
    state = "PASS" if result["passed"] else "FAIL"
    summary = result["summary"]
    lines = [
        f"compare: {state} ({result['baseline_kind']}, "
        f"max regression +{_format_metric_value(result['max_regression_percent'])}%)",
        f"matched_tasks={summary['matched_tasks']} checks={summary['check_count']} "
        f"failed_checks={summary['failed_checks']}",
    ]
    if result["failures"]:
        lines.append("failures:")
        for failure in result["failures"]:
            lines.append(f"  - {failure}")
    return "\n".join(lines) + "\n"


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def _build_parser() -> argparse.ArgumentParser:
    epilog = (
        "Schema: yav.bench.tasks.v1. Probe/MCP reports contain "
        "'schema', 'kind' ('probe' or 'mcp'), 'tasks' and 'summary'; compare "
        "output uses kind 'compare'. Exit codes: 0 ok/pass, 1 runtime or budget "
        "failure, 2 usage/config error. Capture percentiles come from "
        "stats.wall_intervals_ms/stats.pts_intervals_ms; MCP estimated_tokens "
        "is ceil(response_chars/4)."
    )
    parser = argparse.ArgumentParser(
        prog="task_bench.py",
        description=(
            "Gate 2 task benchmark harness: normalize probe JSON and MCP JSONL "
            "transcripts, then compare candidate reports against a baseline."
        ),
        epilog=epilog,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    probe = subparsers.add_parser(
        "probe",
        help="normalize probe invocation JSON into yav.bench.tasks.v1",
        description=(
            "Summarize one probe file (--kind/--file) or a manifest of probe "
            "runs (--manifest). Optional --elapsed-ms/--exit-code or a "
            "FILE.exit sidecar supply external measurements."
        ),
        epilog=epilog,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    probe.add_argument("--kind", choices=PROBE_KINDS, help="probe kind")
    probe.add_argument("--file", type=Path, help="probe JSON output file")
    probe.add_argument("--manifest", type=Path, help="probe manifest JSON list")
    probe.add_argument("--task", help="task label (default: kind)")
    probe.add_argument("--elapsed-ms", type=float, help="externally measured wall time")
    probe.add_argument("--exit-code", type=int, help="externally recorded exit code")
    probe.add_argument("--out", type=Path, help="write JSON report to this file")
    probe.add_argument("--json", action="store_true", help="emit compact JSON to stdout")

    mcp = subparsers.add_parser(
        "mcp",
        help="summarize an MCP JSONL transcript into yav.bench.tasks.v1",
        description=(
            "Parse a JSONL JSON-RPC transcript into per-task MCP metrics. Task "
            "markers/wrappers may set task, ts_ms, elapsed_ms and token usage; "
            "--task forces one task label for the whole file."
        ),
        epilog=epilog,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    mcp.add_argument("--file", type=Path, help="JSONL transcript file")
    mcp.add_argument("--manifest", type=Path, help="mcp manifest JSON list")
    mcp.add_argument("--task", help="force all messages into this task label")
    mcp.add_argument("--elapsed-ms", type=float, help="externally measured wall time")
    mcp.add_argument("--out", type=Path, help="write JSON report to this file")
    mcp.add_argument("--json", action="store_true", help="emit compact JSON to stdout")

    compare = subparsers.add_parser(
        "compare",
        help="compare baseline and candidate reports against a budget",
        description=(
            "Compare two probe reports or two MCP reports. Enforces capture "
            "zero gaps and p95/p99, alias ok/no-copy/pool depth, AX/input p50 "
            "latency and MCP time/token budgets within the configured percent."
        ),
        epilog=epilog,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    compare.add_argument("--baseline", type=Path, required=True, help="baseline report JSON")
    compare.add_argument("--candidate", type=Path, required=True, help="candidate report JSON")
    compare.add_argument(
        "--max-regression-percent",
        "--max-regression",
        "--max-percent",
        dest="max_regression_percent",
        type=float,
        default=DEFAULT_MAX_REGRESSION_PERCENT,
        help="maximum allowed regression percent (default: 20)",
    )
    compare.add_argument("--out", type=Path, help="write JSON result to this file")
    compare.add_argument("--json", action="store_true", help="emit compact JSON to stdout")
    return parser


def _run_probe(args: argparse.Namespace) -> dict[str, Any]:
    if args.manifest is not None:
        if args.file is not None or args.kind is not None or args.task is not None:
            raise UsageError("--manifest cannot be combined with --file/--kind/--task")
        if args.elapsed_ms is not None or args.exit_code is not None:
            raise UsageError("--manifest entries carry their own elapsed_ms/exit_code")
        specs = load_probe_manifest(args.manifest)
        tasks = [
            parse_probe_file(
                spec["file"],
                spec["kind"],
                task=spec["task"],
                elapsed_ms=spec["elapsed_ms"],
                exit_code=spec["exit_code"],
            )
            for spec in specs
        ]
        return build_probe_report(tasks)
    if args.file is None or args.kind is None:
        raise UsageError("probe requires --manifest or both --kind and --file")
    elapsed = _validate_elapsed(args.elapsed_ms)
    task = parse_probe_file(
        args.file,
        args.kind,
        task=args.task,
        elapsed_ms=elapsed,
        exit_code=args.exit_code,
    )
    return build_probe_report([task])


def _run_mcp(args: argparse.Namespace) -> dict[str, Any]:
    if args.manifest is not None:
        if args.file is not None or args.task is not None or args.elapsed_ms is not None:
            raise UsageError("--manifest cannot be combined with --file/--task/--elapsed-ms")
        specs = load_mcp_manifest(args.manifest)
        combined: list[dict[str, Any]] = []
        malformed = 0
        ignored = 0
        seen: set[str] = set()
        for spec in specs:
            report = parse_mcp_transcript_file(
                spec["file"], task=spec["task"], elapsed_ms=spec["elapsed_ms"]
            )
            summary = report["summary"]
            malformed += int(summary.get("malformed_lines", 0))
            ignored += int(summary.get("ignored_lines", 0))
            for task in report["tasks"]:
                if task["task"] in seen:
                    raise UsageError(
                        f"duplicate task label across transcript files: {task['task']}"
                    )
                seen.add(task["task"])
                combined.append(task)
        return build_mcp_report(combined, malformed_lines=malformed, ignored_lines=ignored)
    if args.file is None:
        raise UsageError("mcp requires --manifest or --file")
    elapsed = _validate_elapsed(args.elapsed_ms)
    return parse_mcp_transcript_file(args.file, task=args.task, elapsed_ms=elapsed)


def main(
    argv: list[str] | None = None,
    *,
    stdout: Any = None,
    stderr: Any = None,
) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)
    out_stream = sys.stdout if stdout is None else stdout
    err_stream = sys.stderr if stderr is None else stderr
    try:
        if args.command == "probe":
            report = _run_probe(args)
            if args.out is not None:
                write_json_file(args.out, report)
            if args.json:
                out_stream.write(dump_json(report) + "\n")
            else:
                out_stream.write(format_probe_human(report))
            return 0
        if args.command == "mcp":
            report = _run_mcp(args)
            if args.out is not None:
                write_json_file(args.out, report)
            if args.json:
                out_stream.write(dump_json(report) + "\n")
            else:
                out_stream.write(format_mcp_human(report))
            return 0
        if args.command == "compare":
            max_percent = _validate_max_percent(args.max_regression_percent)
            baseline = _load_compare_report(args.baseline, "baseline")
            candidate = _load_compare_report(args.candidate, "candidate")
            result = compare_reports(baseline, candidate, max_percent)
            if args.out is not None:
                write_json_file(args.out, result)
            if args.json:
                out_stream.write(dump_json(result) + "\n")
            else:
                out_stream.write(format_compare_human(result))
            return 0 if result["passed"] else 1
    except UsageError as exc:
        err_stream.write(f"task_bench.py: error: {exc}\n")
        return 2
    except BenchError as exc:
        err_stream.write(f"task_bench.py: error: {exc}\n")
        return 1
    parser.error(f"unknown command: {args.command}")
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
