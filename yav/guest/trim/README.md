# Guest service-trim helper

`service_trim.py` generates or merges a launchd disabled-services property
list for the macOS guest using only the Python standard library. It never
touches a guest by itself: run it on the host, inspect the XML, then copy the
file into the guest.

## Format and semantics

The output matches the XML plist format of
`/var/db/com.apple.xpc.launchd/disabled.plist`: a dictionary mapping launchd
service labels (strings) to booleans, where `true` means the service is
disabled. Launchd ignores labels that are not present on a given macOS
release. The file is owned by root and takes effect at boot; back up any
existing file before replacing it.

Profiles are data: conservative candidate lists of optional background
daemons and agents. `PROTECTED_LABELS` in `service_trim.py` lists core
session/login/window/security services (WindowServer, loginwindow, Finder,
Dock, launchd, security and directory services, accessibility, and others) and
no profile may contain them; tests enforce this. Entries in a profile are
observations to test, not a promise of memory savings on every macOS release.

| Profile | Intended use | Included groups |
| --- | --- | --- |
| `minimal` | Most conservative trim for any idle-measurement run | software update and App Store update checks, photo/media analysis, cloud sync |
| `webkit` | Browser-rendering test guest where indexing adds idle churn | `minimal` + Spotlight/metadata indexing, Quick Look helpers, suggestion daemons |
| `swift` | Automation and probe runs (capture/AX/background input) | `minimal` + suggestions, analytics/telemetry, location, Siri/assistant, Apple Intelligence, background learning, push/messaging agents |
| `full` | Research profile with the widest safe candidate list | union of all groups, adding diagnostics telemetry, continuity/AirPlay, media/news/music/books, home/weather, personal sync, Time Machine, time-sync extras, App Store, Find My, speech synthesis, widget/wallpaper and input-menu extras; still excludes every protected service |

Profile candidates are drawn from the system launchd label listing of a live
macOS 26.7.3 guest. `live_26_7_3_labels.txt` records the selected labels as a
committed fixture; tests check that every profile label appears there, has a
launchd label shape (no `.plist` suffix), and stays out of `PROTECTED_LABELS`.
`minimal` is a subset of the other profiles, `webkit` and `swift` are subsets
of `full`, and `full` is the union of every group.

Inspect the exact labels with:

```sh
python yav/guest/trim/service_trim.py --list-profiles
```

## CLI

```sh
# Print XML for a profile without writing anything:
python yav/guest/trim/service_trim.py --profile minimal --dry-run

# Write a new plist (refuses to overwrite an existing file):
python yav/guest/trim/service_trim.py --profile minimal --out disabled.plist

# Merge a profile into an existing plist, preserving unrelated entries:
python yav/guest/trim/service_trim.py --profile swift --existing disabled.plist --out merged.plist

# Overwrite an existing output path explicitly:
python yav/guest/trim/service_trim.py --profile swift --existing disabled.plist --out merged.plist --force

# Print the guest audit command recipe:
python yav/guest/trim/service_trim.py --audit
```

Behavior:

- `--existing PATH` reads an existing XML/binary plist, preserves every entry
  not named by the profile verbatim (key and value), and sets the profile's
  labels to `true`. The input file is never modified.
- Without `--existing`, the output contains only the profile's sorted labels.
- Output keys are sorted and rendered with `plistlib` XML formatting, so the
  same profile/input always produces byte-identical output.
- `--out PATH` refuses to overwrite an existing path unless `--force` is
  given, and writes atomically via a temporary file in the same directory.
- `--dry-run` prints the XML to stdout and writes no file; it cannot be
  combined with `--out`.
- An unknown profile name, an unreadable or malformed existing plist, or a
  missing `--out`/`--dry-run` prints an error to stderr and exits with code 2.
- `--profile` is required for generation; `--list-profiles` and `--audit`
  (or the `profiles`/`audit` positional command) print information and exit 0.

Tests:

```sh
python -m unittest discover -s yav/guest/trim -v
```

## Gate 0 measurement procedure inside the guest

Run these steps in a clean guest snapshot. Record the macOS build (`sw_vers`)
and the SHA-256 of the plist used. Keep all raw command output with the run.

1. **Idle baseline.** Let the guest settle with no user activity and no host
   capture/transfer in flight. Capture, twice about 30 seconds apart:
   - RAM/VM: `vm_stat`, `sysctl vm.swapusage hw.memsize`, and
     `ps -axo pid,rss,vsz,comm | sort -k2 -nr | head -n 25`.
   - VRAM/GPU: `ioreg -l -w 0 | grep -E 'IOAccelerator|VRAM|IOGPU|Paravirt'`
     (property names differ by virtual GPU).
   - Per-process memory layout: `vmmap -summary PID`, `footprint PID`, and
     `vmmap PID | grep -E '__DATA_CONST|cryptex'` for the processes of
     interest (for example WindowServer, `cryptexd` when present, and any
     launchd-spawned service). Note the dirty/clean sizes for `__DATA_CONST`
     regions and any cryptex-backed mappings; `vmmap -summary` gives the
     region-type totals. `cryptexd` is where cryptex-backed service regions
     are attributed on releases that run it, so record its `__DATA_CONST`
     dirty pages separately.
   - launchd override state: `launchctl print-disabled system`.
2. **Generate the plist on the host.**
   `python yav/guest/trim/service_trim.py --profile <name> --dry-run` and
   optionally merge with the guest's current plist copied out first
   (`--existing`). Review the label list against `--list-profiles`.
3. **Install in the guest.** Copy the file in (for example
   `~/disabled.new.plist`), then as root:
   - `cp /var/db/com.apple.xpc.launchd/disabled.plist /var/db/com.apple.xpc.launchd/disabled.plist.bak`
   - `cp ~/disabled.new.plist /var/db/com.apple.xpc.launchd/disabled.plist`
   - keep owner `root:wheel` and mode `0644` (match the backup's mode).
4. **Reboot and re-measure.** After boot, wait for the same idle interval and
   repeat every baseline command exactly. `launchctl print-disabled system`
   confirms which labels launchd actually recorded; some labels may be absent
   from the running OS and simply have no effect. On macOS releases with SIP
   engaged, launchd prunes overrides for many protected Apple jobs and refuses
   `launchctl bootout` with error 150; for the `full` profile copy
   `post_boot_stop.sh` to `/Library/Application Support/Reims/yav-service-trim.sh`
   and `yav-service-trim.plist` to
   `/Library/LaunchDaemons/studio.reims.yav-service-trim.plist` (a local
   LaunchDaemon that runs the stop pass every 30 s and kills only optional
   agents and widget extensions, never session/window/input/security services)
   before measuring. The retained jobs and the stop pass are recorded with
   the run.
5. **Compare raw values.** Compare idle RAM (`vm_stat` free/active/wired/
   compressor pages, `ps` RSS sums), VRAM/GPU lines, `__DATA_CONST` dirty pages
   and cryptex-backed region sizes, and process footprints. Treat differences
   as measurements: one sample pair can be dominated by boot-time indexing or
   caching, so prefer repeated samples or median-of-N runs before drawing a
   conclusion. Do not claim a memory win without the before/after logs.
6. **Revert.** Restore `disabled.plist.bak` (or the original file), reboot,
   and confirm the baseline returns within measurement noise.

The `--audit` output prints a compact version of the guest-side command list
above for copy/paste into a guest shell.
