#!/usr/bin/env python3
"""Extracts embedded AppleScript heredocs from a POSIX shell script.

``guest-agent/clip-agent.sh`` feeds every AppleScript snippet to
``osascript`` through the bounded helper ``run_osascript_bounded``: the
script arrives on stdin from a heredoc at the call site (``<<'APPLESCRIPT'``
today) and the helper stages it to a file and runs ``osascript - "$@"``.
Neither the Python contract tests (no AppleScript compiler off macOS)
nor ``bash -n`` can see a syntax error inside those heredocs, so two
live bugs (``probeData's length()`` and the FileURL bookmark iteration)
only surfaced on the guest VM. This extractor pulls the snippets out
verbatim so the ``check-applescripts`` workflow can compile-check each
one with ``osacompile`` on a macOS runner.

Usage::

    python3 scripts/ci/extract_applescripts.py <script.sh> <outdir>

Writes ``snippet-NN.applescript`` per snippet (body verbatim, no header,
so compiler line N maps to source line ``body_start_line + N - 1``),
plus ``manifest.json`` (structured source ranges) and ``manifest.tsv``
(``file, call_line, body_start_line, body_end_line, marker, via`` — the
workflow's shell lookup). Stale ``snippet-*.applescript`` files and old
manifests in the output directory are removed first, so a re-run with
fewer snippets cannot leave a compilable ghost behind.

Pattern inventory (verified against ``clip-agent.sh``): one heredoc per
command, the marker on the ``run_osascript_bounded`` line itself (after
an optional ``\\`` continuation), terminated at column 0. This parser is
a deliberate line-level heuristic, not a shell lexer: it recognises
``<<[-]``, quoted or bare markers, one heredoc per logical command
line, comment stripping outside quotes, and body skipping. Anything it
cannot cover is reported, never silently dropped:

* heredocs not attached to an osascript invocation are recorded under
  ``skipped_heredocs`` in the manifest;
* inline ``osascript -e ...`` scripts (script text present in the file
  but not in a heredoc) are recorded under ``uncovered_calls`` and the
  exit code is 3, so CI fails instead of skipping a snippet;
* an unterminated heredoc is a parse error (exit 2) naming marker and
  line; finding zero snippets is also exit 2 (a vacuously green check
  would defeat the purpose).

The raw ``osascript - "$@"`` inside ``run_osascript_bounded`` is not
"uncovered": it receives the staged heredoc bodies, which are exactly
the snippets extracted here.

Exit codes: 0 ok, 2 usage/IO/parse error or no snippets, 3 uncovered
inline osascript calls.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path

SCHEMA_VERSION = 1
MANIFEST_JSON = "manifest.json"
MANIFEST_TSV = "manifest.tsv"
SNIPPET_GLOB = "snippet-*.applescript"

# Heredoc operator: <<[-] 'TAG' | "TAG" | TAG. The lookbehind keeps
# arithmetic `<<` (e.g. `1 << 2`, `(a << b)`) from matching, and `<<<`
# herestrings never match because `<` is not a valid marker start.
HEREDOC_RE = re.compile(
    r"(?<![A-Za-z0-9_(])<<(?:-)?[ \t]*"
    r"(?:'([^'\n]+)'|\"([^\"\n]+)\"|([A-Za-z_][A-Za-z0-9_]*))"
    r"(?![A-Za-z0-9_])"
)
OSASCRIPT_TOKEN_RE = re.compile(
    r"(?<![A-Za-z0-9_./-])(run_osascript_bounded|osascript)(?![A-Za-z0-9_-])"
)
INLINE_E_FLAG_RE = re.compile(r"(?<![A-Za-z0-9_-])-e(?![A-Za-z0-9_-])")


class ExtractionError(Exception):
    """A heredoc could not be parsed; the message carries line numbers."""


@dataclass(frozen=True)
class Snippet:
    index: int
    file_name: str
    marker: str
    via: str
    call_line: int
    body_start_line: int
    body_end_line: int
    terminator_line: int
    body: tuple[str, ...]

    def manifest_entry(self) -> dict[str, object]:
        return {
            "index": self.index,
            "file": self.file_name,
            "marker": self.marker,
            "via": self.via,
            "call_line": self.call_line,
            "source_start_line": self.body_start_line,
            "source_end_line": self.body_end_line,
            "terminator_line": self.terminator_line,
            "line_count": len(self.body),
        }

    def tsv_row(self) -> str:
        fields = (
            self.file_name,
            str(self.call_line),
            str(self.body_start_line),
            str(self.body_end_line),
            self.marker,
            self.via,
        )
        return "\t".join(fields)


@dataclass(frozen=True)
class SkippedHeredoc:
    marker: str
    call_line: int
    body_start_line: int
    body_end_line: int
    terminator_line: int
    reason: str

    def manifest_entry(self) -> dict[str, object]:
        return {
            "marker": self.marker,
            "call_line": self.call_line,
            "source_start_line": self.body_start_line,
            "source_end_line": self.body_end_line,
            "terminator_line": self.terminator_line,
            "reason": self.reason,
        }


@dataclass(frozen=True)
class UncoveredCall:
    line: int
    text: str
    reason: str

    def manifest_entry(self) -> dict[str, object]:
        return {"line": self.line, "text": self.text, "reason": self.reason}


@dataclass(frozen=True)
class Extraction:
    snippets: tuple[Snippet, ...]
    skipped: tuple[SkippedHeredoc, ...]
    uncovered: tuple[UncoveredCall, ...]


def strip_comment(line: str) -> str:
    """Truncates ``line`` at a ``#`` comment outside quotes (heuristic)."""
    in_single = False
    in_double = False
    previous = ""
    for position, char in enumerate(line):
        if char == "'" and not in_double and previous != "\\":
            in_single = not in_single
        elif char == '"' and not in_single and previous != "\\":
            in_double = not in_double
        elif char == "#" and not in_single and not in_double:
            if position == 0 or previous.isspace():
                return line[:position]
        previous = char
    return line


