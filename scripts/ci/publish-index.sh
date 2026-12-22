#!/usr/bin/env bash
# Publishes one engine channel's release: downloads this run's artifacts,
# merges the previous index and changelogs, then creates or updates the
# `engines-<channel>` (x86_64) or `engines-arm-<channel>` (aarch64) release.
#
# Env contract:
#   CHANNEL, BUILD_ID, BUILT_AT, PREVIOUS_REVISION
#   ENGINE_ARCH          x86_64 | aarch64
#   ARTIFACT_PATTERN     engine-* | arm-engine-*
#   BUILD_STATE_ARTIFACT engine-build-state | arm-engine-build-state
#   CUSTOM_CHANGELOG_B64 optional base64 summary
#   ambient: GH_TOKEN, GITHUB_REPOSITORY, GITHUB_RUN_ID
#
# The effective engine repository and revisions are read from the downloaded
# build-state.json (sources["repo/vgpu"], sources["ref/vgpu"],
# sources["ref/qemu"]), not from the workflow environment: the decide job has
# already applied the snapshot-fork overrides, and the publish job has not.
# VGPU_REPO/QEMU_REF stay as fallbacks for a state written before those keys
# existed.
#
# One self-contained step: download the built artifacts, merge the previous
# release metadata, build the changelog/index/release notes, validate the
# index and publish. Doing this in a single step avoids losing files between
# steps (observed with split steps).
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
# shellcheck source=scripts/ci/lib.sh
. "$script_dir/lib.sh"

cd "$(repo_root)"

require_env CHANNEL BUILD_ID BUILT_AT ENGINE_ARCH ARTIFACT_PATTERN \
  BUILD_STATE_ARTIFACT GH_TOKEN GITHUB_REPOSITORY GITHUB_RUN_ID
py="$(python_bin)"
previous_revision="${PREVIOUS_REVISION:-}"
custom_changelog_b64="${CUSTOM_CHANGELOG_B64:-}"

# The release tag is derived here, never passed in: the ARM channel may only
# ever write `engines-arm-<channel>` and the shared channel only
# `engines-<channel>` (an ARM archive or an `arch` field in the shared index
# would break every x64 launcher). Anything else is refused.
case "$ENGINE_ARCH" in
  x86_64) tag="engines-${CHANNEL}"; tag_prefix="engines/" ;;
  aarch64) tag="engines-arm-${CHANNEL}"; tag_prefix="engines-arm/" ;;
  *) die "ENGINE_ARCH must be x86_64 or aarch64, got '${ENGINE_ARCH}'" ;;
esac
# A tag push must match the release this architecture writes.
if [ "${GITHUB_EVENT_NAME:-}" = "push" ]; then
  case "${GITHUB_REF_NAME:-}" in
    "$tag_prefix"*) ;;
    *)
      die "a tag push must be a ${tag_prefix}** tag, got '${GITHUB_REF_NAME:-}'"
      ;;
  esac
fi
echo "publishing the ${ENGINE_ARCH} channel to ${tag}"

mkdir -p dl assets state previous changelogs
# `gh run download` is used instead of download-artifact@v8, which in
# some runs extracts none of the files into the target directory even
# though it reports success (actions/download-artifact regression reports).
gh run download "$GITHUB_RUN_ID" --repo "$GITHUB_REPOSITORY" \
  --dir dl --pattern "$ARTIFACT_PATTERN"
cp "dl/${BUILD_STATE_ARTIFACT}/build-state.json" state/
find dl -name '*.tar.zst' -type f -exec cp -v {} assets/ \;
echo "assets:"; ls -la assets
test -n "$(find assets -name '*.tar.zst' | head -n 1)"

# Keep earlier builds in the catalog and in the release notes. A fresh
# release has neither file, so a missing asset is not an error.
gh release download "$tag" --repo "$GITHUB_REPOSITORY" \
  --dir previous --pattern 'index.json' || true
gh release download "$tag" --repo "$GITHUB_REPOSITORY" \
  --dir previous --pattern 'build-state.json' || true
gh release download "$tag" --repo "$GITHUB_REPOSITORY" \
  --dir changelogs --pattern 'CHANGELOG-*.md' || true

# The build state is the source of truth for what this run built: the decide
# job resolved the refs (including the snapshot-fork overrides) before writing
# it, while this job only has the workflow defaults. The top-level revision is
# the resolved upstream HEAD (PY-01); ref/vgpu carries the same value.
revision="$("$py" -c 'import json; print(json.load(open("state/build-state.json"))["revision"])')"
vgpu_ref="$("$py" -c 'import json; print(json.load(open("state/build-state.json"))["sources"].get("ref/vgpu", ""))')"
qemu_ref="$("$py" -c 'import json; print(json.load(open("state/build-state.json"))["sources"].get("ref/qemu", ""))')"
vgpu_repo="$("$py" -c 'import json; print(json.load(open("state/build-state.json"))["sources"].get("repo/vgpu", ""))')"
# Fallbacks for a state written before repo/vgpu existed.
vgpu_repo="${vgpu_repo:-${VGPU_REPO:-}}"
qemu_ref="${qemu_ref:-${QEMU_REF:-}}"
to_revision="${vgpu_ref:-$revision}"

