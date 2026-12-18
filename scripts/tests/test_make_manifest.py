#!/usr/bin/env python3
"""Focused unit tests for ``scripts/make_manifest.py``.

These call ``main`` in-process (with ``sys.argv`` patched) and the pure
``kext_names`` helper, so the bundle introspection, the firmware fields and
the ``set.toml`` kext discovery are covered without a subprocess.

Run from the repository root::

    python -m unittest discover -s scripts/tests -v
"""

from __future__ import annotations

import hashlib
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))

import make_manifest  # noqa: E402
from release_tools import ReleaseError  # noqa: E402

SHA = "0123456789abcdef0123456789abcdef01234567"


class TempDirTestCase(unittest.TestCase):
    """Base class providing a per-test temporary directory."""

    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.tmp = Path(self._temporary.name)
        self.addCleanup(self._temporary.cleanup)


class ManifestTestCase(TempDirTestCase):
    """Helpers building a bundle and the CLI arguments of ``main``."""

    def _bundle(self) -> Path:
        bundle = self.tmp / "bundle"
        files = {
            "bin/qemu-system-x86_64": b"qemu",
            "firmware/OVMF_CODE.fd": b"ovmf",
            "firmware/ReimsGraphics.rom": b"rom",
            "licenses/reims-util.LICENSE": b"util licence\n",
            "empty/empty.bin": b"",
        }
        for relative, payload in files.items():
            path = bundle / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(payload)
        return bundle

    def _args(self, bundle: Path, output: Path, *extra: str) -> list[str]:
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
            "--ovmf-size", "2097152",
            "--supported-macos-range", "26.4+",
            *extra,
        ]

    def _run(self, arguments: list[str]) -> int:
        with mock.patch.object(sys, "argv", ["make_manifest.py", *arguments]):
            return make_manifest.main()

    def _manifest(self, *extra: str, bundle: Path | None = None) -> dict:
        bundle = self._bundle() if bundle is None else bundle
        output = self.tmp / "manifest.json"
        self.assertEqual(self._run(self._args(bundle, output, *extra)), 0)
        return json.loads(output.read_text(encoding="utf-8"))


class ManifestAssemblyTests(ManifestTestCase):
    def test_files_map_hashes_every_bundle_file(self) -> None:
        manifest = self._manifest()
        bundle = self.tmp / "bundle"
        expected = {
            path.relative_to(bundle).as_posix(): hashlib.sha256(
                path.read_bytes()
            ).hexdigest()
            for path in bundle.rglob("*")
            if path.is_file()
        }
        self.assertEqual(manifest["files"], expected)
        # An empty file is still covered, with the hash of no bytes.
        self.assertEqual(
            manifest["files"]["empty/empty.bin"],
            hashlib.sha256(b"").hexdigest(),
        )
        # The manifest stores digests only; the one size it carries is the
        # OVMF code size, taken verbatim from --ovmf-size.
        self.assertEqual(manifest["ovmf_code_size"], 2_097_152)

    def test_firmware_files_and_scalars(self) -> None:
        manifest = self._manifest("--video-prop-name", "video-disable")
        self.assertIn("firmware/OVMF_CODE.fd", manifest["files"])
        self.assertIn("firmware/ReimsGraphics.rom", manifest["files"])
        self.assertEqual(manifest["rom_filename"], "ReimsGraphics.rom")
        self.assertEqual(manifest["ovmf_code_size"], 2_097_152)
        self.assertEqual(manifest["video_prop_name"], "video-disable")
        self.assertEqual(manifest["supported_macos_range"], "26.4+")
        self.assertEqual(manifest["engine_id"], f"win64-development-{SHA}")
        self.assertEqual(manifest["os"], "windows")
        self.assertEqual(manifest["channel"], "development")

    def test_existing_manifest_json_is_not_hashed(self) -> None:
        bundle = self._bundle()
        stale = bundle / "manifest.json"
        stale.write_text('{"stale": true}', encoding="utf-8")
        output = bundle / "manifest.json"
        self.assertEqual(self._run(self._args(bundle, output)), 0)
        manifest = json.loads(output.read_text(encoding="utf-8"))
        self.assertNotIn("manifest.json", manifest["files"])

    def test_engine_meta_overrides_abi_and_macos_range(self) -> None:
        meta = self.tmp / "engine-meta.toml"
        meta.write_text(
            'abi_version = 4\nsupported_macos_range = "14.0+"\n'
            'min_launcher_version = "0.6.0"\n',
            encoding="utf-8",
        )
        manifest = self._manifest("--engine-meta", str(meta))
        self.assertEqual(manifest["abi_version"], 4)
        self.assertEqual(manifest["supported_macos_range"], "14.0+")
        self.assertEqual(manifest["min_launcher_version"], "0.6.0")

    def test_missing_bundle_directory_fails_with_a_clear_error(self) -> None:
        missing = self.tmp / "absent-bundle"
        with self.assertRaises(ReleaseError) as caught:
            self._run(self._args(missing, self.tmp / "manifest.json"))
        message = str(caught.exception)
        self.assertIn("bundle directory not found", message)
        self.assertIn(str(missing), message)

    def test_missing_bundle_file_fails_with_a_clear_error(self) -> None:
        bundle = self._bundle()
        victim = bundle / "firmware" / "OVMF_CODE.fd"
        real_hash = make_manifest.sha256_file

        def vanish(path: str | Path) -> str:
            # Simulate a file that disappears between the directory walk
            # and the hashing pass.
            if Path(path) == victim:
                Path(path).unlink()
            return real_hash(path)

        with mock.patch.object(make_manifest, "sha256_file", side_effect=vanish):
            with self.assertRaises(ReleaseError) as caught:
                self._run(self._args(bundle, self.tmp / "manifest.json"))
        message = str(caught.exception)
        self.assertIn("cannot hash", message)
        self.assertIn("OVMF_CODE.fd", message)


