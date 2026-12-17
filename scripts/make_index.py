#!/usr/bin/env python3
"""Build index.json from the engine archives published in a release.

``abi_version`` and ``supported_macos_range`` default to ``engine-meta.toml``
(D-9), so the index, the manifest and the launcher contract cannot drift apart.

The changelog is embedded into every new engine entry by default
(``--changelog-mode embed``), which is what the launcher reads; each build's
standalone ``CHANGELOG-<build-id>.md`` asset is published next to the index
by the workflow. ``reference`` mode instead copies the changelog once as a
``CHANGELOG.md`` asset next to the output and leaves the entries without a
copy — kept for manual runs only, the launcher does not read that asset.

``--previous-index`` merges an earlier index into the new one. A release is a
growing catalog: every build adds its engines instead of removing older ones.

``--arch aarch64`` builds the separate ARM index (``engines-arm-<channel>``):
every archive must be an ARM one and every entry carries ``"arch": "aarch64"``
(plus a matching ``--previous-index``). The shared index stays x64-only because
old launchers reject the whole document over the unknown ``arch`` field.
"""

from __future__ import annotations

import argparse
import json
import logging
import re
import shutil
from pathlib import Path
from typing import Any
from urllib.parse import quote

from release_tools import (
    EXIT_USAGE,
    ReleaseError,
    atomic_write_json,
    load_engine_meta,
    parse_engine_id,
    run,
    sha256_file,
    validate_min_launcher_version,
)

LOGGER = logging.getLogger("make_index")

#: Engine prefixes that identify an ARM build (``linux_aarch64``,
#: ``win_arm64``, ...). They must never enter the shared index: an x64
#: launcher that does not know the prefix rejects the whole index, hiding
#: every x64 engine too.
_ARM_PREFIX_RE = re.compile(r"(?:^|_)(?:aarch64|arm64)(?:$|_)")

#: ARM engine archive prefix -> launcher ``HostOs`` value, used only by
#: ``--arch aarch64``. Kept local to the ARM mode: the shared index never
#: accepts these prefixes (see :data:`release_tools.OS_PREFIXES` for x64).
_ARM_OS_PREFIXES: dict[str, str] = {
    "linux_aarch64": "linux",
    "win_aarch64": "windows",
}


def arm_engine_prefix(archive_name: str) -> str | None:
    """Returns the archive's prefix when it identifies an ARM engine build."""
    prefix = archive_name.split("-", 1)[0]
    return prefix if _ARM_PREFIX_RE.search(prefix) else None


def parse_arm_engine(archive_name: str) -> tuple[str, str, str]:
    """Returns ``(engine_id, os_name, channel)`` for an ARM engine archive.

    Only ``linux_aarch64`` and ``win_aarch64`` are accepted. The channel and
    build id still go through :func:`parse_engine_id` (with a placeholder x64
    prefix that is reattached afterwards), so ARM ids cannot drift from the
    shared id rules.

    Raises:
        ReleaseError: when the archive is not an ARM one or its id is
            malformed.
    """
    prefix, _, rest = archive_name.removesuffix(".tar.zst").partition("-")
    os_name = _ARM_OS_PREFIXES.get(prefix)
    if os_name is None:
        arm_prefix = arm_engine_prefix(archive_name)
        if arm_prefix is not None:
            raise ReleaseError(
                f"{archive_name}: unsupported ARM engine prefix '{arm_prefix}'; "
                f"--arch aarch64 expects {', '.join(sorted(_ARM_OS_PREFIXES))}"
            )
        raise ReleaseError(
            f"{archive_name}: not an ARM engine archive; --arch aarch64 expects "
            f"{', '.join(sorted(_ARM_OS_PREFIXES))} (a mixed asset directory "
            "means the wrong thing is being published)"
        )
    try:
        parsed = parse_engine_id(f"linux64-{rest}")
    except ReleaseError as error:
        raise ReleaseError(f"{archive_name}: {error}") from error
    return f"{prefix}-{parsed.channel}-{parsed.build}", os_name, parsed.channel


