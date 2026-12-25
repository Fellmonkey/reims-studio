#!/usr/bin/env bash
# Build the Linux AppImage for one release leg's dist directory.
#
# Usage: scripts/build_appimage.sh <dist-dir> <suffix> <output.AppImage>
#
# <dist-dir> is the release leg's dist/ directory: it must hold
# reims-studio-<suffix>, reims-clip-tool and the Vulkan layer pair. The
# desktop entry, icons, LICENSE and NOTICE come from the repository. APPIMAGETOOL
# overrides the appimagetool executable (default: appimagetool on PATH).
# The AppImage architecture follows <suffix>: linux-x64 -> x86_64,
# linux-arm64-beta -> aarch64.
#
# The AppDir keeps the portable layout inside usr/bin (so the clipboard
# resolver still finds reims-clip-tool beside the launcher), bundles
# libxkbcommon-x11 and its dependency closure under usr/lib/reims-studio/lib,
# and uses an AppRun that sets LD_LIBRARY_PATH and a writable default
# REIMS_PORTABLE_DIR because the mounted AppDir is read-only and temporary.
set -euo pipefail

if [ "$#" -ne 3 ]; then
    echo "usage: $0 <dist-dir> <suffix> <output.AppImage>" >&2
    exit 2
fi

dist_dir="$1"
suffix="$2"
output="$3"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
binary_name="reims-studio-${suffix}"
appimagetool="${APPIMAGETOOL:-appimagetool}"

case "$suffix" in
    *arm64*|*aarch64*) appimage_arch="aarch64" ;;
    *x64*|*x86_64*) appimage_arch="x86_64" ;;
    *)
        echo "build_appimage: unsupported Linux suffix: $suffix" >&2
        exit 1
        ;;
esac

for required in \
    "$dist_dir/$binary_name" \
    "$dist_dir/reims-clip-tool" \
    "$dist_dir/VkLayer_reims_gpu_select.so" \
    "$dist_dir/VkLayer_reims_gpu_select.json" \
    "$repo_root/crates/app/assets/reims-studio.desktop" \
    "$repo_root/crates/app/assets/reims-studio.png" \
    "$repo_root/crates/app/assets/reims-studio.svg" \
    "$repo_root/LICENSE" \
    "$repo_root/NOTICE"; do
    if [ ! -f "$required" ]; then
        echo "build_appimage: missing required file: $required" >&2
        exit 1
    fi
done

if ! command -v "$appimagetool" >/dev/null 2>&1 && [ ! -x "$appimagetool" ]; then
    echo "build_appimage: appimagetool not found: $appimagetool" >&2
    exit 1
fi

# Locate libxkbcommon-x11.so.0 and copy it plus its non-glibc closure. The
# launcher dlopens the X11/Wayland desktop stack from the host; xkbcommon-x11
# is the one library minimal desktops and NixOS often do not provide on the
# default search path, so the AppImage carries its own copy.
bundle_xkbcommon() {
    local libdir="$1"
    local source_lib=""
    if command -v ldconfig >/dev/null 2>&1; then
        source_lib="$(ldconfig -p 2>/dev/null | awk '/libxkbcommon-x11\.so\.0/ {print $NF; exit}')"
    fi
    if [ -z "$source_lib" ]; then
        local candidate
        for candidate in \
            /usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0 \
            /lib/x86_64-linux-gnu/libxkbcommon-x11.so.0 \
            /usr/lib/aarch64-linux-gnu/libxkbcommon-x11.so.0 \
            /lib/aarch64-linux-gnu/libxkbcommon-x11.so.0 \
            /usr/lib64/libxkbcommon-x11.so.0 \
            /usr/lib/libxkbcommon-x11.so.0; do
            if [ -e "$candidate" ]; then
                source_lib="$candidate"
                break
            fi
        done
    fi
    if [ -z "$source_lib" ] || [ ! -e "$source_lib" ]; then
        echo "build_appimage: libxkbcommon-x11.so.0 not found (install libxkbcommon-x11-0)" >&2
        exit 1
    fi

    local lib path name
    while IFS= read -r lib; do
        [ -n "$lib" ] || continue
        path="$(readlink -f "$lib")"
        [ -f "$path" ] || continue
        name="$(basename "$path")"
        case "$name" in
            libc.so.6|libm.so.6|libdl.so.2|libpthread.so.0|librt.so.1|libresolv.so.2|libgcc_s.so.1|ld-linux*.so.*)
                continue
                ;;
        esac
        # Copy under the SONAME the loader asks for (the wrapped source path
        # is the soname symlink; its target may carry the full version).
        name="$(basename "$lib")"
        cp -L "$lib" "$libdir/$name"
    done < <(
        printf '%s\n' "$source_lib"
        ldd "$source_lib" 2>/dev/null | awk '/=> \/.* \(0x/ {print $3}'
    )
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
appdir="$work/ReimsStudio.AppDir"
mkdir -p \
    "$appdir/usr/bin" \
    "$appdir/usr/lib/reims-studio/lib" \
    "$appdir/usr/share/applications" \
    "$appdir/usr/share/icons/hicolor/256x256/apps" \
    "$appdir/usr/share/icons/hicolor/scalable/apps" \
    "$appdir/usr/share/licenses/reims-studio"