class KextNamesTests(unittest.TestCase):
    def test_collects_nested_shapes_in_encounter_order(self) -> None:
        value = {
            "kexts": {
                "one": "Lilu.kext/Contents/Info.plist",
                "two": [
                    "VirtualSMC.kext/Contents/Info.plist",
                    "Lilu.kext/Contents/Info.plist",
                ],
                "nested": {"smc": "VirtualSMC.kext/Contents/Info.plist"},
                "not_a_kext": "README.md",
            },
            "other": "AppleALC.kext/Contents/Info.plist",
        }
        self.assertEqual(
            make_manifest.kext_names(value),
            [
                "Lilu.kext/Contents/Info.plist",
                "VirtualSMC.kext/Contents/Info.plist",
                "Lilu.kext/Contents/Info.plist",
                "VirtualSMC.kext/Contents/Info.plist",
                "AppleALC.kext/Contents/Info.plist",
            ],
        )

    def test_normalizes_windows_separators(self) -> None:
        self.assertEqual(
            make_manifest.kext_names(r"Kexts\Foo.kext\Contents\Info.plist"),
            ["Kexts/Foo.kext/Contents/Info.plist"],
        )

    def test_rejects_unsafe_paths(self) -> None:
        for value in (
            "../evil.kext/Contents/Info.plist",
            "/absolute/evil.kext/Contents/Info.plist",
            "C:/evil.kext/Contents/Info.plist",
            "a/../evil.kext/Contents/Info.plist",
            "a//evil.kext/Contents/Info.plist",
        ):
            with self.subTest(value=value):
                with self.assertRaises(ReleaseError) as caught:
                    make_manifest.kext_names(value)
                self.assertIn("unsafe kext path", str(caught.exception))


class GuestKextsTests(ManifestTestCase):
    def test_set_toml_kexts_are_sorted_and_deduplicated(self) -> None:
        set_toml = self.tmp / "set.toml"
        set_toml.write_text(
            "[kexts]\n"
            'one = "VirtualSMC.kext/Contents/Info.plist"\n'
            'two = "Lilu.kext/Contents/Info.plist"\n'
            'dup = "Lilu.kext/Contents/Info.plist"\n'
            "[kexts.nested]\n"
            'smc = "VirtualSMC.kext/Contents/Info.plist"\n'
            'not_a_kext = "README.md"\n',
            encoding="utf-8",
        )
        manifest = self._manifest("--set-toml", str(set_toml))
        self.assertEqual(
            manifest["guest_kexts"],
            [
                "Lilu.kext/Contents/Info.plist",
                "VirtualSMC.kext/Contents/Info.plist",
            ],
        )

    def test_no_set_toml_means_an_empty_kext_list(self) -> None:
        self.assertEqual(self._manifest()["guest_kexts"], [])

    def test_unsafe_set_toml_path_fails(self) -> None:
        set_toml = self.tmp / "set.toml"
        set_toml.write_text(
            '[kexts]\npath = "../../evil.kext/Contents/Info.plist"\n',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(ReleaseError, "unsafe kext path"):
            self._manifest("--set-toml", str(set_toml))


if __name__ == "__main__":
    unittest.main(verbosity=2)