def _uncovered_inline_calls(
    logical_line: str, line_number: int
) -> list[UncoveredCall]:
    """Inline ``osascript -e`` invocations on one logical command line."""
    code = strip_comment(logical_line)
    found: list[UncoveredCall] = []
    for match in OSASCRIPT_TOKEN_RE.finditer(code):
        if match.group(1) != "osascript":
            continue
        tail = code[match.end() :]
        if "<<" in tail:
            continue  # script arrives via heredoc; handled as a snippet
        if INLINE_E_FLAG_RE.search(tail):
            found.append(
                UncoveredCall(
                    line=line_number,
                    text=logical_line.strip(),
                    reason=(
                        "inline osascript -e script is not a heredoc; "
                        "extract_applescripts.py does not compile it"
                    ),
                )
            )
    return found


def extract_snippets(lines: list[str], source_name: str) -> Extraction:
    """Parses heredocs out of shell ``lines`` (1-based numbers in output)."""
    snippets: list[Snippet] = []
    skipped: list[SkippedHeredoc] = []
    uncovered: list[UncoveredCall] = []
    pending = ""  # logical-line prefix carried over a `\` continuation
    index = 0
    while index < len(lines):
        raw_line = lines[index]
        line_number = index + 1
        logical_line = f"{pending}{raw_line}" if pending else raw_line
        code = strip_comment(logical_line)
        heredoc = HEREDOC_RE.search(code)
        if heredoc is None:
            uncovered.extend(_uncovered_inline_calls(logical_line, line_number))
            if raw_line.rstrip().endswith("\\"):
                pending = f"{logical_line.rstrip()[:-1]} "
            else:
                pending = ""
            index += 1
            continue

        single, double, bare = heredoc.groups()
        marker = single or double or bare or ""
        # The body starts on the next physical line; with `<<-` POSIX
        # allows tab indentation on the terminator, and accepting the
        # stripped form for both spellings matches the file's pattern.
        body: list[str] = []
        cursor = index + 1
        while cursor < len(lines) and lines[cursor].strip() != marker:
            body.append(lines[cursor])
            cursor += 1
        if cursor >= len(lines):
            raise ExtractionError(
                f"{source_name}:{line_number}: unterminated heredoc "
                f"'{marker}' (no '{marker}' terminator before end of file)"
            )
        terminator_line = cursor + 1
        body_start_line = line_number + 1
        body_end_line = body_start_line + len(body) - 1

        via_match = OSASCRIPT_TOKEN_RE.search(code)
        if via_match is None:
            skipped.append(
                SkippedHeredoc(
                    marker=marker,
                    call_line=line_number,
                    body_start_line=body_start_line,
                    body_end_line=body_end_line,
                    terminator_line=terminator_line,
                    reason="heredoc is not attached to an osascript invocation",
                )
            )
        else:
            number = len(snippets) + 1
            snippets.append(
                Snippet(
                    index=number,
                    file_name=f"snippet-{number:02d}.applescript",
                    marker=marker,
                    via=via_match.group(1),
                    call_line=line_number,
                    body_start_line=body_start_line,
                    body_end_line=body_end_line,
                    terminator_line=terminator_line,
                    body=tuple(body),
                )
            )
        pending = ""
        index = cursor + 1
    return Extraction(
        snippets=tuple(snippets),
        skipped=tuple(skipped),
        uncovered=tuple(uncovered),
    )


