#!/usr/bin/env python3
"""Generate or merge a launchd disabled.plist for the macOS guest.

The plist shape matches /var/db/com.apple.xpc.launchd/disabled.plist: an XML
plist dictionary mapping a launchd service label (string) to a boolean, where
true means the service is disabled. Entries are data only; this helper never
modifies the guest filesystem by itself. Generate a plist on the host, copy it
into the guest with the guest's normal file-transfer channel, back up the
existing file, and install it with root privileges.

Profiles are conservative candidate lists of optional background daemons and
agents. Core session services (WindowServer, loginwindow, Finder, Dock, launch
services, security and directory services) are listed in PROTECTED_LABELS and
are never emitted by any profile. Labels that do not exist on a given macOS
release are ignored by launchd; verify the effective set with
``launchctl print-disabled system`` before and after installing the plist.

Only the Python standard library is used so the helper runs on the host as
well as in the guest.
"""

from __future__ import annotations

import argparse
import contextlib
import os
import plistlib
import sys
import tempfile
from collections.abc import Sequence
from pathlib import Path
from typing import Any

# Core login, window, session, security and directory services. No profile may
# disable these; tests enforce the disjointness.
PROTECTED_LABELS: frozenset[str] = frozenset(
    {
        "com.apple.WindowServer",
        "com.apple.loginwindow",
        "com.apple.finder",
        "com.apple.dock",
        "com.apple.Dock",
        "com.apple.SystemUIServer",
        "com.apple.WindowManager",
        "com.apple.controlcenter",
        "com.apple.notificationcenterui",
        "com.apple.notifyd",
        "com.apple.configd",
        "com.apple.opendirectoryd",
        "com.apple.securityd",
        "com.apple.trustd",
        "com.apple.launchd",
        "com.apple.xpc.launchd",
        "com.apple.coreservicesd",
        "com.apple.distnoted",
        "com.apple.universalaccessd",
        "com.apple.accessibility",
    }
)

# Candidate optional background work, grouped by purpose so the conservative
# intent of each profile is visible. Adding a label here only marks it for
# disabling in the generated plist; it does not change a running guest.
_SOFTWARE_UPDATE = [
    # Periodic update checks and download/install preparation.
    "com.apple.softwareupdated",
]

_PHOTOS_AND_MEDIA = [
    # Background photo/video analysis and library maintenance.
    "com.apple.photoanalysisd",
    "com.apple.photolibraryd",
    "com.apple.mediaanalysisd",
]

_CLOUD_SYNC = [
    # Document/photo cloud sync daemons; local files and window serving are unaffected.
    "com.apple.bird",
    "com.apple.cloudd",
    "com.apple.cloudphotosd",
]

_SUGGESTIONS_AND_INDEXING = [
    # Metadata indexer, menu-bar search agent and suggestion daemons.
    # Disabling mds limits content search in the test guest.
    "com.apple.metadata.mds",
    "com.apple.Spotlight",
    "com.apple.suggestd",
    "com.apple.parsecd",
]

_ANALYTICS_AND_LOCATION = [
    # Telemetry, location and routine learning; unused by capture/AX tests.
    "com.apple.analyticsd",
    "com.apple.geod",
    "com.apple.routined",
]

_COMMUNICATIONS = [
    # Push, identity and messaging agents; notifications/accounts go offline.
    "com.apple.apsd",
    "com.apple.identityservicesd",
    "com.apple.imagent",
    "com.apple.assistantd",
]

_CONTINUITY = [
    # Proximity sharing and discovery agents.
    "com.apple.rapportd",
    "com.apple.sharingd",
]

# Each profile is the sorted, de-duplicated union of the groups named below.
_PROFILE_GROUPS: dict[str, tuple[tuple[str, ...], ...]] = {
    "minimal": (
        tuple(_SOFTWARE_UPDATE),
        tuple(_PHOTOS_AND_MEDIA),
        tuple(_CLOUD_SYNC),
    ),
    "webkit": (
        tuple(_SOFTWARE_UPDATE),
        tuple(_PHOTOS_AND_MEDIA),
        tuple(_CLOUD_SYNC),
        tuple(_SUGGESTIONS_AND_INDEXING),
    ),
    "swift": (
        tuple(_SOFTWARE_UPDATE),
        tuple(_PHOTOS_AND_MEDIA),
        tuple(_CLOUD_SYNC),
        tuple(_ANALYTICS_AND_LOCATION),
        tuple(_COMMUNICATIONS),
        ("com.apple.suggestd",),
        ("com.apple.parsecd",),
    ),
    "full": (
        tuple(_SOFTWARE_UPDATE),
        tuple(_PHOTOS_AND_MEDIA),
        tuple(_CLOUD_SYNC),
        tuple(_SUGGESTIONS_AND_INDEXING),
        tuple(_ANALYTICS_AND_LOCATION),
        tuple(_COMMUNICATIONS),
        tuple(_CONTINUITY),
    ),
}

