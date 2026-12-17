#!/usr/bin/env python3
"""Tests for ``scripts/make_build_report.py`` (release + nightly reports).

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))


def run_script(
    *arguments: str, env: dict[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    """Runs the report script with the current interpreter."""
    environment = dict(os.environ)
    # Pop the repository identity too: CI sets it, and the no-repository
    # cases must stay deterministic there (explicit env below re-adds it).
    for name in (
        "GITHUB_OUTPUT",
        "GITHUB_STEP_SUMMARY",
        "GITHUB_SHA",
        "RUNNER_OS",
        "GITHUB_REPOSITORY",
        "GITHUB_SERVER_URL",
    ):
        environment.pop(name, None)
    if env:
        environment.update(env)
    return subprocess.run(
        [sys.executable, str(SCRIPTS / "make_build_report.py"), *arguments],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=environment,
        check=False,
        timeout=120,
    )


class TempDirTestCase(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.tmp = Path(self._temporary.name)
        self.addCleanup(self._temporary.cleanup)


def write_checksums(dist: Path, *names: str, target: str = "SHA256SUMS") -> None:
    """Writes a checksum manifest covering exactly ``names`` in ``dist``."""
    lines = []
    for name in names:
        digest = hashlib.sha256((dist / name).read_bytes()).hexdigest()
        lines.append(f"{digest}  {name}")
    (dist / target).write_text("\n".join(lines) + "\n", encoding="utf-8")


COMMITS_FIXTURE = """Studio: adds a system tray (#42)
CI: fixes the workflow (resolves #7)
plain commit without area
"""


def write_fragment(directory: Path, name: str, payload: dict) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / name
    path.write_text(json.dumps(payload), encoding="utf-8")
    return path


class ReleaseReportTests(TempDirTestCase):
    def _dist(self) -> Path:
        dist = self.tmp / "dist"
        dist.mkdir()
        (dist / "reims-studio-windows-x64.exe").write_bytes(b"windows binary")
        (dist / "VkLayer_reims_gpu_select.dll").write_bytes(b"layer")
        (dist / "reims-studio-linux-x64.tar.gz").write_bytes(b"linux archive")
        (dist / "LICENSE").write_bytes(b"license")
        write_checksums(
            dist,
            "reims-studio-windows-x64.exe",
            "VkLayer_reims_gpu_select.dll",
            "reims-studio-linux-x64.tar.gz",
            "LICENSE",
        )
        # The publish job uploads the per-leg manifests next to the merged
        # one; they are concatenations, not assets needing coverage.
        write_checksums(
            dist,
            "reims-studio-windows-x64.exe",
            "VkLayer_reims_gpu_select.dll",
            "LICENSE",
            target="SHA256SUMS-windows-x64",
        )
        write_checksums(
            dist,
            "reims-studio-linux-x64.tar.gz",
            target="SHA256SUMS-linux-x64",
        )
        return dist

    def _fragments(self) -> Path:
        fragments = self.tmp / "fragments"
        for suffix in ("windows-x64", "linux-x64"):
            write_fragment(
                fragments,
                f"build-report-{suffix}.json",
                {
                    "schema_version": 1,
                    "kind": "leg",
                    "suffix": suffix,
                    "smoke_test": "pass",
                    "artifacts": [],
                },
            )
        return fragments

    def _commits_file(self) -> Path:
        commits = self.tmp / "COMMITS.tmp"
        commits.write_text(COMMITS_FIXTURE, encoding="utf-8")
        return commits

    def _release_args(self, dist: Path, fragments: Path) -> list[str]:
        return [
            "--kind",
            "release-report",
            "--dist",
            str(dist),
            "--fragments",
            str(fragments),
            "--commits-file",
            str(self._commits_file()),
            "--version",
            "1.2.3",
            "--tag",
            "v1.2.3",
            "--previous-tag",
            "v1.2.2",
            "--gates-result",
            "success",
            "--commit",
            "abc123",
            "--built-at",
            "2026-12-06T04:00:00Z",
            "--output-json",
            str(self.tmp / "BUILD_REPORT.json"),
            "--output-md",
            str(self.tmp / "BUILD_REPORT.md"),
        ]

    def test_merges_legs_and_verifies_checksums(self) -> None:
        result = run_script(
            *self._release_args(self._dist(), self._fragments()),
            env={
                "GITHUB_REPOSITORY": "Fellmonkey/reims-studio",
                "GITHUB_SERVER_URL": "https://github.com",
            },
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.tmp / "BUILD_REPORT.json").read_text(encoding="utf-8"))
        self.assertEqual(report["kind"], "release")
        self.assertEqual(report["version"], "1.2.3")
        self.assertEqual(report["previous_tag"], "v1.2.2")
        self.assertEqual(report["gates"], "success")
        self.assertNotIn("changelog_source", report)
        self.assertEqual(
            report["links"]["compare"],
            "https://github.com/Fellmonkey/reims-studio/compare/v1.2.2...v1.2.3",
        )
        # Exactly the three useful links — no all-releases index, no commit.
        self.assertEqual(set(report["links"]), {"changelog", "compare", "previous_release"})
        self.assertEqual([leg["suffix"] for leg in report["legs"]], ["linux-x64", "windows-x64"])
        self.assertEqual(report["legs"][1]["smoke_test"], "pass")
        self.assertNotIn("toolchain", report["legs"][0])
        exe = next(a for a in report["artifacts"] if a["name"].endswith(".exe"))
        self.assertEqual(exe["sha256"], hashlib.sha256(b"windows binary").hexdigest())
        self.assertTrue(report["checksums"]["verified"])
        self.assertEqual(report["checksums"]["entries"], 4)
        markdown = (self.tmp / "BUILD_REPORT.md").read_text(encoding="utf-8")
        # Pure grouped commits: own commits and PRs read the same way.
        self.assertIn("### Studio", markdown)
        self.assertIn(
            "- adds a system tray ([#42](https://github.com/Fellmonkey/reims-studio/issues/42))",
            markdown,
        )
        self.assertIn("- plain commit without area", markdown)
        self.assertIn("blob/v1.2.3/CHANGELOG.md", markdown)
        self.assertIn("Previous release v1.2.2", markdown)
        # No build metadata, no verification section in the human report:
        # it is changes + links, nothing else.
        self.assertNotIn("## Verification", markdown)
        self.assertNotIn("Smoke tests", markdown)
        self.assertNotIn("[All releases]", markdown)
        self.assertNotIn("[Commit]", markdown)
        self.assertNotIn("Build legs", markdown)
        self.assertNotIn("rustc", markdown)
        self.assertNotIn("x86_64-pc-windows-msvc", markdown)

    def test_tampered_artifact_fails(self) -> None:
        dist = self._dist()
        (dist / "LICENSE").write_bytes(b"tampered")
        result = run_script(*self._release_args(dist, self._fragments()))
        self.assertEqual(result.returncode, 1)
        self.assertIn("mismatch", result.stderr)

    def test_uncovered_artifact_fails(self) -> None:
        dist = self._dist()
        (dist / "unexpected.bin").write_bytes(b"extra")
        result = run_script(*self._release_args(dist, self._fragments()))
        self.assertEqual(result.returncode, 1)
        self.assertIn("does not cover", result.stderr)

    def test_diverging_per_leg_checksums_fail(self) -> None:
        dist = self._dist()
        (dist / "SHA256SUMS-windows-x64").write_text(
            "0" * 64 + "  reims-studio-windows-x64.exe\n", encoding="utf-8"
        )
        result = run_script(*self._release_args(dist, self._fragments()))
        self.assertEqual(result.returncode, 1)
        self.assertIn("disagrees with SHA256SUMS", result.stderr)

    def test_missing_leg_fragment_fails(self) -> None:
        fragments = self._fragments()
        (fragments / "build-report-linux-x64.json").unlink()
        result = run_script(*self._release_args(self._dist(), fragments))
        self.assertEqual(result.returncode, 1)
        self.assertIn("linux-x64", result.stderr)

    def test_beta_legs_are_optional_and_merged_when_present(self) -> None:
        dist = self._dist()
        fragments = self._fragments()
        # A failed beta leg uploads nothing: the report still passes with the
        # two required x64 legs alone.
        result = run_script(*self._release_args(dist, fragments))
        self.assertEqual(result.returncode, 0, result.stderr)

        # A successful beta leg adds its asset, its checksum fragment and its
        # report fragment; the report then carries all four legs.
        for asset, suffix in (
            ("reims-studio-windows-arm64-beta.exe", "windows-arm64-beta"),
            ("reims-studio-linux-arm64-beta.tar.gz", "linux-arm64-beta"),
        ):
            (dist / asset).write_bytes(b"beta")
            write_checksums(dist, asset, target=f"SHA256SUMS-{suffix}")
            digest = hashlib.sha256(b"beta").hexdigest()
            with (dist / "SHA256SUMS").open("a", encoding="utf-8") as handle:
                handle.write(f"{digest}  {asset}\n")
            write_fragment(
                fragments,
                f"build-report-{suffix}.json",
                {
                    "schema_version": 1,
                    "kind": "leg",
                    "suffix": suffix,
                    "smoke_test": "pass",
                    "artifacts": [],
                },
            )
        result = run_script(*self._release_args(dist, fragments))
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.tmp / "BUILD_REPORT.json").read_text(encoding="utf-8"))
        self.assertEqual(
            [leg["suffix"] for leg in report["legs"]],
            ["linux-arm64-beta", "linux-x64", "windows-arm64-beta", "windows-x64"],
        )

    def test_beta_fragment_without_asset_is_dropped(self) -> None:
        # A beta leg that uploaded its fragment and then failed before its
        # assets must not block the release: the optional leg is dropped with
        # a warning instead of failing the report.
        fragments = self._fragments()
        write_fragment(
            fragments,
            "build-report-windows-arm64-beta.json",
            {
                "schema_version": 1,
                "kind": "leg",
                "suffix": "windows-arm64-beta",
                "smoke_test": "pass",
                "artifacts": [],
            },
        )
        result = run_script(*self._release_args(self._dist(), fragments))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("dropping optional leg windows-arm64-beta", result.stderr)
        report = json.loads((self.tmp / "BUILD_REPORT.json").read_text(encoding="utf-8"))
        self.assertEqual(
            [leg["suffix"] for leg in report["legs"]], ["linux-x64", "windows-x64"]
        )

    def test_leg_fragment_lists_dist_files(self) -> None:
        dist = self._dist()
        output = self.tmp / "fragment.json"
        result = run_script(
            "--kind",
            "leg-fragment",
            "--dist",
            str(dist),
            "--suffix",
            "windows-x64",
            "--smoke-test",
            "pass",
            "--output",
            str(output),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        fragment = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(fragment["kind"], "leg")
        self.assertEqual(fragment["smoke_test"], "pass")
        self.assertNotIn("toolchain", fragment)
        self.assertIn("reims-studio-windows-x64.exe", fragment["artifacts"])


JUNIT = """<?xml version="1.0" encoding="UTF-8"?>
<testsuites>
  <testsuite name="reims-studio" tests="3" failures="1" errors="0" skipped="1" time="1.5">
    <testcase classname="gpu" name="probe_ok" time="0.1"/>
    <testcase classname="gpu" name="probe_bad" time="0.2">
      <failure message="boom">trace</failure>
    </testcase>
    <testcase classname="net" name="fetch" time="0.0"><skipped/></testcase>
  </testsuite>
</testsuites>
"""


class NightlyReportTests(TempDirTestCase):
    def _fragment(self, os_name: str, conclusion: str, with_junit: bool = True) -> Path:
        junit = self.tmp / f"junit-{os_name}.xml"
        if with_junit:
            junit.write_text(JUNIT, encoding="utf-8")
        output = self.tmp / f"nightly-fragment-{os_name}.json"
        result = run_script(
            "--kind",
            "nightly-fragment",
            "--os",
            os_name,
            "--conclusion",
            conclusion,
            "--junit",
            str(junit),
            "--output",
            str(output),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return output

    def test_fragment_parses_junit(self) -> None:
        fragment = json.loads(self._fragment("Linux", "success").read_text(encoding="utf-8"))
        self.assertEqual(fragment["junit"], "parsed")
        self.assertEqual(fragment["tests"]["tests"], 3)
        self.assertEqual(fragment["tests"]["failures"], 1)
        self.assertEqual(fragment["tests"]["skipped"], 1)
        self.assertEqual(fragment["tests"]["failed_tests"], ["gpu.probe_bad"])
        # 0.1 + 0.2 + 0.0 from the testcase elements (nextest does not put
        # elapsed time on the testsuite element).
        self.assertEqual(fragment["tests"]["time_seconds"], 0.3)
        self.assertNotIn("toolchain", fragment)

    def test_fragment_tolerates_missing_junit(self) -> None:
        fragment = json.loads(
            self._fragment("Windows", "failure", with_junit=False).read_text(encoding="utf-8")
        )
        self.assertEqual(fragment["junit"], "missing")
        self.assertIsNone(fragment["tests"])
        self.assertEqual(fragment["conclusion"], "failure")

    def test_merge_aggregates_and_reports_failure(self) -> None:
        fragments = self.tmp / "fragments"
        fragments.mkdir()
        for path in (self._fragment("Linux", "success"), self._fragment("Windows", "failure")):
            path.replace(fragments / path.name)
        github_output = self.tmp / "github-output"
        result = run_script(
            "--kind",
            "nightly-report",
            "--fragments",
            str(fragments),
            "--commit",
            "abc123",
            "--output-json",
            str(self.tmp / "BUILD_REPORT.json"),
            "--output-md",
            str(self.tmp / "BUILD_REPORT.md"),
            env={"GITHUB_OUTPUT": str(github_output)},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.tmp / "BUILD_REPORT.json").read_text(encoding="utf-8"))
        self.assertEqual(report["result"], "failure")
        self.assertEqual(report["totals"]["tests"], 6)
        self.assertEqual(report["totals"]["legs_with_results"], 2)
        self.assertEqual(github_output.read_text(encoding="utf-8"), "result=failure\n")
        markdown = (self.tmp / "BUILD_REPORT.md").read_text(encoding="utf-8")
        self.assertIn("gpu.probe_bad", markdown)
        # The report states results; it does not explain itself.
        self.assertNotIn("skip themselves", markdown)


class ReleaseNotesTests(TempDirTestCase):
    REPO_ENV = {
        "GITHUB_REPOSITORY": "Fellmonkey/reims-studio",
        "GITHUB_SERVER_URL": "https://github.com",
    }

    def _notes_args(self, commits: Path) -> list[str]:
        return [
            "--kind",
            "release-notes",
            "--commits-file",
            str(commits),
            "--version",
            "1.2.3",
            "--tag",
            "v1.2.3",
            "--previous-tag",
            "v1.2.2",
            "--commit",
            "abc123",
            "--output",
            str(self.tmp / "RELEASE_NOTES.tmp"),
        ]

    def _write(self, name: str, text: str) -> Path:
        path = self.tmp / name
        path.write_text(text, encoding="utf-8")
        return path

    def test_groups_commits_by_area_and_links_refs(self) -> None:
        commits = self._write("COMMITS.tmp", COMMITS_FIXTURE)
        result = run_script(*self._notes_args(commits), env=self.REPO_ENV)
        self.assertEqual(result.returncode, 0, result.stderr)
        notes = (self.tmp / "RELEASE_NOTES.tmp").read_text(encoding="utf-8")
        self.assertIn("### Studio", notes)
        self.assertIn("- adds a system tray", notes)
        self.assertIn(
            "[#42](https://github.com/Fellmonkey/reims-studio/issues/42)", notes
        )
        self.assertIn("### CI", notes)
        self.assertIn("### Other", notes)
        self.assertIn("- plain commit without area", notes)
        # Links sit at the bottom, after every group.
        self.assertIn("blob/v1.2.3/CHANGELOG.md", notes)
        self.assertIn("compare/v1.2.2...v1.2.3", notes)
        self.assertIn("releases/tag/v1.2.2", notes)
        self.assertNotIn("[All releases]", notes)
        self.assertNotIn("[Commit]", notes)
        self.assertLess(notes.index("### Studio"), notes.index("## Links"))
        self.assertTrue(notes.endswith("\n"))

    def test_highlight_line_heads_the_notes(self) -> None:
        commits = self._write("COMMITS.tmp", COMMITS_FIXTURE)
        changelog = self._write(
            "CHANGELOG.md",
            "# Changelog\n\n"
            "## [1.2.3] - 2026-12-10\n\n"
            "### Highlights\n\n"
            "**The headline: highlighted line.**\n\n"
            "### Breaking\n\n"
            "- The thing that breaks.\n\n"
            "| Metric | Before | After |\n"
            "| --- | --- | --- |\n"
            "| RAM | 100 MB | 10 MB |\n\n"
            "### Changed\n\n"
            "- Something.\n\n"
            "## [1.2.2] - 2026-12-01\n",
        )
        result = run_script(
            *self._notes_args(commits),
            "--changelog",
            str(changelog),
            env=self.REPO_ENV,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        notes = (self.tmp / "RELEASE_NOTES.tmp").read_text(encoding="utf-8")
        self.assertTrue(
            notes.startswith(
                "## Highlights\n\n> [!IMPORTANT]\n> **The headline: highlighted line.**\n"
            )
        )
        self.assertIn("## Breaking\n\n- The thing that breaks.", notes)
        self.assertIn("| RAM | 100 MB | 10 MB |", notes)
        self.assertLess(notes.index("**The headline"), notes.index("### Studio"))
        self.assertLess(notes.index("## Breaking"), notes.index("### Studio"))

    def test_no_highlight_without_a_highlights_heading(self) -> None:
        commits = self._write("COMMITS.tmp", COMMITS_FIXTURE)
        changelog = self._write(
            "CHANGELOG.md",
            "# Changelog\n\n## [1.2.3] - 2026-12-10\n\n### Changed\n\n- Something.\n",
        )
        result = run_script(
            *self._notes_args(commits),
            "--changelog",
            str(changelog),
            env=self.REPO_ENV,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        notes = (self.tmp / "RELEASE_NOTES.tmp").read_text(encoding="utf-8")
        self.assertTrue(notes.startswith("### Studio"))

    def test_refs_stay_plain_without_repo(self) -> None:
        commits = self._write("COMMITS.tmp", COMMITS_FIXTURE)
        result = run_script(*self._notes_args(commits))
        self.assertEqual(result.returncode, 0, result.stderr)
        notes = (self.tmp / "RELEASE_NOTES.tmp").read_text(encoding="utf-8")
        self.assertIn("(#42)", notes)
        self.assertNotIn("issues/42", notes)
        self.assertNotIn("## Links", notes)

    def test_fails_without_commits(self) -> None:
        commits = self._write("COMMITS.tmp", "")
        result = run_script(*self._notes_args(commits), env=self.REPO_ENV)
        self.assertEqual(result.returncode, 1)
        self.assertIn("no commits", result.stderr)


class HelpTests(unittest.TestCase):
    def test_help(self) -> None:
        result = run_script("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--kind", result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
