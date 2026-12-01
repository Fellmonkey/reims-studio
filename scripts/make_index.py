#!/usr/bin/env python3
"""Build index.json from the engine archives published in a release."""

from __future__ import annotations

import argparse
import logging
from pathlib import Path
from typing import Any
from urllib.parse import quote

from release_tools import (
    ReleaseError,
    atomic_write_json,
    parse_engine_id,
    run,
    sha256_file,
)

LOGGER = logging.getLogger("make_index")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", required=True, type=Path)
    parser.add_argument("--base-url", required=True)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--abi-version", type=int, default=1)
    parser.add_argument("--supported-macos-range", default="26.4+")
    parser.add_argument(
        "--changelog",
        type=Path,
        help="Commit summaries published with this engine build",
    )
    parser.add_argument("--built-at", default="", help="UTC build timestamp")
    parser.add_argument("--source-revision", default="", help="pinned engine source revision")
    parser.add_argument("--qemu-revision", default="", help="pinned QEMU revision")
    return parser.parse_args()


def build_index(args: argparse.Namespace) -> dict[str, Any]:
    """Returns the ``index.json`` document for the archives in ``args.assets``.

    Archives whose names are not ``<prefix>-<channel>-<sha>`` are skipped with
    a warning instead of being mislabelled as a Linux ``master`` engine.
    """
    changelog = (
        args.changelog.read_text(encoding="utf-8").strip()
        if args.changelog and args.changelog.is_file()
        else None
    )
    engines: list[dict[str, Any]] = []
    for archive in sorted(args.assets.glob("*.tar.zst")):
        try:
            engine = parse_engine_id(archive.name.removesuffix(".tar.zst"))
        except ReleaseError as error:
            LOGGER.warning("skipping %s: %s", archive.name, error)
            continue
        engines.append(
            {
                "engine_id": str(engine),
                "os": engine.os_name,
                "channel": engine.channel,
                "abi_version": args.abi_version,
                "archive_sha256": sha256_file(archive),
                "archive_size": archive.stat().st_size,
                "url": f"{args.base_url.rstrip('/')}/{quote(archive.name)}",
                "supported_macos_range": args.supported_macos_range,
                **({"changelog": changelog} if changelog else {}),
                **({"built_at": args.built_at} if args.built_at else {}),
                **({"source_revision": args.source_revision} if args.source_revision else {}),
                **({"qemu_revision": args.qemu_revision} if args.qemu_revision else {}),
            }
        )
    return {"schema_version": 1, "engines": engines}


def main() -> int:
    args = parse_args()
    index = build_index(args)
    if not index["engines"]:
        raise ReleaseError(f"no engine archives found in {args.assets}")
    atomic_write_json(args.output, index)
    return 0


if __name__ == "__main__":
    run(main)
