#!/usr/bin/env python3
"""Build the release/nightly build report (``BUILD_REPORT.json`` + ``.md``)
and the GitHub release notes.

The human-readable report is deliberately plain: the commits since the
previous tag grouped by their ``Area:`` prefix (the repo's title
convention), with PR/issue references linked — direct-to-main commits
and merged PRs (squash subjects ``Area: … (#NN)``) alike — followed by
links to the changelog / compare view / previous release. Nothing else:
no changelog parsing (the curated ``CHANGELOG.md`` is linked, not
quoted — with one exception: the version section's ``### Highlights``
and ``### Breaking`` sections, when present, head the release notes),
no build
metadata (legs, toolchains, targets), no verification section - the
JSON report and the workflow outcome carry that, and nobody acts on
toolchain strings.

* ``--kind release-report`` runs in the publish job of ``release-app.yml``
  after the per-OS artifacts and the merged ``SHA256SUMS`` are collected. It
  recomputes size and SHA-256 for every asset in ``dist/``, verifies the
  merged checksums cover the shipped files, and merges the per-leg fragments
  (``--kind leg-fragment``, one per build leg: smoke result only). The
  report itself is a CI artifact (workflow artifact + run summary), not a
  release asset: the release page carries only the platform launcher files
  and ``SHA256SUMS``, which are what the build-provenance attestation signs.
  Verify a downloaded release with ``sha256sum -c SHA256SUMS`` and
  ``gh attestation verify``.

* ``--kind release-notes`` renders just the changes + links body used as
  the GitHub Release notes file (create and edit), from the same inputs.

* ``--kind nightly-report`` runs in a summary job after both nightly legs.
  Each leg writes a ``--kind nightly-fragment`` fragment summarizing its
  nextest JUnit report; the merge job aggregates per-OS test counts, the
  failing test names and the overall result into the same report pair,
  uploaded as a workflow artifact (nightly publishes no GitHub Release).

Fragments are the only thing a build leg owes the merge jobs, so a leg stays
a plain build + smoke test and all report logic lives here, unit-tested in
``scripts/tests/test_make_build_report.py``.
"""

from __future__ import annotations

import argparse
import json
import logging
import os
import re
import xml.etree.ElementTree as ET
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from release_tools import (
    EXIT_USAGE,
    ReleaseError,
    atomic_write_json,
    atomic_write_text,
    github_output,
    run,
    sha256_file,
)

LOGGER = logging.getLogger("make_build_report")

SCHEMA_VERSION = 1
REPORT_JSON = "BUILD_REPORT.json"
REPORT_MD = "BUILD_REPORT.md"
CHECKSUMS_FILE = "SHA256SUMS"
#: Legs every release must contain. Extra legs (the ARM beta legs, which are
#: allowed to fail) are optional: a missing fragment drops them from the
#: report instead of failing the release.
REQUIRED_LEG_SUFFIXES = ("windows-x64", "linux-x64")


def expected_main_asset(suffix: str) -> str:
    """The published launcher asset a leg with ``suffix`` ships."""
    extension = ".exe" if suffix.startswith("windows-") else ".tar.gz"
    return f"reims-studio-{suffix}{extension}"


#: Report files never list themselves (see module docstring).
REPORT_NAMES = {REPORT_JSON, REPORT_MD}


def utc_now() -> str:
    """Returns the current UTC time as ``YYYY-MM-DDTHH:MM:SSZ``."""
    return datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


def run_context(args: argparse.Namespace) -> dict[str, Any]:
    """Collects commit/run identity from arguments, falling back to the
    ``GITHUB_*`` environment GitHub Actions provides. ``base_url`` is the
    repository web root used to link PRs, commits and releases; it stays
    empty outside CI unless ``--repo``/``$GITHUB_REPOSITORY`` says where
    the code lives."""
    commit = args.commit or os.environ.get("GITHUB_SHA", "")
    run_id = args.run_id or os.environ.get("GITHUB_RUN_ID", "")
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com").rstrip("/")
    repo = getattr(args, "repo", "") or os.environ.get("GITHUB_REPOSITORY", "")
    run_url = f"{server}/{repo}/actions/runs/{run_id}" if server and repo and run_id else ""
    return {
        "commit": commit,
        "ref": os.environ.get("GITHUB_REF_NAME", ""),
        "built_at": args.built_at or utc_now(),
        "repo": repo,
        "base_url": f"{server}/{repo}" if repo else "",
        "run": {
            "id": run_id,
            "attempt": args.run_attempt or os.environ.get("GITHUB_RUN_ATTEMPT", ""),
            "url": run_url,
            "workflow": os.environ.get("GITHUB_WORKFLOW", ""),
        },
    }


