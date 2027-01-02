#!/bin/bash
# Post-boot stop pass for optional background services that launchd refuses to
# unload while SIP is engaged (launchctl bootout returns error 150 and launchd
# prunes their disabled overrides at boot). Run at boot as root from a local
# LaunchDaemon; it kills only optional agents and widget extensions, never
# session, window, input, security or accessibility services.
set -u
for name in mediaanalysisd duetexpertd siriactionsd SiriAUSP photolibraryd \
  appstoreagent itunescloudd assistant_cdmd siriknowledged photoanalysisd \
  weatherd accessoryupdaterd bird SafariNotificationAgent homeeventsd \
  sirittsd iCloudNotificationAgent inputanalyticsd fudHelperAgent \
  UARPUpdaterServiceUSBPD UARPUpdaterServiceDisplay UARPUpdaterServiceAFU \
  UARPUpdaterServiceLegacyAudio UARPUpdaterServiceHID coreduetd; do
  killall -9 "$name" >/dev/null 2>&1 || true
done
ps -axo pid,comm 2>/dev/null |
  grep -E '/([^/]*Widget[^/]*)\.appex/Contents/MacOS/' |
  grep -v grep |
  awk '{print $1}' |
  while read -r pid; do
    kill -9 "$pid" >/dev/null 2>&1 || true
  done
exit 0
