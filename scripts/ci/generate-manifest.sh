#!/usr/bin/env bash
# Generates the engine manifest from the built bundle.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env CHANNEL GITHUB_SHA OS_NAME QEMU_REF ENGINE_PREFIX VIDEO_PROP
py="$(python_bin)"

bundle="upstream/reims-vgpu/bundle"
rom="$(basename "$(ls "$bundle"/firmware/*.rom | head -n1)")"
if [ -f "$bundle/firmware/OVMF_CODE.fd" ]; then
  ovmf="$(stat -c %s "$bundle/firmware/OVMF_CODE.fd")"
else
  ovmf=2097152
fi

args=(
  --bundle "$bundle"
  --output "$bundle/manifest.json"
  --engine-id "$(engine_id "$ENGINE_PREFIX" "$CHANNEL" "$GITHUB_SHA")"
  --os "$OS_NAME"
  --channel "$CHANNEL"
  --abi-version 1
  --source-revision "$GITHUB_SHA"
  --qemu-revision "$QEMU_REF"
  --rom-filename "$rom"
  --video-prop-name "$VIDEO_PROP"
  --ovmf-size "$ovmf"
  --supported-macos-range "26.4+"
  --set-toml upstream/reims-vgpu/guest/prebuilt/set.toml
)
if [ -n "${VA_DRIVER:-}" ]; then
  args+=(--va-driver-name "$VA_DRIVER" --va-drivers-relpath vaapi)
fi

"$py" scripts/make_manifest.py "${args[@]}"
