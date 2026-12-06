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
host="${REIMS_BRIDGE_HOST:-REPLACE_WITH_SLIRP_GATEWAY}"
url="http://${host}:${port}"
# The shared folder mounts over WebDAV so Finder can browse host drops; the
# bridge token travels as the Basic username, which mount_webdav presents.
dav_url="http://${token}@${host}:${port}/dav"
share_mount="$HOME/ReimsShare"

pbpaste_safe() {
  pbpaste 2>/dev/null || true
}

# Report this guest's addresses and default gateway, as `name=value` lines,
# so the launcher can show them (and tests can read them) without anyone
# opening a Terminal in the guest. Silent on purpose, like the mount below.
report_network() {
  local report="" iface addr gateway
  for iface in en0 en1 en2; do
    addr="$(ipconfig getifaddr "$iface" 2>/dev/null || true)"
    if [ -n "$addr" ]; then
      report="${report}${iface}=${addr}
"
    fi
  done
  gateway="$(route -n get default 2>/dev/null | awk '/gateway:/ {print $2; exit}')"
  if [ -n "$gateway" ]; then
    report="${report}gateway=${gateway}
"
  fi
  [ -n "$report" ] || return 0
  printf '%s' "$report" | curl -fsS "${curl_timeouts[@]}" -X POST \
    -H "Authorization: Bearer ${token}" \
    --data-binary @- "${url}/network" >/dev/null 2>&1 || true
}

# Seed with the current clipboard so loading the agent does not immediately
# upload it to the host (SH-16).
last="$(pbpaste_safe)"
mount_ticks=0

while true; do
  # Keep the shared folder mounted; retry rarely so a missing bridge does not
  # spin. Failures are silent on purpose: clipboard relay keeps working.
  mount_ticks=$((mount_ticks + 1))
  if (( mount_ticks % 60 == 1 )); then
    mkdir -p "$share_mount"
    if ! mount | grep -q "on ${share_mount} "; then
      mount_webdav "$dav_url" "$share_mount" >/dev/null 2>&1 || true
    fi
    report_network
  fi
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
