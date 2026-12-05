#!/bin/zsh
# Guest-side clipboard relay for Reims Studio.
# The launcher writes the bridge token into the LaunchAgent before first boot.

set -u
umask 077
trap 'exit 0' INT TERM

token="${REIMS_BRIDGE_TOKEN:?REIMS_BRIDGE_TOKEN is required}"
port="${REIMS_BRIDGE_PORT:-8080}"
# A clipboard entry larger than this is skipped instead of blocking the relay
# or exhausting the guest bridge (SH-15).
max_bytes="${REIMS_CLIPBOARD_MAX_BYTES:-1048576}"
curl_timeouts=(--connect-timeout 3 --max-time 10 --retry 2 --retry-delay 1)
url="http://REPLACE_WITH_SLIRP_GATEWAY:${port}"

pbpaste_safe() {
  pbpaste 2>/dev/null || true
}

# Seed with the current clipboard so loading the agent does not immediately
# upload it to the host (SH-16).
last="$(pbpaste_safe)"

while true; do
  remote="$(curl -fsS "${curl_timeouts[@]}" \
    -H "Authorization: Bearer ${token}" \
    "${url}/clipboard" 2>/dev/null || true)"
  local="$(pbpaste_safe)"

  if [ -n "${remote}" ] && [ "${remote}" != "${last}" ] && [ "${remote}" != "${local}" ]; then
    printf '%s' "${remote}" | pbcopy
    last="${remote}"
  fi

  if [ "${local}" != "${last}" ]; then
    if (( ${#local} <= max_bytes )); then
      printf '%s' "${local}" | curl -fsS "${curl_timeouts[@]}" -X POST \
        -H "Authorization: Bearer ${token}" \
        --data-binary @- "${url}/clipboard" >/dev/null 2>&1 || true
    fi
    last="${local}"
  fi

  sleep 1
done
