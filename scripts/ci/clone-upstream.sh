#!/usr/bin/env bash
# Clones the pinned upstream engine source and its QEMU fork.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env VGPU_REPO VGPU_REF QEMU_REPO QEMU_REF

if [[ "$VGPU_REF" =~ ^[0-9a-f]{40}$ ]]; then
  # A pinned commit: --branch only accepts refs, so fetch the commit instead.
  git clone --filter=blob:none "$VGPU_REPO" upstream/reims-vgpu
  git -C upstream/reims-vgpu checkout "$VGPU_REF"
else
  git clone --depth 1 --branch "$VGPU_REF" "$VGPU_REPO" upstream/reims-vgpu
fi
mkdir -p upstream/reims-vgpu/vendor
git clone --filter=blob:none "$QEMU_REPO" upstream/reims-vgpu/vendor/qemu
git -C upstream/reims-vgpu/vendor/qemu checkout "$QEMU_REF"
