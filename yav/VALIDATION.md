# yav validation and resource measurement plan

This document defines the resource-consumption measurement plan for Gates 0-3
of the yav workspace: which metrics are collected, what the forecast scenarios
and provisional budgets are, how to run the live guest procedure, and how the
`yav/bench` tooling and its CI tests fit together.

**Every numeric range in this document is a forecast or provisional target to
verify with live runs. None of them is a measured fact from this repository.**
The unit tests under `yav/bench` use deterministic synthetic fixtures to guard
the parsers, comparison rules and host sampling; real guest numbers require the
live procedure below.

## Metric inventory

| Layer | Metric | Source | Harness / report field |
| --- | --- | --- | --- |
| Guest memory | Free/active/inactive/speculative/wired/purgeable/compressor bytes, page size, total RAM | `vm_stat`, `sysctl hw.memsize` | `guest.memory.vm_stat.*`, `guest.memory.hw_memsize_bytes` |
| Guest swap | Total/used/free swap bytes | `sysctl vm.swapusage` | `guest.memory.swap_total_bytes`, `guest.memory.swap_used_bytes`, `guest.memory.swap_free_bytes` |
| Guest processes | RSS sum, VSZ sum, process count, top-N processes by RSS | `ps -axo pid,rss,vsz,comm` | `guest.ps.rss_sum_bytes`, `guest.ps.vsz_sum_bytes`, `guest.ps.process_count`, `guest.ps.top_rss` |
| Guest GPU | VRAM total/free/used bytes, `IOAccelerator` presence, filtered raw lines | `ioreg -l -w 0` filtered | `guest.gpu.vram_bytes`, `guest.gpu.vram_free_bytes`, `guest.gpu.vram_used_bytes` (also mirrored under `guest.memory.vram_*`), `guest.gpu.accelerator_present`, `guest.gpu.entries` |
| Guest cryptex regions | `__DATA_CONST` dirty bytes and cryptex-backed subset | `vmmap` / `vmmap -summary` | `guest.cryptexd.data_const_dirty_bytes`, `guest.cryptexd.cryptex_data_const_dirty_bytes` |
| Guest launchd | Disabled override count, total entries | `launchctl print-disabled system` | `guest.launchd.disabled_count`, `guest.launchd.entries_total` |
| Host processes | QEMU and launcher working set/RSS, private/commit bytes, peak working set | `host-sample` (Windows ctypes / Linux procfs) | `summary.working_set_bytes`, `summary.rss_bytes`, `summary.private_bytes`, `summary.peak_working_set_bytes` |
| Idle CPU | Host and guest CPU percentage over a quiet window | OS process/CPU accounting, recorded with each run | Recorded alongside JSON reports (not in schema v1) |
| Frame latency/stutter | Capture interval p50/p95/p99, frame gap count and sizes | `yav_probe capture-window --json` | Probe JSON (`interval_stats`, `gaps`, `gap_count`) |
| Boot/wake/start time | Wall time from launch, wake or restore to first successful probe/request | Host stopwatch plus probe output | Workload log |
| Disk/reflink | Image/snapshot size, clone time, allocated disk delta, shared extents | Host filesystem tools | Workload log |
| AX/SCStream/MCP tasks | Per-call latency, tree sizes, alias pass/fail, task wall time and token consumption | `yav_probe --json` plus client/agent logs | Task results |
| CoW fork (Linux) | PSS/RSS delta per forked idle worker, shared vs private pages, fork time | `/proc/<pid>/smaps_rollup`, `host-sample` | Fork benchmark log |

## Scenarios and provisional budgets

All values below are **targets to verify**, not measured results. Calibrate
budgets from a recorded baseline, write the chosen threshold into the run
check file before measuring, and never tighten a threshold after seeing the
result.