_REF_RE = re.compile(r"(?<![/\w])#(\d+)\b")
_AREA_RE = re.compile(r"^([A-Za-z][\w-]*):\s+(.*)$")

def link_refs(text: str, base_url: str) -> str:
    """Links bare ``#123`` PR/issue references to the repository issues page
    (GitHub redirects PR numbers there too). Without a base URL the text is
    returned unchanged; references already inside a URL are left alone."""
    if not base_url:
        return text
    return _REF_RE.sub(lambda m: f"[#{m.group(1)}]({base_url}/issues/{m.group(1)})", text)


def group_commits(subjects: list[str], base_url: str) -> str:
    """Renders commit subjects grouped by their ``Area:`` prefix (the title
    convention CONTRIBUTING.md requires), in first-appearance order, with
    PR/issue references linked. Subjects without a prefix land in
    ``Other``. That is the whole logic: own commits and merged PRs
    (squash subjects carry ``(#NN)``) read the same way."""
    groups: dict[str, list[str]] = {}
    for raw in subjects:
        subject = raw.strip().removeprefix("-").strip()
        if not subject:
            continue
        match = _AREA_RE.match(subject)
        area, text = (match.group(1), match.group(2)) if match else ("Other", subject)
        groups.setdefault(area, []).append(f"- {link_refs(text.strip(), base_url)}")
    lines: list[str] = []
    for area, bullets in groups.items():
        lines += [f"### {area}", ""]
        lines += bullets
        lines.append("")
    return "\n".join(lines).rstrip()


def read_subjects(args: argparse.Namespace) -> list[str]:
    """Reads the one-subject-per-line commits file the workflow collected
    from ``git log``; a missing file reads as no commits."""
    if args.commits_file and args.commits_file.is_file():
        return args.commits_file.read_text(encoding="utf-8").splitlines()
    return []


def release_links(base_url: str, tag: str, previous_tag: str) -> dict[str, str]:
    """The three links a reader needs: the changelog at this tag, the
    compare view against the previous release, and that previous release.
    (No all-releases index, no commit link — the changes list already
    links every PR/commit it mentions.)"""
    if not base_url:
        return {}
    links = {"changelog": f"{base_url}/blob/{tag}/CHANGELOG.md"}
    if previous_tag:
        links["compare"] = f"{base_url}/compare/{previous_tag}...{tag}"
        links["previous_release"] = f"{base_url}/releases/tag/{previous_tag}"
    return links


def render_links(links: dict[str, str], previous_tag: str, tag: str) -> list[str]:
    """Formats the links dict as a ``## Links`` section (empty without a
    repository base URL)."""
    if not links:
        return []
    lines = ["## Links", ""]
    lines.append(f"- [Changelog]({links['changelog']})")
    if "compare" in links:
        lines.append(f"- [Changes {previous_tag}…{tag}]({links['compare']})")
    if "previous_release" in links:
        lines.append(f"- [Previous release {previous_tag}]({links['previous_release']})")
    lines.append("")
    return lines


def list_artifacts(dist: Path) -> list[dict[str, Any]]:
    """Returns ``{name, size, sha256}`` for every file in ``dist``, sorted."""
    if not dist.is_dir():
        raise ReleaseError(f"dist directory does not exist: {dist}")
    artifacts = []
    for path in sorted(dist.iterdir(), key=lambda entry: entry.name):
        if path.is_file():
            artifacts.append(
                {"name": path.name, "size": path.stat().st_size, "sha256": sha256_file(path)}
            )
    return artifacts


def load_fragments(directory: Path) -> list[dict[str, Any]]:
    """Reads every ``*.json`` fragment in ``directory`` (sorted by name)."""
    fragments: list[dict[str, Any]] = []
    if directory.is_dir():
        for path in sorted(directory.glob("*.json")):
            try:
                payload = json.loads(path.read_text(encoding="utf-8"))
            except (OSError, ValueError) as error:
                raise ReleaseError(f"cannot read fragment {path}: {error}") from error
            if not isinstance(payload, dict):
                raise ReleaseError(f"fragment {path} is not a JSON object")
            fragments.append(payload)
    return fragments