install -Dm755 "$dist_dir/$binary_name" "$appdir/usr/bin/reims-studio"
install -Dm755 "$dist_dir/reims-clip-tool" "$appdir/usr/bin/reims-clip-tool"
install -Dm644 "$dist_dir/VkLayer_reims_gpu_select.so" \
    "$appdir/usr/lib/reims-studio/VkLayer_reims_gpu_select.so"
install -Dm644 "$dist_dir/VkLayer_reims_gpu_select.json" \
    "$appdir/usr/lib/reims-studio/VkLayer_reims_gpu_select.json"
bundle_xkbcommon "$appdir/usr/lib/reims-studio/lib"

install -Dm644 "$repo_root/crates/app/assets/reims-studio.desktop" \
    "$appdir/reims-studio.desktop"
install -Dm644 "$repo_root/crates/app/assets/reims-studio.desktop" \
    "$appdir/usr/share/applications/reims-studio.desktop"
install -Dm644 "$repo_root/crates/app/assets/reims-studio.png" \
    "$appdir/reims-studio.png"
install -Dm644 "$repo_root/crates/app/assets/reims-studio.png" \
    "$appdir/usr/share/icons/hicolor/256x256/apps/reims-studio.png"
install -Dm644 "$repo_root/crates/app/assets/reims-studio.svg" \
    "$appdir/reims-studio.svg"
install -Dm644 "$repo_root/crates/app/assets/reims-studio.svg" \
    "$appdir/usr/share/icons/hicolor/scalable/apps/reims-studio.svg"
install -Dm644 "$repo_root/LICENSE" \
    "$appdir/usr/share/licenses/reims-studio/LICENSE"
install -Dm644 "$repo_root/NOTICE" \
    "$appdir/usr/share/licenses/reims-studio/NOTICE"

cat > "$appdir/AppRun" <<'APPRUN'
#!/bin/sh
# AppImage entry point: locate the mount, point the loader at the bundled
# xkbcommon libraries, keep portable data in the user's data directory when
# REIMS_PORTABLE_DIR is not already set, then exec the launcher with all args.
set -e
HERE="$(dirname "$(readlink -f "$0")")"
export LD_LIBRARY_PATH="$HERE/usr/lib/reims-studio/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export REIMS_PORTABLE_DIR="${REIMS_PORTABLE_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/reims-studio}"
exec "$HERE/usr/bin/reims-studio" "$@"
APPRUN
chmod 755 "$appdir/AppRun"

output_dir="$(dirname "$output")"
mkdir -p "$output_dir"
output="$(cd "$output_dir" && pwd)/$(basename "$output")"
rm -f "$output"

tool_args=(--no-appstream)
if [ -n "${APPIMAGE_RUNTIME:-}" ]; then
    if [ ! -f "$APPIMAGE_RUNTIME" ]; then
        echo "build_appimage: runtime file not found: $APPIMAGE_RUNTIME" >&2
        exit 1
    fi
    tool_args+=(--runtime-file "$APPIMAGE_RUNTIME")
fi

# appimagetool is itself an AppImage; extraction-and-run avoids requiring FUSE
# (containers, minimal CI runners). ARCH selects the embedded runtime.
APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$appimage_arch" "$appimagetool" "${tool_args[@]}" "$appdir" "$output"
chmod 755 "$output"
echo "build_appimage: wrote $output ($appimage_arch)"
