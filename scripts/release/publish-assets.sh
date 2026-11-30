#!/usr/bin/env bash
# Publishes release artifacts for one platform suffix (D-7).
#
# The script is the single place that knows the published file names:
#
#   reims-studio-windows-x64.exe
#   reims-studio-linux-x64.tar.gz
#   SHA256SUMS-<suffix>
#   LICENSE, NOTICE
#
# It can run locally (--dry-run) or in CI (--upload). Signing and provenance
# are optional: pass --sign GPG_KEY to create a detached .asc signature; the
# workflow itself attaches build provenance with actions/attest-build-provenance.
set -euo pipefail

usage() {
  cat >&2 <<'EOF'
usage: publish-assets.sh --artifacts DIR --suffix SUFFIX --tag TAG [options]

  --artifacts DIR   directory containing the built binaries
  --suffix SUFFIX   platform suffix, for example windows-x64 or linux-x64
  --tag TAG         release tag to upload to
  --repo OWNER/NAME repository for gh (default: current repository)
  --sign KEY        create SHA256SUMS-<suffix>.asc with this GPG key
  --upload          run `gh release upload --clobber`
  --dry-run         print the plan without writing or uploading
  -h, --help        show this help
EOF
}

artifacts=""
suffix=""
tag=""
repo=""
sign_key=""
upload=0
dry_run=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --artifacts) artifacts="${2:-}"; shift 2 ;;
    --suffix) suffix="${2:-}"; shift 2 ;;
    --tag) tag="${2:-}"; shift 2 ;;
    --repo) repo="${2:-}"; shift 2 ;;
    --sign) sign_key="${2:-}"; shift 2 ;;
    --upload) upload=1; shift ;;
    --dry-run) dry_run=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage; exit 2 ;;
  esac
done

if [[ -z "$artifacts" || -z "$suffix" || -z "$tag" ]]; then
  echo "error: --artifacts, --suffix and --tag are required" >&2
  usage
  exit 2
fi

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." >/dev/null 2>&1 && pwd)"
run() {
  if (( dry_run )); then
    printf 'dry-run:'
    printf ' %q' "$@"
    printf '\n'
  else
    "$@"
  fi
}

[[ -d "$artifacts" ]] || { echo "error: artifacts directory not found: $artifacts" >&2; exit 1; }
artifacts="$(cd -- "$artifacts" && pwd)"
shopt -s nullglob
assets=("$artifacts"/*-"$suffix"*)
shopt -u nullglob
if (( ${#assets[@]} == 0 )); then
  echo "error: no *-$suffix* artifacts in $artifacts" >&2
  exit 1
fi

# LICENSE/NOTICE travel with every release. Missing files are a packaging bug,
# not a warning: the release must be redistributable.
for extra in LICENSE NOTICE; do
  if [[ -f "$root/$extra" ]]; then
    cp "$root/$extra" "$artifacts/$extra"
  elif [[ ! -f "$artifacts/$extra" ]]; then
    echo "error: $extra is missing from the repository and the artifacts" >&2
    exit 1
  fi
done

sums="$artifacts/SHA256SUMS-$suffix"
files=("$artifacts"/*-"$suffix"*)
[[ -f "$artifacts/LICENSE" ]] && files+=("$artifacts/LICENSE")
[[ -f "$artifacts/NOTICE" ]] && files+=("$artifacts/NOTICE")

if (( dry_run )); then
  printf 'dry-run: sha256sum'
  printf ' %q' "${files[@]}"
  printf ' > %q\n' "$sums"
else
  (
    cd "$artifacts"
    sha256sum "${files[@]##*/}" > "SHA256SUMS-$suffix"
  )
fi
echo "wrote $sums"

signed=()
if [[ -n "$sign_key" ]]; then
  command -v gpg >/dev/null 2>&1 || { echo "error: --sign needs gpg" >&2; exit 1; }
  run gpg --batch --yes --armor --local-user "$sign_key" --detach-sign \
    --output "$sums.asc" "$sums"
  signed=("$sums.asc")
fi

if (( upload )); then
  command -v gh >/dev/null 2>&1 || { echo "error: --upload needs gh" >&2; exit 1; }
  repo_args=()
  [[ -n "$repo" ]] && repo_args=(--repo "$repo")
  # Compute the list before any upload: upload only what this run produced.
  names=()
  for file in "$sums" "${signed[@]}"; do
    names+=("$(basename "$file")")
  done
  for asset in "${assets[@]}"; do
    names+=("$(basename "$asset")")
  done
  names+=("LICENSE" "NOTICE")
  run gh release upload "$tag" "${names[@]/#/$artifacts/}" --clobber "${repo_args[@]}"
fi