def parse_junit(path: Path) -> tuple[dict[str, Any] | None, str]:
    """Summarizes a nextest JUnit file: ``(summary, "parsed")`` or
    ``(None, "missing"|"malformed")``. A leg that died before nextest ran
    (compile error, cancellation) has no usable report; the fragment still
    records the leg conclusion so the merge stays informative."""
    if not path.is_file():
        return None, "missing"
    try:
        root = ET.parse(path).getroot()
    except (OSError, ET.ParseError):
        return None, "malformed"
    tests = failures = errors = skipped = 0
    seconds = 0.0
    failed_tests: list[str] = []
    for suite in root.iter("testsuite"):
        tests += int(suite.get("tests", "0") or 0)
        failures += int(suite.get("failures", "0") or 0)
        errors += int(suite.get("errors", "0") or 0)
        skipped += int(suite.get("skipped", "0") or 0)
        for case in suite.iter("testcase"):
            # nextest puts elapsed time on each testcase, not on the suite.
            seconds += float(case.get("time", "0") or 0)
            if case.find("failure") is not None or case.find("error") is not None:
                classname = case.get("classname", "")
                name = case.get("name", "?")
                failed_tests.append(f"{classname}.{name}" if classname else name)
    summary = {
        "tests": tests,
        "failures": failures,
        "errors": errors,
        "skipped": skipped,
        "time_seconds": round(seconds, 3),
        "failed_tests": failed_tests,
    }
    return summary, "parsed"


def parse_sums(path: Path) -> dict[str, str]:
    """Reads a ``SHA256SUMS``-format file into ``{name: digest}``."""
    entries: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        parts = line.split()
        if len(parts) >= 2:
            entries[parts[1].lstrip("*")] = parts[0].lower()
    return entries


def is_checksum_file(name: str) -> bool:
    """Whether ``name`` is a checksum manifest rather than a shipped asset:
    the merged ``SHA256SUMS`` or a per-leg ``SHA256SUMS-<suffix>`` that was
    concatenated into it."""
    return name == CHECKSUMS_FILE or name.startswith(f"{CHECKSUMS_FILE}-")


def verify_checksums(dist: Path, artifacts: list[dict[str, Any]]) -> int:
    """Checks the merged ``SHA256SUMS`` against the files on disk.

    Every entry must match the recomputed digest, every per-leg
    ``SHA256SUMS-*`` must agree with the merged file (it is a concatenation),
    and every shipped file except the checksum manifests and the reports
    must be covered. Returns the number of verified merged entries; any gap
    or mismatch is an error, so a half-merged or corrupted ``dist/`` never
    reaches the release."""
    sums_path = dist / CHECKSUMS_FILE
    if not sums_path.is_file():
        raise ReleaseError(f"{CHECKSUMS_FILE} is missing in {dist}")
    by_name = {artifact["name"]: artifact["sha256"] for artifact in artifacts}
    merged = parse_sums(sums_path)
    for name, digest in merged.items():
        if name not in by_name:
            raise ReleaseError(f"{CHECKSUMS_FILE} lists {name}, which is not in dist/")
        if by_name[name] != digest:
            raise ReleaseError(f"{CHECKSUMS_FILE} checksum mismatch for {name}")
    for path in sorted(dist.glob(f"{CHECKSUMS_FILE}-*")):
        if not path.is_file():
            continue
        for name, digest in parse_sums(path).items():
            if merged.get(name) != digest:
                raise ReleaseError(
                    f"{path.name} disagrees with {CHECKSUMS_FILE} on {name}"
                )
    uncovered = sorted(
        name
        for name in by_name
        if name not in merged and not is_checksum_file(name) and name not in REPORT_NAMES
    )
    if uncovered:
        raise ReleaseError(f"{CHECKSUMS_FILE} does not cover: {', '.join(uncovered)}")
    return len(merged)


def make_leg_fragment(args: argparse.Namespace) -> int:
    """Writes one release build leg's fragment from its finished ``dist/``:
    only the smoke result is worth recording — that is all the report uses."""
    if not args.suffix:
        raise ReleaseError("--suffix is required for --kind leg-fragment", EXIT_USAGE)
    fragment = {
        "schema_version": SCHEMA_VERSION,
        "kind": "leg",
        "suffix": args.suffix,
        "smoke_test": args.smoke_test,
        "artifacts": [entry["name"] for entry in list_artifacts(args.dist)],
    }
    atomic_write_json(args.output, fragment)
    LOGGER.info("wrote leg fragment for %s to %s", args.suffix, args.output)
    return 0


