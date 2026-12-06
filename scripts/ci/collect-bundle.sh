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
qemu_name="qemu-system-x86_64${suffix}"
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
cp -r guest/prebuilt/. "$root/bundle/firmware/guest/"

# OVMF is optional in the bundle: newer upstream revisions generate it on
# first VM creation via reims-util (edk2-ovmf). When a prebuilt copy exists,
# ship it and record its size for the manifest; otherwise the manifest uses
# the standard 4 MiB edk2-ovmf size and the launcher's OVMF-pair check is
# skipped (bundle_ovmf_code returns None).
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
shopt -u nullglob
test -f "$root/bundle/share/qemu/kvmvapic.bin" || \
  echo "warning: kvmvapic.bin is missing from QEMU's pc-bios" >&2

# CI only compiles tools. The launcher performs install-time work with them,
# just like upstream install-ctl.sh does on a user's machine. Take the pin from
# the very reims-ctl source this bundle was built from, not a copy that can
# drift: crates/reims-ctl/src/reims_util.rs declares REV.
util_ref="$(grep 'pub const REV:' crates/reims-ctl/src/reims_util.rs \
  | grep -oE '[0-9a-f]{40}' | head -n 1)"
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
else
  # glibc, libvulkan and Mesa/NVIDIA drivers stay on the host.
  find "$root/bundle/bin" \( -name 'libc.so*' -o -name 'libvulkan.so*' \) -delete
fi
