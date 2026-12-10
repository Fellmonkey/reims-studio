#!/usr/bin/env bash
# Shared helpers for the engine-factory scripts in scripts/ci.
#
# Usage (always source, never execute):
#   script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
#   # shellcheck source=scripts/ci/lib.sh
#   . "$script_dir/lib.sh"
#
# The file does not change shell options; callers keep their own
# `set -euo pipefail`. Every helper is safe under `set -u`.

# Resolved once at source time so later `cd` calls in the caller cannot break
# the lookup. `REIMS_REPO_ROOT` allows local runs from any directory.
_REIMS_CI_LIB_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
_REIMS_CI_REPO_ROOT="$(cd -- "${_REIMS_CI_LIB_DIR}/../.." >/dev/null 2>&1 && pwd)"

#: Upstream repository that provides the bundled reims-util helper (PY-24).
REIMS_UTIL_REPO="${REIMS_UTIL_REPO:-https://github.com/steelbrain/reims-util.git}"

# Prints the repository root (the directory containing Cargo.toml).
repo_root() {
  printf '%s\n' "${REIMS_REPO_ROOT:-${_REIMS_CI_REPO_ROOT}}"
}

# Prints an error message to stderr and exits with status 1.
die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

# require_env NAME [NAME...] - exits when any variable is unset or empty.
require_env() {
  local name
  for name in "$@"; do
    if [[ -z "${!name:-}" ]]; then
      die "environment variable ${name} is required"
    fi
  done
}

# python_bin - prints a Python 3.11+ interpreter that provides `tomllib`.
# Honours REIMS_PYTHON when set; skips candidates without tomllib (SH-17).
python_bin() {
  local candidate
  for candidate in "${REIMS_PYTHON:-}" python3 python; do
    [[ -n "$candidate" ]] || continue
    if command -v "$candidate" >/dev/null 2>&1 \
      && "$candidate" -c 'import tomllib' >/dev/null 2>&1; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  die "Python 3.11+ with the tomllib module is required (tried python3, python)"
}

# engine_id PREFIX CHANNEL BUILD_ID - prints `<prefix>-<channel>-<build-id>`.
# BUILD_ID is a compact UTC timestamp (20261202T180000Z) so archive names are
# readable and sort chronologically (SH-07).
engine_id() {
  if [[ $# -ne 3 ]]; then
    die "engine_id requires <prefix> <channel> <build-id>"
  fi
  if [[ ! "$3" =~ ^[0-9]{8}T[0-9]{6}Z$ ]]; then
    die "engine build id must be YYYYMMDDTHHMMSSZ, got '$3'"
  fi
  printf '%s-%s-%s\n' "$1" "$2" "$3"
}

# engine_meta KEY [FILE] - prints a value from engine-meta.toml (D-9).
# KEY is `abi_version`, `supported_macos_range` or `min_launcher_version`
# (prints nothing when the optional key is absent); FILE defaults to the
# repository copy. Keeps shell steps on the same constants as Python.
engine_meta() {
  if [[ $# -lt 1 || $# -gt 2 ]]; then
    die "engine_meta requires <key> [file]"
  fi
  local key="$1" file="${2:-}"
  local py
  py="$(python_bin)"
  local args=(scripts/release_tools.py meta --key "$key")
  if [[ -n "$file" ]]; then
    args+=(--file "$file")
  fi
  (cd "$(repo_root)" && "$py" "${args[@]}")
}

# env_default NAME VALUE - sets NAME only when it is unset or empty.
# Callers use it for local runs; CI always passes explicit values (D-12).
env_default() {
  local name="$1" value="$2"
  if [[ -z "${!name:-}" ]]; then
    export "${name}=${value}"
  fi
}

# git_rev [DIR] - prints the current commit of DIR (repository root by default).
git_rev() {
  git -C "${1:-$(repo_root)}" rev-parse HEAD
}

# retry [--attempts N] [--delay SECONDS] -- COMMAND [ARGS...]
# Runs COMMAND until it succeeds or the attempt budget is exhausted. Defaults
# are 3 attempts and 5 seconds; RETRY_ATTEMPTS/RETRY_DELAY override them.
retry() {
  local attempts="${RETRY_ATTEMPTS:-3}"
  local delay="${RETRY_DELAY:-5}"
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --attempts) attempts="$2"; shift 2 ;;
      --delay) delay="$2"; shift 2 ;;
      --) shift; break ;;
      *) break ;;
    esac
  done
  if [[ $# -eq 0 ]]; then
    die "retry requires a command"
  fi
  local attempt=1
  until "$@"; do
    if (( attempt >= attempts )); then
      printf 'error: command failed after %d attempt(s): %s\n' "$attempt" "$*" >&2
      return 1
    fi
    printf 'retry %d/%d failed, retrying in %ss: %s\n' \
      "$attempt" "$attempts" "$delay" "$*" >&2
    sleep "$delay"
    attempt=$((attempt + 1))
  done
}
