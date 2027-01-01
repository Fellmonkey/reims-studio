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
| `minimal` | Most conservative trim for any idle-measurement run | software update checks, photo/media analysis, cloud document sync |
| `webkit` | Browser-rendering test guest where indexing adds idle churn | `minimal` + metadata indexing and suggestion daemons |
| `swift` | Automation and probe runs (capture/AX/background input) | `minimal` + analytics, location, suggestion, push/messaging agents |
| `full` | Research profile with the widest safe candidate list | union of all groups, including proximity sharing agents; still excludes every protected service |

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
   from the running OS and simply have no effect.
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