def parse_args() -> argparse.Namespace:
    meta = load_engine_meta()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", required=True, type=Path)
    parser.add_argument("--base-url", required=True)
    parser.add_argument(
        "--arch",
        choices=("x86_64", "aarch64"),
        help="engine architecture; omitted (or x86_64) keeps the shared x64 "
        "index, aarch64 builds the separate ARM index (ARM archive prefixes only)",
    )
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument(
        "--abi-version",
        type=int,
        default=meta["abi_version"],
        help=f"ABI version (default from engine-meta.toml: {meta['abi_version']})",
    )
    parser.add_argument(
        "--supported-macos-range",
        default=meta["supported_macos_range"],
        help="macOS range (default from engine-meta.toml)",
    )
    parser.add_argument(
        "--min-launcher-version",
        default=meta.get("min_launcher_version"),
        help="lowest launcher version that can use the new entries "
        "(default from engine-meta.toml when set; merged previous entries "
        "keep whatever they already carry)",
    )
    parser.add_argument(
        "--engine-meta",
        type=Path,
        help="alternative engine-meta.toml",
    )
    parser.add_argument(
        "--changelog",
        type=Path,
        help="per-build changelog file to embed into the new engine entries (embed mode)",
    )
    parser.add_argument(
        "--previous-index",
        type=Path,
        help="earlier index.json to merge, so new builds are added instead of replacing the catalog",
    )
    parser.add_argument(
        "--changelog-mode",
        choices=("reference", "embed"),
        default="embed",
        help="'embed' copies the changelog into every new engine entry (default, "
        "what the launcher reads); 'reference' publishes it once as a CHANGELOG.md "
        "asset next to the output instead (manual runs only)",
    )
    parser.add_argument("--built-at", default="", help="UTC build timestamp")
    parser.add_argument("--source-revision", default="", help="pinned engine source revision")
    parser.add_argument("--qemu-revision", default="", help="pinned QEMU revision")
    return parser.parse_args()


def resolve_meta(args: argparse.Namespace) -> None:
    """Fills the ABI fields from ``--engine-meta`` when one was given (D-9)."""
    if args.engine_meta is None:
        return
    meta = load_engine_meta(args.engine_meta)
    args.abi_version = meta["abi_version"]
    args.supported_macos_range = meta["supported_macos_range"]
    args.min_launcher_version = meta.get("min_launcher_version")


def validate(args: argparse.Namespace) -> None:
    """Rejects arguments that would produce an index the launcher refuses."""
    if not args.base_url.startswith("https://"):
        raise ReleaseError(f"--base-url must use HTTPS, got {args.base_url!r}", EXIT_USAGE)
    if args.abi_version < 1:
        raise ReleaseError("--abi-version must be at least 1", EXIT_USAGE)
    if not args.supported_macos_range.strip():
        raise ReleaseError("--supported-macos-range must not be empty", EXIT_USAGE)
    if getattr(args, "min_launcher_version", None) is not None:
        try:
            args.min_launcher_version = validate_min_launcher_version(args.min_launcher_version)
        except ReleaseError as error:
            raise ReleaseError(str(error), EXIT_USAGE) from error
    if not args.assets.is_dir():
        raise ReleaseError(f"asset directory not found: {args.assets}")
    if args.previous_index is not None and not args.previous_index.is_file():
        # A channel's first publish has no previous index to merge; the
        # workflow tolerates the missing download, so treat it as "nothing
        # to merge" instead of failing the publish. A present but malformed
        # index still fails in merge_previous.
        LOGGER.warning(
            "previous index %s not found; starting a fresh catalog", args.previous_index
        )
        args.previous_index = None


def publish_changelog(args: argparse.Namespace) -> str | None:
    """Returns the changelog text, copying the asset next to the output once.

    In ``embed`` mode (default) the text is returned for per-entry embedding,
    which is what the launcher reads. In ``reference`` mode the text is
    written to ``CHANGELOG.md`` in the output directory and omitted from the
    engine entries; the launcher does not read that asset, so the workflow
    never uses this mode. Returns ``None`` when no changelog was requested.
    """
    if args.changelog is None:
        return None
    if not args.changelog.is_file():
        raise ReleaseError(f"--changelog not found: {args.changelog}")
    text = args.changelog.read_text(encoding="utf-8").strip()
    if not text:
        raise ReleaseError(f"--changelog is empty: {args.changelog}")
    if args.changelog_mode == "embed":
        return text
    asset = args.output.parent / "CHANGELOG.md"
    try:
        same_file = asset.exists() and asset.samefile(args.changelog)
    except OSError:
        same_file = False
    if not same_file:
        asset.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(args.changelog, asset)
        LOGGER.info("changelog published once as %s", asset)
    return None


