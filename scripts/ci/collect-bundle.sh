#!/usr/bin/env bash
# Builds the portable bundle from a compiled engine tree and checks QMP-capable
# QEMU devices. Works in both GitHub bash and MSYS2 bash.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

# Verbose tracing is opt-in: CI logs can contain environment-derived paths.
if [[ "${REIMS_DEBUG:-}" == "1" ]]; then
  set -x
fi

cd "$(repo_root)"

require_env GITHUB_OUTPUT

cd upstream/reims-vgpu
root="$(pwd)"
suffix="${BINARY_SUFFIX:-}"
# Guest architecture this bundle targets: x86_64 is the shipping default,
# arm64 is the ARM beta (an arm64e macOS guest on an ARM host).
guest_arch="${ENGINE_GUEST_ARCH:-x86_64}"
case "$guest_arch" in
  x86_64) qemu_name="qemu-system-x86_64${suffix}" ;;
  arm64) qemu_name="qemu-system-aarch64${suffix}" ;;
  *) die "ENGINE_GUEST_ARCH must be x86_64 or arm64, got '${guest_arch}'" ;;
esac
img_name="qemu-img${suffix}"
helper_name="reims-vgpu-compile${suffix}"

for built in "build/qemu/$qemu_name" "build/qemu/$img_name" \
  "target/dist-vulkan/bin/$helper_name"; do
  [[ -f "$built" ]] || die "the build did not produce $built"
done

mkdir -p "$root/bundle/bin" "$root/bundle/firmware/guest" "$root/bundle/vaapi"
cp "build/qemu/$qemu_name" "$root/bundle/bin/"
cp "build/qemu/$img_name" "$root/bundle/bin/"
cp "target/dist-vulkan/bin/$helper_name" "$root/bundle/bin/"
cp firmware/prebuilt/*.rom "$root/bundle/firmware/"
if [[ "$guest_arch" == "x86_64" ]]; then
  cp -r guest/prebuilt/. "$root/bundle/firmware/guest/"
else
  # The arm64e guest payload: arm64 VMs restore an arm64e macOS image.
  cp -r guest/prebuilt-arm64e/. "$root/bundle/firmware/guest/"
fi

# OVMF is optional in the bundle: newer upstream revisions generate it on
# first VM creation via reims-util (edk2-ovmf). When a prebuilt copy exists,
# ship it and record its size for the manifest; otherwise the manifest uses
# the standard 4 MiB edk2-ovmf size and the launcher's OVMF-pair check is
# skipped (bundle_ovmf_code returns None).
# x86_64 only: arm64 VMs boot through the reims-ctl/Ambrosia restore path.
if [[ "$guest_arch" == "x86_64" ]]; then
  for candidate in firmware/prebuilt/OVMF_CODE.fd firmware/OVMF_CODE.fd \
    firmware/prebuilt/OVMF_CODE.secboot.fd; do
    if [[ -f "$candidate" ]]; then
      cp "$candidate" "$root/bundle/firmware/OVMF_CODE.fd"
      if [[ -f "$root/bundle/firmware/OVMF_VARS.fd" ]]; then
        : # pair already present
      elif [[ -f firmware/prebuilt/OVMF_VARS.fd ]]; then
        cp firmware/prebuilt/OVMF_VARS.fd "$root/bundle/firmware/OVMF_VARS.fd"
      fi
      break
    fi
  done
fi

# QEMU looks up kvmvapic.bin / efi-virtio.rom in its data directory. A plain
# ninja build leaves those in build/qemu/pc-bios; reims-ctl is started with
# `-L <engine>/share/qemu` by the launcher, so ship them in the bundle.
mkdir -p "$root/bundle/share/qemu"
if [ -d build/qemu/pc-bios ]; then
  cp -a build/qemu/pc-bios/. "$root/bundle/share/qemu/"
fi
# The ROM binaries themselves are in the QEMU source tree; the build dir only
# has generated descriptors and Makefiles.
shopt -s nullglob
for rom in vendor/qemu/pc-bios/*.bin vendor/qemu/pc-bios/*.rom; do
  cp "$rom" "$root/bundle/share/qemu/"
done
# VNC loads its keyboard map at startup through QEMU's keymap lookup
# (`ui/keymaps.c` asks for `keymaps/en-us` from the data directory), and the
# build tree does not always carry the generated keymaps. Ship the source
# tree's set beside the ROMs so `-vnc` starts without an extra `-L` or `-k`.
if [ -d vendor/qemu/pc-bios/keymaps ]; then
  mkdir -p "$root/bundle/share/qemu/keymaps"
  for keymap in vendor/qemu/pc-bios/keymaps/*; do
    if [ -f "$keymap" ] && [ "${keymap##*/}" != meson.build ]; then
      cp "$keymap" "$root/bundle/share/qemu/keymaps/"
    fi
  done