| Scenario | Gate | Metrics | Forecast target / provisional budget (verify) |
| --- | --- | --- | --- |
| Stock idle baseline | 0 | Guest memory, RSS sum, process count, swap, VRAM, launchd, host working set | Idle guest around 2-3 GiB plus host QEMU/launcher around 0.5-0.8 GiB, roughly 3.6-5.7 GiB combined; idle VRAM around 200-400 MiB |
| Service trim (`minimal`, `webkit`, `swift`, `full`) | 0 | Same as baseline plus `disabled_count` | `launchd.disabled_count` rises by the effective profile labels; guest memory/RSS sum should decrease or at least not regress. Trim has been observed to cut memory up to about 4.4x on other platforms; treat 4.4x as an upper-bound reference, not a promise. Retest per profile and macOS release |
| Cryptexd / `__DATA_CONST` duplicates | 0-2 | `cryptexd.data_const_dirty_bytes`, cryptex-backed subset | Duplicate regions may add about 50-90 MiB per process; measure per target process and keep raw `vmmap` output |
| Paused + balloon | 1 | Host QEMU working set/RSS, guest memory/swap, capture stutter | Combined total forecast around 3.0-3.7 GiB; candidate acceptance threshold: host working set drops by at least 10% and at least 256 MiB against paused-idle baseline (calibrate from baseline) with zero stutter-kill events |
| Hibernated | 1 | Host QEMU working set, host CPU, wake latency, guest state | Host working set near 0 (target below 50 MiB or process exit), host CPU around 0% over a 10 s window, wake forecast around 4-6 s; fail if wake exceeds 6 s or guest state/services are broken |
| Active browser + agent session | 1-2 | Guest memory/RSS sum, VRAM, frame latency/stutter, cryptex regions, AX/MCP task time and tokens | VRAM and memory rise with workload; keep zero capture gaps above the probe threshold (`max(2 x frame interval, 100 ms)`), AX/MCP p50 latency and token use within +20% of recorded baseline (candidate) |
| CoW fork on Linux | 3 | Incremental PSS/RSS per forked worker, shared pages, fork time | Candidate target: incremental PSS per idle worker at or below 25% of its standalone RSS; calibrate after the first baseline and verify shared pages stay shared |
| Disk/reflink and cold start | 3 | Clone wall time and allocated bytes vs full copy; boot/restore time to ready | Reflink/CoW clone should be near-constant time and space compared with a full copy; snapshot restore should be no slower than cold boot for the same image (verify and record both) |

## Raw guest snapshot files

`parse-guest` reads one directory per guest sample. Documented file names:

- `vm_stat.txt` (required): `vm_stat` output.
- `sysctl.txt` (required): `sysctl hw.memsize vm.swapusage` output.
- `ps.txt` (required): `ps -axo pid,rss,vsz,comm` output (RSS/VSZ in KiB).
- `ioreg.txt` (optional): filtered `ioreg -l -w 0` VRAM/GPU lines.
- `vmmap-cryptexd.txt` (optional): `vmmap` output for cryptexd filtered to
  `__DATA_CONST|cryptex` (preferred source when present).
- `vmmap-summary.txt` (optional): `vmmap -summary` output for cryptexd (fallback
  source; reported numbers may be region totals rather than per-region dirty).
- `disabled.txt` (optional): `launchctl print-disabled system` output.

Missing optional files produce warnings and `null` metrics, never a crash.
Malformed numeric lines are skipped with warnings; present required files that
are malformed still produce a report with warnings and unavailable fields.
Missing required files or an invalid raw directory exit nonzero with a clear
error.

## Live guest collection procedure

Run inside the macOS guest (admin shell) for each sample directory
`<snapshot>`. This is the command list printed by
`python yav/guest/trim/service_trim.py --audit`:

```sh
mkdir -p "$SNAPSHOT"
vm_stat > "$SNAPSHOT/vm_stat.txt"
sysctl hw.memsize vm.swapusage > "$SNAPSHOT/sysctl.txt"
ps -axo pid,rss,vsz,comm > "$SNAPSHOT/ps.txt"
ioreg -l -w 0 | grep -E 'IOAccelerator|VRAM|IOGPU|Paravirt' > "$SNAPSHOT/ioreg.txt"
CRYPTEX_PID=$(pgrep -x cryptexd | head -n 1)
if [ -n "$CRYPTEX_PID" ]; then
  vmmap "$CRYPTEX_PID" | grep -E '__DATA_CONST|cryptex' > "$SNAPSHOT/vmmap-cryptexd.txt"
  vmmap -summary "$CRYPTEX_PID" > "$SNAPSHOT/vmmap-summary.txt"
fi
launchctl print-disabled system > "$SNAPSHOT/disabled.txt"
```

If cryptexd is absent, omit the two vmmap files; the parser warns and leaves
the cryptex metric `null`. For per-process `__DATA_CONST` duplicate checks,
capture `vmmap <pid> | grep -E '__DATA_CONST|cryptex'` for each process under
test as well and keep those raw files with the run.

On the host, sample the QEMU and launcher processes (match names
case-insensitively; `--name` is repeatable and accepts names with or without
`.exe`):

```sh
python yav/bench/resource_bench.py host-sample \
  --name qemu-system-aarch64 --name launcher \
  --samples 3 --interval 30 --json > host-baseline.json
```

Substitute the actual launcher executable name, or use `--pid` for an exact
process. `host-sample` reports per-sample values plus median/mean/min/max in
`summary` and per-process `metrics`.

## Gate 0 procedure (service trim)

1. **Prepare.** Start from a clean guest snapshot. Record the macOS build
   (`sw_vers`), host/engine/launcher versions, boot/settle time, and the
   SHA-256 of every plist used. Leave the guest idle: no capture, file transfer
   or agent task in flight during sampling.
