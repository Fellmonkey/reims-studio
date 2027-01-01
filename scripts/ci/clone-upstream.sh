#!/usr/bin/env bash
# Clones the pinned upstream engine source and its pinned QEMU checkout.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env VGPU_REPO VGPU_REF QEMU_REPO QEMU_REF

if [[ "$VGPU_REF" =~ ^[0-9a-f]{40}$ ]]; then
  # A pinned commit: --branch only accepts refs, so fetch the commit instead.
  if [[ -d upstream/reims-vgpu/.git ]]; then
    git -C upstream/reims-vgpu fetch --filter=blob:none origin "$VGPU_REF"
  else
    git clone --filter=blob:none "$VGPU_REPO" upstream/reims-vgpu
  fi
  git -C upstream/reims-vgpu checkout "$VGPU_REF"
else
  if [[ -d upstream/reims-vgpu/.git ]]; then
    git -C upstream/reims-vgpu fetch --depth 1 origin "$VGPU_REF"
    git -C upstream/reims-vgpu checkout FETCH_HEAD
  else
    git clone --depth 1 --branch "$VGPU_REF" "$VGPU_REPO" upstream/reims-vgpu
  fi
fi
mkdir -p upstream/reims-vgpu/vendor
if [[ -d upstream/reims-vgpu/vendor/qemu/.git ]]; then
  git -C upstream/reims-vgpu/vendor/qemu fetch --filter=blob:none origin "$QEMU_REF"
else
  git clone --filter=blob:none "$QEMU_REPO" upstream/reims-vgpu/vendor/qemu
fi
git -C upstream/reims-vgpu/vendor/qemu checkout "$QEMU_REF"
