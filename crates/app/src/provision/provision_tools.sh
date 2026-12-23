#!/bin/sh
# Tools-only Recovery payload: installs the Reims guest-tools LaunchDaemon
# (the root daemon that keeps the console user's agent verified and loaded).
# It creates no account and needs no password: it is typed as root in the
# Recovery terminal after the main provision script. The daemon itself starts
# on the next boot (RunAtLoad) and waits for the launcher's bridge.
set -eu

TARGET_ARG="${1:-}"
log() { echo "reims-tools: $*"; }
SRC="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"

# Locate the writable macOS Data volume without touching the Sealed System
# Volume (the same shapes the main provision script resolves).
resolve_target() {
    cand="$1"
    if [ -n "$cand" ]; then
        if [ -d "$cand/System/Volumes/Data" ]; then
            echo "$cand/System/Volumes/Data"
            return 0
        fi
        if [ -d "$cand" ]; then
            echo "$cand"
            return 0
        fi
    fi
    for v in /Volumes/*; do
        [ -d "$v" ] || continue
        case "$v" in
            */Installer|*/REIMSHELP|*/REIMSPROV|*/REIMSTOOLS|*/RECOVERY|*/OPENCORE|*/"macOS Base System"|*/"Image Volume")
                continue ;;
        esac
        if [ -d "$v/System/Volumes/Data/private/var/db/dslocal/nodes/Default" ]; then
            echo "$v/System/Volumes/Data"
            return 0
        fi
        if [ -d "$v/private/var/db/dslocal/nodes/Default" ]; then
            echo "$v"
            return 0
        fi
    done
    if command -v diskutil >/dev/null 2>&1; then
        for dev in $(diskutil apfs list 2>/dev/null | awk '/APFS Volume Disk \(Role\):/ && /Data/ {print $6}'); do
            diskutil mount "$dev" >/dev/null 2>&1 || true
            mp=$(diskutil info "$dev" 2>/dev/null | awk -F':[[:space:]]*' '/Mount Point:/ {print $2; exit}')
            if [ -n "$mp" ]; then
                echo "$mp"
                return 0
            fi
        done
    fi
    return 1
}

D=$(resolve_target "$TARGET_ARG" || true)
if [ -z "$D" ]; then
    log "REIMS_TOOLS_TARGET_FAILED: could not locate the target Data volume" >&2
    exit 1
fi
log "target data root: $D"

TOOLS_DIR="$D/Library/Application Support/Reims/guest-tools"
PLIST_DST="$D/Library/LaunchDaemons/studio.reims.guest-tools.plist"
mkdir -p "$TOOLS_DIR" "$D/Library/LaunchDaemons"

install -m 0755 -o root -g wheel "$SRC/gt-tools-guest-agent" "$TOOLS_DIR/guest-agent"
install -m 0600 -o root -g wheel "$SRC/gt-tools-guest-tools.conf" "$TOOLS_DIR/guest-tools.conf"
install -m 0644 -o root -g wheel "$SRC/gt-tools-studio.reims.guest-tools.plist" "$PLIST_DST"

# Nothing is started from Recovery: launchd loads the daemon on the next boot.
log "installed the Reims guest-tools daemon"
