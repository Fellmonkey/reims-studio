#!/usr/bin/env python3
"""Regression tests for ``scripts/release_tools.py`` and its consumers.

The suite uses only the standard library. Run it from the repository root::

    python -m unittest discover -s scripts/tests -v

The integration cases execute the real CLIs (``make_index.py``,
``make_manifest.py``, ``ci/check_rebuild.py``) in subprocesses so the JSON
formats published to the launcher stay covered.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))

import make_index  # noqa: E402
import release_tools as rt  # noqa: E402

SHA = "0123456789abcdef0123456789abcdef01234567"


def usable_bash() -> str | None:
    """The bash on PATH, but only when it can see this repository.

    Windows can put several bashes on PATH; a WSL bash without the Windows
    drive mounted at the same path cannot source ``scripts/ci/lib.sh``, so
    the shell-helper tests would fail for environmental reasons. Git Bash,
    the shell the Windows CI job provides, resolves the native path and
    runs them.
    """
    bash = shutil.which("bash")
    if not bash:
        return None
    probe = subprocess.run(
        [bash, "-c", 'test -f "$1"', "-", (SCRIPTS / "ci" / "lib.sh").as_posix()],
        capture_output=True,
        check=False,
    )
    return bash if probe.returncode == 0 else None


BASH = usable_bash()


def native_path(value: str) -> Path:
    """Converts a Git Bash ``/c/...`` path into a native Windows path."""
    if os.name == "nt" and re.match(r"^/[A-Za-z]/", value):
        return Path(value[1].upper() + ":" + value[2:])
    return Path(value)


def run_script(name: str, *arguments: str, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    """Runs a repository script with the current interpreter."""
    environment = dict(os.environ)
    environment.pop("REIMS_REPO_ROOT", None)
    environment.pop("GITHUB_OUTPUT", None)
    environment.pop("GITHUB_STEP_SUMMARY", None)
    if env:
        environment.update(env)
    return subprocess.run(
        [sys.executable, str(SCRIPTS / name), *arguments],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=environment,
        check=False,
        timeout=120,
    )


class TempDirTestCase(unittest.TestCase):
    """Base class providing a per-test temporary directory."""

    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.tmp = Path(self._temporary.name)
        self.addCleanup(self._temporary.cleanup)


class Sha256FileTests(TempDirTestCase):
    def test_matches_hashlib(self) -> None:
        path = self.tmp / "archive.tar.zst"
        payload = b"reims" * 1000
        path.write_bytes(payload)
        self.assertEqual(rt.sha256_file(path), hashlib.sha256(payload).hexdigest())

    def test_empty_file(self) -> None:
        path = self.tmp / "empty"
        path.write_bytes(b"")
        self.assertEqual(
            rt.sha256_file(path),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        )

    def test_streams_large_file(self) -> None:
        path = self.tmp / "big.bin"
        payload = os.urandom(rt.CHUNK_SIZE * 2 + 17)
        path.write_bytes(payload)
        self.assertEqual(rt.sha256_file(path), hashlib.sha256(payload).hexdigest())

    def test_missing_file_raises(self) -> None:
        with self.assertRaises(rt.ReleaseError) as caught:
            rt.sha256_file(self.tmp / "absent.bin")
        self.assertEqual(caught.exception.code, rt.EXIT_ERROR)


class AtomicWriteJsonTests(TempDirTestCase):
    def test_creates_parent_directories(self) -> None:
        target = self.tmp / "state" / "nested" / "build-state.json"
        rt.atomic_write_json(target, {"schema_version": 1})
        self.assertEqual(json.loads(target.read_text(encoding="utf-8")), {"schema_version": 1})

    def test_layout_matches_previous_writer(self) -> None:
        target = self.tmp / "index.json"
        payload = {"schema_version": 1, "engines": []}
        rt.atomic_write_json(target, payload)
        text = target.read_text(encoding="utf-8")
        self.assertEqual(text, json.dumps(payload, indent=2) + "\n")

    def test_overwrites_and_leaves_no_temporary_files(self) -> None:
        target = self.tmp / "manifest.json"
        rt.atomic_write_json(target, {"value": 1})
        rt.atomic_write_json(target, {"value": 2})
        self.assertEqual(json.loads(target.read_text(encoding="utf-8")), {"value": 2})
        leftovers = [entry.name for entry in self.tmp.iterdir() if entry.name != target.name]
        self.assertEqual(leftovers, [])

    def test_unserialisable_payload_keeps_old_file(self) -> None:
        target = self.tmp / "index.json"
        rt.atomic_write_json(target, {"ok": True})
        with self.assertRaises(TypeError):
            rt.atomic_write_json(target, {"bad": object()})
        self.assertEqual(json.loads(target.read_text(encoding="utf-8")), {"ok": True})
        self.assertEqual([entry.name for entry in self.tmp.iterdir()], ["index.json"])


BUILD_ID = "20261202T180000Z"
LEGACY_SHA = "0123456789abcdef0123456789abcdef01234567"


class EngineIdTests(unittest.TestCase):
    def test_builds_canonical_form(self) -> None:
        self.assertEqual(
            rt.engine_id("win64", "development", BUILD_ID),
            f"win64-development-{BUILD_ID}",
        )
        self.assertEqual(
            rt.engine_id("linux64", "patched", BUILD_ID),
            f"linux64-patched-{BUILD_ID}",
        )

    def test_rejects_bad_components(self) -> None:
        for prefix, channel, build in (
            ("Win64", "master", BUILD_ID),
            ("", "master", BUILD_ID),
            ("win64", "beta", BUILD_ID),
            ("win64", "master", "not-a-timestamp"),
            ("win64", "master", "abc"),
            ("win64", "master", "20261202T180000"),  # missing Z
            ("win64", "master", "20261202T180000x"),
            ("win64", "master", "2026-12-02T18:00:00Z"),
        ):
            with self.subTest(prefix=prefix, channel=channel, build=build):
                with self.assertRaises(rt.ReleaseError) as caught:
                    rt.engine_id(prefix, channel, build)
                self.assertEqual(caught.exception.code, rt.EXIT_USAGE)

    def test_parse_roundtrip_timestamp(self) -> None:
        for prefix in rt.OS_PREFIXES:
            for channel in rt.CHANNELS:
                parsed = rt.parse_engine_id(f"{prefix}-{channel}-{BUILD_ID}")
                self.assertEqual(parsed.prefix, prefix)
                self.assertEqual(parsed.channel, channel)
                self.assertEqual(parsed.build, BUILD_ID)
                self.assertTrue(parsed.is_timestamp)
                self.assertEqual(parsed.os_name, rt.OS_PREFIXES[prefix])
                self.assertEqual(str(parsed), f"{prefix}-{channel}-{BUILD_ID}")
                self.assertEqual(str(rt.parse_engine_id(str(parsed))), str(parsed))

    def test_parse_accepts_legacy_sha(self) -> None:
        parsed = rt.parse_engine_id(f"win64-development-{LEGACY_SHA}")
        self.assertEqual(parsed.build, LEGACY_SHA)
        self.assertFalse(parsed.is_timestamp)
        self.assertEqual(str(parsed), f"win64-development-{LEGACY_SHA}")

    def test_parse_rejects_unknown_shapes(self) -> None:
        for value in (
            "win64-development",
            f"mac64-master-{BUILD_ID}",
            f"win64-beta-{BUILD_ID}",
            f"win64-master-{BUILD_ID}-extra",
            f"win64-master-{'g' * 40}",
            f"linux64-development-{BUILD_ID}.tar.zst",
        ):
            with self.subTest(value=value):
                with self.assertRaises(rt.ReleaseError):
                    rt.parse_engine_id(value)


class EnvironmentTests(TempDirTestCase):
    def test_require_env_returns_value(self) -> None:
        with mock.patch.dict(os.environ, {"REIMS_TEST_VALUE": "present"}, clear=False):
            self.assertEqual(rt.require_env("REIMS_TEST_VALUE"), "present")

    def test_require_env_missing_uses_usage_code(self) -> None:
        with mock.patch.dict(os.environ, {}, clear=True):
            with self.assertRaises(rt.ReleaseError) as caught:
                rt.require_env("REIMS_TEST_VALUE")
        self.assertEqual(caught.exception.code, rt.EXIT_USAGE)
        self.assertIn("REIMS_TEST_VALUE", str(caught.exception))

    def test_require_env_empty_is_missing(self) -> None:
        with mock.patch.dict(os.environ, {"REIMS_TEST_EMPTY": ""}, clear=False):
            with self.assertRaises(rt.ReleaseError):
                rt.require_env("REIMS_TEST_EMPTY")

    def test_github_output_without_variable_is_noop(self) -> None:
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertFalse(rt.github_output("rebuild", "true"))

    def test_github_output_appends(self) -> None:
        output = self.tmp / "github-output"
        output.write_text("", encoding="utf-8")
        with mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}, clear=False):
            self.assertTrue(rt.github_output("rebuild", "true"))
            self.assertTrue(rt.github_output("archive", "win64-development.tar.zst"))
        self.assertEqual(
            output.read_text(encoding="utf-8"),
            "rebuild=true\narchive=win64-development.tar.zst\n",
        )

    def test_github_output_multiline_uses_heredoc(self) -> None:
        output = self.tmp / "github-output"
        with mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}, clear=False):
            rt.github_output("report", "line one\nline two")
        text = output.read_text(encoding="utf-8")
        self.assertTrue(text.startswith("report<<"))
        self.assertIn("line one\nline two", text)

    def test_github_output_rejects_invalid_key(self) -> None:
        with mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(self.tmp / "out")}, clear=False):
            with self.assertRaises(rt.ReleaseError):
                rt.github_output("bad=key", "value")


class RepoRootTests(unittest.TestCase):
    def test_default_root_contains_manifest(self) -> None:
        with mock.patch.dict(os.environ, {}, clear=True):
            root = rt.repo_root()
        self.assertTrue((root / "Cargo.toml").is_file())
        self.assertTrue((root / "scripts" / "release_tools.py").is_file())

    def test_override_is_respected(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            with mock.patch.dict(os.environ, {"REIMS_REPO_ROOT": temporary}, clear=True):
                self.assertEqual(rt.repo_root(), Path(temporary).resolve())

    def test_missing_root_raises(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            with mock.patch.dict(os.environ, {}, clear=True):
                with self.assertRaises(rt.ReleaseError):
                    rt.repo_root(Path(temporary))


class RunHelperTests(unittest.TestCase):
    def test_success_exits_zero(self) -> None:
        with self.assertRaises(SystemExit) as caught:
            rt.run(lambda: None)
        self.assertEqual(caught.exception.code, rt.EXIT_OK)

    def test_returned_code_is_forwarded(self) -> None:
        with self.assertRaises(SystemExit) as caught:
            rt.run(lambda: 7)
        self.assertEqual(caught.exception.code, 7)

    def test_release_error_maps_to_exit_code(self) -> None:
        def failing() -> int:
            raise rt.ReleaseError("boom", rt.EXIT_USAGE)

        with self.assertRaises(SystemExit) as caught:
            with mock.patch.object(rt.LOGGER, "error"):
                rt.run(failing)
        self.assertEqual(caught.exception.code, rt.EXIT_USAGE)


class EngineMetaTests(TempDirTestCase):
    def _meta(self, extra: str = "") -> Path:
        path = self.tmp / "engine-meta.toml"
        path.write_text(
            'abi_version = 1\nsupported_macos_range = "26.4+"\n' + extra,
            encoding="utf-8",
        )
        return path

    def test_min_launcher_version_absent_is_none(self) -> None:
        meta = rt.load_engine_meta(self._meta())
        self.assertIsNone(meta["min_launcher_version"])
        self.assertEqual(meta["abi_version"], 1)

    def test_min_launcher_version_present_is_loaded(self) -> None:
        meta = rt.load_engine_meta(self._meta('min_launcher_version = "0.6.0"\n'))
        self.assertEqual(meta["min_launcher_version"], "0.6.0")

    def test_min_launcher_version_malformed_is_rejected(self) -> None:
        for value in ("v0.6.0", "", "0..6", "0.6.0.0.0", "latest", "0.6.x"):
            with self.subTest(value=value):
                path = self._meta(f'min_launcher_version = "{value}"\n')
                with self.assertRaises(rt.ReleaseError):
                    rt.load_engine_meta(path)
        with self.subTest(value=4294967296):
            path = self._meta("min_launcher_version = 4294967296\n")
            with self.assertRaises(rt.ReleaseError):
                rt.load_engine_meta(path)

    def test_validate_min_launcher_version(self) -> None:
        for value in ("0", "0.6", "0.6.0", "0.6.0.1", "10.20.30"):
            self.assertTrue(rt.is_valid_min_launcher_version(value), value)
        for value in ("", "v1.0", "1..0", "1.2.3.4.5", " 1.0", "1.0 ", 6, None):
            self.assertFalse(rt.is_valid_min_launcher_version(value), repr(value))
        with self.assertRaises(rt.ReleaseError):
            rt.validate_min_launcher_version("v0.6.0")

    def test_meta_key_cli_prints_value_or_empty(self) -> None:
        present = self._meta('min_launcher_version = "0.6.0"\n')
        result = run_script(
            "release_tools.py", "meta", "--key", "min_launcher_version", "--file", str(present)
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "0.6.0")

        absent = self._meta()
        result = run_script(
            "release_tools.py", "meta", "--key", "min_launcher_version", "--file", str(absent)
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "")


class MakeIndexCliTests(TempDirTestCase):
    def _assets(self, *names: str) -> Path:
        assets = self.tmp / "assets"
        assets.mkdir()
        for name in names:
            (assets / name).write_bytes(b"engine archive")
        return assets

    def test_builds_expected_index(self) -> None:
        assets = self._assets(
            f"win64-development-{BUILD_ID}.tar.zst",
            f"linux64-patched-{BUILD_ID}.tar.zst",
        )
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/rel/",
            "--abi-version", "1",
            "--supported-macos-range", "26.4+",
            "--source-revision", SHA,
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        index = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(index["schema_version"], 1)
        engines = {engine["engine_id"]: engine for engine in index["engines"]}
        self.assertEqual(set(engines), {f"win64-development-{BUILD_ID}", f"linux64-patched-{BUILD_ID}"})
        windows = engines[f"win64-development-{BUILD_ID}"]
        self.assertEqual(windows["os"], "windows")
        self.assertEqual(windows["channel"], "development")
        self.assertEqual(windows["abi_version"], 1)
        self.assertEqual(windows["archive_size"], len(b"engine archive"))
        self.assertEqual(
            windows["archive_sha256"], hashlib.sha256(b"engine archive").hexdigest()
        )
        self.assertEqual(
            windows["url"], f"https://example.test/rel/win64-development-{BUILD_ID}.tar.zst"
        )
        self.assertEqual(engines[f"linux64-patched-{BUILD_ID}"]["os"], "linux")
        self.assertEqual(engines[f"linux64-patched-{BUILD_ID}"]["channel"], "patched")

    def test_min_launcher_version_comes_from_flag(self) -> None:
        assets = self._assets(f"win64-development-{BUILD_ID}.tar.zst")
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/rel",
            "--min-launcher-version", "0.6.0",
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        index = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(index["engines"][0]["min_launcher_version"], "0.6.0")

    def test_malformed_min_launcher_version_fails(self) -> None:
        assets = self._assets(f"win64-development-{BUILD_ID}.tar.zst")
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/rel",
            "--min-launcher-version", "v0.6.0",
            "--output", str(self.tmp / "index.json"),
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("min_launcher_version", result.stderr)

    def test_skips_unknown_archives(self) -> None:
        assets = self._assets(
            f"win64-development-{BUILD_ID}.tar.zst",
            "unexpected.tar.zst",
            "notes.txt",
        )
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/rel",
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("skipping unexpected.tar.zst", result.stderr)
        index = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual([engine["engine_id"] for engine in index["engines"]], [f"win64-development-{BUILD_ID}"])

    def test_arm_archive_is_a_hard_error(self) -> None:
        # Old launchers reject the whole index on an unknown prefix, so an ARM
        # archive must never be mixed into the shared x64 index -- not even as
        # a skipped-with-warning entry.
        assets = self._assets(
            f"win64-development-{BUILD_ID}.tar.zst",
            f"linux_aarch64-master-{BUILD_ID}.tar.zst",
        )
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/rel",
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("separate ARM index", result.stderr)
        self.assertIn("linux_aarch64", result.stderr)
        self.assertFalse(output.exists())

    def test_default_mode_x64_output_is_unchanged(self) -> None:
        # No --arch keeps the exact pre-ARM entry shape and key order: old
        # launchers use deny_unknown_fields and reject the whole index.
        assets = self._assets(f"win64-development-{BUILD_ID}.tar.zst")
        meta = self.tmp / "engine-meta.toml"
        meta.write_text('abi_version = 1\nsupported_macos_range = "26.4+"\n', encoding="utf-8")
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/rel",
            "--engine-meta", str(meta),
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        entry = json.loads(output.read_text(encoding="utf-8"))["engines"][0]
        self.assertEqual(
            entry,
            {
                "engine_id": f"win64-development-{BUILD_ID}",
                "os": "windows",
                "channel": "development",
                "abi_version": 1,
                "archive_sha256": hashlib.sha256(b"engine archive").hexdigest(),
                "archive_size": len(b"engine archive"),
                "url": f"https://example.test/rel/win64-development-{BUILD_ID}.tar.zst",
                "supported_macos_range": "26.4+",
            },
        )
        self.assertEqual(
            list(entry),
            [
                "engine_id",
                "os",
                "channel",
                "abi_version",
                "archive_sha256",
                "archive_size",
                "url",
                "supported_macos_range",
            ],
        )

    def test_arm_mode_emits_arch_and_arm_os(self) -> None:
        assets = self._assets(
            f"linux_aarch64-master-{BUILD_ID}.tar.zst",
            f"win_aarch64-development-{BUILD_ID}.tar.zst",
        )
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/engines-arm-master",
            "--arch", "aarch64",
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        index = json.loads(output.read_text(encoding="utf-8"))
        engines = {engine["engine_id"]: engine for engine in index["engines"]}
        self.assertEqual(
            set(engines),
            {
                f"linux_aarch64-master-{BUILD_ID}",
                f"win_aarch64-development-{BUILD_ID}",
            },
        )
        # The OS comes from the ARM-only prefix mapping, the rest from the
        # shared id rules.
        self.assertEqual(engines[f"linux_aarch64-master-{BUILD_ID}"]["os"], "linux")
        self.assertEqual(engines[f"win_aarch64-development-{BUILD_ID}"]["os"], "windows")
        self.assertEqual(engines[f"win_aarch64-development-{BUILD_ID}"]["channel"], "development")
        for engine in engines.values():
            self.assertEqual(engine["arch"], "aarch64")
        # arch follows os, mirroring the manifest and the Rust contract.
        self.assertEqual(
            list(index["engines"][0])[:4], ["engine_id", "os", "arch", "channel"]
        )

    def test_arm_mode_rejects_x64_archive(self) -> None:
        # A mixed asset directory means the wrong thing is being published,
        # so the x64 archive is a hard error naming the file.
        assets = self._assets(
            f"linux_aarch64-master-{BUILD_ID}.tar.zst",
            f"win64-development-{BUILD_ID}.tar.zst",
        )
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/engines-arm-master",
            "--arch", "aarch64",
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"win64-development-{BUILD_ID}.tar.zst", result.stderr)
        self.assertFalse(output.exists())

    def _previous_index(self, *entries: dict) -> Path:
        path = self.tmp / "previous-index.json"
        path.write_text(
            json.dumps({"schema_version": 1, "engines": list(entries)}), encoding="utf-8"
        )
        return path

    def _entry(self, engine_id: str, os_name: str, arch: str | None = None) -> dict:
        entry = {
            "engine_id": engine_id,
            "os": os_name,
            "channel": "master",
            "abi_version": 1,
            "archive_sha256": "a" * 64,
            "archive_size": 1,
            "url": f"https://example.test/{engine_id}.tar.zst",
            "supported_macos_range": "26.4+",
        }
        if arch is not None:
            entry["arch"] = arch
        return entry

    def test_arm_mode_rejects_x64_previous_index(self) -> None:
        assets = self._assets(f"linux_aarch64-master-{BUILD_ID}.tar.zst")
        previous = self._previous_index(
            self._entry(f"win64-master-{BUILD_ID}", "windows")
        )
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/engines-arm-master",
            "--arch", "aarch64",
            "--previous-index", str(previous),
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("not an aarch64 engine", result.stderr)
        self.assertFalse(output.exists())

    def test_arm_mode_merges_arm_previous_index(self) -> None:
        older = "20261201T120000Z"
        assets = self._assets(f"linux_aarch64-master-{BUILD_ID}.tar.zst")
        previous = self._previous_index(
            self._entry(f"linux_aarch64-master-{older}", "linux", "aarch64")
        )
        output = self.tmp / "index.json"
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/engines-arm-master",
            "--arch", "aarch64",
            "--previous-index", str(previous),
            "--output", str(output),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        ids = [
            engine["engine_id"]
            for engine in json.loads(output.read_text(encoding="utf-8"))["engines"]
        ]
        self.assertEqual(ids, [f"linux_aarch64-master-{BUILD_ID}", f"linux_aarch64-master-{older}"])

    def test_empty_assets_fail(self) -> None:
        assets = self.tmp / "assets"
        assets.mkdir()
        result = run_script(
            "make_index.py",
            "--assets", str(assets),
            "--base-url", "https://example.test/rel",
            "--output", str(self.tmp / "index.json"),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("no engine archives", result.stderr)

    def test_help(self) -> None:
        result = run_script("make_index.py", "--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--assets", result.stdout)


class BuildIndexTests(TempDirTestCase):
    def test_rejects_duplicate_engine_ids(self) -> None:
        name = f"win64-development-{BUILD_ID}.tar.zst"
        paths: list[Path] = []
        for directory in ("a", "b"):
            archive = self.tmp / directory / name
            archive.parent.mkdir()
            archive.write_bytes(b"engine archive")
            paths.append(archive)

        class Assets:
            def glob(self, pattern: str) -> list[Path]:
                return paths

        args = SimpleNamespace(
            assets=Assets(),
            base_url="https://example.test/rel",
            abi_version=1,
            supported_macos_range="26.4+",
            min_launcher_version=None,
            built_at="",
            source_revision="",
            qemu_revision="",
        )
        with self.assertRaises(rt.ReleaseError):
            make_index.build_index(args, None)

    def _args(self, min_launcher_version: str | None) -> SimpleNamespace:
        assets = self.tmp / "assets"
        assets.mkdir(exist_ok=True)
        (assets / f"win64-development-{BUILD_ID}.tar.zst").write_bytes(b"engine archive")
        return SimpleNamespace(
            assets=assets,
            base_url="https://example.test/rel",
            abi_version=1,
            supported_macos_range="26.4+",
            min_launcher_version=min_launcher_version,
            built_at="",
            source_revision="",
            qemu_revision="",
        )

    def test_emits_min_launcher_version_only_when_set(self) -> None:
        with_min = make_index.build_index(self._args("0.6.0"), None)
        self.assertEqual(with_min["engines"][0]["min_launcher_version"], "0.6.0")

        without = make_index.build_index(self._args(None), None)
        self.assertNotIn("min_launcher_version", without["engines"][0])


class ArmEnginePrefixTests(unittest.TestCase):
    def test_arm_prefixes_are_detected(self) -> None:
        for name in (
            f"linux_aarch64-master-{BUILD_ID}.tar.zst",
            f"win_aarch64-master-{BUILD_ID}.tar.zst",
            f"linux_arm64-master-{BUILD_ID}.tar.zst",
            f"aarch64-master-{BUILD_ID}.tar.zst",
            f"win_arm64-development-{BUILD_ID}.tar.zst",
        ):
            with self.subTest(name=name):
                self.assertIsNotNone(make_index.arm_engine_prefix(name))

    def test_x64_and_unknown_prefixes_are_not_arm(self) -> None:
        for name in (
            f"win64-master-{BUILD_ID}.tar.zst",
            f"linux64-master-{BUILD_ID}.tar.zst",
            "unexpected.tar.zst",
            f"arm64x-master-{BUILD_ID}.tar.zst",
        ):
            with self.subTest(name=name):
                self.assertIsNone(make_index.arm_engine_prefix(name))


class MergePreviousTests(TempDirTestCase):
    def _index(self, *build_ids: str) -> Path:
        path = self.tmp / f"index-{build_ids[0]}.json"
        path.write_text(
            json.dumps(
                {
                    "schema_version": 1,
                    "engines": [
                        {
                            "engine_id": f"win64-master-{build_id}",
                            "os": "windows",
                            "channel": "master",
                            "abi_version": 1,
                            "archive_sha256": "a" * 64,
                            "archive_size": 1,
                            "url": f"https://example.test/{build_id}.tar.zst",
                            "supported_macos_range": "26.4+",
                        }
                        for build_id in build_ids
                    ],
                }
            ),
            encoding="utf-8",
        )
        return path

    def test_new_build_is_added_to_previous_index(self) -> None:
        older = self._index("20261201T120000Z")
        index = {
            "schema_version": 1,
            "engines": [
                {
                    "engine_id": "win64-master-20261202T180000Z",
                    "os": "windows",
                    "channel": "master",
                    "abi_version": 1,
                    "archive_sha256": "b" * 64,
                    "archive_size": 1,
                    "url": "https://example.test/new.tar.zst",
                    "supported_macos_range": "26.4+",
                }
            ],
        }
        merged = make_index.merge_previous(index, older)
        ids = [entry["engine_id"] for entry in merged["engines"]]
        self.assertEqual(
            ids,
            ["win64-master-20261202T180000Z", "win64-master-20261201T120000Z"],
        )

    def test_merged_entries_pass_through_verbatim(self) -> None:
        # Old entries carry no min_launcher_version and must not gain one;
        # new entries keep the value they were built with.
        older = self._index("20261201T120000Z")
        old_entry = json.loads(older.read_text(encoding="utf-8"))["engines"][0]
        new_entry = {
            "engine_id": "win64-master-20261202T180000Z",
            "os": "windows",
            "channel": "master",
            "abi_version": 1,
            "archive_sha256": "b" * 64,
            "archive_size": 1,
            "url": "https://example.test/new.tar.zst",
            "supported_macos_range": "26.4+",
            "min_launcher_version": "0.6.0",
        }
        index = {"schema_version": 1, "engines": [dict(new_entry)]}
        merged = make_index.merge_previous(index, older)
        by_id = {entry["engine_id"]: entry for entry in merged["engines"]}
        self.assertEqual(by_id[old_entry["engine_id"]], old_entry)
        self.assertNotIn("min_launcher_version", by_id[old_entry["engine_id"]])
        self.assertEqual(
            by_id[new_entry["engine_id"]]["min_launcher_version"], "0.6.0"
        )

    def test_missing_previous_index_is_a_noop(self) -> None:
        index = {"schema_version": 1, "engines": []}
        self.assertIs(make_index.merge_previous(index, None), index)

    def test_duplicate_previous_entry_is_replaced_by_new_build(self) -> None:
        # Same engine_id in both: the new build wins and the stale entry
        # from the previous index is discarded (the catalog does not grow).
        older = self._index("20261202T180000Z")
        old_entry = json.loads(older.read_text(encoding="utf-8"))["engines"][0]
        self.assertEqual(old_entry["engine_id"], "win64-master-20261202T180000Z")
        index = {
            "schema_version": 1,
            "engines": [
                {
                    "engine_id": "win64-master-20261202T180000Z",
                    "os": "windows",
                    "channel": "master",
                    "abi_version": 1,
                    "archive_sha256": "b" * 64,
                    "archive_size": 1,
                    "url": "https://example.test/new.tar.zst",
                    "supported_macos_range": "26.4+",
                }
            ],
        }
        merged = make_index.merge_previous(index, older)
        self.assertEqual(len(merged["engines"]), 1)
        self.assertEqual(merged["engines"][0]["archive_sha256"], "b" * 64)
        self.assertNotEqual(merged["engines"][0], old_entry)

    def test_malformed_previous_index_fails(self) -> None:
        bad = self.tmp / "index-bad.json"
        bad.write_text("{not json", encoding="utf-8")
        with self.assertRaises(rt.ReleaseError):
            make_index.merge_previous({"schema_version": 1, "engines": []}, bad)

    def test_duplicate_within_previous_index_still_fails(self) -> None:
        # Only a collision with a fresh build is a replacement; a previous
        # index repeating its own engine id is still malformed.
        entry = {
            "engine_id": "win64-master-20261201T120000Z",
            "os": "windows",
            "channel": "master",
            "abi_version": 1,
            "archive_sha256": "a" * 64,
            "archive_size": 1,
            "url": "https://example.test/old.tar.zst",
            "supported_macos_range": "26.4+",
        }
        older = self.tmp / "index-dup.json"
        older.write_text(
            json.dumps({"schema_version": 1, "engines": [entry, dict(entry)]}),
            encoding="utf-8",
        )
        with self.assertRaises(rt.ReleaseError):
            make_index.merge_previous({"schema_version": 1, "engines": []}, older)


class MakeManifestCliTests(TempDirTestCase):
    def _bundle(self) -> Path:
        bundle = self.tmp / "bundle"
        (bundle / "bin").mkdir(parents=True)
        (bundle / "firmware").mkdir()
        (bundle / "bin" / "qemu-system-x86_64").write_bytes(b"qemu")
        (bundle / "firmware" / "ReimsGraphics.rom").write_bytes(b"rom")
        return bundle

    def test_builds_expected_manifest(self) -> None:
        bundle = self._bundle()
        # Licence texts ship inside the bundle (collect-bundle.sh) and are
        # hashed into the manifest like every other bundle file.
        (bundle / "licenses" / "third-party" / "qemu").mkdir(parents=True)
        (bundle / "licenses" / "third-party" / "msys2" / "mingw-w64-clang-x86_64-lz4").mkdir(
            parents=True
        )
        (bundle / "licenses" / "reims-util.LICENSE").write_bytes(b"util licence\n")
        (bundle / "licenses" / "third-party" / "qemu" / "COPYING").write_bytes(
            b"qemu copying\n"
        )
        (
            bundle
            / "licenses"
            / "third-party"
            / "msys2"
            / "mingw-w64-clang-x86_64-lz4"
            / "BSD-2-Clause.txt"
        ).write_bytes(b"lz4 licence\n")
        set_toml = self.tmp / "set.toml"
        set_toml.write_text(
            '[kexts]\npath = "Lilu.kext/Contents/Info.plist"\n'
            'extra = "VirtualSMC.kext/Contents/Info.plist"\n',
            encoding="utf-8",
        )
        output = self.tmp / "manifest.json"
        result = run_script(
            "make_manifest.py",
            "--bundle", str(bundle),
            "--output", str(output),
            "--engine-id", f"win64-development-{SHA}",
            "--os", "windows",
            "--channel", "development",
            "--abi-version", "1",
            "--source-revision", SHA,
            "--qemu-revision", "qemu-ref",
            "--rom-filename", "ReimsGraphics.rom",
            "--video-prop-name", "video-disable",
            "--ovmf-size", "4",
            "--supported-macos-range", "26.4+",
            "--set-toml", str(set_toml),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(manifest["schema_version"], 1)
        self.assertEqual(manifest["engine_id"], f"win64-development-{SHA}")
        self.assertEqual(
            manifest["files"],
            {
                "bin/qemu-system-x86_64": hashlib.sha256(b"qemu").hexdigest(),
                "firmware/ReimsGraphics.rom": hashlib.sha256(b"rom").hexdigest(),
                "licenses/reims-util.LICENSE": hashlib.sha256(
                    b"util licence\n"
                ).hexdigest(),
                "licenses/third-party/qemu/COPYING": hashlib.sha256(
                    b"qemu copying\n"
                ).hexdigest(),
                "licenses/third-party/msys2/mingw-w64-clang-x86_64-lz4/BSD-2-Clause.txt": hashlib.sha256(
                    b"lz4 licence\n"
                ).hexdigest(),
            },
        )
        self.assertEqual(
            manifest["guest_kexts"],
            ["Lilu.kext/Contents/Info.plist", "VirtualSMC.kext/Contents/Info.plist"],
        )
        self.assertNotIn("manifest.json", manifest["files"])

    def _manifest_args(self, bundle: Path, output: Path, *extra: str) -> list[str]:
        return [
            "--bundle", str(bundle),
            "--output", str(output),
            "--engine-id", f"win64-development-{SHA}",
            "--os", "windows",
            "--channel", "development",
            "--abi-version", "1",
            "--source-revision", SHA,
            "--qemu-revision", "qemu-ref",
            "--rom-filename", "ReimsGraphics.rom",
            "--ovmf-size", "4",
            "--supported-macos-range", "26.4+",
            *extra,
        ]

    def test_min_launcher_version_emitted_only_when_set(self) -> None:
        bundle = self._bundle()
        output = self.tmp / "manifest.json"
        result = run_script(
            "make_manifest.py",
            *self._manifest_args(bundle, output, "--min-launcher-version", "0.6.0"),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(manifest["min_launcher_version"], "0.6.0")

        # A meta file without the optional key produces a manifest without
        # it, byte-for-byte the pre-field shape.
        meta = self.tmp / "engine-meta.toml"
        meta.write_text(
            'abi_version = 1\nsupported_macos_range = "26.4+"\n', encoding="utf-8"
        )
        result = run_script(
            "make_manifest.py",
            *self._manifest_args(bundle, output, "--engine-meta", str(meta)),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertNotIn("min_launcher_version", manifest)

    def test_malformed_min_launcher_version_fails(self) -> None:
        bundle = self._bundle()
        result = run_script(
            "make_manifest.py",
            *self._manifest_args(
                bundle,
                self.tmp / "manifest.json",
                "--min-launcher-version", "v0.6.0",
            ),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("min_launcher_version", result.stderr)

    def test_capabilities_are_deduplicated_sorted_and_optional(self) -> None:
        # The workflow unions channel contributions (vm-suspend from the
        # snapshot forks, host-drop from every bundle) into repeated
        # --capability flags; the manifest carries the sorted set, and
        # no flag at all keeps the pre-capability shape byte-for-byte.
        bundle = self._bundle()
        output = self.tmp / "manifest.json"
        result = run_script(
            "make_manifest.py",
            *self._manifest_args(
                bundle,
                output,
                "--capability", "vm-suspend",
                "--capability", "host-drop",
                "--capability", "vm-suspend",
            ),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(manifest["capabilities"], ["host-drop", "vm-suspend"])

        result = run_script("make_manifest.py", *self._manifest_args(bundle, output))
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertNotIn("capabilities", manifest)

    def test_arch_emitted_only_when_requested(self) -> None:
        # No --arch keeps the exact x64 manifest shape (no key at all); the ARM
        # preview passes --arch aarch64 through generate-manifest.sh.
        bundle = self._bundle()
        output = self.tmp / "manifest.json"
        result = run_script("make_manifest.py", *self._manifest_args(bundle, output))
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertNotIn("arch", manifest)

        result = run_script(
            "make_manifest.py",
            *self._manifest_args(bundle, output, "--arch", "aarch64"),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(manifest["arch"], "aarch64")

    def test_arch_rejects_unknown_value(self) -> None:
        result = run_script(
            "make_manifest.py",
            *self._manifest_args(
                self._bundle(), self.tmp / "manifest.json", "--arch", "arm64"
            ),
        )
        self.assertEqual(result.returncode, 2)
        self.assertIn("--arch", result.stderr)

    def test_manifest_allows_missing_video_prop(self) -> None:
        # Newer engines have no video-disable property; the manifest must
        # serialize it as null and still validate against the Rust contract.
        bundle = self._bundle()
        output = self.tmp / "manifest.json"
        result = run_script(
            "make_manifest.py",
            "--bundle", str(bundle),
            "--output", str(output),
            "--engine-id", f"win64-development-{SHA}",
            "--os", "windows",
            "--channel", "development",
            "--abi-version", "1",
            "--source-revision", SHA,
            "--qemu-revision", "qemu-ref",
            "--rom-filename", "ReimsGraphics.rom",
            "--ovmf-size", "4",
            "--supported-macos-range", "26.4+",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertIsNone(manifest["video_prop_name"])

    def test_rejects_unsafe_kext_paths(self) -> None:
        bundle = self._bundle()
        set_toml = self.tmp / "set.toml"
        set_toml.write_text(
            '[kexts]\npath = "../../evil.kext/Contents/Info.plist"\n',
            encoding="utf-8",
        )
        result = run_script(
            "make_manifest.py",
            "--bundle", str(bundle),
            "--output", str(self.tmp / "manifest.json"),
            "--engine-id", f"win64-development-{SHA}",
            "--os", "windows",
            "--channel", "development",
            "--abi-version", "1",
            "--source-revision", SHA,
            "--qemu-revision", "qemu-ref",
            "--rom-filename", "ReimsGraphics.rom",
            "--video-prop-name", "video-disable",
            "--ovmf-size", "4",
            "--supported-macos-range", "26.4+",
            "--set-toml", str(set_toml),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("unsafe kext path", result.stderr)

    def test_help(self) -> None:
        result = run_script("make_manifest.py", "--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--engine-id", result.stdout)


class CheckRebuildCliTests(TempDirTestCase):
    def test_state_roundtrip_and_step_output(self) -> None:
        upstream = self.tmp / "upstream"
        local = self.tmp / "local"
        upstream.mkdir()
        local.mkdir()
        (upstream / "Makefile").write_text("all:\n", encoding="utf-8")
        output = self.tmp / "state" / "build-state.json"
        github_output = self.tmp / "github-output"
        common = (
            "--upstream", str(upstream),
            "--local", str(local),
            "--vgpu-ref", SHA,
            "--vgpu-repo", "https://example.test/reims-vgpu.git",
            "--revision", SHA,
            "--build-id", BUILD_ID,
            "--qemu-ref", "qemu-ref",
            "--qemu-ref-windows", "qemu-ref-win",
            "--channel", "development",
        )
        first = run_script(
            "ci/check_rebuild.py",
            *common,
            "--state", str(self.tmp / "absent.json"),
            "--output", str(output),
            env={"GITHUB_OUTPUT": str(github_output)},
        )
        self.assertEqual(first.returncode, 0, first.stderr)
        state = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(state["schema_version"], 1)
        self.assertEqual(state["revision"], SHA)
        self.assertEqual(state["build_id"], BUILD_ID)
        self.assertEqual(state["sources"]["ref/vgpu"], SHA)
        self.assertEqual(
            state["sources"]["repo/vgpu"], "https://example.test/reims-vgpu.git"
        )
        self.assertEqual(state["sources"]["upstream/Makefile"], rt.sha256_file(upstream / "Makefile"))
        self.assertEqual(state["sources"]["local/scripts/make_index.py"], "absent")
        self.assertEqual(github_output.read_text(encoding="utf-8"), "rebuild=true\n")

        github_output.write_text("", encoding="utf-8")
        second = run_script(
            "ci/check_rebuild.py",
            *common,
            "--state", str(output),
            "--output", str(output),
            env={"GITHUB_OUTPUT": str(github_output)},
        )
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertEqual(github_output.read_text(encoding="utf-8"), "rebuild=false\n")

    def test_help(self) -> None:
        result = run_script("ci/check_rebuild.py", "--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--qemu-ref-windows", result.stdout)

    def test_branch_valued_vgpu_ref_tracks_the_resolved_revision(self) -> None:
        """A branch ref must not hide upstream movement behind a fixed name."""
        upstream = self.tmp / "upstream"
        local = self.tmp / "local"
        upstream.mkdir()
        local.mkdir()
        (upstream / "Makefile").write_text("all:\n", encoding="utf-8")
        output = self.tmp / "state" / "build-state.json"
        github_output = self.tmp / "github-output"
        newer = "fedcba9876543210fedcba9876543210fedcba98"

        def run(revision: str) -> subprocess.CompletedProcess[str]:
            return run_script(
                "ci/check_rebuild.py",
                "--upstream", str(upstream),
                "--local", str(local),
                "--state", str(output if output.exists() else self.tmp / "absent.json"),
                "--output", str(output),
                "--vgpu-ref", "development",
                "--revision", revision,
                "--qemu-ref", "qemu-ref",
                "--qemu-ref-windows", "qemu-ref-win",
                "--channel", "development",
                env={"GITHUB_OUTPUT": str(github_output)},
            )

        first = run(SHA)
        self.assertEqual(first.returncode, 0, first.stderr)
        state = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(state["sources"]["ref/vgpu"], SHA)
        self.assertEqual(github_output.read_text(encoding="utf-8"), "rebuild=true\n")

        # Same branch name, moved commit: the resolved revision must differ.
        github_output.write_text("", encoding="utf-8")
        second = run(newer)
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertEqual(github_output.read_text(encoding="utf-8"), "rebuild=true\n")


@unittest.skipUnless(BASH, "no bash that can see the repository")
class ShellLibraryTests(TempDirTestCase):
    """Exercises scripts/ci/lib.sh without shellcheck."""

    lib = SCRIPTS / "ci" / "lib.sh"

    def _bash(self, script: str, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        environment = dict(os.environ)
        environment.pop("REIMS_REPO_ROOT", None)
        if env:
            environment.update(env)
        return subprocess.run(
            [BASH, "-c", f'set -euo pipefail\n. "{self.lib.as_posix()}"\n{script}'],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            env=environment,
            check=False,
            timeout=60,
        )

    def test_repo_root(self) -> None:
        result = self._bash("repo_root")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(native_path(result.stdout.strip()).resolve(), SCRIPTS.parent.resolve())

    def test_repo_root_override(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            result = self._bash("repo_root", env={"REIMS_REPO_ROOT": temporary})
            self.assertEqual(Path(result.stdout.strip()), Path(temporary))

    def test_require_env_exits_when_missing(self) -> None:
        result = self._bash("require_env REIMS_TEST_MISSING_VAR")
        self.assertEqual(result.returncode, 1)
        self.assertIn("REIMS_TEST_MISSING_VAR is required", result.stderr)

    def test_require_env_passes(self) -> None:
        result = self._bash("require_env REIMS_TEST_SET; printf '%s' \"$REIMS_TEST_SET\"", env={"REIMS_TEST_SET": "yes"})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "yes")

    def test_engine_id(self) -> None:
        result = self._bash(f"engine_id win64 development {BUILD_ID}")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), f"win64-development-{BUILD_ID}")
        bad = self._bash(f"engine_id win64 development {SHA}")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("build id", bad.stderr)

    def test_python_bin_supports_tomllib(self) -> None:
        result = self._bash("python_bin")
        self.assertEqual(result.returncode, 0, result.stderr)
        interpreter = result.stdout.strip()
        self.assertEqual(
            subprocess.run([interpreter, "-c", "import tomllib"], check=False).returncode,
            0,
        )

    def test_retry_succeeds_and_reports_exhaustion(self) -> None:
        ok = self._bash("retry --attempts 2 --delay 0 -- true")
        self.assertEqual(ok.returncode, 0, ok.stderr)
        failed = self._bash("retry --attempts 2 --delay 0 -- false")
        self.assertEqual(failed.returncode, 1)
        self.assertIn("failed after 2 attempt(s)", failed.stderr)

    def test_repo_root_from_foreign_directory(self) -> None:
        result = subprocess.run(
            [BASH, "-c", f'set -euo pipefail\n. "{self.lib.as_posix()}"\nrepo_root'],
            cwd=str(self.tmp),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
            timeout=60,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(native_path(result.stdout.strip()).resolve(), SCRIPTS.parent.resolve())

    def test_engine_scripts_require_env_from_any_directory(self) -> None:
        environment = dict(os.environ)
        for name in ("CHANNEL", "ENGINE_BUILD_ID", "ENGINE_PREFIX", "OS_NAME", "QEMU_REF", "VIDEO_PROP", "REIMS_REPO_ROOT"):
            environment.pop(name, None)
        for script, variable in (
            ("generate-manifest.sh", "CHANNEL"),
            ("pack.sh", "CHANNEL"),
            ("build-layer.sh", "TARGET"),
        ):
            with self.subTest(script=script):
                result = subprocess.run(
                    [BASH, str(SCRIPTS / "ci" / script)],
                    cwd=str(self.tmp),
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    errors="replace",
                    env=environment,
                    check=False,
                    timeout=60,
                )
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn(f"{variable} is required", result.stderr)

    def test_die(self) -> None:
        result = self._bash("die 'boom'")
        self.assertEqual(result.returncode, 1)
        self.assertIn("error: boom", result.stderr)


class MsysPathTests(unittest.TestCase):
    def test_drive_paths_translate(self) -> None:
        self.assertEqual(rt.msys_to_native("/c/Users/ada"), "C:\\Users\\ada")
        self.assertEqual(rt.msys_to_native("/cygdrive/d/out/x.txt"), "D:\\out\\x.txt")
        self.assertEqual(rt.msys_to_native("/c"), "C:")
        # Case of the drive letter is normalized; the rest is kept as is.
        self.assertEqual(rt.msys_to_native("/e/Mixed/Case"), "E:\\Mixed\\Case")

    def test_non_drive_paths_stay_alone(self) -> None:
        for raw in ("/tmp/x", "relative/path", "C:\\already\\native", "", "/"):
            self.assertIsNone(rt.msys_to_native(raw), raw)

    def test_native_path_prefers_a_real_translation(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            path = Path(raw) / "GITHUB_OUTPUT"
            path.write_text("", encoding="utf-8")
            if os.name != "nt":
                # The pure translation is host-independent, but the
                # existence check only makes sense on Windows.
                self.assertEqual(rt._native_path(str(path)), str(path))
                return
            drive = path.drive[0].lower()
            rest = str(path)[len(path.drive):].replace("\\", "/")
            self.assertEqual(rt._native_path(f"/{drive}{rest}"), str(path))


if __name__ == "__main__":
    unittest.main(verbosity=2)