# The release accumulates builds, so --clobber below must never replace a
# newer build state with an older one (a rerun of an old workflow).
new_build_id="$("$py" -c 'import json; print(json.load(open("state/build-state.json")).get("build_id", ""))')"
new_build_id="${new_build_id:-$BUILD_ID}"
if [ -f previous/build-state.json ]; then
  previous_build_id="$("$py" -c 'import json; print(json.load(open("previous/build-state.json")).get("build_id", ""))')"
  if [[ -n "$previous_build_id" && -n "$new_build_id" && "$new_build_id" < "$previous_build_id" ]]; then
    die "refusing to publish build ${new_build_id}: ${tag} already carries newer build ${previous_build_id}"
  fi
fi

changelog_args=(--repo "$vgpu_repo" \
  --from "$previous_revision" \
  --to "$to_revision")
if [ -n "$custom_changelog_b64" ]; then
  printf '%s' "$custom_changelog_b64" | base64 --decode > prepared-summary.md
  changelog_args+=(--summary-file prepared-summary.md)
fi
# One changelog asset per build, named after that build. There is
# deliberately no shared CHANGELOG.md asset: it would be rewritten
# by every build and lose earlier summaries. The launcher reads
# the embedded copy in index.json, not this asset.
"$py" scripts/make_changelog.py "${changelog_args[@]}" \
  --build-id "$BUILD_ID" --output "changelogs/CHANGELOG-$BUILD_ID.md"

index_args=(--assets assets)
if [ "$ENGINE_ARCH" = "aarch64" ]; then
  # --arch aarch64 writes the ARM index: every entry carries
  # "arch": "aarch64" and a shared/x64 previous index is rejected
  # instead of merged. The base URL points at the ARM release.
  index_args+=(--arch aarch64)
fi
index_args+=(
  --base-url "https://github.com/${GITHUB_REPOSITORY}/releases/download/${tag}"
  --changelog "changelogs/CHANGELOG-$BUILD_ID.md"
  --changelog-mode embed
  --previous-index previous/index.json
  --built-at "$BUILT_AT"
  --source-revision "$revision"
  --qemu-revision "$qemu_ref"
  --output index.json
)
"$py" scripts/make_index.py "${index_args[@]}"

# ABI version and supported macOS range are release-wide constants.
# They live in engine-meta.toml (read by make_manifest.py and
# make_index.py); this check catches a hardcoded value drifting away
# from that file before the index is published.
"$py" - <<'PY'
import json
import tomllib

with open("engine-meta.toml", "rb") as handle:
    meta = tomllib.load(handle)
with open("index.json", encoding="utf-8") as handle:
    index = json.load(handle)

engines = index.get("engines") or []
if not engines:
    raise SystemExit("index.json contains no engines")
for engine in engines:
    if engine["abi_version"] != meta["abi_version"]:
        raise SystemExit(
            f'{engine["engine_id"]}: abi_version {engine["abi_version"]} '
            f'!= engine-meta.toml {meta["abi_version"]}'
        )
    if engine["supported_macos_range"] != meta["supported_macos_range"]:
        raise SystemExit(
            f'{engine["engine_id"]}: supported_macos_range '
            f'{engine["supported_macos_range"]} != engine-meta.toml '
            f'{meta["supported_macos_range"]}'
        )
    # Merged entries from before the field existed carry no
    # min_launcher_version and pass through untouched; an entry
    # that does carry it must agree with engine-meta.toml.
    if "min_launcher_version" in engine:
        if engine["min_launcher_version"] != meta.get("min_launcher_version"):
            raise SystemExit(
                f'{engine["engine_id"]}: min_launcher_version '
                f'{engine["min_launcher_version"]} != engine-meta.toml '
                f'{meta.get("min_launcher_version")}'
            )
PY

cargo run --quiet -p xtask --locked -- release-notes \
  --changelogs changelogs --output RELEASE_NOTES.md

shopt -s nullglob
archives=(assets/*.tar.zst)
if [ "${#archives[@]}" -eq 0 ]; then
  echo "::error::no engine archives were downloaded"
  exit 1
fi
asset_list=(index.json state/build-state.json "changelogs/CHANGELOG-$BUILD_ID.md" "${archives[@]}")
# A release accumulates: new builds are added, older archives and
# their changelogs stay. Only the index, build state and the
# release notes are replaced with the new build.
if gh release view "$tag" --repo "$GITHUB_REPOSITORY" >/dev/null 2>&1; then
  # One-time cleanup: builds before the per-build-only change also
  # published a shared CHANGELOG.md asset that every later build
  # rewrote; delete it from releases that still carry it.
  if gh release view "$tag" --repo "$GITHUB_REPOSITORY" --json assets \
       --jq '.assets[].name' | grep -qx 'CHANGELOG.md'; then
    gh release delete-asset "$tag" CHANGELOG.md \
      --repo "$GITHUB_REPOSITORY" --yes
  fi
  gh release edit "$tag" --repo "$GITHUB_REPOSITORY" \
    --notes-file RELEASE_NOTES.md
  gh release upload "$tag" --repo "$GITHUB_REPOSITORY" --clobber \
    "${asset_list[@]}"
else
  release_title="Engines ${CHANNEL}"
  if [ "$ENGINE_ARCH" = "aarch64" ]; then
    release_title="ARM engines ${CHANNEL}"
  fi
  gh release create "$tag" --repo "$GITHUB_REPOSITORY" \
    --title "$release_title" --notes-file RELEASE_NOTES.md \
    "${asset_list[@]}"
fi