2. **Baseline samples (median of 3, 30 s apart).** Collect the raw guest files
   three times into `runs/baseline-1`, `runs/baseline-2`, `runs/baseline-3`,
   waiting 30 s between collections after the same settle interval. For each:

   ```sh
   python yav/bench/resource_bench.py parse-guest \
     --raw runs/baseline-1 --out runs/baseline-1.json
   ```

   Keep all raw files. Select the median sample by `guest.ps.rss_sum_bytes`
   (or compare all three against the after runs) rather than cherry-picking the
   best sample. Collect host samples with the same 30 s cadence.
3. **Generate the plist on the host.** Choose `minimal`, `webkit`, `swift` or
   `full` and inspect labels with
   `python yav/guest/trim/service_trim.py --list-profiles`. Profiles are
   cumulative tiers: `minimal` covers update checks, media analysis and cloud
   sync; `webkit` adds indexing/suggestions; `swift` adds telemetry, location,
   Siri/assistant, Apple Intelligence, background learning and push/messaging;
   `full` is the union with continuity/AirPlay, media, home/weather, Time
   Machine, App Store and other optional agents. Protected core session,
   network, audio, security and accessibility labels are never emitted, and
   labels absent on a given macOS release are ignored by launchd. Generate XML:

   ```sh
   python yav/guest/trim/service_trim.py --profile minimal --dry-run > disabled.plist
   ```

   If merging with the guest's current `disabled.plist` (copy it out first),
   pass `--existing <file>` so unrelated entries are preserved.
4. **Install in the guest as root.** Back up the original, install the new
   file, keep owner `root:wheel` and mode `0644`, then reboot:

   ```sh
   cp /var/db/com.apple.xpc.launchd/disabled.plist /var/db/com.apple.xpc.launchd/disabled.plist.bak
   cp disabled.plist /var/db/com.apple.xpc.launchd/disabled.plist
   chown root:wheel /var/db/com.apple.xpc.launchd/disabled.plist
   chmod 0644 /var/db/com.apple.xpc.launchd/disabled.plist
   reboot
   ```

5. **Re-measure after reboot.** Wait the same settle interval, collect three
   guest snapshots 30 s apart into `runs/<profile>-1..3`, sample host memory
   again, and parse each directory to JSON.
6. **Compare and check.** Write a run check file (thresholds chosen and
   recorded before the run). Example:

   ```json
   {
     "checks": [
       {"metric": "guest.launchd.disabled_count", "direction": "increase", "min_delta": 1},
       {"metric": "guest.ps.rss_sum_bytes", "direction": "decrease", "min_percent": 3},
       {"metric": "guest.memory.swap_used_bytes", "max": 0},
       {"metric": "guest.gpu.vram_bytes", "max": 1073741824}
     ]
   }
   ```

   Compare the median baseline report with the median trimmed report:

   ```sh
   python yav/bench/resource_bench.py compare \
     --before runs/baseline-median.json --after runs/minimal-median.json \
     --check runs/gate0-checks.json --json
   ```

   Record the delta and percent change for every metric, not only checks. A
   profile may legitimately show no memory change on a given macOS release; the
   raw logs decide. Do not claim a win without before/after raw logs.
7. **Revert.** Restore `disabled.plist.bak` (or the original file), reboot, and
   confirm the baseline returns within measurement noise. Archive raw
   directories, parsed JSON, host samples and check files.

Gate 0 acceptance: compare exits 0 on the recorded checks, `disabled_count`
reflects the labels launchd actually recorded, required session services still
work, host working set has not regressed, and the raw evidence is archived.

## Gate 1: pause/balloon and hibernate

### Pause + balloon

1. Measure idle baseline host working set and guest vm_stat/swap with the Gate
   0 procedure.
2. Pause the guest workload and engage the memory balloon; let it settle.
3. Sample host memory with `host-sample` (median of at least 3 samples) and
   collect a guest snapshot; compare against baseline.
4. Candidate acceptance thresholds (targets, verify against baseline): host
   QEMU working set drops by at least 10% and at least 256 MiB, combined
   footprint approaches the 3.0-3.7 GiB forecast range, swap used does not grow
   unbounded, and guest stays responsive.
5. **Stutter kill-switch.** While the balloon is engaged, run a 60 s capture
   and input soak (`yav_probe capture-window --seconds 60 --fps 60 --json` plus
   `alias-test` and representative AX/input calls). The kill-switch triggers if
   any frame gap exceeds the probe threshold `max(2 x frame interval, 100 ms)`,
   if a capture/AX/input call returns an error or exceeds 2x its baseline
   latency (candidate), or if the soak times out. On trigger, balloon pressure
   must release automatically and host working set must recover; acceptance
   requires zero trigger events.