def make_nightly_fragment(args: argparse.Namespace) -> int:
    """Writes one nightly leg's fragment from its JUnit report."""
    if not args.junit:
        raise ReleaseError("--junit is required for --kind nightly-fragment", EXIT_USAGE)
    tests, junit_status = parse_junit(args.junit)
    fragment = {
        "schema_version": SCHEMA_VERSION,
        "kind": "nightly-leg",
        "os": args.os or os.environ.get("RUNNER_OS", ""),
        "conclusion": args.conclusion,
        "junit": junit_status,
        "tests": tests,
    }
    atomic_write_json(args.output, fragment)
    LOGGER.info("wrote nightly fragment (%s) to %s", junit_status, args.output)
    return 0


def changelog_subsection(changelog: Path, version: str, heading: str) -> list[str]:
    """The lines under ``### <heading>`` in a changelog version section:
    ``## [<version>]`` when it exists, else ``## [Unreleased]``. A version
    section without the heading yields nothing — it never falls back to
    an unrelated Unreleased one."""
    if not changelog.is_file():
        return []
    try:
        lines = changelog.read_text(encoding="utf-8").splitlines()
    except OSError:
        return []
    for header in (f"## [{version}]", "## [Unreleased]"):
        start = next(
            (
                i
                for i, line in enumerate(lines)
                if line.strip() == header or line.strip().startswith(header + " ")
            ),
            None,
        )
        if start is None:
            continue
        for i in range(start + 1, len(lines)):
            if lines[i].startswith("## "):
                break
            if lines[i].strip() == heading:
                body = []
                for line in lines[i + 1 :]:
                    if line.startswith("##"):
                        break
                    body.append(line)
                while body and not body[0].strip():
                    body.pop(0)
                while body and not body[-1].strip():
                    body.pop()
                return body
        return []
    return []


def make_release_notes(args: argparse.Namespace) -> int:
    """Writes the GitHub Release notes body: the changelog's
    ``### Highlights`` line (as a GitHub alert) and ``### Breaking``
    section when the version section has them, the range's commits
    grouped by area, plus links. Fails when there are no commits, so a
    release never ships with empty notes."""
    if not args.version or not args.tag:
        raise ReleaseError("--version and --tag are required for --kind release-notes", EXIT_USAGE)
    context = run_context(args)
    body = group_commits(read_subjects(args), context["base_url"])
    if not body:
        raise ReleaseError(
            f"no commits in {args.commits_file}: release notes would be empty"
        )
    previous = args.previous_tag or ""
    links = release_links(context["base_url"], args.tag, previous)
    lines = []
    highlight = [
        line.strip()
        for line in changelog_subsection(args.changelog, args.version, "### Highlights")
        if line.strip()
    ]
    if highlight:
        lines += ["## Highlights", "", "> [!IMPORTANT]", f"> {highlight[0]}", ""]
    breaking = changelog_subsection(args.changelog, args.version, "### Breaking")
    if breaking:
        lines += ["## Breaking", ""] + breaking + [""]
    lines.append(body)
    lines.append("")
    lines += render_links(links, previous, args.tag)
    atomic_write_text(args.output, "\n".join(lines).rstrip() + "\n")
    LOGGER.info("wrote release notes to %s", args.output)
    return 0


def render_release_markdown(report: dict[str, Any], changes_body: str) -> str:
    """Formats the release report for humans: what changed and where to
    read more — nothing else. Verification results live in the JSON report
    (``checksums``/``legs``/``gates``) and in the workflow outcome itself;
    sizes and digests are in ``SHA256SUMS``."""
    tag = report["tag"] or report["version"]
    day = str(report["built_at"])[:10]
    lines = [f"# Reims Studio {tag} — {day}", ""]
    lines.append(changes_body if changes_body else "_No changes recorded._")
    lines.append("")
    lines += render_links(report.get("links", {}), report["previous_tag"] or "", tag)
    return "\n".join(lines)