PROFILES: dict[str, tuple[str, ...]] = {
    name: tuple(sorted({label for group in groups for label in group}))
    for name, groups in _PROFILE_GROUPS.items()
}

PROFILE_DESCRIPTIONS: dict[str, str] = {
    "minimal": (
        "Most conservative list: update checks, photo/media analysis and cloud document sync only. "
        "Core UI, login, networking and accessibility services stay untouched."
    ),
    "webkit": (
        "minimal plus metadata indexing and suggestion daemons for browser-rendering runs "
        "where background indexing would add idle churn."
    ),
    "swift": (
        "minimal plus analytics, location, suggestion, push and messaging agents for "
        "automation/probe runs; accessibility and window services stay enabled."
    ),
    "full": (
        "Widest safe candidate list: union of all groups above including proximity sharing agents. "
        "Still excludes every protected core service; research profile, not a vendor preset."
    ),
}

# Fail at import time if a data edit ever puts a protected label in a profile.
for _profile_name, _profile_labels in PROFILES.items():
    _overlap = PROTECTED_LABELS.intersection(_profile_labels)
    if _overlap:
        raise RuntimeError(
            f"profile {_profile_name!r} lists protected labels: {sorted(_overlap)}"
        )


class TrimError(Exception):
    """Expected user-facing error; main() prints it and returns nonzero."""


def profile_labels(profile: str) -> list[str]:
    """Return the sorted labels a profile disables.

    Raises KeyError for an unknown profile name and ValueError if the stored
    profile data intersects PROTECTED_LABELS.
    """
    if profile not in PROFILES:
        raise KeyError(profile)
    labels = sorted(set(PROFILES[profile]))
    overlap = PROTECTED_LABELS.intersection(labels)
    if overlap:
        raise ValueError(f"profile {profile!r} lists protected labels: {sorted(overlap)}")
    return labels


def build_plist(profile: str, existing: dict[str, Any] | None = None) -> dict[str, Any]:
    """Return the merged disabled.plist dictionary for ``profile``.

    ``existing`` entries not named by the profile are preserved verbatim
    (including their values and, for plists read from disk, their key set).
    Profile labels are set to True (disabled). Output keys are sorted so the
    rendered XML is deterministic.
    """
    labels = profile_labels(profile)
    merged: dict[str, Any] = {}
    if existing is not None:
        for key, value in existing.items():
            if not isinstance(key, str):
                raise TrimError("existing plist keys must be strings")
            merged[key] = value
    for label in labels:
        merged[label] = True
    return {key: merged[key] for key in sorted(merged)}


def load_existing_plist(path: Path) -> dict[str, Any]:
    """Load an existing disabled.plist; raise TrimError on read/format errors."""
    try:
        raw = path.read_bytes()
    except OSError as exc:
        raise TrimError(f"cannot read existing plist {path}: {exc}") from exc
    try:
        parsed = plistlib.loads(raw)
    except Exception as exc:  # plistlib raises several parse exception types
        raise TrimError(f"cannot parse existing plist {path}: {exc}") from exc
    if not isinstance(parsed, dict):
        raise TrimError(f"existing plist {path} root is not a dictionary")
    for key in parsed:
        if not isinstance(key, str):
            raise TrimError(f"existing plist {path} has a non-string key")
    return parsed


def render_plist(entries: dict[str, Any]) -> bytes:
    """Render a deterministic XML plist (sorted keys, no timestamps)."""
    return plistlib.dumps(entries, fmt=plistlib.FMT_XML, sort_keys=True)


def _write_stdout_bytes(data: bytes) -> None:
    """Write raw bytes to stdout when possible so line endings stay unchanged."""
    buffer = getattr(sys.stdout, "buffer", None)
    if buffer is not None:
        buffer.write(data)
        buffer.flush()
    else:
        sys.stdout.write(data.decode("utf-8"))


def write_plist(path: Path, data: bytes, force: bool) -> None:
    """Atomically write ``data`` to ``path``, refusing to overwrite unless forced."""
    if path.exists() and not force:
        raise TrimError(f"refusing to overwrite existing file {path} without --force")
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        raise TrimError(f"cannot create parent directory for {path}: {exc}") from exc
    temp_path: Path | None = None
    try:
        fd, temp_name = tempfile.mkstemp(
            prefix=path.name + ".", suffix=".tmp", dir=str(path.parent)
        )
        temp_path = Path(temp_name)
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(temp_path, 0o644)
        os.replace(temp_path, path)
        temp_path = None
    except OSError as exc:
        raise TrimError(f"cannot write {path}: {exc}") from exc
    finally:
        if temp_path is not None:
            with contextlib.suppress(OSError):
                temp_path.unlink()