On hosts where the guest-driver balloon path is unavailable or hangs (the
`AppleVirtIOBalloon` tests on Windows WHPX did), the measured pause/reclaim
path is: QMP `stop`, QMP HMP `reclaim-zero` (zero-page discard plus
working-set trim from `patches/qemu/0002`/`0003`), sample host working set and
CPU, trigger the soak, and QMP `cont`. The recorded Gate 1 run below uses
this path; the private/commit charge stays pagefile-backed while the resident
working set drops to near zero.

#### Host-side reclaim primitive (pre-balloon benchmark)

The guest balloon kext (`YavBalloon`) and its QEMU hand-off are not wired up
yet. Until they are, `yav/bench/reclaim_bench.py` benchmarks only the host
reclaim primitive that the balloon's returned pages will use:

```sh
python yav/bench/reclaim_bench.py --json
python yav/bench/reclaim_bench.py --method discard --json   # Windows comparison
python yav/bench/reclaim_bench.py --list-primitives
```

- **Windows default** (`mem-reset`): `VirtualAlloc(addr, size, MEM_RESET,
  PAGE_READWRITE)` followed by `VirtualUnlock(addr, size)`. `MEM_RESET` alone
  marks the pages but does not trim the working set; the paired
  `VirtualUnlock` triggers the trim and returns `FALSE` with
  `ERROR_NOT_LOCKED` (158) for pages that were not `VirtualLock`ed, which the
  benchmark records as expected. `MEM_RESET` leaves contents undefined (not
  zeroed) and keeps pages committed, so private bytes/PagefileUsage stay flat
  while working set drops. `DiscardVirtualMemory` (`--method discard`) is
  measured only for comparison.
- **Linux default** (`madvise`): private anonymous `mmap` followed by
  `madvise(addr, size, MADV_DONTNEED)`; pages drop immediately and read back
  as zero on next access.
- **Output** (`yav.bench.reclaim.v1`): per-round before/after resident bytes
  (working set on Windows, `VmRSS` on Linux), dropped bytes and percent, peak,
  API return codes, median summary and `success`. Exit 0 only when every
  round's reclaim call and post-reclaim read/write check pass and the median
  drop meets `--min-drop-percent` (default 20%); exit 1 otherwise; exit 2 on
  usage or unsupported platform/primitive.
- **Live Windows host check** (32 MiB, 3 rounds, one run): working set dropped from
  54,800,384 to 21,245,952 bytes (median drop 33,554,432 bytes, 61.23%) with
  private bytes unchanged at 46,821,376; the `DiscardVirtualMemory`
  comparison dropped 61.29%. This is a host-side sanity check of the reclaim
  call only: it does not show guest memory returned by a balloon or a real
  QEMU VM working-set drop. Gate 1 acceptance still depends on `YavBalloon` +
  QEMU integration and the host-sample procedure above.

#### Balloon trigger and stutter policy (pre-kext)

The host-side scheduler that will drive the balloon is locked down before the
kext/QEMU hand-off exists in `yav/bench/balloon_policy.py` (stdlib only):

- **Triggers:** inflate only when the guest is idle for at least 15 s, when
  host/guest memory pressure crosses the configured free-ratio threshold (10%
  default), or on a bounded pre-QMP-stop request. Steps are capped (64 MiB
  default), the balloonable ceiling is capped (512 MiB default), and a 10 s
  cooldown prevents repeated inflation.
- **Stutter kill-switch:** any frame gap above `max(2 * frame_interval, 100 ms)`
  while pages are held or within the 10 s window after a reclaim latches a
  persistent restricted mode: held pages are released (`deflate`), active
  pressure requests are blocked (`stutter_restrict`), and only idle/pre-stop
  reclaim remains allowed until an explicit reset.
- **Decisions and metrics:** ticks return `hold`/`inflate`/`deflate` with a reason
  token; `--scenario FILE` or `--builtin all --json` emits the
  `yav.bench.balloon_policy.v1` timeline and summary (inflated/deflated bytes,
  pressure/idle/pre-stop counts, blocked attempts, latch). Thresholds are
  configurable placeholders until live balloon/QEMU measurements calibrate
  them; 65 deterministic tests cover thresholds, caps, cooldown, stutter latch
  reset and CLI schema/exit codes.

### Hibernate

1. Record running guest state and service checks (window list, a capture, an AX
   dump) before hibernating.
2. Hibernate the guest; sample host QEMU working set and CPU over a quiet 10 s
   window. Forecast targets to verify: working set near 0 (below 50 MiB or
   process exit) and CPU around 0%.
3. Measure wake latency from the wake command to the first successful guest
   probe. Forecast wake 4-6 s; fail if it exceeds 6 s or the guest does not
   answer.
4. After wake, repeat the pre-hibernate checks (windows, capture/alias, AX) and
   confirm guest memory metrics match the pre-hibernate snapshot within noise.
   Record any state loss as a failure, not as noise. Where the graphics device
   refuses a disk-persisted snapshot on the host (as in the recorded run
   below), record a stopped VM with the working set trimmed in place as the
   validated fallback and call out that it is not a process-exit disk
   snapshot; its working-set, CPU, wake-latency and state-preservation targets
   are checked the same way.

