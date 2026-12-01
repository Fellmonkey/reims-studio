#!/usr/bin/env bash
# Packs the bundle into a .tar.zst archive. Publishing happens in publish-index.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env CHANNEL GITHUB_SHA ENGINE_PREFIX

cd upstream/reims-vgpu
id="$(engine_id "$ENGINE_PREFIX" "$CHANNEL" "$GITHUB_SHA")"
(cd bundle && tar -cf - .) | zstd -T0 -19 > "$id.tar.zst"
sha256sum "$id.tar.zst"
printf 'archive=%s.tar.zst\n' "$id" >> "${GITHUB_OUTPUT:-/dev/null}"