AUDIT_TEXT = """# Gate 0 service-trim audit (run inside the macOS guest, admin shell)
# Record these numbers at idle before applying a profile and again after a reboot.
# 1. Idle memory/VM summary (run with no user activity, repeat 30 s apart):
vm_stat
ps -axo pid,rss,vsz,comm | sort -k2 -nr | head -n 25
sysctl vm.swapusage hw.memsize
# 2. GPU/VRAM reporting (device properties vary by virtual GPU):
ioreg -l -w 0 | grep -E 'IOAccelerator|VRAM|IOGPU|Paravirt'
# 3. Per-process footprint, __DATA_CONST dirty pages and cryptex-backed regions
#    (replace PID with the process under test, for example WindowServer):
PID=$(pgrep -x WindowServer | head -n 1)
ps -o pid,rss,vsz,comm -p "$PID"
vmmap -summary "$PID"
vmmap "$PID" | grep -E '__DATA_CONST|cryptex'
footprint "$PID" | head -n 40
#    cryptexd (when present) hosts cryptex-backed service regions:
CRYPTEX_PID=$(pgrep -x cryptexd | head -n 1)
if [ -n "$CRYPTEX_PID" ]; then
  vmmap -summary "$CRYPTEX_PID"
  vmmap "$CRYPTEX_PID" | grep -E '__DATA_CONST|cryptex'
fi
# 4. launchd disabled overrides and boot state:
launchctl print-disabled system
# 5. Install a generated plist as root only after backing up the original:
#    cp /var/db/com.apple.xpc.launchd/disabled.plist /var/db/com.apple.xpc.launchd/disabled.plist.bak
#    cp disabled.plist /var/db/com.apple.xpc.launchd/disabled.plist
#    reboot
# 6. After reboot repeat 1-4 and compare idle RAM, VRAM, cryptexd/__DATA_CONST
#    dirty pages and the launchctl override list. Keep the measurement raw.
"""


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="service_trim.py",
        description=(
            "Generate or merge a macOS launchd disabled.plist from a conservative "
            "named profile of optional background daemons."
        ),
        epilog=(
            "Profiles: "
            + ", ".join(sorted(PROFILES))
            + ". Use --dry-run to print XML without writing a file."
        ),
    )
    parser.add_argument(
        "command",
        nargs="?",
        choices=("generate", "audit", "profiles"),
        default="generate",
        help="generate a plist (default), print the guest audit recipe, or list profiles",
    )
    parser.add_argument("--profile", help="profile name: " + ", ".join(sorted(PROFILES)))
    parser.add_argument("--existing", type=Path, help="existing disabled.plist to merge")
    parser.add_argument("--out", type=Path, help="destination plist path (refuses overwrite)")
    parser.add_argument("--dry-run", action="store_true", help="print XML instead of writing")
    parser.add_argument("--force", action="store_true", help="allow overwriting --out")
    parser.add_argument("--list-profiles", action="store_true", help="list profiles and exit")
    parser.add_argument("--audit", action="store_true", help="print the guest audit recipe and exit")
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.list_profiles or args.command == "profiles":
        for name in sorted(PROFILES):
            print(f"{name}: {PROFILE_DESCRIPTIONS[name]}")
            for label in PROFILES[name]:
                print(f"  {label}")
        return 0
    if args.audit or args.command == "audit":
        sys.stdout.write(AUDIT_TEXT)
        return 0

    if not args.profile:
        print("service_trim.py: error: --profile is required", file=sys.stderr)
        return 2
    if args.profile not in PROFILES:
        print(
            f"service_trim.py: error: unknown profile {args.profile!r}; "
            f"choose from {', '.join(sorted(PROFILES))}",
            file=sys.stderr,
        )
        return 2
    if args.out is None and not args.dry_run:
        print("service_trim.py: error: specify --out PATH or --dry-run", file=sys.stderr)
        return 2
    if args.out is not None and args.dry_run:
        print(
            "service_trim.py: error: use either --out PATH or --dry-run, not both",
            file=sys.stderr,
        )
        return 2

    try:
        existing: dict[str, Any] | None = None
        if args.existing is not None:
            existing = load_existing_plist(args.existing)
        entries = build_plist(args.profile, existing)
        data = render_plist(entries)
        if args.dry_run:
            _write_stdout_bytes(data)
            return 0
        assert args.out is not None
        write_plist(args.out, data, args.force)
        return 0
    except TrimError as exc:
        print(f"service_trim.py: error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
