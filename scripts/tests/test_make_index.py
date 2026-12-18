#!/usr/bin/env python3
"""Focused unit tests for ``scripts/make_index.py``.

These exercise the module's own functions (index assembly, previous-index
merging, ARM refusal, engine-meta defaults, changelog embedding) instead of
the CLI wrapper; the end-to-end cases live in ``test_release_tools.py``.

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))

import make_index  # noqa: E402
from release_tools import ReleaseError  # noqa: E402

BUILD_ID = "20261202T180000Z"
OLDER_BUILD_ID = "20261201T120000Z"


class TempDirTestCase(unittest.TestCase):
    """Base class providing a per-test temporary directory."""

    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.tmp = Path(self._temporary.name)
        self.addCleanup(self._temporary.cleanup)


class ScriptTestCase(TempDirTestCase):
    """Helpers building the inputs of ``build_index`` directly."""

    def _assets(self, *names: str) -> Path:
        assets = self.tmp / "assets"
        assets.mkdir(exist_ok=True)
        for name in names:
            (assets / name).write_bytes(b"engine archive")
        return assets

    def _args(self, assets: Path, **overrides: object) -> SimpleNamespace:
        values: dict[str, object] = {
            "assets": assets,
            "base_url": "https://example.test/rel",
            "abi_version": 1,
            "supported_macos_range": "26.4+",
            "min_launcher_version": None,
            "built_at": "",
            "source_revision": "",
            "qemu_revision": "",
            "arch": None,
        }
        values.update(overrides)
        return SimpleNamespace(**values)


class BuildIndexTests(ScriptTestCase):
    def test_os_and_channel_come_from_the_engine_id(self) -> None:
        assets = self._assets(
            f"win64-development-{BUILD_ID}.tar.zst",
            f"linux64-patched-{BUILD_ID}.tar.zst",
        )
        index = make_index.build_index(self._args(assets), None)
        engines = {engine["engine_id"]: engine for engine in index["engines"]}
        self.assertEqual(
            set(engines),
            {f"win64-development-{BUILD_ID}", f"linux64-patched-{BUILD_ID}"},
        )
        self.assertEqual(engines[f"win64-development-{BUILD_ID}"]["os"], "windows")
        self.assertEqual(
            engines[f"win64-development-{BUILD_ID}"]["channel"], "development"
        )
        self.assertEqual(engines[f"linux64-patched-{BUILD_ID}"]["os"], "linux")
        self.assertEqual(engines[f"linux64-patched-{BUILD_ID}"]["channel"], "patched")
        # The shared index keeps the pre-ARM shape: no arch field at all.
        for engine in engines.values():
            self.assertNotIn("arch", engine)

    def test_archive_name_drives_the_engine_id(self) -> None:
        assets = self._assets(f"linux64-master-{BUILD_ID}.tar.zst")
        index = make_index.build_index(self._args(assets), None)
        self.assertEqual(
            index["engines"][0]["engine_id"], f"linux64-master-{BUILD_ID}"
        )

    def test_unknown_archive_is_skipped_with_a_warning(self) -> None:
        assets = self._assets(
            f"win64-development-{BUILD_ID}.tar.zst",
            "unexpected.tar.zst",
        )
        with self.assertLogs(make_index.LOGGER, level="WARNING") as captured:
            index = make_index.build_index(self._args(assets), None)
        self.assertIn("skipping unexpected.tar.zst", "\n".join(captured.output))
        self.assertEqual(
            [engine["engine_id"] for engine in index["engines"]],
            [f"win64-development-{BUILD_ID}"],
        )

    def test_entries_carry_abi_version_and_macos_range(self) -> None:
        assets = self._assets(f"win64-development-{BUILD_ID}.tar.zst")
        args = self._args(assets, abi_version=7, supported_macos_range="15.0+")
        entry = make_index.build_index(args, None)["engines"][0]
        self.assertEqual(entry["abi_version"], 7)
        self.assertEqual(entry["supported_macos_range"], "15.0+")

    def test_arm_prefix_is_refused_in_the_shared_index(self) -> None:
        assets = self._assets(
            f"win64-development-{BUILD_ID}.tar.zst",
            f"linux_aarch64-master-{BUILD_ID}.tar.zst",
        )
        with self.assertRaises(ReleaseError) as caught:
            make_index.build_index(self._args(assets), None)
        message = str(caught.exception)
        self.assertIn("ARM engine prefix", message)
        self.assertIn("linux_aarch64", message)
        self.assertIn("separate ARM index", message)

    def test_arm_prefix_detection(self) -> None:
        self.assertEqual(
            make_index.arm_engine_prefix(
                f"linux_aarch64-master-{BUILD_ID}.tar.zst"
            ),
            "linux_aarch64",
        )
        self.assertIsNone(
            make_index.arm_engine_prefix(f"win64-master-{BUILD_ID}.tar.zst")
        )

    def test_arm_mode_tags_entries_with_arch(self) -> None:
        assets = self._assets(
            f"linux_aarch64-master-{BUILD_ID}.tar.zst",
            f"win_aarch64-development-{BUILD_ID}.tar.zst",
        )
        index = make_index.build_index(self._args(assets, arch="aarch64"), None)
        engines = {engine["engine_id"]: engine for engine in index["engines"]}
        self.assertEqual(engines[f"linux_aarch64-master-{BUILD_ID}"]["os"], "linux")
        self.assertEqual(
            engines[f"win_aarch64-development-{BUILD_ID}"]["os"], "windows"
        )
        self.assertEqual(
            engines[f"win_aarch64-development-{BUILD_ID}"]["channel"], "development"
        )
        for engine in engines.values():
            self.assertEqual(engine["arch"], "aarch64")

    def test_arm_mode_rejects_an_x64_archive(self) -> None:
        assets = self._assets(
            f"linux_aarch64-master-{BUILD_ID}.tar.zst",
            f"win64-development-{BUILD_ID}.tar.zst",
        )
        with self.assertRaisesRegex(ReleaseError, "not an ARM engine archive"):
            make_index.build_index(self._args(assets, arch="aarch64"), None)

    def test_parse_arm_engine_derives_os_and_channel(self) -> None:
        engine_id, os_name, channel = make_index.parse_arm_engine(
            f"win_aarch64-development-{BUILD_ID}.tar.zst"
        )
        self.assertEqual(engine_id, f"win_aarch64-development-{BUILD_ID}")
        self.assertEqual(os_name, "windows")
        self.assertEqual(channel, "development")


class EngineMetaTests(ScriptTestCase):
    def _meta(self, text: str) -> Path:
        path = self.tmp / "engine-meta.toml"
        path.write_text(text, encoding="utf-8")
        return path

    def test_resolve_meta_fills_the_index_fields(self) -> None:
        meta = self._meta(
            'abi_version = 3\nsupported_macos_range = "15.0+"\n'
            'min_launcher_version = "0.6.0"\n'
        )
        args = SimpleNamespace(
            engine_meta=meta,
            abi_version=1,
            supported_macos_range="stale",
            min_launcher_version=None,
        )
        make_index.resolve_meta(args)
        self.assertEqual(args.abi_version, 3)
        self.assertEqual(args.supported_macos_range, "15.0+")
        self.assertEqual(args.min_launcher_version, "0.6.0")

    def test_resolve_meta_without_file_leaves_args_alone(self) -> None:
        args = SimpleNamespace(
            engine_meta=None,
            abi_version=1,
            supported_macos_range="26.4+",
            min_launcher_version=None,
        )
        make_index.resolve_meta(args)
        self.assertEqual(
            (args.abi_version, args.supported_macos_range, args.min_launcher_version),
            (1, "26.4+", None),
        )

    def test_entries_carry_the_values_loaded_from_engine_meta(self) -> None:
        meta = self._meta(
            'abi_version = 3\nsupported_macos_range = "15.0+"\n'
            'min_launcher_version = "0.6.0"\n'
        )
        assets = self._assets(f"win64-development-{BUILD_ID}.tar.zst")
        args = self._args(
            assets,
            engine_meta=meta,
            abi_version=1,
            supported_macos_range="stale",
        )
        make_index.resolve_meta(args)
        entry = make_index.build_index(args, None)["engines"][0]
        self.assertEqual(entry["abi_version"], 3)
        self.assertEqual(entry["supported_macos_range"], "15.0+")
        self.assertEqual(entry["min_launcher_version"], "0.6.0")


class MergePreviousTests(TempDirTestCase):
    def _entry(self, engine_id: str, digest: str = "a" * 64, **extra: object) -> dict:
        entry: dict[str, object] = {
            "engine_id": engine_id,
            "os": "windows",
            "channel": "master",
            "abi_version": 1,
            "archive_sha256": digest,
            "archive_size": 1,
            "url": f"https://example.test/{engine_id}.tar.zst",
            "supported_macos_range": "26.4+",
        }
        entry.update(extra)
        return entry

    def _index(self, *entries: dict) -> dict:
        return {"schema_version": 1, "engines": [dict(entry) for entry in entries]}

    def _previous(
        self,
        *entries: dict,
        name: str = "previous-index.json",
        schema_version: int = 1,
    ) -> Path:
        path = self.tmp / name
        path.write_text(
            json.dumps(
                {"schema_version": schema_version, "engines": list(entries)}
            ),
            encoding="utf-8",
        )
        return path

    def test_keeps_previous_entries_and_drops_duplicates(self) -> None:
        current = f"win64-master-{BUILD_ID}"
        older = f"win64-master-{OLDER_BUILD_ID}"
        previous = self._previous(
            self._entry(current, "a" * 64),
            self._entry(older, "b" * 64),
        )
        merged = make_index.merge_previous(
            self._index(self._entry(current, "c" * 64)), previous
        )
        ids = [entry["engine_id"] for entry in merged["engines"]]
        self.assertEqual(ids, [current, older])
        self.assertEqual(len(ids), len(set(ids)))
        by_id = {entry["engine_id"]: entry for entry in merged["engines"]}
        # The fresh build wins; the stale copy is not resurrected.
        self.assertEqual(by_id[current]["archive_sha256"], "c" * 64)
        self.assertEqual(by_id[older]["archive_sha256"], "b" * 64)

    def test_previous_entries_are_kept_verbatim(self) -> None:
        older = self._entry(
            f"linux64-master-{OLDER_BUILD_ID}", min_launcher_version="0.6.0"
        )
        previous = self._previous(older)
        merged = make_index.merge_previous(
            self._index(self._entry(f"win64-master-{BUILD_ID}")), previous
        )
        by_id = {entry["engine_id"]: entry for entry in merged["engines"]}
        self.assertEqual(by_id[older["engine_id"]], older)

    def test_without_previous_returns_the_same_index(self) -> None:
        index = self._index()
        self.assertIs(make_index.merge_previous(index, None), index)

    def test_unsupported_previous_schema_fails(self) -> None:
        previous = self._previous(
            self._entry(f"win64-master-{OLDER_BUILD_ID}"), schema_version=2
        )
        with self.assertRaisesRegex(ReleaseError, "unsupported previous index"):
            make_index.merge_previous(self._index(), previous)

    def test_invalid_previous_entry_fails(self) -> None:
        path = self.tmp / "bad-entry.json"
        path.write_text(
            json.dumps({"schema_version": 1, "engines": [{"os": "windows"}]}),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(ReleaseError, "invalid engine entry"):
            make_index.merge_previous(self._index(), path)

    def test_arm_mode_rejects_a_shared_previous_entry(self) -> None:
        previous = self._previous(self._entry(f"win64-master-{OLDER_BUILD_ID}"))
        with self.assertRaisesRegex(ReleaseError, "not an aarch64 engine"):
            make_index.merge_previous(self._index(), previous, arch="aarch64")


class ChangelogTests(ScriptTestCase):
    def _changelog(self, text: str = "## Summary\n\nFixed the thing.\n") -> Path:
        path = self.tmp / "build-changelog.md"
        path.write_text(text, encoding="utf-8")
        return path

    def _changelog_args(self, changelog: Path | None, mode: str = "embed") -> SimpleNamespace:
        return SimpleNamespace(
            changelog=changelog,
            changelog_mode=mode,
            output=self.tmp / "out" / "index.json",
        )

    def test_embed_mode_returns_the_stripped_text(self) -> None:
        changelog = self._changelog("## Summary\n\nFixed the thing.\n\n")
        text = make_index.publish_changelog(self._changelog_args(changelog))
        self.assertEqual(text, "## Summary\n\nFixed the thing.")

    def test_reference_mode_copies_the_asset_once(self) -> None:
        changelog = self._changelog()
        args = self._changelog_args(changelog, mode="reference")
        self.assertIsNone(make_index.publish_changelog(args))
        asset = args.output.parent / "CHANGELOG.md"
        self.assertEqual(asset.read_bytes(), changelog.read_bytes())
        # A second run replaces the asset instead of failing on it.
        self.assertIsNone(make_index.publish_changelog(args))
        self.assertEqual(asset.read_bytes(), changelog.read_bytes())

    def test_missing_changelog_fails(self) -> None:
        with self.assertRaisesRegex(ReleaseError, "not found"):
            make_index.publish_changelog(
                self._changelog_args(self.tmp / "absent.md")
            )

    def test_empty_changelog_fails(self) -> None:
        with self.assertRaisesRegex(ReleaseError, "is empty"):
            make_index.publish_changelog(
                self._changelog_args(self._changelog("  \n"))
            )

    def test_embedded_changelog_is_added_to_every_entry(self) -> None:
        assets = self._assets(
            f"win64-master-{BUILD_ID}.tar.zst",
            f"linux64-master-{OLDER_BUILD_ID}.tar.zst",
        )
        index = make_index.build_index(self._args(assets), "release notes")
        self.assertEqual(len(index["engines"]), 2)
        for entry in index["engines"]:
            self.assertEqual(entry["changelog"], "release notes")

    def test_no_changelog_omits_the_key(self) -> None:
        assets = self._assets(f"win64-master-{BUILD_ID}.tar.zst")
        entry = make_index.build_index(self._args(assets), None)["engines"][0]
        self.assertNotIn("changelog", entry)


if __name__ == "__main__":
    unittest.main(verbosity=2)
