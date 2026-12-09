#!/usr/bin/env bash
# Packs the bundle into a .tar.zst archive. Publishing happens in publish-index.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env CHANNEL ENGINE_BUILD_ID ENGINE_PREFIX

cd upstream/reims-vgpu
id="$(engine_id "$ENGINE_PREFIX" "$CHANNEL" "$ENGINE_BUILD_ID")"
# Reproducible archive: sorted entries, fixed mtime/owner, numeric ids (SH-05).
# `-print0`/`sort -z` keep the NUL-separated list intact; `tar --null`
# then reads one name per NUL instead of a single joined path.
(cd bundle && find . -type f -print0 | LC_ALL=C sort -z \
  | tar --null --no-recursion -T - \
      --mtime='UTC 2020-01-01' --owner=0 --group=0 --numeric-owner \
      --format=gnu -cf -) | zstd -T0 -19 -q > "$id.tar.zst"
sha="$(sha256sum "$id.tar.zst" | cut -d' ' -f1)"
# Name the checksum file after the engine platform (win64/linux64):
# BINARY_SUFFIX is the executable extension (".exe"/empty) and is unset in
# the pack steps, which used to leave SHA256SUMS-unknown on both legs.
printf '%s  %s\n' "$sha" "$id.tar.zst" > "SHA256SUMS-${ENGINE_PREFIX}"
printf 'archive=%s.tar.zst\n' "$id" >> "${GITHUB_OUTPUT:-/dev/null}"
printf 'archive_sha256=%s\n' "$sha" >> "${GITHUB_OUTPUT:-/dev/null}"
