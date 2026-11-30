#!/usr/bin/env bash
# Builds the fallback Vulkan selection layer for the target triple.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

# REIMS_BUNDLE_DIR lets the release workflow reuse this script for a bundle
# that lives outside the default engine checkout (D-10/SH-10).
root="$(repo_root)"
bundle="${REIMS_BUNDLE_DIR:-$root/upstream/reims-vgpu/bundle}"
cd "$root"

require_env TARGET

if [[ "${RUNNER_OS:-}" == "Windows" ]] && command -v cygpath >/dev/null 2>&1; then
  export PATH="$(cygpath -u "$USERPROFILE")/.cargo/bin:$PATH"
fi

cargo build --release -p vk-gpu-select --target "$TARGET" --locked
mkdir -p "$bundle/bin"

if [[ "$TARGET" == *windows* ]]; then
  built="target/$TARGET/release/vk_gpu_select.dll"
  cp "$built" "$bundle/bin/VkLayer_reims_gpu_select.dll"
  cp crates/vk-gpu-select/VkLayer_reims_gpu_select.json "$bundle/bin/"
else
  built="target/$TARGET/release/libvk_gpu_select.so"
  cp "$built" "$bundle/bin/VkLayer_reims_gpu_select.so"
  cp crates/vk-gpu-select/VkLayer_reims_gpu_select_linux.json "$bundle/bin/VkLayer_reims_gpu_select.json"
fi
[[ -f "$built" ]] || die "cargo did not produce $built"

# A layer that imports Vulkan symbols instead of resolving them through the
# loader would fail at runtime, so check the exported negotiation entry point
# and report any undefined vk* imports when the binutils are available.
if command -v nm >/dev/null 2>&1; then
  if nm -D --defined-only "$built" 2>/dev/null \
    | grep -q 'vkNegotiateLoaderLayerInterfaceVersion'; then
    :
  elif command -v objdump >/dev/null 2>&1 \
    && objdump -p "$built" 2>/dev/null | grep -q 'vkNegotiateLoaderLayerInterfaceVersion'; then
    :
  else
    echo "warning: cannot confirm the loader entry point in $built (stripped or cross-built)" >&2
  fi
  undefined="$(nm -D --undefined-only "$built" 2>/dev/null | grep -E '\bvk[A-Z]' || true)"
  if [[ -n "$undefined" ]]; then
    die "the layer imports Vulkan symbols directly instead of using the loader:
$undefined"
  fi
fi
