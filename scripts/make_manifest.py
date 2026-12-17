#!/usr/bin/env python3
"""Build an engine manifest by introspecting a freshly built bundle.

The launcher never hardcodes ROM, kext or device property names. CI discovers
them here from the built tree and the upstream ``set.toml``.

``abi_version`` and ``supported_macos_range`` default to ``engine-meta.toml``
(D-9) so the manifest and the published index always agree.
"""

from __future__ import annotations

import argparse
import tomllib
from pathlib import Path
from typing import Any

from release_tools import (
    ReleaseError,
    atomic_write_json,
    load_engine_meta,
    run,
    sha256_file,
    validate_min_launcher_version,
)


def kext_names(value: Any) -> list[str]:
    """Collect safe relative kext paths from any shape of upstream set.toml."""
    found: list[str] = []
    if isinstance(value, str):
        if ".kext" in value:
            path = value.replace("\\", "/")
            parts = path.split("/")
            if (
                not path.startswith("/")
                and ":" not in parts[0]
                and all(part not in ("", ".", "..") for part in parts)
            ):
                found.append(path)
            else:
                raise ReleaseError(f"unsafe kext path in set.toml: {value!r}")
    elif isinstance(value, dict):
        for item in value.values():
            found.extend(kext_names(item))
    elif isinstance(value, (list, tuple)):
        for item in value:
            found.extend(kext_names(item))
    return found


def parse_args() -> argparse.Namespace:
    meta = load_engine_meta()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--engine-id", required=True)
    parser.add_argument("--os", required=True, choices=("windows", "linux"))
    parser.add_argument(
        "--arch",
        choices=("x86_64", "aarch64"),
        help="host architecture; omitted keeps the manifest without an arch key "
        "(the x64 build shape)",
    )
    parser.add_argument("--channel", required=True, choices=("master", "development", "patched"))
    parser.add_argument(
        "--abi-version",
        type=int,
        default=meta["abi_version"],
        help=f"ABI version (default from engine-meta.toml: {meta['abi_version']})",
    )
    parser.add_argument("--source-revision", required=True)
    parser.add_argument("--qemu-revision", required=True)
    parser.add_argument("--rom-filename", required=True)
    parser.add_argument(
        "--video-prop-name",
        help="video-disable device property, when the engine has one",
    )
    parser.add_argument("--ovmf-size", required=True, type=int)
    parser.add_argument(
        "--supported-macos-range",
        default=meta["supported_macos_range"],
        help="macOS range (default from engine-meta.toml)",
    )
    parser.add_argument(
        "--min-launcher-version",
        default=meta.get("min_launcher_version"),
        help="lowest launcher version that can use this bundle "
        "(default from engine-meta.toml when set; omitted from the manifest otherwise)",
    )
    parser.add_argument("--engine-meta", type=Path, help="alternative engine-meta.toml")
    parser.add_argument("--set-toml", type=Path)
    parser.add_argument("--va-driver-name")
    parser.add_argument("--va-drivers-relpath")
    parser.add_argument(
        "--capability",
        action="append",
        default=[],
        help="advertised capability, repeatable (for example vm-suspend)",
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    if args.engine_meta is not None:
        meta = load_engine_meta(args.engine_meta)
        args.abi_version = meta["abi_version"]
        args.supported_macos_range = meta["supported_macos_range"]
        args.min_launcher_version = meta.get("min_launcher_version")
    bundle = args.bundle
    if args.abi_version < 1:
        raise ReleaseError("--abi-version must be at least 1")
    if args.min_launcher_version is not None:
        args.min_launcher_version = validate_min_launcher_version(args.min_launcher_version)
    if not bundle.is_dir():
        raise ReleaseError(f"bundle directory not found: {bundle}")
    files = {
        path.relative_to(bundle).as_posix(): sha256_file(path)
        for path in sorted(bundle.rglob("*"))
        if path.is_file() and path.name != "manifest.json"
    }
    kexts: list[str] = []
    if args.set_toml is not None:
        with args.set_toml.open("rb") as handle:
            kexts = sorted(set(kext_names(tomllib.load(handle))))

    manifest = {
        "schema_version": 1,
        "abi_version": args.abi_version,
        "engine_id": args.engine_id,
        "os": args.os,
        # Conditional so an x64 build (no --arch) keeps the exact previous
        # manifest layout byte for byte.
        **({"arch": args.arch} if args.arch else {}),
        "channel": args.channel,
        "source_revision": args.source_revision,
        "qemu_revision": args.qemu_revision,
        "rom_filename": args.rom_filename,
        "video_prop_name": args.video_prop_name,
        "ovmf_code_size": args.ovmf_size,
        "supported_macos_range": args.supported_macos_range,
        "va_driver_name": args.va_driver_name,
        "va_drivers_relpath": args.va_drivers_relpath,
        "files": files,
        "guest_kexts": kexts,
    }
    if args.capability:
        manifest["capabilities"] = sorted(set(args.capability))
    if args.min_launcher_version:
        manifest["min_launcher_version"] = args.min_launcher_version
    atomic_write_json(args.output, manifest)
    return 0


if __name__ == "__main__":
    run(main)
