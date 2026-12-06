#!/usr/bin/env python3
"""Build a detailed changelog from engine commits.

The Markdown output uses `## <sha> · <date>` sections so the launcher can
render each commit as an expandable accordion item. An optional prepared
summary (for example AI-generated prose) can be composed above the commit
list with --summary-file; --source-file still replaces the whole file for
fully prepared changelogs and gets a standard header injected when missing.

Failure modes are explicit (PY-10..PY-14): a missing ``gh`` binary or
``GH_TOKEN``, a timed-out GitHub call or unparsable ``gh`` output exit with a
non-zero status instead of publishing an "_unavailable_" changelog.
"""

from __future__ import annotations

import argparse
import json
import logging
import os
import re
import shutil
import subprocess
from datetime import UTC, datetime
from pathlib import Path

from release_tools import (
    EXIT_ERROR,
    EXIT_USAGE,
    ReleaseError,
    atomic_write_text,
    run,
)

LOGGER = logging.getLogger("make_changelog")

#: Hard limit for a single ``gh api`` call (PY-10).
GH_TIMEOUT_SECONDS = 120
#: Extra attempts for transient GitHub failures (PY-10).
GH_ATTEMPTS = 3


def require_gh() -> None:
    """Fails early when ``gh`` or ``GH_TOKEN`` is unavailable (PY-14)."""
    if shutil.which("gh") is None:
        raise ReleaseError("gh is required to query engine commits", EXIT_USAGE)
    if not os.environ.get("GH_TOKEN") and not os.environ.get("GITHUB_TOKEN"):
        raise ReleaseError("GH_TOKEN is required to query engine commits", EXIT_USAGE)


def gh(*arguments: str) -> str:
    """Runs gh with the caller's token and returns stdout (PY-10).

    Raises:
        ReleaseError: when ``gh`` keeps failing after :data:`GH_ATTEMPTS`
            attempts or exceeds :data:`GH_TIMEOUT_SECONDS`.
    """
    command = ("gh", *arguments)
    last_error = ""
    for attempt in range(1, GH_ATTEMPTS + 1):
        try:
            result = subprocess.run(
                command,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                check=False,
                env=os.environ.copy(),
                timeout=GH_TIMEOUT_SECONDS,
            )
        except subprocess.TimeoutExpired:
            last_error = f"gh timed out after {GH_TIMEOUT_SECONDS}s"
        except OSError as error:
            raise ReleaseError(f"cannot run gh: {error}", EXIT_ERROR) from error
        else:
            if result.returncode == 0:
                return result.stdout
            last_error = (result.stderr or result.stdout).strip() or f"exit {result.returncode}"
        LOGGER.warning("gh attempt %d/%d failed: %s", attempt, GH_ATTEMPTS, last_error)
    raise ReleaseError(f"gh failed after {GH_ATTEMPTS} attempt(s): {last_error}", EXIT_ERROR)


def normalize_repo(value: str) -> str:
    """Converts a clone URL into the owner/name form used by the GitHub API."""
    repo = value.strip()
    for prefix in ("https://github.com/", "http://github.com/", "git@github.com:"):
        if repo.startswith(prefix):
            repo = repo[len(prefix) :]
            break
    return repo.removesuffix(".git")


def commits(repo: str, previous: str, current: str, limit: int) -> list[dict[str, str]]:
    """Returns non-merge commits with author date and full message body.

    Raises:
        ReleaseError: when ``gh`` emits lines that are not JSON (PY-12), which
            would otherwise silently drop commits.
    """
    query = (
        '.commits[]? | select(.parents | length == 1) | '
        '{sha: .sha, date: .commit.author.date, message: .commit.message}'
        if previous
        else '.[] | select(.parents | length == 1) | '
        '{sha: .sha, date: .commit.author.date, message: .commit.message}'
    )
    endpoint = (
        f"repos/{repo}/compare/{previous}...{current}" if previous
        else f"repos/{repo}/commits?sha={current}&per_page={limit}"
    )
    output = gh("api", endpoint, "--paginate", "--jq", query)
    result: list[dict[str, str]] = []
    seen: set[str] = set()
    broken: list[str] = []
    for line in output.splitlines():
        if not line.strip():
            continue
        try:
            item = json.loads(line)
        except json.JSONDecodeError as error:
            broken.append(f"{error}: {line[:120]}")
            continue
        message = item.get("message", "")
        subject = message.strip().splitlines()[0].strip() if message.strip() else ""
        if not subject or subject.startswith("Merge ") or subject in seen:
            continue
        seen.add(subject)
        body = "\n".join(message.strip().splitlines()[1:]).strip()
        result.append({
            "sha": item.get("sha", "")[:12],
            "date": item.get("date", ""),
            "subject": subject,
            "body": body,
        })
    if broken:
        for entry in broken:
            LOGGER.error("unparsable gh output: %s", entry)
        raise ReleaseError(f"{len(broken)} line(s) of gh output were not JSON", EXIT_ERROR)
    return result[:limit]