## Gate 2: AX, SCStream and MCP task benchmarks

Use the Gate 0 idle measurement as the environmental baseline and record
macOS build, window size, frame rate and permission state with every run.

```sh
./yav_probe windows --json
./yav_probe capture-window <windowID> --seconds 10 --fps 60 --json
./yav_probe alias-test <windowID> --frames 120 --fps 60 --json
./yav_probe ax-dump --pid <pid> --max-depth 6 --max-nodes 400 --json
./yav_probe ax-menu --pid <pid> --json
./yav_probe ax-press --pid <pid> --role AXButton --title "OK" --json
./yav_probe ax-resize --pid <pid> --width 1280 --height 800 --json
./yav_probe bg-input --pid <pid> --kind key --keycode 36 --json
```

Check exact flags with `./yav_probe --help` and the guest README.

- **SCStream:** capture interval p50/p95/p99, gap count and gap durations from
  the probe JSON; first-frame latency measured externally. Candidate budget:
  zero gaps above the probe threshold and p95/p99 no worse than the recorded
  baseline by more than 20% (calibrate from baseline).
- **IOSurface/Metal alias:** `alias-test` must report `ok: true`,
  `alias_failed: 0`, `cpu_copy_performed: false`, and the expected pool depth.
- **AX:** wall time per `ax-dump`/`ax-menu`/`ax-press`/`ax-resize`/`bg-input`
  call, node/child counts, and success flags. Candidate budget: p50 latency
  within +20% of baseline, zero permission or timeout regressions.
- **MCP tasks:** per task, record wall time, request/response counts and token
  consumption from client logs. Candidate budget: task time and tokens within
  +20% of the baseline run; record failures and retries separately.

Every Gate 2 run keeps its probe JSON, task log excerpts and computed summary
together so latency/token changes can be tied to the exact build.

## Gate 3: Linux CoW fork and disk/reflink benchmarks

- **CoW fork:** start a warmed worker process, record baseline
  `/proc/<pid>/smaps_rollup` (`Pss`, `Private_*`, `Shared_*`, `Anonymous`) and
  `host-sample --pid`. Fork N (for example 16) idle workers, recording fork
  wall time, per-worker incremental PSS/RSS, shared pages, and parent growth.
  Candidate target: incremental PSS per idle worker at or below 25% of its
  standalone RSS (calibrate after the first baseline). Fail if memory is copied
  eagerly, the parent footprint doubles, or workers swap.
- **Disk/reflink and boot/start:** measure a full image/snapshot copy against a
  reflink/CoW clone of the same base (wall time, allocated bytes, shared
  extents). Reflink clone time and allocation should stay near constant versus
  a full copy. Measure cold boot and snapshot restore wall time to the first
  successful ready probe; record both and set a regression budget after the
  baseline.

## `yav/bench` command reference and CI guard

Run from the repository root (standard library only; no third-party deps):

```sh
# Normalize one raw guest snapshot; required files are vm_stat/sysctl/ps.
python yav/bench/resource_bench.py parse-guest --raw DIR --out guest.json

# Compare two reports; optional checks exit 0 on pass and 1 on failure.
python yav/bench/resource_bench.py compare --before before.json --after after.json --check checks.json --json

# Sample host memory for pids/names or the current process.
python yav/bench/resource_bench.py host-sample --pid PID --samples 3 --interval 1 --json
python yav/bench/resource_bench.py host-sample --name qemu-system-aarch64 --samples 3 --interval 30 --json

# Convenience benchmark of the current Python process.
python yav/bench/resource_bench.py bench --samples 5 --interval 0.2 --json

# Gate 2 task reports: normalize probe JSON, parse MCP JSONL, compare +-20%.
python yav/bench/task_bench.py probe --manifest probe-manifest.json --out probe.json
python yav/bench/task_bench.py mcp --file transcript.jsonl --out mcp.json
python yav/bench/task_bench.py compare --baseline baseline.json --candidate candidate.json --json
```

`task_bench.py` emits `yav.bench.tasks.v1` reports. Probe manifests
list `kind` and `file` entries plus optional external `elapsed_ms` and
`exit_code`; capture percentiles come from `stats.wall_intervals_ms` or
`stats.pts_intervals_ms`, alias checks require a successful no-copy aliasing
summary, and AX/input calls compare p50 wall time. MCP transcripts are JSONL
JSON-RPC records; per-task markers can carry `task`, `ts_ms`, `elapsed_ms`,
request/response counts and token usage, while token estimates fall back to
`ceil(response_chars / 4)`. Compare enforces zero capture gaps above the probe
threshold, alias correctness, AX p50 and MCP time/token regressions within the
configured percentage (default 20%), and exits 0 on pass, 1 on a regression or
runtime error, and 2 on usage/config errors.

