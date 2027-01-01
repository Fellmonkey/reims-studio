#!/usr/bin/env python3
"""Tests for yav/guest/trim/service_trim.py.

Run from the repository root:

    python -m unittest discover -s yav/guest/trim -v
"""

from __future__ import annotations

import contextlib
import io
import plistlib
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import service_trim  # noqa: E402

PROFILE_NAMES = ("minimal", "webkit", "swift", "full")
LIVE_LABELS_PATH = SCRIPTS / "live_26_7_3_labels.txt"
LABEL_PATTERN = re.compile(r"^[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)+$")


def load_live_labels() -> list[str]:
    labels: list[str] = []
    for raw_line in LIVE_LABELS_PATH.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        labels.append(line)
    return labels


def run_main(argv: list[str]) -> tuple[int, str, str]:
    stdout = io.StringIO()
    stderr = io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        code = service_trim.main(argv)
    return code, stdout.getvalue(), stderr.getvalue()


class ProfileDataTests(unittest.TestCase):
    def test_expected_profiles_exist(self) -> None:
        self.assertEqual(sorted(service_trim.PROFILES), sorted(PROFILE_NAMES))

    def test_profiles_are_nonempty_sorted_and_unique(self) -> None:
        for name in PROFILE_NAMES:
            labels = service_trim.PROFILES[name]
            self.assertTrue(labels, name)
            self.assertEqual(list(labels), sorted(set(labels)), name)
            self.assertTrue(all(isinstance(label, str) and label for label in labels))

    def test_profile_sizes_meet_minimums(self) -> None:
        minimums = {"minimal": 20, "webkit": 35, "swift": 55, "full": 100}
        sizes = [len(service_trim.PROFILES[name]) for name in PROFILE_NAMES]
        for name, minimum in minimums.items():
            self.assertGreaterEqual(
                len(service_trim.PROFILES[name]), minimum, f"{name} is too small"
            )
        # Profiles are strictly ordered from conservative to widest.
        self.assertEqual(sizes, sorted(set(sizes)))

    def test_profiles_only_use_labels_from_live_listing(self) -> None:
        live = load_live_labels()
        self.assertEqual(live, sorted(set(live)))
        live_set = set(live)
        for name in PROFILE_NAMES:
            missing = sorted(set(service_trim.PROFILES[name]) - live_set)
            self.assertFalse(missing, f"{name} has labels not in live snapshot: {missing}")
        # The snapshot documents the widest profile; adding or removing labels
        # requires refreshing this verified fixture too.
        self.assertEqual(live_set, set(service_trim.PROFILES["full"]))

    def test_profile_labels_have_launchd_shape(self) -> None:
        for name in PROFILE_NAMES:
            for label in service_trim.PROFILES[name]:
                self.assertFalse(label.endswith(".plist"), label)
                self.assertEqual(label, label.strip(), label)
                self.assertNotIn(" ", label)
                self.assertRegex(label, LABEL_PATTERN)
                self.assertGreaterEqual(label.count("."), 2, label)

    def test_protected_labels_are_never_in_a_profile(self) -> None:
        for name in PROFILE_NAMES:
            overlap = service_trim.PROTECTED_LABELS.intersection(service_trim.PROFILES[name])
            self.assertFalse(overlap, f"{name} overlaps protected: {sorted(overlap)}")
            self.assertEqual(service_trim.profile_labels(name), list(service_trim.PROFILES[name]))

    def test_core_ui_labels_are_protected(self) -> None:
        for label in (
            "com.apple.WindowServer",
            "com.apple.loginwindow",
            "com.apple.finder",
            "com.apple.Finder",
            "com.apple.dock",
            "com.apple.Dock",
        ):
            self.assertIn(label, service_trim.PROTECTED_LABELS)

    def test_core_system_labels_are_protected(self) -> None:
        for label in (
            "com.apple.opendirectoryd",
            "com.apple.securityd",
            "com.apple.tccd",
            "com.apple.universalaccessd",
            "com.apple.VoiceOver",
            "com.apple.mDNSResponder",
            "com.apple.airportd",
            "com.apple.bluetoothd",
            "com.apple.audio.coreaudiod",
            "com.apple.audio.systemsoundserverd",
            "com.apple.diskarbitrationd",
            "com.apple.powerd",
            "com.apple.thermald",
            "com.apple.timed",
            "com.apple.sntpd",
        ):
            self.assertIn(label, service_trim.PROTECTED_LABELS)

    def test_profile_descriptions_cover_profiles(self) -> None:
        self.assertEqual(sorted(service_trim.PROFILE_DESCRIPTIONS), sorted(PROFILE_NAMES))
        for description in service_trim.PROFILE_DESCRIPTIONS.values():
            self.assertTrue(description.strip())

    def test_profile_relationships(self) -> None:
        minimal = set(service_trim.PROFILES["minimal"])
        webkit = set(service_trim.PROFILES["webkit"])
        swift = set(service_trim.PROFILES["swift"])
        full = set(service_trim.PROFILES["full"])
        self.assertTrue(minimal <= webkit)
        self.assertTrue(minimal <= swift)
        self.assertTrue(minimal <= full)
        self.assertTrue(webkit <= full)
        self.assertTrue(swift <= full)
        # swift keeps webkit's suggestions but omits the metadata indexers;
        # full is the union that adds both.
        self.assertNotIn("com.apple.metadata.mds", swift)
        self.assertIn("com.apple.metadata.mds", webkit)
        self.assertIn("com.apple.suggestd", swift)
        self.assertIn("com.apple.metadata.mds", full)
        # The profiles differ so the names are meaningful.
        self.assertNotEqual(minimal, webkit)
        self.assertNotEqual(minimal, swift)
        self.assertNotEqual(webkit, full)
        self.assertNotEqual(swift, full)

    def test_unknown_profile_raises_key_error(self) -> None:
        with self.assertRaises(KeyError):
            service_trim.profile_labels("does-not-exist")
        with self.assertRaises(KeyError):
            service_trim.build_plist("does-not-exist")


