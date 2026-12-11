#!/usr/bin/env python3
"""Tests for ``scripts/ci/extract_applescripts.py``.

The extractor pulls the AppleScript heredocs out of
``guest-agent/clip-agent.sh`` so the ``check-applescripts`` workflow can
compile-check them with ``osacompile`` on a macOS runner. AppleScript
compilation itself is unavailable on a Windows/Linux test host, so
these tests pin the extraction contract only: snippet files verbatim,
manifest line numbers (call line, body range, terminator) exact,
non-osascript heredocs skipped with a reason, inline ``osascript -e``
calls reported as uncovered, and unterminated heredocs rejected with
the marker and line in the error.

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
ROOT = Path(__file__).resolve().parents[2]
EXTRACTOR = SCRIPTS / "ci" / "extract_applescripts.py"
CLIP_AGENT = ROOT / "guest-agent" / "clip-agent.sh"


def run_extractor(
    *arguments: str,
) -> subprocess.CompletedProcess[str]:
    """Runs the extractor with the current interpreter."""
    return subprocess.run(
        [sys.executable, str(EXTRACTOR), *arguments],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
        timeout=120,
    )


class ExtractorTestCase(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.tmp = Path(self._temporary.name)
        self.addCleanup(self._temporary.cleanup)

    def write_script(self, lines: list[str], name: str = "synthetic.sh") -> Path:
        path = self.tmp / name
        path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
        return path

    def extract(
        self, lines: list[str], out_name: str = "out"
    ) -> tuple[subprocess.CompletedProcess[str], Path, dict]:
        source = self.write_script(lines)
        outdir = self.tmp / out_name
        result = run_extractor(str(source), str(outdir))
        manifest: dict = {}
        manifest_path = outdir / "manifest.json"
        if manifest_path.is_file():
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        return result, outdir, manifest


class SyntheticExtractionTests(ExtractorTestCase):
    # Line numbers below are the contract: every expected range in the
    # assertions is the 1-based index into this list.
    SYNTHETIC = [
        "#!/bin/sh",  # 1
        "run_osascript_bounded 5 out err <<'APPLESCRIPT'",  # 2
        "on run argv",  # 3
        "    return 1",  # 4
        "end run",  # 5
        "APPLESCRIPT",  # 6
        "osascript <<EOS",  # 7
        'display dialog "hi"',  # 8
        "EOS",  # 9
        "cat <<'TEXT'",  # 10
        "osascript -e 'tell application \"Finder\" to get name'",  # 11
        "<<'APPLESCRIPT'",  # 12
        "TEXT",  # 13
        "run_osascript_bounded 10 out err \\",  # 14
        "    \"$@\" <<'EOF'",  # 15
        "return 2",  # 16
        "EOF",  # 17
    ]

    def test_extracts_bounded_and_direct_osascript_heredocs(self) -> None:
        result, outdir, manifest = self.extract(self.SYNTHETIC)
        self.assertEqual(result.returncode, 0, result.stderr)

        self.assertEqual(manifest["schema_version"], 1)
        self.assertEqual(manifest["snippet_count"], 3)
        self.assertEqual(manifest["uncovered_calls"], [])
        expected = [
            # file, marker, via, call, body start, body end, terminator
            ("snippet-01.applescript", "APPLESCRIPT", "run_osascript_bounded", 2, 3, 5, 6),
            ("snippet-02.applescript", "EOS", "osascript", 7, 8, 8, 9),
            ("snippet-03.applescript", "EOF", "run_osascript_bounded", 15, 16, 16, 17),
        ]
        for entry, (name, marker, via, call, start, end, terminator) in zip(
            manifest["snippets"], expected, strict=True
        ):
            self.assertEqual(entry["file"], name)
            self.assertEqual(entry["marker"], marker)
            self.assertEqual(entry["via"], via)
            self.assertEqual(entry["call_line"], call)
            self.assertEqual(entry["source_start_line"], start)
            self.assertEqual(entry["source_end_line"], end)
            self.assertEqual(entry["terminator_line"], terminator)
            self.assertEqual(entry["line_count"], end - start + 1)
            body = (outdir / name).read_text(encoding="utf-8").splitlines()
            self.assertEqual(body, self.SYNTHETIC[start - 1 : end])

        # The stdout listing carries the same source ranges for logs.
        self.assertIn("snippet-01.applescript", result.stdout)
        self.assertIn(":3-5", result.stdout)

    def test_tsv_manifest_rows_match_json(self) -> None:
        result, outdir, manifest = self.extract(self.SYNTHETIC)
        self.assertEqual(result.returncode, 0, result.stderr)
        rows = (outdir / "manifest.tsv").read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(rows), manifest["snippet_count"])
        for row, entry in zip(rows, manifest["snippets"], strict=True):
            fields = row.split("\t")
            self.assertEqual(fields[0], entry["file"])
            self.assertEqual(int(fields[1]), entry["call_line"])
            self.assertEqual(int(fields[2]), entry["source_start_line"])
            self.assertEqual(int(fields[3]), entry["source_end_line"])
            self.assertEqual(fields[4], entry["marker"])
            self.assertEqual(fields[5], entry["via"])

    def test_non_osascript_heredoc_is_skipped_not_extracted(self) -> None:
        # The TEXT body (lines 11-12) looks exactly like osascript
        # input; body skipping must keep it out of both the snippets
        # and the uncovered-calls scan.
        result, outdir, manifest = self.extract(self.SYNTHETIC)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(manifest["skipped_heredocs"]), 1)
        skipped = manifest["skipped_heredocs"][0]
        self.assertEqual(skipped["marker"], "TEXT")
        self.assertEqual(skipped["call_line"], 10)
        self.assertEqual(skipped["source_start_line"], 11)
        self.assertEqual(skipped["source_end_line"], 12)
        self.assertEqual(skipped["terminator_line"], 13)
        self.assertIn("not attached to an osascript", skipped["reason"])
        for entry in manifest["snippets"]:
            body = (outdir / entry["file"]).read_text(encoding="utf-8")
            self.assertNotIn("Finder", body)

    def test_broken_snippet_is_located_by_manifest_line_numbers(self) -> None:
        # The extractor cannot compile AppleScript on this host; what
        # it guarantees is the map osacompile errors are read against:
        # snippet line N is source line body_start_line + N - 1.
        lines = [
            "#!/bin/sh",  # 1
            "run_osascript_bounded 5 out err <<'APPLESCRIPT'",  # 2
            'use framework "AppKit"',  # 3
            "on run argv",  # 4
            "    set probeLen to probeData's length()",  # 5 (the live bug)
            "end run",  # 6
            "APPLESCRIPT",  # 7
        ]
        result, outdir, manifest = self.extract(lines)
        self.assertEqual(result.returncode, 0, result.stderr)
        entry = manifest["snippets"][0]
        self.assertEqual(entry["source_start_line"], 3)
        self.assertEqual(entry["source_end_line"], 6)
        snippet_lines = (outdir / entry["file"]).read_text(
            encoding="utf-8"
        ).splitlines()
        bad_offset = next(
            i for i, line in enumerate(snippet_lines) if "length()" in line
        )
        source_line = entry["source_start_line"] + bad_offset
        self.assertEqual(source_line, 5)
        self.assertEqual(lines[source_line - 1], snippet_lines[bad_offset])

    def test_unterminated_heredoc_is_a_parse_error_with_line_numbers(
        self,
    ) -> None:
        lines = [
            "#!/bin/sh",  # 1
            "run_osascript_bounded 5 out err <<'APPLESCRIPT'",  # 2
            "on run argv",  # 3
        ]
        result, outdir, _manifest = self.extract(lines)
        self.assertEqual(result.returncode, 2)
        self.assertIn("APPLESCRIPT", result.stderr)
        self.assertIn(":2:", result.stderr)
        self.assertIn("unterminated", result.stderr)
        self.assertFalse((outdir / "snippet-01.applescript").exists())
        self.assertFalse((outdir / "manifest.json").exists())

    def test_inline_osascript_e_is_uncovered_and_fails(self) -> None:
        lines = [
            "#!/bin/sh",  # 1
            "osascript -e 'display dialog \"hi\"'",  # 2
            "run_osascript_bounded 5 out err <<'APPLESCRIPT'",  # 3
            "return 1",  # 4
            "APPLESCRIPT",  # 5
        ]
        result, outdir, manifest = self.extract(lines)
        self.assertEqual(result.returncode, 3)
        self.assertIn(":2:", result.stderr)
        self.assertTrue((outdir / "snippet-01.applescript").is_file())
        self.assertEqual(len(manifest["uncovered_calls"]), 1)
        uncovered = manifest["uncovered_calls"][0]
        self.assertEqual(uncovered["line"], 2)
        self.assertIn("osascript -e", uncovered["text"])

    def test_no_osascript_heredocs_is_an_error_not_a_vacuous_pass(
        self,
    ) -> None:
        result, _outdir, manifest = self.extract(["#!/bin/sh", "echo hi"])
        self.assertEqual(result.returncode, 2)
        self.assertIn("no AppleScript heredocs", result.stderr)
        self.assertEqual(manifest["snippet_count"], 0)

    def test_stale_snippets_are_removed_on_rerun(self) -> None:
        result, outdir, _manifest = self.extract(self.SYNTHETIC[:6])
        self.assertEqual(result.returncode, 0, result.stderr)
        (outdir / "snippet-99.applescript").write_text(
            "stale\n", encoding="utf-8"
        )
        source = self.write_script(self.SYNTHETIC[:6], "again.sh")
        result = run_extractor(str(source), str(outdir))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((outdir / "snippet-99.applescript").exists())
        self.assertTrue((outdir / "snippet-01.applescript").is_file())

    def test_missing_input_is_an_error(self) -> None:
        missing = self.tmp / "does-not-exist.sh"
        result = run_extractor(str(missing), str(self.tmp / "out"))
        self.assertEqual(result.returncode, 2)
        self.assertIn("does-not-exist.sh", result.stderr)


class RealClipAgentTests(ExtractorTestCase):
    def test_extracts_every_applescript_heredoc_in_clip_agent(self) -> None:
        outdir = self.tmp / "real"
        result = run_extractor(str(CLIP_AGENT), str(outdir))
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads((outdir / "manifest.json").read_text(encoding="utf-8"))

        source_text = CLIP_AGENT.read_text(encoding="utf-8")
        source_lines = source_text.splitlines()
        # Independent inventory: every `<<'APPLESCRIPT'` opener in the
        # file must become exactly one snippet (none dropped, none
        # invented), and the raw `osascript -` plumbing inside
        # run_osascript_bounded must not read as an uncovered call.
        self.assertEqual(
            manifest["snippet_count"], source_text.count("<<'APPLESCRIPT'")
        )
        self.assertGreaterEqual(manifest["snippet_count"], 8)
        self.assertEqual(manifest["skipped_heredocs"], [])
        self.assertEqual(manifest["uncovered_calls"], [])

        for entry in manifest["snippets"]:
            self.assertEqual(entry["marker"], "APPLESCRIPT")
            self.assertEqual(entry["via"], "run_osascript_bounded")
            self.assertEqual(
                entry["source_start_line"], entry["call_line"] + 1
            )
            self.assertEqual(
                entry["terminator_line"], entry["source_end_line"] + 1
            )
            self.assertEqual(source_lines[entry["call_line"] - 1].count("<<'APPLESCRIPT'"), 1)
            self.assertEqual(
                source_lines[entry["terminator_line"] - 1].strip(), "APPLESCRIPT"
            )
            body = (outdir / entry["file"]).read_text(
                encoding="utf-8"
            ).splitlines()
            self.assertEqual(
                body,
                source_lines[
                    entry["source_start_line"] - 1 : entry["source_end_line"]
                ],
            )

    def test_probe_snippet_uses_length_of_not_message_send(self) -> None:
        # The regression that motivated the CI check: `probeData's
        # length()` is a syntax error the parser reports on the
        # following line, found live on the VM. The extracted probe
        # snippet must keep the fixed form.
        outdir = self.tmp / "real"
        result = run_extractor(str(CLIP_AGENT), str(outdir))
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads((outdir / "manifest.json").read_text(encoding="utf-8"))
        probe_bodies = [
            body
            for entry in manifest["snippets"]
            if "probeData" in (body := (outdir / entry["file"]).read_text(encoding="utf-8"))
        ]
        self.assertTrue(probe_bodies)
        for body in probe_bodies:
            self.assertIn("length of probeData", body)
            self.assertNotIn("probeData's length()", body)


class HelpTests(unittest.TestCase):
    def test_help(self) -> None:
        result = run_extractor("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("script", result.stdout)
        self.assertIn("outdir", result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