def build_manifest(source_name: str, extraction: Extraction) -> dict[str, object]:
    return {
        "schema_version": SCHEMA_VERSION,
        "source": source_name,
        "snippet_count": len(extraction.snippets),
        "snippets": [s.manifest_entry() for s in extraction.snippets],
        "skipped_heredocs": [h.manifest_entry() for h in extraction.skipped],
        "uncovered_calls": [c.manifest_entry() for c in extraction.uncovered],
    }


def snippet_text(snippet: Snippet) -> str:
    """Verbatim body with a trailing newline (no diagnostic header)."""
    if not snippet.body:
        return ""
    return "\n".join(snippet.body) + "\n"


def write_outputs(outdir: Path, source_name: str, extraction: Extraction) -> None:
    """Writes snippet files and both manifests, clearing stale outputs."""
    outdir.mkdir(parents=True, exist_ok=True)
    for stale in outdir.glob(SNIPPET_GLOB):
        stale.unlink()
    for name in (MANIFEST_JSON, MANIFEST_TSV):
        (outdir / name).unlink(missing_ok=True)
    for snippet in extraction.snippets:
        (outdir / snippet.file_name).write_text(
            snippet_text(snippet), encoding="utf-8", newline="\n"
        )
    (outdir / MANIFEST_JSON).write_text(
        json.dumps(build_manifest(source_name, extraction), indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )
    tsv_lines = [s.tsv_row() for s in extraction.snippets]
    (outdir / MANIFEST_TSV).write_text(
        "".join(f"{row}\n" for row in tsv_lines),
        encoding="utf-8",
        newline="\n",
    )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("script", type=Path, help="shell script to scan")
    parser.add_argument("outdir", type=Path, help="directory for snippets")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    source_name = str(args.script)
    try:
        text = args.script.read_text(encoding="utf-8")
    except OSError as exc:
        print(f"error: cannot read {source_name}: {exc}", file=sys.stderr)
        return 2
    try:
        extraction = extract_snippets(text.splitlines(), source_name)
    except ExtractionError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    try:
        write_outputs(args.outdir, source_name, extraction)
    except OSError as exc:
        print(f"error: cannot write to {args.outdir}: {exc}", file=sys.stderr)
        return 2

    for snippet in extraction.snippets:
        print(
            f"{snippet.file_name}  {source_name}:"
            f"{snippet.body_start_line}-{snippet.body_end_line}"
            f"  marker={snippet.marker} via={snippet.via}"
            f" (call line {snippet.call_line})"
        )
    print(
        f"extracted {len(extraction.snippets)} AppleScript snippet(s) "
        f"from {source_name} to {args.outdir}"
    )
    for heredoc in extraction.skipped:
        print(
            f"warning: skipped heredoc '{heredoc.marker}' at "
            f"{source_name}:{heredoc.call_line}: {heredoc.reason}",
            file=sys.stderr,
        )
    for call in extraction.uncovered:
        print(
            f"warning: uncovered osascript call at "
            f"{source_name}:{call.line}: {call.reason}",
            file=sys.stderr,
        )
    if not extraction.snippets:
        print(
            f"error: no AppleScript heredocs found in {source_name}; "
            "refusing a vacuous pass (see module docstring for patterns)",
            file=sys.stderr,
        )
        return 2
    if extraction.uncovered:
        print(
            f"error: {len(extraction.uncovered)} uncovered osascript "
            "call(s); the snippets above were written, but the inline "
            "scripts were not extracted",
            file=sys.stderr,
        )
        return 3
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