fi
shopt -u nullglob
if [ ! -f "$root/bundle/share/qemu/keymaps/en-us" ]; then
  echo "warning: keymaps/en-us is missing from QEMU's pc-bios" >&2
fi
# kvmvapic is an x86 device; the warning is meaningless for the arm64 guest.
if [[ "$guest_arch" == "x86_64" ]]; then
  test -f "$root/bundle/share/qemu/kvmvapic.bin" || \
    echo "warning: kvmvapic.bin is missing from QEMU's pc-bios" >&2
fi

# Read by the Windows DLL loop below; an arm64 bundle carries no reims-util,
# so an empty name skips it instead of tripping `set -u`.
util_name=""

# CI only compiles tools. The launcher performs install-time work with them,
# just like upstream install-ctl.sh does on a user's machine. Take the pin from
# the very reims-ctl source this bundle was built from, not a copy that can
# drift: crates/reims-ctl/src/reims_util.rs declares REV.
# x86_64 only: reims-util emits x86-64 macOS artifacts; arm64 VMs are driven
# by reims-ctl/Ambrosia instead.
if [[ "$guest_arch" == "x86_64" ]]; then
  # `|| true` keeps `set -e` from aborting on a failed grep before the
  # explicit missing-pin message below.
  util_ref="$(grep 'pub const REV:' crates/reims-ctl/src/reims_util.rs \
    | grep -oE '[0-9a-f]{40}' | head -n 1 || true)"
  test -n "$util_ref" || { echo "no reims-util pin in reims-ctl source" >&2; exit 1; }
  echo "reims-util pin: $util_ref"
  util_name="reims-util"
  [[ "${RUNNER_OS:-}" == "Windows" ]] && util_name="reims-util.exe"
  # Clone outside every workspace tree (engine checkout and this repository):
  # otherwise cargo refuses to build the standalone crate.
  util_dir="${RUNNER_TEMP:-/tmp}/reims-util-build"
  if [[ "${REIMS_KEEP_UTIL_SRC:-}" != "1" ]]; then
    trap 'rm -rf "$util_dir"' EXIT
  fi
  rm -rf "$util_dir"
  if [[ "${RUNNER_OS:-}" == "Windows" ]] && command -v cygpath >/dev/null 2>&1; then
    # MSYS2 bash does not inherit the Windows rustup bin directory by default.
    export PATH="$(cygpath -u "$USERPROFILE")/.cargo/bin:$PATH"
  fi
  # A bundle without reims-util would install but fail on first launch, so a
  # missing toolchain is an error rather than a warning (SH-01).
  command -v git >/dev/null 2>&1 || die "git is required to build reims-util"
  command -v cargo >/dev/null 2>&1 || die "cargo is required to build reims-util"
  # Full clone, not --depth 1: the pin is usually older than the tip, and a
  # shallow clone cannot check it out when GitHub refuses the on-demand fetch
  # ("unable to read tree"). The repository is small; correctness over seconds.
  git clone "$REIMS_UTIL_REPO" "$util_dir"
  git -C "$util_dir" checkout "$util_ref"
  (cd "$util_dir" && cargo build --release --locked)
  cp "$util_dir/target/release/$util_name" "$root/bundle/bin/"
  mkdir -p "$root/bundle/licenses"
  if [[ -f "$util_dir/LICENSE" ]]; then
    cp "$util_dir/LICENSE" "$root/bundle/licenses/reims-util.LICENSE"
  fi