class PlistGenerationTests(unittest.TestCase):
    def test_each_profile_produces_valid_plist(self) -> None:
        for name in PROFILE_NAMES:
            entries = service_trim.build_plist(name)
            self.assertEqual(list(entries), sorted(entries))
            self.assertEqual(list(entries), list(service_trim.PROFILES[name]))
            self.assertTrue(all(value is True for value in entries.values()))
            data = service_trim.render_plist(entries)
            parsed = plistlib.loads(data)
            self.assertIsInstance(parsed, dict)
            self.assertEqual(parsed, entries)
            self.assertEqual(parsed, {label: True for label in service_trim.PROFILES[name]})
            self.assertTrue(data.startswith(b"<?xml"))

    def test_render_is_deterministic(self) -> None:
        first = service_trim.build_plist("full")
        second = service_trim.build_plist("full")
        self.assertEqual(
            service_trim.render_plist(first), service_trim.render_plist(second)
        )
        # Key insertion order in the input dictionary must not change the XML.
        ordered = {key: first[key] for key in sorted(first)}
        reversed_order = {key: first[key] for key in reversed(sorted(first))}
        self.assertEqual(
            service_trim.render_plist(ordered), service_trim.render_plist(reversed_order)
        )

    def test_unknown_profile_plist_is_not_produced(self) -> None:
        with self.assertRaises(KeyError):
            service_trim.build_plist("unknown-profile")


