#!/usr/bin/env bash
# Generates the engine manifest from the built bundle.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env CHANNEL GITHUB_SHA OS_NAME QEMU_REF ENGINE_PREFIX VIDEO_PROP
py="$(python_bin)"
abi_version="$(engine_meta abi_version)"
macos_range="$(engine_meta supported_macos_range)"
# The manifest names the engine source, not this repository, so resolve the
# upstream checkout instead of copying the workflow's own commit (PY-01).
source_revision="${SOURCE_REVISION:-$(git -C upstream/reims-vgpu rev-parse HEAD)}"

bundle="upstream/reims-vgpu/bundle"
rom="$(basename "$(find "$bundle/firmware" -maxdepth 1 -name '*.rom' -print | sort | head -n1)")"
test -n "$rom" || die "no .rom file in $bundle/firmware"
if [ -f "$bundle/firmware/OVMF_CODE.fd" ]; then
  ovmf="$(stat -c %s "$bundle/firmware/OVMF_CODE.fd")"
else
  die "$bundle/firmware/OVMF_CODE.fd is missing; the OVMF pair check would fail"
fi

args=(
  --bundle "$bundle"
  --output "$bundle/manifest.json"
  --engine-id "$(engine_id "$ENGINE_PREFIX" "$CHANNEL" "$GITHUB_SHA")"
  --os "$OS_NAME"
  --channel "$CHANNEL"
  --abi-version "$abi_version"
  --source-revision "$source_revision"
  --qemu-revision "$QEMU_REF"
  --rom-filename "$rom"
  --video-prop-name "$VIDEO_PROP"
  --ovmf-size "$ovmf"
  --supported-macos-range "$macos_range"
  --set-toml upstream/reims-vgpu/guest/prebuilt/set.toml
)
if [ -n "${VA_DRIVER:-}" ]; then
  args+=(--va-driver-name "$VA_DRIVER" --va-drivers-relpath vaapi)
fi

"$py" scripts/make_manifest.py "${args[@]}"