Exit codes for the resource harness: `0` success, `1` runtime/check failure, `2`
usage or invalid check configuration. Report schemas: `yav.bench.guest.v1`,
`yav.bench.compare.v1`, `yav.bench.host.v1`, `yav.bench.bench.v1`.

Check rule semantics:

- `min`/`max` bound the after value.
- With `direction` (`decrease` or `increase`), movement must be in that
  direction; `min_percent`/`max_percent` and `min_delta`/`max_delta` bound the
  progress magnitude in that direction.
- Without `direction`, percent/delta bounds apply to the signed change
  (`after - before`, percent relative to `|before|`).
- A metric missing from either report or non-numeric fails the check with an
  explicit reason. A percent rule against a zero baseline fails cleanly.

Host sampling notes: Windows uses ctypes `OpenProcess` + `GetProcessMemoryInfo`
(working set, peak working set, private/commit `PagefileUsage`, page faults);
Linux reads `/proc/<pid>/status` (`VmRSS`, `VmHWM`, `RssAnon`, `VmSize`,
`RssFile`, `VmSwap`). `rss_bytes` mirrors `working_set_bytes` for cross-platform
comparison. Name lookup matches executable basenames case-insensitively
(including a missing/extra `.exe` and interpreter version suffixes). Sampling
other processes can fail with permissions; such errors are recorded per
process.

Deterministic CI tests (no macOS VM required; run on Windows and Linux):

```sh
python -m unittest discover -s yav/bench -v
python -m ruff check yav/bench
python -m compileall yav/bench
```

The tests cover synthetic realistic guest fixtures (all parsers, units,
missing optional files, malformed lines), every compare rule passing and
failing, missing metrics, host sampling of the current process including
aggregation and name lookup, the `bench` command, and CLI help/errors. CI
should run these alongside the existing guest trim tests; live guest runs are
required for real measurements.

Limitations: synthetic fixtures cannot cover every macOS release's output
variation, so unknown lines are skipped with warnings and raw files are kept;
`host-sample` does not collect CPU percentages, frame timing or disk metrics
(those are recorded separately in the procedures above); `host-sample` supports
Windows and Linux hosts only; the `vmmap-summary.txt` fallback reads the
third size column after `__DATA_CONST` (dirty size) and ignores the trailing
region count, but full `vmmap` output with bracketed
virtual/resident/dirty/swap columns is still preferred.

## Recorded live run (2027-01-01)

A first live run in a macOS 26.7.3 (build 25G342) x86_64 guest with 4 vCPUs and
8 GiB RAM under the Stream `app_windows` profile (headless QEMU with the
reims-gpu virtual device) verified the harness and the Gate 0 probe end to end.
The guest had 16 restored application windows and is therefore a noisy
development baseline, not a clean-snapshot baseline; values are directional.

- Probe permissions were granted to Terminal in System Settings (Screen &
  System Audio Recording and Accessibility). After Terminal was reopened:
  `windows` returned 1 display and 67 windows with Screen Recording and
  Accessibility trusted; `ax-menu` returned top-level menus Apple, Terminal,
  Shell, Edit, View, Window and Help with full menu item trees; `ax-press`
  activated Terminal's "New Window" menu item (`performed=true`, AX error
  success); `ax-resize` set position and size (`settable=true`, AX error
  success, before 877x499 at (184, 30), after 1003x499 at (100, 100));
  `bg-input` resolved `SLEventPostToPid` from SkyLight and called it
  (`available=true`, `called=true`, 2 events, effect not asserted).
- Raw window capture (`capture-window`) collected 32BGRA frames at 877x499 with
  `showsCursor=false`, `ignoreShadowsSingleWindow=true`, `queueDepth=3`,
  `capturesAudio=false`; a 4 s static window run delivered 3 frames in a
  36.5 ms span with one distinct checksum, zero gaps and no further frames
  while idle. An occluded window (1920x924, mean luma ~254) also captured
  frames. The `alias-test` mode aliased 3/3 IOSurface-backed frames to
  `bgra8Unorm` `MTLTexture` via `CVMetalTextureCache` (`pool_depth_target=3`,
  `max_concurrent_alias_textures=3`, 3 unique surfaces, no copy, no failures).
- `windows` compared ScreenCaptureKit frames with `CGWindowList` bounds for
  all 67 windows: zero nonzero deltas and `shadow_margin_detected=false`
  everywhere, so no 75 pt transparent shadow margin was observed on this
  guest/release (treat the margin as unconfirmed until seen on a real release).
