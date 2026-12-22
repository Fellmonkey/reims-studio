#!/usr/bin/env python3
"""Reports which engine build inputs changed since the last published build.

The engine factory spends about twenty minutes per platform compiling QEMU and
its tools. This check compares the inputs that can actually change the engine
with the state published by the previous build, so a run can say explicitly why
a rebuild is needed (or why it is not).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
from pathlib import Path

# The shared helpers live one directory above this script (scripts/).
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from release_tools import (  # noqa: E402
    ReleaseError,
    atomic_write_json,
    atomic_write_text,
    github_output,
    run,
    sha256_file,
)

# Upstream files and trees that feed the engine bundle. Documentation changes do
# not rebuild an engine (PY-21), so only build inputs are listed here.
# guest/prebuilt-arm64e is the arm64 guest payload the ARM channel bundles;
# adding it changes the fingerprint once, so both channels rebuild exactly once
# on their next run (expected, not a regression).
UPSTREAM_WATCH = (
    "Makefile",
    "Cargo.toml",
    "scripts/install-ctl.sh",
    "xtask/src",
    "guest/prebuilt",
    "guest/prebuilt-arm64e",
    "firmware/prebuilt",
)

# Files in this repository that change how the engine is built or described.
# The whole scripts/ci tree is watched rather than a hand-maintained file list,
# so a new helper cannot silently drop out of the fingerprint (PY-21).
LOCAL_WATCH = (
    "engine-meta.toml",
    "patches",
    "scripts/ci",
    "scripts/release_tools.py",
    "scripts/make_manifest.py",
    "scripts/make_index.py",
    "scripts/make_changelog.py",
    ".github/workflows/build-engines.yml",
    # The ARM pipeline builds the same sources into its own channel. Watching
    # it here re-fingerprints both channels once when this entry is added or
    # the ARM workflow changes (expected: one rebuild, then stable).
    ".github/workflows/build-engines-arm.yml",
)

SCHEMA_VERSION = 1


def digest_path(path: Path) -> str:
    """Hashes a file or the sorted contents of a directory tree.

    Interpreter caches (``__pycache__``, ``*.pyc``) are ignored: they are
    regenerated locally and must not flip a published build state.
    """
    if path.is_file():
        return sha256_file(path)
    digest = hashlib.sha256()
    for child in sorted(p for p in path.rglob("*") if p.is_file()):
        if "__pycache__" in child.parts or child.suffix == ".pyc":
            continue
        digest.update(str(child.relative_to(path)).encode())
        digest.update(child.read_bytes())
    return digest.hexdigest()


def collect(upstream: Path, local: Path, args: argparse.Namespace) -> dict[str, str]:
    """Returns the current fingerprint of every watched input."""
    sources: dict[str, str] = {}
    for relative in UPSTREAM_WATCH:
        path = upstream / relative
        sources[f"upstream/{relative}"] = digest_path(path) if path.exists() else "absent"
    for relative in LOCAL_WATCH:
        path = local / relative
        sources[f"local/{relative}"] = digest_path(path) if path.exists() else "absent"
    # The resolved revision, not the raw --vgpu-ref: a branch-valued ref never
    # changes, so upstream movement on that branch would go unnoticed.
    sources["ref/vgpu"] = args.revision or args.vgpu_ref
    sources["ref/qemu"] = args.qemu_ref
    sources["ref/qemu_windows"] = args.qemu_ref_windows
    if args.vgpu_repo:
        # The publish job generates its changelog from this repository, so it
        # must be the fork the build actually came from.
        sources["repo/vgpu"] = args.vgpu_repo
    sources["build/channel"] = args.channel
    return sources


def previous_sources(path: Path | None) -> dict[str, str]:
    """Loads the previous build state, or returns an empty dict."""
    if path is None or not path.is_file():
        return {}
    try:
        state = json.loads(path.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        return {}
    if state.get("schema_version") != SCHEMA_VERSION:
        return {}
    value = state.get("sources", {})
    return value if isinstance(value, dict) else {}


def verdict(
    current: dict[str, str], previous: dict[str, str], force: bool
) -> tuple[bool, list[str]]:
    """Returns (rebuild needed, human-readable report lines)."""
    lines: list[str] = ["| Input | Result |", "| --- | --- |"]
    changed: list[str] = []
    for name in sorted(current):
        before = previous.get(name)
        if before is None:
            status = "new build input" if previous else "no previous build"
            changed.append(name)
        elif before == current[name]:
            status = "unchanged"
        else:
            status = "changed"
            changed.append(name)
        lines.append(f"| {name} | {status} |")
    for name in sorted(previous.keys() - current.keys()):
        lines.append(f"| {name} | removed |")
        changed.append(name)
    if not previous:
        lines.append("")
        lines.append("No previous build state was published, so a build is required.")
    rebuild = force or not previous or bool(changed)
    lines.append("")
    if rebuild:
        lines.append(f"Rebuild needed: yes ({len(changed)} input(s) differ).")
    else:
        lines.append("Rebuild needed: no; all watched inputs match the last build.")
    return rebuild, lines


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", required=True, type=Path)
    parser.add_argument("--local", required=True, type=Path)
    parser.add_argument("--state", type=Path, help="previous build-state.json")
    parser.add_argument("--output", required=True, type=Path, help="new build-state.json")
    parser.add_argument("--report", type=Path, help="optional markdown report")
    parser.add_argument("--vgpu-ref", required=True)
    parser.add_argument(
        "--vgpu-repo",
        default="",
        help="reims-vgpu repository URL the ref came from, recorded in the state",
    )
    parser.add_argument("--qemu-ref", required=True)
    parser.add_argument("--qemu-ref-windows", required=True)
    parser.add_argument("--channel", required=True)
    parser.add_argument(
        "--revision",
        default="",
        help="resolved engine source SHA recorded as this build's revision and "
        "as the ref/vgpu input (a branch-valued --vgpu-ref would never change)",
    )
    parser.add_argument(
        "--build-id",
        default="",
        help="UTC build stamp (YYYYMMDDTHHMMSSZ) recorded in the state",
    )
    parser.add_argument("--force", action="store_true", help="rebuild even if nothing changed")
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="print the report without writing the state, the report or step outputs",
    )
    parser.add_argument(
        "--no-github",
        action="store_true",
        help="do not write GITHUB_OUTPUT/GITHUB_STEP_SUMMARY (local runs)",
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    current = collect(args.upstream, args.local, args)
    rebuild, lines = verdict(current, previous_sources(args.state), args.force)
    report = "\n".join(lines) + "\n"
    print(report)
    if args.dry_run:
        print("dry run: build-state.json, report and step outputs were not written")
        return 0
    # The state is written first: a report that claims a build state only exists
    # once that state is on disk (PY-22).
    atomic_write_json(
        args.output,
        {
            "schema_version": SCHEMA_VERSION,
            "revision": args.revision or args.vgpu_ref,
            "build_id": args.build_id,
            "sources": current,
        },
    )
    if args.report:
        atomic_write_text(args.report, report)
    if args.no_github:
        return 0
    github_output("rebuild", "true" if rebuild else "false")
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with Path(summary).open("a", encoding="utf-8") as handle:
            handle.write("## Engine rebuild check\n\n" + report)
    return 0


if __name__ == "__main__":
    run(main)