fi

# Third-party licence texts, mirroring upstream reims-vgpu's release layout
# (see its .github/release.sh `package`). Every copy is guarded: Studio CI
# pins vary -- some lack .github/third-party/ or parts of LICENSES/ -- and a
# missing text must never fail an engine build, so absent files are skipped.
copy_licence_if_present() {
  local src="$1" dest_dir="$2"
  if [[ -f "$src" ]]; then
    mkdir -p "$dest_dir"
    cp "$src" "$dest_dir/"
  fi
}
copy_licence_dir_if_present() {
  local src="$1" dest_dir="$2"
  if [[ -d "$src" ]]; then
    mkdir -p "$dest_dir"
    cp -r "$src/." "$dest_dir/"
  fi
}
mkdir -p "$root/bundle/licenses/third-party/qemu" \
  "$root/bundle/licenses/third-party/reims-vgpu"
copy_licence_if_present vendor/qemu/COPYING "$root/bundle/licenses/third-party/qemu"
copy_licence_if_present vendor/qemu/LICENSE "$root/bundle/licenses/third-party/qemu"
copy_licence_if_present LICENSE "$root/bundle/licenses/third-party/reims-vgpu"
copy_licence_dir_if_present LICENSES "$root/bundle/licenses/third-party/reims-vgpu/LICENSES"
# In-tree texts for MSYS2 packages that install none of their own (the
# "ours" overrides the Windows leg below reuses); each beside its SOURCE
# where the pin carries one.
copy_licence_if_present .github/third-party/libidn2/COPYING.unicode \
  "$root/bundle/licenses/third-party/libidn2"
copy_licence_if_present .github/third-party/libidn2/SOURCE \
  "$root/bundle/licenses/third-party/libidn2"
copy_licence_if_present .github/third-party/lz4/BSD-2-Clause.txt \
  "$root/bundle/licenses/third-party/lz4"
copy_licence_if_present .github/third-party/lz4/SOURCE \
  "$root/bundle/licenses/third-party/lz4"
copy_licence_if_present .github/third-party/p11-kit/COPYING \
  "$root/bundle/licenses/third-party/p11-kit"
copy_licence_if_present .github/third-party/p11-kit/SOURCE \
  "$root/bundle/licenses/third-party/p11-kit"
# reims-util's texts under third-party/ as upstream ships them, beside the
# flat licenses/reims-util.LICENSE copied above (x86_64 bundles only).
if [[ "$guest_arch" == "x86_64" ]]; then
  copy_licence_if_present "$util_dir/LICENSE" \
    "$root/bundle/licenses/third-party/reims-util"
  copy_licence_dir_if_present "$util_dir/LICENSES" \
    "$root/bundle/licenses/third-party/reims-util/LICENSES"
fi

# arm64 VMs are created by reims-ctl itself (IPSW restore + Ambrosia), the same
# way upstream install-ctl.sh does it. Windows hosts do not run arm64 VMs, so
# only the Linux bundle needs the extra binary.
if [[ "${RUNNER_OS:-}" == "Linux" ]]; then
  # reims-ctl is its own Cargo workspace, not a member of reims-vgpu's: -p
  # cannot see it. Build its manifest directly into the engine target dir.
  CARGO_TARGET_DIR="$root/target" \
    cargo build --release --locked --manifest-path "$root/crates/reims-ctl/Cargo.toml"
  cp "$root/target/release/reims-ctl" "$root/bundle/bin/"
fi

for binary in "$qemu_name" "$img_name" "$helper_name"; do
  strip "$root/bundle/bin/$binary" || true
done

qemu="$root/bundle/bin/$qemu_name"
"$qemu" -device help > device-help.txt 2>&1 || true
grep -i -E 'reims|usb-host' device-help.txt | head -20 || true
grep -q reims-graphics-pci device-help.txt
grep -q usb-host device-help.txt