class MergeTests(unittest.TestCase):
    def test_merge_preserves_unrelated_existing_entries(self) -> None:
        existing = {
            "com.example.custom.daemon": True,
            "com.example.keep.enabled": False,
            "com.apple.softwareupdated": False,
            "com.apple.unrelated": True,
        }
        merged = service_trim.build_plist("minimal", existing)
        for key in ("com.example.custom.daemon", "com.example.keep.enabled", "com.apple.unrelated"):
            self.assertIn(key, merged)
            self.assertEqual(merged[key], existing[key])
        # Profile labels are forced to true (disabled), even if previously false.
        for label in service_trim.PROFILES["minimal"]:
            self.assertIs(merged[label], True)
        self.assertEqual(list(merged), sorted(merged))

    def test_merge_preserves_existing_entry_values_verbatim(self) -> None:
        existing = {"com.example.string": "kept", "com.example.number": 7}
        merged = service_trim.build_plist("swift", existing)
        self.assertEqual(merged["com.example.string"], "kept")
        self.assertEqual(merged["com.example.number"], 7)

    def test_merge_is_deterministic_across_input_orders(self) -> None:
        existing_a = {"com.example.b": True, "com.example.a": False}
        existing_b = {"com.example.a": False, "com.example.b": True}
        rendered_a = service_trim.render_plist(service_trim.build_plist("full", existing_a))
        rendered_b = service_trim.render_plist(service_trim.build_plist("full", existing_b))
        self.assertEqual(rendered_a, rendered_b)

    def test_merge_rejects_non_string_existing_key(self) -> None:
        with self.assertRaises(service_trim.TrimError):
            service_trim.build_plist("minimal", {1: True})  # type: ignore[dict-item]

    def test_load_existing_plist_rejects_invalid_content(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            temp = Path(raw)
            broken = temp / "broken.plist"
            broken.write_bytes(b"not a plist")
            with self.assertRaises(service_trim.TrimError):
                service_trim.load_existing_plist(broken)
            array_plist = temp / "array.plist"
            array_plist.write_bytes(plistlib.dumps(["not", "a", "dict"]))
            with self.assertRaises(service_trim.TrimError):
                service_trim.load_existing_plist(array_plist)
            with self.assertRaises(service_trim.TrimError):
                service_trim.load_existing_plist(temp / "missing.plist")


class CliTests(unittest.TestCase):
    def test_dry_run_prints_valid_plist_without_writing(self) -> None:
        code, stdout, stderr = run_main(["--profile", "webkit", "--dry-run"])
        self.assertEqual(code, 0, stderr)
        self.assertEqual(stderr, "")
        parsed = plistlib.loads(stdout.encode("utf-8"))
        self.assertEqual(
            parsed, {label: True for label in service_trim.PROFILES["webkit"]}
        )

    def test_generate_writes_new_file(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            out = Path(raw) / "nested" / "disabled.plist"
            code, stdout, stderr = run_main(
                ["--profile", "swift", "--out", str(out)]
            )
            self.assertEqual(code, 0, stderr)
            self.assertEqual(stdout, "")
            self.assertTrue(out.is_file())
            parsed = plistlib.loads(out.read_bytes())
            self.assertEqual(
                parsed, {label: True for label in service_trim.PROFILES["swift"]}
            )
            self.assertEqual(list(parsed), sorted(parsed))

    def test_force_guard_refuses_overwrite_then_force_succeeds(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            out = Path(raw) / "disabled.plist"
            sentinel = b"keep-these-bytes"
            out.write_bytes(sentinel)
            code, _, stderr = run_main(["--profile", "minimal", "--out", str(out)])
            self.assertNotEqual(code, 0)
            self.assertIn("--force", stderr)
            self.assertEqual(out.read_bytes(), sentinel)
            code, _, stderr = run_main(
                ["--profile", "minimal", "--out", str(out), "--force"]
            )
            self.assertEqual(code, 0, stderr)
            self.assertNotEqual(out.read_bytes(), sentinel)
            parsed = plistlib.loads(out.read_bytes())
            self.assertEqual(
                parsed, {label: True for label in service_trim.PROFILES["minimal"]}
            )

    def test_merge_cli_with_existing_plist(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            temp = Path(raw)
            existing_path = temp / "existing.plist"
            existing = {
                "com.example.unrelated": True,
                "com.example.enabled": False,
                "com.apple.softwareupdated": False,
            }
            existing_path.write_bytes(plistlib.dumps(existing, fmt=plistlib.FMT_XML))

            code, stdout, stderr = run_main(
                [
                    "--profile",
                    "minimal",
                    "--existing",
                    str(existing_path),
                    "--dry-run",
                ]
            )
            self.assertEqual(code, 0, stderr)
            merged = plistlib.loads(stdout.encode("utf-8"))
            self.assertIs(merged["com.example.unrelated"], True)
            self.assertIs(merged["com.example.enabled"], False)
            self.assertIs(merged["com.apple.softwareupdated"], True)
            self.assertEqual(list(merged), sorted(merged))

            out_path = temp / "merged.plist"
            code, _, stderr = run_main(
                [
                    "--profile",
                    "minimal",
                    "--existing",
                    str(existing_path),
                    "--out",
                    str(out_path),
                ]
            )
            self.assertEqual(code, 0, stderr)
            self.assertEqual(plistlib.loads(out_path.read_bytes()), merged)
            # The input plist was not modified by the merge.
            self.assertEqual(plistlib.loads(existing_path.read_bytes()), existing)

    def test_unknown_profile_exits_nonzero(self) -> None:
        code, stdout, stderr = run_main(["--profile", "nope", "--dry-run"])
        self.assertNotEqual(code, 0)
        self.assertEqual(stdout, "")
        self.assertIn("unknown profile", stderr)
        with tempfile.TemporaryDirectory() as raw:
            out = Path(raw) / "out.plist"
            code, _, _ = run_main(["--profile", "nope", "--out", str(out)])
            self.assertNotEqual(code, 0)
            self.assertFalse(out.exists())

    def test_requires_out_or_dry_run(self) -> None:
        code, _, stderr = run_main(["--profile", "minimal"])
        self.assertNotEqual(code, 0)
        self.assertIn("--dry-run", stderr)
        code, _, stderr = run_main([])
        self.assertNotEqual(code, 0)
        self.assertIn("--profile", stderr)

    def test_rejects_out_with_dry_run(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            out = Path(raw) / "out.plist"
            code, _, stderr = run_main(
                ["--profile", "minimal", "--out", str(out), "--dry-run"]
            )
            self.assertNotEqual(code, 0)
            self.assertIn("not both", stderr)
            self.assertFalse(out.exists())

    def test_invalid_existing_plist_errors_without_writing(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            temp = Path(raw)
            existing_path = temp / "broken.plist"
            existing_path.write_bytes(b"not-a-plist")
            out_path = temp / "out.plist"
            code, _, stderr = run_main(
                [
                    "--profile",
                    "minimal",
                    "--existing",
                    str(existing_path),
                    "--out",
                    str(out_path),
                ]
            )
            self.assertNotEqual(code, 0)
            self.assertIn("cannot parse", stderr)
            self.assertFalse(out_path.exists())

    def test_list_profiles_and_audit(self) -> None:
        code, stdout, stderr = run_main(["--list-profiles"])
        self.assertEqual(code, 0, stderr)
        for name in PROFILE_NAMES:
            self.assertIn(f"{name}:", stdout)
        self.assertIn("com.apple.softwareupdated", stdout)

        code, stdout, stderr = run_main(["audit"])
        self.assertEqual(code, 0, stderr)
        for needle in ("vm_stat", "vmmap", "ioreg", "cryptex", "__DATA_CONST"):
            self.assertIn(needle, stdout)

    def test_subprocess_invocation(self) -> None:
        completed = subprocess.run(
            [
                sys.executable,
                str(SCRIPTS / "service_trim.py"),
                "--profile",
                "full",
                "--dry-run",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        parsed = plistlib.loads(completed.stdout.encode("utf-8"))
        self.assertEqual(
            parsed, {label: True for label in service_trim.PROFILES["full"]}
        )


if __name__ == "__main__":
    unittest.main()