def render(
    repo: str,
    previous: str,
    current: str,
    entries: list[dict[str, str]],
    build_id: str = "",
    summary: str = "",
) -> str:
    """Formats commits into launcher-friendly Markdown.

    Only real commits start with ``## ``: the launcher treats every such line as
    a commit entry, so the range banner is emitted as emphasis instead of a
    second-level heading (PY-20). A prepared summary, when given, becomes a
    ``### Summary`` section above the commits — the only place the launcher's
    summary parser looks for it.
    """
    generated = datetime.now(UTC).replace(microsecond=0).isoformat()
    title = f"Engine commits since {previous[:12]}" if previous else f"Engine commits up to {current[:12]}"
    lines = [
        "# Engine changelog",
        f"Generated: {generated}",
        *([f"Build: {build_id}"] if build_id else []),
        f"Range: {previous or 'initial'}..{current}",
        f"Repository: {repo}",
        "",
        f"_{title}_",
        "",
    ]
    if summary:
        lines += ["### Summary", "", summary, ""]
    if not entries:
        lines.append("No engine commits in this range.")
    for entry in entries:
        lines.append(f"## {entry['sha']} · {entry['date']}")
        lines.append(f"### {entry['subject']}")
        lines.append("")
        lines.append(entry["body"] or "_No commit body._")
        lines.append("")
    return "\n".join(lines) + "\n"


def normalize_summary(text: str) -> str:
    """Returns prepared summary prose, stripped of any Summary heading.

    ``render`` emits the ``### Summary`` heading itself; a heading in the
    prepared text would duplicate it. Other ``## `` headings are rejected:
    the launcher would parse them as commit entries.
    """
    lines = []
    for line in text.strip().splitlines():
        if line.strip().lower() in {"## summary", "### summary"}:
            continue
        if line.startswith("## "):
            raise ReleaseError(
                "summary must be prose without '## ' headings "
                "(the launcher parses those as commits)",
                EXIT_USAGE,
            )
        lines.append(line)
    summary = "\n".join(lines).strip()
    if not summary:
        raise ReleaseError("the prepared summary is empty", EXIT_USAGE)
    return summary


def with_header(
    text: str, repo: str, previous: str, current: str, build_id: str
) -> str:
    """Returns a prepared changelog with the standard header guaranteed.

    Release notes and the launcher look for ``Generated:``/``Range:`` near
    the top; a prepared file without them silently breaks both. A
    ``## Summary`` heading is demoted to ``### Summary`` so it is not parsed
    as a commit whose sha is "Summary".
    """
    text = re.sub(r"^## Summary[ \t]*$", "### Summary", text, flags=re.MULTILINE)
    head = text.splitlines()[:12]
    if any(line.startswith("Generated:") for line in head):
        return text
    generated = datetime.now(UTC).replace(microsecond=0).isoformat()
    header = ["# Engine changelog", f"Generated: {generated}"]
    if build_id:
        header.append(f"Build: {build_id}")
    if current:
        header.append(f"Range: {previous or 'initial'}..{current}")
    if repo:
        header.append(f"Repository: {normalize_repo(repo)}")
    header.append("")
    lines = text.splitlines()
    if lines and lines[0].startswith("# "):
        lines = lines[1:]
        while lines and not lines[0].strip():
            lines = lines[1:]
    return "\n".join(header + lines).rstrip() + "\n"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", help="clone URL or owner/name of the engine repo")
    parser.add_argument("--from", dest="previous", default="", help="previous engine revision")
    parser.add_argument("--to", dest="current", default="", help="current engine revision")
    parser.add_argument("--output", required=True, type=Path, help="changelog path (written atomically)")
    parser.add_argument("--source-file", type=Path, help="use a prepared changelog instead of querying GitHub")
    parser.add_argument(
        "--summary-file",
        type=Path,
        help="prepared summary prose (for example AI-generated) composed above the collected commits",
    )
    parser.add_argument("--build-id", default="", help="UTC build id written into the changelog header")
    parser.add_argument("--limit", type=int, default=30)
    return parser.parse_args()


def validate(args: argparse.Namespace) -> None:
    """Checks the arguments before anything is written (PY-13).

    ``--output`` is a plain path, so a usage error never truncates an existing
    changelog; the file is only replaced once the content is complete.
    """
    if args.limit < 1:
        raise ReleaseError("--limit must be at least 1", EXIT_USAGE)
    if args.source_file is not None and args.summary_file is not None:
        raise ReleaseError(
            "--source-file and --summary-file are mutually exclusive", EXIT_USAGE
        )
    if args.source_file is not None:
        if not args.source_file.is_file():
            raise ReleaseError(f"--source-file not found: {args.source_file}", EXIT_USAGE)
        return
    if not args.repo or not args.current:
        raise ReleaseError("--repo and --to are required without --source-file", EXIT_USAGE)


def main() -> int:
    args = parse_args()
    validate(args)
    if args.source_file is not None:
        text = args.source_file.read_text(encoding="utf-8")
        if not text.strip():
            raise ReleaseError(f"--source-file is empty: {args.source_file}", EXIT_ERROR)
        text = with_header(text, args.repo or "", args.previous, args.current, args.build_id)
        atomic_write_text(args.output, text)
        return 0
    summary = ""
    if args.summary_file is not None:
        if not args.summary_file.is_file():
            raise ReleaseError(f"--summary-file not found: {args.summary_file}", EXIT_USAGE)
        summary = normalize_summary(args.summary_file.read_text(encoding="utf-8"))
    require_gh()
    repo = normalize_repo(args.repo)
    entries = commits(repo, args.previous, args.current, args.limit)
    atomic_write_text(
        args.output,
        render(repo, args.previous, args.current, entries, args.build_id, summary),
    )
    LOGGER.info("wrote %d commit(s) to %s", len(entries), args.output)
    return 0


if __name__ == "__main__":
    run(main)