def make_release_report(args: argparse.Namespace) -> int:
    """Merges leg fragments + ``dist/`` into the release build report."""
    if not args.version or not args.tag:
        raise ReleaseError("--version and --tag are required for --kind release-report", EXIT_USAGE)
    fragments = load_fragments(args.fragments)
    legs = [fragment for fragment in fragments if fragment.get("kind") == "leg"]
    by_suffix = {str(leg.get("suffix")): leg for leg in legs}
    missing = [suffix for suffix in REQUIRED_LEG_SUFFIXES if suffix not in by_suffix]
    if missing:
        raise ReleaseError(
            f"release report is missing the fragments for {missing}; "
            f"got {sorted(by_suffix)}"
        )
    artifacts = list_artifacts(args.dist)
    entries = verify_checksums(args.dist, artifacts)
    names = {artifact["name"] for artifact in artifacts}
    merged_legs = []
    for suffix in sorted(by_suffix):
        leg = by_suffix[suffix]
        main_asset = expected_main_asset(suffix)
        if main_asset not in names:
            if suffix in REQUIRED_LEG_SUFFIXES:
                raise ReleaseError(f"leg {suffix} did not ship {main_asset}")
            # An optional (beta) leg may upload its fragment and then fail
            # before its assets: dropping it keeps that failure from
            # blocking the x64 release.
            LOGGER.warning("dropping optional leg %s: %s is missing", suffix, main_asset)
            continue
        merged_legs.append(
            {
                "suffix": suffix,
                "smoke_test": leg.get("smoke_test", ""),
                "main_asset": main_asset,
            }
        )
    context = run_context(args)
    previous = args.previous_tag or ""
    links = release_links(context["base_url"], args.tag, previous)
    changes_body = group_commits(read_subjects(args), context["base_url"])
    report: dict[str, Any] = {
        "schema_version": SCHEMA_VERSION,
        "kind": "release",
        **context,
        "version": args.version,
        "tag": args.tag,
        "previous_tag": previous or None,
        "gates": args.gates_result or "unknown",
        "links": links,
        "legs": merged_legs,
        "artifacts": [a for a in artifacts if a["name"] not in REPORT_NAMES],
        "checksums": {"file": CHECKSUMS_FILE, "verified": True, "entries": entries},
        "attestation": "build-provenance over dist/* (actions/attest-build-provenance)",
    }
    atomic_write_json(args.output_json, report)
    atomic_write_text(args.output_md, render_release_markdown(report, changes_body))
    LOGGER.info("wrote release build report for %s", args.tag)
    return 0


def render_nightly_markdown(report: dict[str, Any]) -> str:
    """Formats the nightly report for humans (workflow artifact + summary):
    the result, per-OS counts and the failing tests — nothing else."""
    headline = "pass" if report["result"] == "success" else "fail"
    base_url = report.get("base_url", "")
    commit = report["commit"]
    commit_text = f"[`{commit[:12]}`]({base_url}/commit/{commit})" if base_url and commit else f"`{commit}`"
    lines = [
        f"# Nightly report — {headline}",
        "",
        "| | |",
        "|---|---|",
        f"| Commit | {commit_text} |",
        f"| Built at | {report['built_at']} |",
        f"| Workflow run | {report['run']['url']} |",
        f"| Tests ({report['totals']['legs_with_results']}/{report['totals']['legs']} legs) "
        f"| {report['totals']['tests']} run, {report['totals']['failures']} failed, "
        f"{report['totals']['errors']} errors, {report['totals']['skipped']} skipped |",
        "",
        "## Per OS",
        "",
        "| OS | Conclusion | Tests | Failed | Skipped | Time |",
        "|---|---|---|---|---|---|",
    ]
    for leg in report["legs"]:
        tests = leg["tests"]
        if tests is None:
            lines.append(
                f"| {leg['os']} | {leg['conclusion']} | no JUnit report ({leg['junit']}) "
                "| — | — | — |"
            )
        else:
            failed = tests["failures"] + tests["errors"]
            lines.append(
                f"| {leg['os']} | {leg['conclusion']} | {tests['tests']} | {failed} "
                f"| {tests['skipped']} | {tests['time_seconds']}s |"
            )
    failed_names = [
        (leg["os"], name)
        for leg in report["legs"]
        if leg["tests"]
        for name in leg["tests"]["failed_tests"]
    ]
    if failed_names:
        lines += ["", "## Failed tests", ""]
        lines += [f"- `{os_name}`: `{name}`" for os_name, name in failed_names]
    lines.append("")
    return "\n".join(lines)