- Resource snapshot before trim: 550 processes, RSS sum 6774.4 MiB, free RAM
  40.2 MiB, active 3168.6 MiB, inactive 2928.4 MiB, wired 1253.6 MiB,
  compressor 0, swap 0; GPU `VRAM,totalMB=4218`, `vramFreeBytes=15 MiB`, used
  4203 MiB; launchd disabled 3; cryptexd `__DATA_CONST` dirty 4096 B; host
  QEMU working set median 9021.3 MiB (private 2719.7 MiB), launcher 176.3 MiB.
- After installing the `minimal` profile (7 labels, without `--existing`
  merge) and rebooting: 524 processes (-26), RSS sum 6376.2 MiB (-398.2 MiB,
  -5.9%), free RAM 73.5 MiB, active 2930.4 MiB, disabled 7; VRAM and cryptexd
  `__DATA_CONST` unchanged; host QEMU working set 8981.2 MiB (private
  2562.8 MiB). The original `disabled.plist` was restored with a matching
  SHA-256 afterward.
- `stream pause` (QMP stop) left QEMU working set unchanged (9021.3 to
  9021.1 MiB) and private bytes unchanged, confirming that automatic balloon
  reclaim is still needed (Gate 1).

### Gate 0 clean trim re-measurement (2027-01-01)

A second, cleaner Gate 0 measurement used the merged `minimal` profile
(`--profile minimal --existing`, 25 candidate entries) in the same macOS
26.7.3 x86_64 guest (4 vCPUs, 8 GiB RAM) on a Windows WHPX host:

- Baseline (three 30 s-spaced guest snapshots; 30 s host samples): 488-492
  processes, RSS sum median 6,151,430,144 B (range 6,151,430,144-6,165,733,376
  B), launchd disabled count 3, swap used 0, total VRAM 4,422,893,568 B, free
  VRAM 15,728,640 B, cryptexd `__DATA_CONST` dirty 4096 B; host QEMU working
  set median 9,374,552,064 B.
- After installing the merged profile, rebooting and disabling user agents:
  launchd recorded 19 disabled entries (not 25; launchd pruned six
  SIP-protected system labels and refused bootout of protected agents with
  error 150), 499-500 processes, RSS sum median 6,157,070,336 B (+5,640,192 B,
  +0.0917%), swap 0, VRAM and cryptexd unchanged; host QEMU working set median
  9,389,748,224 B (+0.16%). User agents such as media analysis, photo
  analysis and Bird still ran.
- The pre-recorded comparison checks passed (exit 0): disabled count increased
  by at least 1, RSS sum changed by at most 1%, swap stayed 0, and VRAM stayed
  below 4,831,838,208 B. The trim produced no meaningful memory reduction on
  this macOS release; raw before/after directories and host samples are
  archived with the run. The original `disabled.plist` and
  `disabled.501.plist` were restored to their original SHA-256 values and the
  guest rebooted.

### Gate 0 full-profile trim measurement (2027-01-02)

The `minimal` profile only changes a handful of background services and left
the large idle consumers running. A full-profile run paired the expanded
`full` profile (166 candidate labels, including widget, wallpaper and input
menu extras) with the post-boot stop pass (`yav/guest/trim/post_boot_stop.sh`,
run by a local LaunchDaemon): launchd prunes overrides for many SIP-protected
Apple jobs and refuses `launchctl bootout` with error 150, so the stop pass
kills the optional agents and widget extensions that remain loaded while
never touching session, window, input, security or accessibility services.

A fresh control on the same macOS 26.7.3 x86_64 guest produced three 30 s
guest snapshots of 483, 500 and 487 processes (median 487) with RSS sums of
5,876,903,936, 5,911,445,504 and 5,833,830,400 B (median 5,876,903,936 B,
5606.4 MiB), swap 0, VRAM 4,422,893,568 B and host QEMU working-set median
9,235,333,120 B. After installing the full profile and post-boot stop pass
and rebooting, three 30 s snapshots measured 473, 446 and 455 processes
(median 455, -32) and RSS sums of 5,583,147,008, 5,190,991,872 and
5,274,107,904 B (median 5,274,107,904 B). That is a **-602,796,032 B
(-10.26%) RSS reduction** against the fresh control (and -877,322,240 B,
-14.26%, against the archived earlier baseline of 6,151,430,144 B); host QEMU
working-set median was 9,225,261,056 B (-0.11%, no regression), swap stayed 0,
VRAM stayed unchanged, and the system disabled count was 4 (the original 3
plus the accepted `com.apple.corespeechd.system` override). The previously
recorded checks passed against the archived baseline (disabled count 3 -> 4,
RSS not regressed, swap 0, VRAM under budget).

The full-profile session still passed the core checks: `windows`, `ax-menu`,
2 s Terminal capture (3 frames, 0 gaps, p95 25.976 ms) and `alias-test` all
exited 0 with no copy, and the guest stayed responsive. Raw snapshots,
host samples and probe outputs are archived with the run; the original
`disabled.plist` / `disabled.501.plist` and the removed helper restore the
control state.

