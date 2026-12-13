#!/usr/bin/env bash
# Generates the engine manifest from the built bundle.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env CHANNEL ENGINE_BUILD_ID OS_NAME QEMU_REF ENGINE_PREFIX
py="$(python_bin)"
abi_version="$(engine_meta abi_version)"
macos_range="$(engine_meta supported_macos_range)"
min_launcher_version="$(engine_meta min_launcher_version)"
# The manifest names the engine source, not this repository, so resolve the
# upstream checkout instead of copying the workflow's own commit (PY-01).
source_revision="${SOURCE_REVISION:-$(git -C upstream/reims-vgpu rev-parse HEAD)}"

bundle="upstream/reims-vgpu/bundle"
rom="$(basename "$(find "$bundle/firmware" -maxdepth 1 -name '*.rom' -print | sort | head -n1)")"
test -n "$rom" || die "no .rom file in $bundle/firmware"
if [ -f "$bundle/firmware/OVMF_CODE.fd" ]; then
  ovmf="$(stat -c %s "$bundle/firmware/OVMF_CODE.fd")"
else
  # Standard edk2-ovmf 4 MiB code image; reims-util writes it on first VM
  # creation when the bundle ships no prebuilt OVMF.
  ovmf="${OVMF_CODE_SIZE:-4194304}"
fi

args=(
  --bundle "$bundle"
  --output "$bundle/manifest.json"
  --engine-id "$(engine_id "$ENGINE_PREFIX" "$CHANNEL" "$ENGINE_BUILD_ID")"
  --os "$OS_NAME"
  --channel "$CHANNEL"
  --abi-version "$abi_version"
  --source-revision "$source_revision"
  --qemu-revision "$QEMU_REF"
  --rom-filename "$rom"
  --ovmf-size "$ovmf"
  --supported-macos-range "$macos_range"
  --set-toml upstream/reims-vgpu/guest/prebuilt/set.toml
)
if [ -n "$min_launcher_version" ]; then
  args+=(--min-launcher-version "$min_launcher_version")
fi
if [ -n "${VIDEO_PROP:-}" ]; then
  args+=(--video-prop-name "$VIDEO_PROP")
fi
if [ -n "${VA_DRIVER:-}" ]; then
  args+=(--va-driver-name "$VA_DRIVER" --va-drivers-relpath vaapi)
fi
# Space-separated advertised capabilities (for example "host-drop
# vm-suspend"); the workflow unions channel contributions into this one
# variable. Empty keeps the manifest byte-identical to builds that
# advertise nothing. make_manifest.py deduplicates and sorts the list.
for capability in ${ENGINE_CAPABILITIES:-}; do
  args+=(--capability "$capability")
done

"$py" scripts/make_manifest.py "${args[@]}"