def make_nightly_report(args: argparse.Namespace) -> int:
    """Merges nightly leg fragments into the nightly build report."""
    fragments = load_fragments(args.fragments)
    legs = [f for f in fragments if f.get("kind") == "nightly-leg"]
    if not legs:
        raise ReleaseError(f"no nightly-leg fragments in {args.fragments}")
    legs.sort(key=lambda leg: str(leg.get("os", "")))
    totals = {"tests": 0, "failures": 0, "errors": 0, "skipped": 0}
    legs_with_results = 0
    for leg in legs:
        tests = leg.get("tests")
        if isinstance(tests, dict):
            legs_with_results += 1
            for key in totals:
                totals[key] += int(tests.get(key, 0))
    result = (
        "success"
        if all(leg.get("conclusion") == "success" for leg in legs)
        else "failure"
    )
    context = run_context(args)
    report: dict[str, Any] = {
        "schema_version": SCHEMA_VERSION,
        "kind": "nightly",
        **context,
        "result": result,
        "legs": [
            {
                "os": leg.get("os", ""),
                "conclusion": leg.get("conclusion", ""),
                "junit": leg.get("junit", ""),
                "tests": leg.get("tests"),
            }
            for leg in legs
        ],
        "totals": {**totals, "legs": len(legs), "legs_with_results": legs_with_results},
    }
    atomic_write_json(args.output_json, report)
    atomic_write_text(args.output_md, render_nightly_markdown(report))
    # Lets the workflow fail its summary job after the report artifact was
    # uploaded, without the merge step masking the legs' own failure.
    github_output("result", result)
    LOGGER.info("wrote nightly build report: %s", result)
    return 0


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--kind",
        required=True,
        choices=(
            "leg-fragment",
            "nightly-fragment",
            "release-report",
            "release-notes",
            "nightly-report",
        ),
        help="which report artifact to produce",
    )
    parser.add_argument("--dist", type=Path, default=Path("dist"), help="release assets dir")
    parser.add_argument("--fragments", type=Path, default=Path("fragments"), help="fragment dir")
    parser.add_argument("--suffix", default="", help="leg suffix (for example windows-x64)")
    parser.add_argument("--os", default="", help="runner OS label (defaults to $RUNNER_OS)")
    parser.add_argument("--smoke-test", default="", help="smoke result recorded by the leg")
    parser.add_argument("--conclusion", default="", help="nightly leg conclusion (step outcome)")
    parser.add_argument("--junit", type=Path, default=None, help="nextest JUnit XML of the leg")
    parser.add_argument("--version", default="", help="release version without leading v")
    parser.add_argument("--tag", default="", help="release tag (v<version>)")
    parser.add_argument("--previous-tag", default="", help="previous v* tag, empty if none")
    parser.add_argument(
        "--commits-file",
        type=Path,
        default=None,
        help="one commit subject per line, used when the changelog has no section",
    )
    parser.add_argument(
        "--changelog",
        type=Path,
        default=Path("CHANGELOG.md"),
        help="curated changelog the release-notes highlight line is lifted from",
    )
    parser.add_argument(
        "--repo",
        default="",
        help="owner/name for web links (defaults to $GITHUB_REPOSITORY)",
    )
    parser.add_argument("--gates-result", default="", help="CI gates job result for the tag")
    parser.add_argument("--commit", default="", help="commit SHA (defaults to $GITHUB_SHA)")
    parser.add_argument("--run-id", default="", help="workflow run id (defaults to $GITHUB_RUN_ID)")
    parser.add_argument("--run-attempt", default="", help="workflow run attempt")
    parser.add_argument("--built-at", default="", help="UTC build timestamp (defaults to now)")
    parser.add_argument("--output", type=Path, default=Path("fragment.json"), help="fragment path")
    parser.add_argument("--output-json", type=Path, default=Path(REPORT_JSON))
    parser.add_argument("--output-md", type=Path, default=Path(REPORT_MD))
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    dispatch = {
        "leg-fragment": make_leg_fragment,
        "nightly-fragment": make_nightly_fragment,
        "release-report": make_release_report,
        "release-notes": make_release_notes,
        "nightly-report": make_nightly_report,
    }
    return dispatch[args.kind](args)


if __name__ == "__main__":
    run(main)