### Gate 1 live reclaim and hibernate measurement (2027-01-02)

- **Balloon device:** attaching `AppleVirtIOBalloon` (the macOS guest driver)
  succeeded and the device matched, but every QMP `balloon` target tested
  (1 GiB and 64 MiB) wedged QMP and made QEMU spin; the VM had to be
  force-killed. The guest-driver balloon path is not usable as-is.
- **Windows host reclaim primitive:** `yav/bench/reclaim_bench.py` passed live
  on Windows (32 MiB: working set 54,800,384 to 21,245,952 B, 61.23% median
  drop; `DiscardVirtualMemory` comparison 61.29%; private bytes unchanged).
  QEMU patch 0002 routes Windows RAM discard through `DiscardVirtualMemory`
  (with a `MEM_RESET` + `VirtualUnlock` fallback), and patch 0003 adds the
  stopped-VM HMP `reclaim-zero [min_kb]` command that scans guest RAM for
  all-zero runs of at least 256 KiB and then trims QEMU's working set with
  `SetProcessWorkingSetSize(GetCurrentProcess(), -1, -1)`. The scan alone
  discarded 1.55 GB but left the working set near 9.15 GB because pages were
  still referenced by device views of the shared RAM section; the final
  working-set trim releases those resident pages. The earlier page-by-page
  discard attempt stalled QMP for minutes and is fixed by the 256 KiB minimum
  run threshold.
- **Paused reclaim live measure:** with the final CI-built patched engine and
  the full-profile guest workload (Terminal and Safari WebGL), QMP `stop`
  showed a paused QEMU working-set median of 9,421,645,824 B. `reclaim-zero`
  completed with `discarded 1,512,591,360 bytes in 369,285 pages (runs at least
  256 KiB), working set trimmed`; the paused working-set median fell to
  9,379,840 B (**-9,412,265,984 B, -99.90%**), below the 50 MiB target. QEMU
  CPU-time delta over the next quiet 10 s was 0.016 s (~0.16% of one core).
  After `cont`, the next guest heartbeat arrived in **316 ms** (<6 s) and
  guest state/services stayed intact.
- **Stutter kill-switch soak:** after resume, a 60 s capture-window run on the
  Safari WebGL window delivered 3 frames with `gap_count=0`, empty `gaps`, and
  p95 wall interval 30.139 ms against a same-session 14.853 ms baseline (below
  the 100 ms gap threshold); `alias-test` passed 3/3 with `alias_failed=0` and
  `cpu_copy_performed=false`; 25 representative `ax-dump`/`ax-menu`/`ax-press`/
  `ax-resize`/`bg-input` calls all exited 0 with maximum latency ratios between
  1.14x and 1.65x of same-session baseline (all below the 2x kill-switch
  threshold), and zero kill-switch events occurred. Guest swap remained 0.
- **Disk-persisted hibernate caveat:** `reims-ctl suspend` still refuses a
  Windows host and QMP stopped-VM migration is still refused by the virtual
  graphics device while guest GPU objects hold no-copy buffers (and by the
  NVIDIA driver on the upstream-pinned engine). The validated Gate 1 mode is
  therefore a stopped VM whose zero pages are discarded and whose working set
  is trimmed in place, not a process-exit snapshot written to disk; it meets
  the recorded working-set, CPU, wake-latency and state-preservation targets
  while the QEMU process and its pagefile-backed commit stay alive.

### Gate 2 live probe and MCP tasks (2027-01-01)

Both live probe and MCP baselines were compared against a candidate build
using `yav/bench/task_bench.py` with fixed +20% budgets, zero capture-gap and
alias correctness rules; both comparisons exited 0:

- **Probe:** a 10 s, 60 fps Safari WebGL window capture at 1056x759 delivered 3
  frames with 2 distinct checksums, 0 gaps and wall interval p50/p95/p99 of
  15.079 ms; `alias-test` passed 3/3 frames with `alias_failed: 0`, 3 unique
  surfaces, max 3 concurrent alias textures and `cpu_copy_performed: false`;
  `ax-dump`, `ax-menu`, `ax-press`, `ax-resize` and `bg-input` each ran five
  repeats. The combined manifest comparison evaluated 126 checks and passed
  (`passed: true`).
- **MCP:** a live MCP JSONL transcript against the launcher's `--mcp` mode
  measured `mcp_initialize` at 31.611 ms baseline / 16.288 ms candidate
  (235,086 response characters, 58,772 estimated tokens) and
  `mcp_local_tools` at 531.403 ms / 530.621 ms (903,720 characters, 225,930
  estimated tokens, 160 requests, 0 errors); the comparison passed.
- The capture delivered only 3 frames over 10 s despite the WebGL animation,
  so frame-density evidence is weak even though the interval/gap checks
  passed; keep the raw transcript and probe JSON with the run.