# QEMU prints indented `name=type` lines, not `name=<on|off>`.
"$qemu" -device reims-graphics-pci,help | head -40
props="$("$qemu" -device reims-graphics-pci,help | sed -n 's/^[[:space:]]*\([A-Za-z0-9_-][A-Za-z0-9_-]*\)=.*/\1/p')"
# The launcher disables host video decode through this property. Only the two
# upstream spellings are accepted; falling back to the first unrelated
# property would publish a manifest that names a random switch (SH-03).
# Newer upstream revisions removed the switch entirely: an empty video_prop
# is valid and means the engine always decodes.
candidates="$(printf '%s\n' "$props" | grep -Ei '^(disable[-_]?video|video[-_]?disable)$' || true)"
prop="$(printf '%s\n' "$candidates" | head -n1)"

outputs="$GITHUB_OUTPUT"
if command -v cygpath >/dev/null 2>&1; then
  outputs="$(cygpath -u "$outputs")"
fi
printf 'video_prop=%s\n' "$prop" >> "$outputs"

if [[ "${RUNNER_OS:-}" == "Windows" ]]; then
  # QEMU links against clang64 runtime DLLs (pixman, zlib, glib, GTK, ...).
  # ldd gives the exact transitive set; fall back to the lib*.dll prefix when
  # ldd is unavailable so a fresh bundle never misses a loader dependency.
  copy_runtime_dlls() {
    local binary="$1"
    if command -v ldd >/dev/null 2>&1; then
      ldd "$binary" 2>/dev/null \
        | tr ' ' '\n' \
        | grep -E 'clang64[/\\]bin[/\\].*\.dll' \
        | sed 's#.*[/\\]##' \
        | sort -u \
        | while read -r name; do
            if [ -f "/clang64/bin/$name" ]; then
              cp -f "/clang64/bin/$name" "$root/bundle/bin/"
            fi
          done || true
    else
      # ldd is part of the MSYS2 toolchain CI installs; this fallback keeps a
      # developer bundle working but may copy unrelated DLLs (SH-02).
      echo "warning: ldd is unavailable; copying every clang64 lib*.dll" >&2
      cp -f /clang64/bin/lib*.dll "$root/bundle/bin/"
    fi
  }
  for binary in "$qemu_name" "$img_name" "$helper_name" "$util_name"; do
    [ -f "$root/bundle/bin/$binary" ] && copy_runtime_dlls "$root/bundle/bin/$binary"
  done
  # ldd on MSYS2 misses some transitive GTK dependencies (libxkbcommon, ...).
  # Keep the wholesale copy only when ldd was unavailable, where the fallback
  # above already ran; otherwise the bundle only carries referenced DLLs.
  if ! command -v ldd >/dev/null 2>&1; then
    cp -f /clang64/bin/lib*.dll "$root/bundle/bin/"
  fi

  # VA-API is mandatory on Windows. Never ship the loader DLL.
  rm -f "$root/bundle/bin/vulkan-1.dll"
  cp /clang64/bin/libva*.dll "$root/bundle/vaapi/" 2>/dev/null || true
  cp /clang64/bin/*_drv_video.dll "$root/bundle/vaapi/"
  driver="$(basename "$(ls "$root/bundle/vaapi/"*_drv_video.dll | head -n1)")"
  printf 'va_driver=%s\n' "$driver" >> "$outputs"

  # Licence texts for the MSYS2 runtime DLLs actually shipped (bundle/bin/*.dll
  # and bundle/vaapi/*.dll, after vulkan-1.dll was dropped above): a trimmed
  # port of upstream reims-vgpu release.sh's msys2_ours/msys2_licences.
  # DEVIATION from upstream, deliberately: upstream dies when a package
  # installs no licence text, but here a missing pacman or licence is a loud
  # WARNING and the build continues -- licence gathering must never break an
  # engine build (Studio CI pins vary and MSYS2 package contents drift).
  msys2_ours() {
    case ${1#mingw-w64-clang-x86_64-} in
      gmp | nettle)
        printf '%s\n' LICENSES/LGPL-3.0-or-later.txt LICENSES/GPL-3.0-or-later.txt \
          LICENSES/GPL-2.0-or-later.txt
        ;;
      libidn2)
        printf '%s\n' LICENSES/LGPL-3.0-or-later.txt LICENSES/GPL-3.0-or-later.txt \
          LICENSES/GPL-2.0-or-later.txt .github/third-party/libidn2/COPYING.unicode
        ;;
      gnutls) printf '%s\n' LICENSES/LGPL-2.1-or-later.txt LICENSES/GPL-3.0-or-later.txt ;;
      gst-plugins-base | gstreamer) printf '%s\n' LICENSES/LGPL-2.1-or-later.txt ;;
      lz4)
        printf '%s\n' .github/third-party/lz4/BSD-2-Clause.txt LICENSES/GPL-2.0-or-later.txt
        ;;
      p11-kit) printf '%s\n' .github/third-party/p11-kit/COPYING ;;
    esac
  }
  msys2_licences() {
    local pkg="$1" dir="$2" ours="" files="" f="" to="" copied=0
    ours="$(msys2_ours "$pkg")"
    if [[ -n "$ours" ]]; then
      while read -r f; do
        [[ -n "$f" ]] || continue
        if [[ -f "$root/$f" ]]; then
          mkdir -p "$dir"
          cp "$root/$f" "$dir/"
          copied=1
        else
          echo "WARNING: licence text $f for MSYS2 package $pkg is missing from this engine pin; skipping it" >&2
        fi
      done <<<"$ours"
      # SOURCE beside the in-tree texts, where the pin carries one.
      while read -r f; do
        [[ -n "$f" ]] || continue
        if [[ -f "$root/${f%/*}/SOURCE" ]]; then
          mkdir -p "$dir"
          cp "$root/${f%/*}/SOURCE" "$dir/"
        fi
      done <<<"$ours"
      if [[ "$copied" == 1 ]]; then
        return 0
      fi
      echo "WARNING: no in-tree licence text for MSYS2 package $pkg could be gathered from this engine pin; falling back to the package's installed files" >&2
    fi
    if command -v pacman >/dev/null 2>&1; then
      files="$(pacman -Qlq "$pkg" 2>/dev/null | grep '^/clang64/share/licenses/.*[^/]$' || true)"
      if [[ -z "$files" ]]; then
        files="$(pacman -Qlq "$pkg" 2>/dev/null | grep -iE '^/clang64/.*/(copying|licen[cs]e|notice)[^/]*$' || true)"
      fi
    fi
    if [[ -z "$files" ]]; then
      echo "WARNING: MSYS2 package $pkg installs no licence text that could be gathered; continuing without it" >&2
      return 0
    fi
    while read -r f; do
      [[ -n "$f" ]] || continue
      [[ -f "$f" ]] || continue
      to=${f#/clang64/share/licenses/}
      to=${to#/clang64/}
      mkdir -p "$(dirname "$dir/$to")"
      cp "$f" "$dir/$to"
    done <<<"$files"
  }
  if ! command -v pacman >/dev/null 2>&1; then
    echo "WARNING: pacman is unavailable; licence texts for the shipped MSYS2 DLLs cannot be gathered" >&2
  else
    seen_pkgs=""
    for dll in "$root/bundle/bin"/*.dll "$root/bundle/vaapi"/*.dll; do
      [[ -e "$dll" ]] || continue
      dll_name="$(basename "$dll")"
      pkg="$(pacman -Qqo "/clang64/bin/$dll_name" 2>/dev/null | head -n 1 || true)"
      if [[ -z "$pkg" ]]; then
        echo "WARNING: shipped DLL $dll_name belongs to no MSYS2 package (pacman -Qqo found none); no licence gathered for it" >&2
        continue
      fi
      case " $seen_pkgs " in
        *" $pkg "*) continue ;;
      esac
      seen_pkgs="$seen_pkgs $pkg"
      msys2_licences "$pkg" "$root/bundle/licenses/third-party/msys2/$pkg"
    done
  fi
else
  # glibc, libvulkan and Mesa/NVIDIA drivers stay on the host.
  find "$root/bundle/bin" \( -name 'libc.so*' -o -name 'libvulkan.so*' \) -delete
fi