def build_index(args: argparse.Namespace, changelog: str | None) -> dict[str, Any]:
    """Returns the ``index.json`` document for the archives in ``args.assets``.

    Default mode (no ``--arch``, or ``x86_64``) is the shared x64 index:
    archives whose names are not ``<prefix>-<channel>-<sha>`` are skipped with
    a warning instead of being mislabelled as a Linux ``master`` engine, and an
    ARM archive is a hard error, because old launchers reject the whole index
    on an unknown prefix.

    ``--arch aarch64`` builds the separate ARM index: every archive must be an
    ARM one (a mixed directory means the wrong thing is being published) and
    every entry carries ``"arch": "aarch64"``.
    """
    arch = getattr(args, "arch", None)
    arm_mode = arch == "aarch64"
    engines: list[dict[str, Any]] = []
    seen: set[str] = set()
    min_launcher_version = getattr(args, "min_launcher_version", None)
    for archive in sorted(args.assets.glob("*.tar.zst")):
        if arm_mode:
            engine_id, os_name, channel = parse_arm_engine(archive.name)
        else:
            arm_prefix = arm_engine_prefix(archive.name)
            if arm_prefix is not None:
                raise ReleaseError(
                    f"{archive.name}: '{arm_prefix}' is an ARM engine prefix; ARM engine "
                    "archives must go to a separate ARM index, never the shared one "
                    "(old launchers reject the whole index when they meet an unknown prefix)"
                )
            try:
                engine = parse_engine_id(archive.name.removesuffix(".tar.zst"))
            except ReleaseError as error:
                LOGGER.warning("skipping %s: %s", archive.name, error)
                continue
            engine_id = str(engine)
            os_name = engine.os_name
            channel = engine.channel
        if engine_id in seen:
            raise ReleaseError(f"duplicate engine id in {args.assets}: {engine_id}")
        seen.add(engine_id)
        engines.append(
            {
                "engine_id": engine_id,
                "os": os_name,
                # ARM entries only: the shared index keeps the exact
                # pre-ARM shape, which old launchers can still parse.
                **({"arch": arch} if arm_mode else {}),
                "channel": channel,
                "abi_version": args.abi_version,
                "archive_sha256": sha256_file(archive),
                "archive_size": archive.stat().st_size,
                "url": f"{args.base_url.rstrip('/')}/{quote(archive.name)}",
                "supported_macos_range": args.supported_macos_range,
                **(
                    {"min_launcher_version": min_launcher_version}
                    if min_launcher_version
                    else {}
                ),
                **({"changelog": changelog} if changelog else {}),
                **({"built_at": args.built_at} if args.built_at else {}),
                **({"source_revision": args.source_revision} if args.source_revision else {}),
                **({"qemu_revision": args.qemu_revision} if args.qemu_revision else {}),
            }
        )
    return {"schema_version": 1, "engines": engines}


def merge_previous(
    index: dict[str, Any], previous: Path | None, arch: str | None = None
) -> dict[str, Any]:
    """Adds entries from an earlier index and sorts newest build first.

    A build with the same engine id replaces the older entry. A malformed
    previous index fails the publish step instead of silently dropping builds.
    With ``arch="aarch64"`` every previous entry must be an ARM one: merging a
    shared/x64 index into the ARM index means the wrong release channel is
    being published.
    """
    if previous is None:
        return index
    try:
        old = json.loads(previous.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise ReleaseError(f"cannot read previous index {previous}: {error}") from error
    if old.get("schema_version") != 1 or not isinstance(old.get("engines"), list):
        raise ReleaseError(f"unsupported previous index: {previous}")
    fresh = {entry["engine_id"] for entry in index["engines"]}
    known = set(fresh)
    for entry in old["engines"]:
        if not isinstance(entry, dict) or not isinstance(entry.get("engine_id"), str):
            raise ReleaseError(f"invalid engine entry in {previous}")
        if arch == "aarch64" and entry.get("arch") != "aarch64":
            raise ReleaseError(
                f"{previous}: {entry['engine_id']} is not an aarch64 engine; "
                "--arch aarch64 merges only the ARM index (a shared/x64 index "
                "means the wrong release channel is being published)"
            )
        engine_id = entry["engine_id"]
        if engine_id in fresh:
            # A build with the same engine id replaces the older entry:
            # the new build already in the index wins, the stale copy
            # from the previous index is discarded.
            continue
        if engine_id in known:
            raise ReleaseError(f"duplicate engine id in previous index: {engine_id}")
        known.add(engine_id)
        index["engines"].append(entry)
    # Compact UTC build ids sort chronologically, so this is newest first.
    index["engines"].sort(key=lambda entry: entry["engine_id"], reverse=True)
    return index


def main() -> int:
    args = parse_args()
    resolve_meta(args)
    validate(args)
    changelog = publish_changelog(args)
    index = merge_previous(
        build_index(args, changelog), args.previous_index, getattr(args, "arch", None)
    )
    if not index["engines"]:
        raise ReleaseError(f"no engine archives found in {args.assets}")
    atomic_write_json(args.output, index)
    return 0


if __name__ == "__main__":
    run(main)
