# Changelog

All notable changes to Reims Studio are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## Process

- `Unreleased` collects user-visible changes as they land. Add an entry in the
  same pull request that changes behaviour; a change without an entry is
  incomplete.
- A release moves the `Unreleased` entries under `## [<version>] - <date>` and
  keeps the file exactly as it will be published in the repository.
- GitHub release notes for the launcher are generated from `v<version>` tags by
  `.github/workflows/release-app.yml`; they are a summary, this file is the
  record. Engine notes are generated per channel by `scripts/make_changelog.py`
  and published with the `engines-<channel>` release, not here.
- Versions are compared by tag, so the tag must be `v<major>.<minor>.<patch>`
  without a second `v`.

## Unreleased

### Added

- Independent `yav/` workspace inside the repository (excluded from the root workspace) with the `yav-proto` Gate 0 contract: a versioned envelope plus bounded serde models for `session`, `ax`, `input`, `surface` metadata (BGRA/IOSurface metadata only, no guest H.264/HEVC) and `files`/`clipboard`; architecture guards fail if `yav/` references studio crates or a studio crate depends on `yav`.
- Resource measurement plan and benchmark harness in `yav/`: `yav/VALIDATION.md` documents the Gate 0–3 metric inventory, forecast targets to verify, raw guest snapshot collection and acceptance/kill-switch criteria; `yav/bench/resource_bench.py` (stdlib only) parses guest snapshots (`vm_stat`, `sysctl`, `ps`, filtered `ioreg`, `vmmap`/cryptexd `__DATA_CONST`, `launchctl print-disabled`) into normalized JSON, compares before/after reports with pass/fail budget checks, and samples host process RSS/working set/private bytes on Windows and Linux (`host-sample`, `bench`). 41 deterministic benchmark tests run in CI alongside the trim helper tests; Python tests are not mapped in `tests/regressions.tsv` because that registry scans Rust tests.
- Gate 0 guest diagnostics: `yav/guest/yav_probe.swift` (built as a universal arm64e/x86_64 macOS CLI by `.github/workflows/build-yav-probe.yml`) reports ScreenCaptureKit windows/displays with CGWindowList frame-delta measurements, captures one window as raw 32BGRA with `ignoreShadowsSingleWindow`, `showsCursor=false`, `queueDepth=3` and no video encode, dumps the Accessibility tree/menu bar, performs `AXPress`/`AXResize` and posts background input via dynamically resolved `SLEventPostToPid`; `yav/guest/trim/service_trim.py` generates or merges `disabled.plist` service-trim profiles with overwrite protection and an audit recipe. Python tests cover the trim helper; the Swift probe is compiled in CI.
- Host-side balloon trigger policy and stutter kill-switch simulator for Gate 1: `yav/bench/balloon_policy.py` (stdlib only) inflates only on 15 s idle, host/guest pressure (10% free-ratio default), or bounded pre-QMP-stop; steps are capped at 64 MiB with a 512 MiB ceiling and 10 s cooldown; a frame gap above `max(2×frame_interval, 100 ms)` while pages are held or within 10 s of a reclaim latches persistent restricted mode, releases held pages and blocks active pressure reclaim while idle/pre-stop stays allowed. `--scenario`/`--builtin all --json` emits `yav.bench.balloon_policy.v1` timelines and summaries; 65 deterministic tests cover thresholds, caps, latch/reset and CLI exit codes. Thresholds remain configurable placeholders pending kext/QEMU integration.
- Host-side memory reclaim benchmark for Gate 1: `yav/bench/reclaim_bench.py` (stdlib only) allocates and touches an anonymous buffer, measures process resident memory, invokes the platform reclaim primitive (`VirtualAlloc(MEM_RESET)` + `VirtualUnlock` on Windows; `mmap` + `madvise(MADV_DONTNEED)` on Linux), verifies reuse and reports per-round/median drops with a configurable threshold and JSON schema; 41 deterministic tests plus Windows live checks cover the drop (32 MiB: 54.8 MB → 21.2 MB working set per round, private bytes unchanged; `DiscardVirtualMemory` measured for comparison). It validates the host primitive only; guest balloon/QEMU integration remains Gate 1.
- Guest service-trim profiles expanded for Gate 0 in `yav/guest/trim/service_trim.py` from a live macOS 26.7.3 launchd label snapshot (`live_26_7_3_labels.txt`): `minimal` 22, `webkit` 49, `swift` 87, `full` 166 candidate labels in purpose groups, with 84 core session/security/network/audio/power/accessibility labels protected and disjointness enforced; merging with an existing `disabled.plist` preserves unrelated entries (verified with the guest's original 3-entry file → 90 entries for `swift`). The `full` profile also ships `post_boot_stop.sh` and `yav-service-trim.plist` for optional widget/wallpaper/input/agent processes that launchd refuses to unload under SIP. 29 trim tests run in CI.
- Gate 0 Swift probe live verification (macOS 26.7.3 x86_64 guest under the Stream profile): after granting Terminal Screen Recording and Accessibility, `windows` returned 1 display and 67 windows with no ScreenCaptureKit/CGWindowList frame delta (no 75 pt shadow margin observed), `capture-window` delivered raw 32BGRA frames at `showsCursor=false`/`ignoreShadowsSingleWindow=true`/`queueDepth=3` (static-window run: 3 frames then idle with one checksum and no gaps; an occluded window also captured), `alias-test` aliased 3/3 IOSurface frames to `bgra8Unorm` `MTLTexture` with a 3-texture ring and no copy, `ax-menu` returned the full Terminal menu tree, `ax-press` activated "New Window" and `ax-resize` moved/resized the window via AX, and `bg-input` resolved and called `SLEventPostToPid`; a Safari window with an animated WebGL canvas and blurred translucent panel was captured as raw 32BGRA (3 frames, 2 distinct checksums, mean luma ~129, alias 3/3), so WebGL animation and Liquid Glass-style blending are not black under the virtual GPU; resource snapshots before/after `service_trim minimal` showed RSS sum 6774.4 → 6376.2 MiB and processes 550 → 524, while `stream pause` left QEMU's working set unchanged (balloon still needed). See `yav/VALIDATION.md` for the recorded run.
- Gate 0 probe zero-copy instrument: `capture-window` now reports `stats.alias` IOSurface→MTLTexture alias checks (`CVMetalTextureCache`, `32BGRA`→`bgra8Unorm`, `shaderRead`, no pixel lock/copy) with a bounded 3-texture ring matching `queueDepth=3`, and a new `alias-test` mode captures raw frames and reports a bounded JSON alias summary (`metal_available`, `cache_created`, `samples`, `surfaces_present`, `alias_ok`, `alias_failed`, `unique_surfaces`, `pool_depth_target`, `max_concurrent_alias_textures`, `cpu_copy_performed: false`); no VideoToolbox encode is used.
- Unified reversible host-mutation layer (`reims_platform::host_mutations`): persistent changes outside the portable folder (launch at login, Doctor host fixes, Linux bridge-mode TAP/bridge preparation) are recorded in a `<portable>/host-mutations.json` manifest and capped journal (owner-only on Unix, atomic, serialized by a lock file), with `applied`, `present`, `missing`, `stale` and `failed` statuses. Cleanup removes only manifest-owned entries in reverse order, refuses host-modified files, reverts residual owned state, and leaves pre-existing targets untouched (probes report them as `present`, never adopted or deleted); failed applies roll back and record no entry.
- CLI `host integration list|status|cleanup` with `--json` and `--portable <dir>`: cleanup prints the removal plan and changes nothing without `--yes`, and reports removed, already-absent, skipped, failed and remaining counts.
- Settings **Host integration** card listing recorded host mutations and statuses with a **Clean up all host integration** action that shows a confirmation list, runs cleanup off the UI thread and reports removed and failed counts; localized in all seven locales and RTL-safe.
- Launch-at-login and Doctor host fixes now apply through the host-mutation layer with the same prompts and user-visible behavior, while recording their entries for later cleanup. Windows TAP cleanup removes the adapter and bridge membership but leaves the driver package in the Windows DriverStore.
- Gate 2 task benchmark harness `yav/bench/task_bench.py` (stdlib only): normalizes probe JSON into `yav.bench.tasks.v1` reports (capture intervals/gaps, alias no-copy checks, AX/input wall times) and MCP JSONL transcripts (request/response counts, response characters, estimated tokens), compares baseline/candidate reports with a configurable +20% default budget and zero-gap/alias correctness rules, and ships deterministic tests (`test_task_bench.py`) with CLI exit codes 0/1/2. Live probe and MCP comparisons on the macOS guest passed; see `yav/VALIDATION.md`.
- Windows guest page-reclaim engine patches: `patches/qemu/0002-qemu-windows-balloon-discard.patch` implements `DiscardVirtualMemory` with a `VirtualAlloc(MEM_RESET)` + `VirtualUnlock` fallback, and `patches/qemu/0003-qemu-zero-page-reclaim.patch` adds the stopped-VM HMP `reclaim-zero [min_kb]` command that discards contiguous all-zero guest RAM runs of at least `min_kb` KiB (256 KiB default), leaves them readable as zero, and trims QEMU's process working set so shared-section pages held by device views leave the resident set too. Together with `patches/0002-reims-vgpu-windows-pool-suspend.patch` the patch queue documents the Gate 1 reclaim path; the macOS guest-driver balloon path remains unusable because QMP balloon targets wedge the VM.
- Gate 0-2 validation record updated with the clean `minimal` trim result and the full-profile trim run: the `full` profile (166 labels, adding widget/wallpaper/input-menu agents) plus the post-boot stop pass for SIP-protected optional services reduced idle guest RSS by 10.26% against a fresh control (5,876,903,936 -> 5,274,107,904 B median, 487 -> 455 processes) with unchanged swap/VRAM and no host working-set regression, while Terminal capture/AX/alias checks stayed green; raw logs and host samples archived. Gate 1 now has a passing live measurement: QEMU patch 0003's `reclaim-zero` discarded 1.51 GB and trimmed the paused QEMU working set from 9,421,645,824 B to 9,379,840 B (-99.90%, 9.4 MB below the 50 MiB target), CPU delta 0.016 s over 10 s, resume heartbeat 316 ms, and a 60 s capture/AX/input soak with zero gaps, 3/3 alias, 0 errors and no kill-switch trigger; disk-persisted hibernate remains blocked by the device snapshot refusal and is recorded as a caveat. Gate 2 live probe/MCP comparisons passed as recorded.
- App windows and Mac mode (Stream display profile, Windows-host preview): a VM runs headless and its display is presented as native Windows surfaces - one window per macOS application window, or the full desktop as Mac mode - with in-place view switching without restarting the VM. CLI: `stream start [app_windows|mac_mode]`, `stream status [--json]`, `stream view <app_windows|mac_mode>`, `stream pause`, `stream resume`. `default_view_mode` in `vm.toml` stores the preferred start profile/view; `[power]` configures guest-aware idle pause (`idle_pause`, `idle_pause_delay_secs`, `wake_on_input`); `vm suspend` is refused while a Stream session is active.
- Engine `window-stream` capability in master and development x64 engine bundles: headless display, QEMU VNC on the `display=gfx` head with low-latency refresh, 1 ms USB keyboard polling, and QEMU keymaps packaged under `share/qemu/keymaps/` so `-vnc` starts without an extra keymap path. Stream start requires the capability and `reims-ctl start --headless/--extra-args/--env` and refuses without fallback.
- Guest window feed `POST /windows` and `GET /windows` on the guest bridge: the guest window helper streams snapshots, deltas, heartbeats and activation events; the bridge merges them into one snapshot (256 KiB body cap, bearer token, 3-second staleness, `seq_gap`/`need_snap` handling) for the Stream engine and CLI. The legacy `/active-window` report remains for the dashboard.
- Streamed windows reuse the native host drag-in path (native drop targets feed the existing guest drag-in relay) and the guest drag-out exchange.
- Apps page in the navigation rail between Machines and Engine: Stream session status card (phase step, resolution, fps, window count, errors, notices, Pause now/Resume/Retry/Stop VM/Restart VM), Window / App windows / Mac mode view control with a restart hint and confirmation dialog, state-driven gate cards (no `window-stream`, Window-profile start/switch, stopped VM, inactive session, waiting for login, failed stream, agent not reporting), and an app-library shell with search, loading skeleton, empty/search-empty/error states, adaptive grid and state badges. Settings gains **App windows** (preferred view, `headless_max_res`, capability row) and **Power** (idle pause, delay, wake-on-input note) cards; all new strings ship in the seven locales with RTL support.
- `--launch-app <target> [--vm <name>]`, hidden tray start `--tray` and GUI `--portable <dir>`, plus single-instance pipe protocol v4 with the additive `launch_app` request (`target`; older v1-v3 requests still decode). The launch flow starts a stopped VM in Stream / App windows for that request only, switches a live Mac mode session, wakes a paused session and waits for `live` within a 240 s budget (one active request, four queued, 3 s duplicate suppression), reporting failures, Window-profile VMs, waiting-for-login and timeouts through notices, logs and a red-dot tray attention badge with an `Action needed` tooltip suffix.
- Linux presentation backends for the Stream profile: Wayland (`xdg_toplevel` surfaces, `FocusLive` geometry, `xdg_activation`, `wl_shm` double buffering, client-side drag/resize zones, `wl_data_device` drag-in and `wl_data_source` drag-out) and X11 (`Mirror` geometry, MIT-SHM 1.2+ with `PutImage` fallback, XDND version 5 drag-in and drag-out, 1-bit core cursors), selected from the session environment (`WAYLAND_DISPLAY` first, otherwise `DISPLAY`); Linux live verification is still pending.
- Guest-side app jobs on the guest bridge: bearer-gated `GET /apps/poll` / `POST /apps/result` and `/apps/root/poll` / `result` channels with in-memory lease/TTL queues per bridge session, strict argument/result schemas, 4 MiB result bodies, pending and history caps and idempotent results; allowlisted user operations (`list_apps`, `launch`, `install`, `uninstall`, `raise_window`, `resize_window`, `shrink_preflight`, `shrink`) and root-only `install_pkg` behind the `pkg_helper=1` opt-in in the root tools conf. The Aqua-session guest agent runs a job worker with a Mach-O/FAT parser, plist parsing, `.apps-inbox` staging validation and a result cache; the root helper installs packages with `installer -pkg` and reports `elevation: root_helper`; the rebuilt guest agent is bundled.
- Host app registry and management flows: every launcher bridge session (GUI, headless CLI bridge, `--serve-bridge` daemon) attaches a fresh in-memory app-job service, and the launcher maintains `vms/<name>/runtime/apps.json` (schema v1, atomic owner-only write, strict validation), a 256x256 PNG icon cache under `runtime/app-icons/<sha>.png` and PNG-in-ICO icons under `vms/<name>/app-icons/<bundle>.ico`. Installers are staged in the VM share's `.apps-inbox/<uuid>/<name>` with `.part` plus rename, streamed SHA-256, 32 GiB / 100,000-entry / depth-64 limits, symlink and escape checks, and cleanup after each attempt, on bridge start (stale entries) and on VM stop. The Apps page shows real app tiles and icons, install (`.dmg`/`.pkg`/`.app`) and uninstall dialogs, progress banners, toasts and localized `apps-error-*` messages; refresh/list with icon follow-ups, open, show/raise and uninstall of managed apps run through the guest job channels; `--launch-app` submits a `launch` job and reports failures with `stream-launch-app-not-found`/`stream-launch-app-failed` and tray attention. The opt-in package helper gets a **Settings -> App windows** toggle and `pkg_helper=1|0` in the root guest-tools conf through every payload generator and live re-staging.
- Read-only system applications: the guest agent's `list_apps` also scans `/System/Applications`, `/System/Applications/Utilities` and `/System/Cryptexes/App/System/Applications` one directory level deep (never inside a `.app`) and deduplicates with priority `/Applications`, then `~/Applications`, then system roots. System apps are listed with `managed=false`, can be opened, launched and given host shortcuts, while installs and uninstalls remain limited to `/Applications` and `~/Applications`; uninstalling a system bundle returns `InvalidPath` with `detail.path`, the host rejects forged managed system entries, and the system-app aware guest agent is bundled.
- Settings **Shortcuts and file types** and host app integration: the host-mutation layer grows `AppShortcut` and `AppFileAssociations` mutations with a shared Wayland/desktop app id (`desktop_app_id`). Windows creates per-app Start menu `.lnk` shortcuts under `Programs\Reims Studio Apps\` with the `.ico` icon and per-user `HKCU\Software\Classes` associations for `.dmg`/`.pkg` plus the classic `.app` folder verb `Install in Reims Studio`; Linux writes `.desktop` entries (optional hicolor PNG icon), XDG MIME XML and handlers, and `xdg-mime default` only when no foreign default exists, using `REIMS_LAUNCH_TARGET`/`APPIMAGE`/`current_exe` as the launcher path. Foreign or host-modified records are refused and never removed; owned shortcuts are retired when an app is uninstalled; repair and confirmed remove-all act on owned entries only; records live in `host-mutations.json` and integrate with Host integration cleanup.
- Host install entry point: `--install-app <path> [--vm <name>]` validates an existing `.dmg`/`.pkg` file or `.app` directory, forwards an additive pipe v4 `install_app` request to a running instance or cold-starts hidden in the tray with the install pending, and shares the generalized open/install start/wake/login flow with progress, localized notices, logs and tray attention; it is the handler registered for `.dmg`/`.pkg` associations (and the `.app` folder verb on Windows). Install failures report `stream-install-invalid`, `stream-install-failed`, `apps-install-busy` or `apps-install-pkg-helper-off`.
- CLI `app` commands: `app list [--json] [--vm]` (local-only registry read), `app install <path>`, `app open <bundle|path>`, `app remove <bundle> --yes` (without `--yes` an exit-2 dry-run refusal) and `app sync` (GUI-backed commands answer through the running launcher), with help, JSON command list and CLI parity updates.
- MCP tools for the Stream and App windows surface: `stream_status`, `stream_start` (optional `view`), `stream_view`, `stream_pause`, `stream_resume`, `app_list`, `app_install` (`path`), `app_open` (`target`), `app_sync`, `app_remove` (`bundle`, requires `confirm: true`) and `windows_list`. The new tools use the same CLI dispatch path as `--cli`, validate arguments strictly, and keep audit lines content-free (no paths, bundle ids or window titles). `docs/MCP.md` documents them.
- CLI `windows list [--json] [--vm <name>]`: local-only read of the guest bridge `/windows` v2 snapshot with window app, bundle, pid, geometry, on-screen/minimized/front flags and `stale`/`age_ms`, with clear errors when the VM bridge is not running; help, JSON command list and CLI parity updated.
- Compressed disk compaction: `compact` / `disk compact --compress` and the Snapshots card **Compress clusters (zstd)** checkbox rewrite the image with `qemu-img convert -c` and `compression_type=zstd` after the existing host free-space preflight. The choice is per run (not saved in `vm.toml`), the CLI JSON adds `"compressed"`, and the rewritten image still passes `qemu-img check` and the journaled swap.
- Opt-in `installer.img` removal: Machines page Images section **Remove installer image…** with a destructive confirmation showing the freed size and the reinstall warning, plus CLI `installer remove --yes [--vm <name>]` (JSON `removed`, `freed_bytes`, `name`). It refuses a running VM and a suspend whose media includes the installer, detaches `installer_attached`, follows custom storage and treats a missing file as already removed; nothing deletes the installer automatically.
- Linux Doctor check `udmabuf.list_limit`: reads `/sys/module/udmabuf/parameters/list_limit`, warns below 32768 (where larger guest buffers fall back to gigabytes of copies) and passes at or above it; the reversible Host integration fix writes the live sysfs value when present and persists `options udmabuf list_limit=32768` in its own `/etc/modprobe.d/reims-studio-udmabuf.conf`, removing only the owned file and restoring the previous runtime value on cleanup. All new strings ship in the seven locales.
- Native borderless App windows on Windows: each guest application window is a borderless 1:1 surface with a rounded corner region that keeps the guest's own title bar and traffic lights, taskbar/Alt+Tab/title/icon identity unchanged, native Windows caption-band moving (the `DefWindowProcW` move loop when full-window dragging is enabled, a live capture fallback when it is off) that updates a per-window host offset from `WM_MOVE` while the guest window stays in place and owned sheets/popups follow (the menu bar strip is presented as the synthetic strip surface described above), live host edge/corner resizing (the native `SC_SIZE` loop or live capture fallback; proposals drive the guest window through guest-absolute synthetic pointer drags from the clicked edge/corner, the frame stays 1:1 anchored to the fixed edges with uncovered strips filled from the window's dominant background colour, the resized surface streams live frames while background surfaces stay frozen, and release reconciles to the final guest bounds), owned borderless sheets/popups that follow their owner, a minimize button that minimizes the host window to the taskbar, a green zoom button that sends an Option-click at the detected button center (guest zoom/fill instead of macOS fullscreen), per-window traffic-light detection from the guest title strip (standard and inset styles), and non-pointer focus raising through the guest `raise_window` job.
- Guest AX menu bar feed: the guest `wingeom --v2` helper now reads the frontmost application's Accessibility menu bar tree (titles, enabled state, display shortcuts and nested children) when Accessibility is trusted and emits separate `v:1` `menubar` NDJSON lines with an independent sequence, bounded to 32 menus, 512 item nodes, depth 4, 128-byte titles, 32-byte shortcuts and a 64 KiB line, refreshing at least every 2 s while unchanged. The guest agent forwards them to the bridge's new bearer-gated `POST /menubar` and the bridge exposes the latest snapshot on `GET /menubar` with a 128 KiB body cap, strict validation, `409 {"error":"stale_seq"}` for non-advancing sequences, 3-second staleness metadata (`stale`, `age_ms`, `revision`) and a typed app-side feed handle; the feed is optional on the bridge configuration (`503` when disabled). The feed remains available for a future native menu bar; the `/windows` v2 schema and behavior are unchanged.
- App windows synthetic menu bar strip: a valid `menubar` slot in `/windows` snapshots (`h > 0`, `x0 < x1`, `x1 <= display width`, `h <= display height`) creates a frontmost synthetic `MenuBar` node and surface (`MENUBAR_SURFACE_ID`, `window_id = 0`, layer 25) with the resolved front-application identity, cropped from the master framebuffer at `(x0, 0, x1 - x0, h)`. The host surface stays topmost, is non-focusable and non-taskbar, hides to dormant when the slot disappears, and forwards pointer clicks/drags to the guest menu bar coordinates; Mac mode adds no synthetic node because its full desktop surface includes the real strip.

### Changed

- Legacy QMP traffic (CLI input and screenshots, drag-in, paste, autoinstall, preview) is routed through one prioritized multiplexer per VM (input > control > preview) instead of opening a competing connection while a Stream session is active.
- Clipboard sync docs and guards now state and test that the guest agent and guest bridge are the sole clipboard owner in Window and Stream: start arguments never add `win32-clipboard`, `qemu-vdagent`, `virtserialport`, `spicevmc` or clipboard `-device`/`-chardev` options, and the RFB client advertises no extended-clipboard/ClipboardAvailability encodings, sends no `ClientCutText` and only surfaces `ServerCutText` as a notice.
- Engine build pins and patch queue: the `patched` channel now pins upstream `reims-vgpu` master `95761eed4` (which already carries the merged 01.01.2027 PRs including `#468` Windows volume keys, `metal2vulkan 8ae20d2afb` and QEMU `v11.2.0` `a5c3a4f942`) and applies a real `patches/` queue (`REIMS_VGPU_HEADLESS_MODE` override with its 360-height follow-up and the Windows pool-suspend gate); `master`/`development` keep the Fellmonkey `reims-vgpu` fork head `4c35c212` for the `metal2vulkan` capture-replay row, while their QEMU now defaults to upstream `a5c3a4f942` plus the QEMU patch queue below.
- QEMU patch queue: the fork-only QEMU commit `abda115eac` ("Add VNC refresh latency and 1 ms USB keyboard polling") now travels in `patches/qemu/0001-qemu-vnc-refresh-latency-usb-polling.patch`. `apply-patch-queue` applies `patches/qemu/*.patch` to the `vendor/qemu` checkout with the same idempotent forward-apply/reverse-skip contract as `patches/*.patch` (a checkout that already carries the fork commit skips it), the `patched` channel fails when either queue is missing or empty, and `master`/`development` default to `steelbrain/qemu-reims-vgpu` at upstream `a5c3a4f942` instead of the Fellmonkey `feat/window-stream` fork head `4062e64c`. No engine build has been run with the new QEMU defaults yet.
- Stream starts pass the VM's configured resolution capped by `headless_max_res` as a per-start `--env REIMS_VGPU_HEADLESS_MODE=<W>x<H>` pair: smaller configured resolutions are never enlarged, larger ones are clamped while preserving their shape, nothing is persisted into `vm.toml` or the registration, and Window-profile starts keep their argv unchanged.
- `vm.toml` gains the optional Stream preferences `default_view_mode`, `[power]`, `headless_max_res` and `pkg_helper`; old files without them read as the Window profile defaults and `pkg_helper` off.
- The `--launch-app` flow is generalized to open and install requests (`RequestKind`) sharing VM start, view switch, wake, login, timeout, queue and dedupe handling; external install/uninstall failures use the same localized notice, log and tray-attention path, and the Linux/Windows shortcut icon rules and stale/foreign refusals are surfaced in Settings.
- Stream presentation plans now carry local correlation metadata: `frame_seq` (the RFB damage sequence, incremented once per `FramebufferUpdate` with pixel damage so all rectangles of one update share it; cursor, bell, cut-text and desktop-size-only updates do not advance it) and `geometry_seq` (the guest `/windows` snapshot sequence, absent before the first snapshot). The metadata is diagnostic only, backends ignore it, and the strict `/windows` v2 wire schema is unchanged.
- On Windows, App windows map guest points one-to-one to host logical pixels (no work-area fit shrink) while Mac mode keeps the fit transform; guest-driven geometry changes wait up to 100 ms to settle before the moved or resized surface is exposed, surfaces whose visible region grows after another window shrinks or moves are exposed so revealed pixels repaint from the master frame, and title-only window updates no longer redraw surfaces.
- Stream App windows layout places the synthetic menu bar strip at `z = 0` (topmost), so overlapping application window pixels are clipped at the top in `visible_fb_region`; metadata-only placement changes (front-application identity or stack order) apply immediately without the geometry settle guard, and snapshots without a `menubar` slot keep the previous window-only tree.
- Focusing a streamed window now selects the smart modifier context from that window's application (terminal bundles keep raw Ctrl) and raises the guest window through a non-pointer `raise_window` job before later keys, so Ctrl+C and Ctrl+V reach the focused application without moving the guest pointer; RFB reads reuse a read buffer and pointer moves coalesce per tick.
- Clipboard sync on the host retries transient busy clipboard reads without advancing the captured sequence, distinguishes an absent format from a busy clipboard for typed files/images, clears stale text echo guards after typed payloads, bounds guest files/image retries with tick backoff and a staged fallback so a stuck payload no longer blocks host-to-guest text, keeps sequence probes and capture rounds in separate slots with their own generations, and resets clipboard state when the active mirror changes. Windows clipboard reads and writes hold the system lock only to copy raw bytes, precheck formats before opening and decode after closing.
- The guest agent compares incoming host text with the actual pasteboard, writes its applied-id marker only after a confirmed apply, keeps a fresh guest copy when its upload fails instead of letting host text overwrite it, detects file payloads even when files/images uploads are disabled so file paths never upload as text, and re-evaluates size eligibility every tick; the rebuilt guest agent is bundled.
- The guest window helper (`wingeom --v2`) now also emits separate menu bar lines alongside its window feed without changing the `/windows` v2 wire schema, window sequence or timing, and the guest agent classifies and forwards those lines on a path independent of the `/windows` post gate.

### Fixed

- Resource benchmark parser fixes from the first live macOS 26.7.3 guest run: `vmmap` summary rows now read the dirty-size column instead of the trailing region count (no double counting with detail rows), and `ioreg` `vramFreeBytes` derives additive `vram_free_bytes`/`vram_used_bytes`; the live run also confirmed the `yav_probe` universal binary runs in an x86_64 guest and reports Screen Recording/Accessibility preflight denials cleanly, `bg-input` resolves `SLEventPostToPid`, and `QMP stop` leaves QEMU's working set unchanged before ballooning.
- The engine headless-mode override patch rejected heights 360..639 that the launcher can emit (for example `640x360`), silently ignoring the per-start size; `patches/0003-reims-vgpu-headless-mode-height.patch` follows the headless override patch, widens the height range to `360..=7680` (width stays `640..=7680`) and applies cleanly on both upstream and the fork channels.
- Stopping a VM could cut power through QMP `quit` after 8 s without ever asking macOS to shut down, risking a headless disk: normal Stop now passes a bounded `--timeout` to `reims-ctl stop` so the guest receives the shutdown keys, power button and driver `x-stop-request`, accepts exit status 3 (powered off after the timeout) as a completed stop, falls back to one QMP `quit` only after the longer bounded wait (reaping a hung tool child first), and keeps the legacy plain `stop <name>` path for older engines whose `stop --help` lacks `--timeout`.
- VNC framebuffer updates carrying more than 1024 dirty rectangles were rejected as `TooManyRects`, stalling the streamed display on busy screens; the per-update limit is now 16384.
- Resuming a paused Stream session could remain in `waking` or fail with `stream-error-timeout`: waking now accepts a fresh guest window feed signal (including a heartbeat) with a full frame, a forced full RFB refresh is sent immediately instead of waiting behind an unanswered incremental request, and full frames are recognized by damage coverage rather than request type.
- While a Stream session owned a VM's QMP socket, legacy QMP callers (CLI `mouse`/`shot`/`key`/`type`/`click`, drag-in, paste) hit QMP busy or skipped frames; they now share the active multiplexer (screendump at preview priority, other commands at control priority).
- The dashboard preview now shows a frame before the first guest window snapshot arrives by falling back to the framebuffer size.
- Force-stopping a Stream VM left `stream.endpoint`, `stream.password`, `session.view` and `vnc.sock` behind; stop and force-stop now clear them while keeping `apps.json` and `app-icons/`.
- A suspend snapshot from one display profile could be resumed under the other; suspend records now seal `display_profile` (older records read as Window) and a mismatch is refused with a clear sentence, while App windows and Mac mode share the Stream profile.
- Stream sessions no longer arm hibernation from `hibernate_after_secs`; hibernation is unsupported and only the guest-aware idle pause applies.
- The guest window summary no longer follows a stale frontmost-app PID from the window feed; the front layer-0 window wins, and the `/windows` feed ignores duplicate sequences, rejects a delta sequence gap as `seq_gap`, and requires a fresh snapshot from a new helper instance.
- ARM engine builds: the bundle collector no longer expects a standalone `reims-restore` binary (upstream `reims-restore` is a library linked into `reims-ctl`, which now receives arm64 IPSW restore directly), so the `Build engines (ARM)` workflow builds and publishes ARM bundles again.
- Linux X11 clipboard helper: the X11 preference probe keeps its X11 connection open across the operation, so closing the only client connection to a bare Xvfb no longer resets the server between the probe and the serving child (intermittent `ConnectionReset`/`ConnectionRefused` in the X11 clipboard tests and CI).
- The macOS guest agent resolves Accessibility framework constants and the window-id lookup dynamically at run time instead of linking framework data symbols, so app-window raise and resize do not depend on link-time Accessibility constants.
- `--cli ... --vm <name>` and `--mcp --vm <name>` were treated as GUI invocations because `--vm` was a GUI-only word, which broke Stream and app commands with `--vm`; headless commands now keep their own `--vm` and flags verbatim, and the GUI parser only sees `--vm` beside a GUI-only flag.
- `--launch-app` no longer ends with a not-wired notice once the VM is live in App windows: it submits a guest launch job through the attached app-job service and reports not-found or failed outcomes with a notice, log line and tray badge.
- Streamed app windows could revert to stale pixels, show ghost images from another window or leave black patches after a window was covered and revealed or zoomed and restored: the occlusion cache now keeps confirmed `clean` pixels only outside fresh RFB damage, confirms pending captures only after a later window-feed update, skips capture and confirmation while guest geometry is settling or a host resize is reconciling, paints cache fills only into exposed areas without overriding master pixels, and exposes windows whose visible region grows so revealed pixels repaint from the current master frame.
- Incremental presents could be dropped when the Win32 command queue overflowed or when two arrived back-to-back, window-list deltas and user move/resize events forced a full redraw storm, and a guest window move flashed the old crop before applying; the queue keeps every incremental present, non-stack changes no longer trigger a full redraw, user geometry events only report the effect, and guest geometry changes settle before a targeted expose.
- Host edge resizing could overshoot wildly, leave the host window at its old size during the drag, or only resize one axis at a corner; synthetic resize drags and zoom clicks now use absolute guest display coordinates independent of stale placements. Native Windows App window resizing runs the native `SC_SIZE` loop when full-window dragging is enabled and a live capture loop otherwise; each proposal moves the host with the pointer and streams the guest drag from the clicked edge/corner point, the frame stays 1:1 anchored to the fixed edges with uncovered strips filled from the window's dominant background colour (never stretched), a window timer pumps present commands during the modal loop, the resized surface rebuilds from a fresh frame after the bounds hold briefly while other surfaces stay frozen, and a post-drop resync reconciles the host window to the final guest bounds.
- A focused App window could send Ctrl+C or Ctrl+V to the wrong guest application or move the guest pointer when focused; focus now uses the focused window's application for the smart modifier context and raises the guest window with the `raise_window` job without synthetic pointer clicks, Ctrl+C and Ctrl+V reach the right application, and clicks in the traffic-light cluster cannot forward a raw click to the macOS fullscreen button (the green button sends an Option-click to the detected zoom center, which also works on TextEdit, Finder and Terminal).
- Host edge resizing used a modal size loop that froze frame updates, painted black new areas while the guest followed and started the synthetic guest pointer drag at the fixed midpoint of an edge; resizing now keeps the host window moving with the pointer on all four edges and corners, pumps Present commands during the native loop, paints the 1:1 anchored frame with the window's dominant background colour instead of stretching or black strips, streams live guest frames after bounds quiet, starts the guest drag at the clicked edge/corner point, and reconciles to the final guest bounds.
- Dragging an App window left ghost strips of guest content behind because only the host window moved while the guest window stayed put; caption drags now use Windows' native modal move loop (with a live capture fallback when full-window dragging is disabled) and update the per-window host offset from `WM_MOVE`, so the guest window stays in place and every host surface keeps its complete independent buffer. Owned sheets and popups follow their owner across monitors including negative coordinates, title-bar and border interactions activate the host window first so it stays above foreign windows on the second monitor, and clicks without dragging, double-clicks and right/middle caption clicks are still forwarded to the guest.
- The previous Win32 repaint rewrite painted every mismatched buffer 1:1 with
  edge anchoring and a background fill, which cropped the fit-scaled desktop in
  Mac mode and the login **Sign in** window; the password field and pointer
  coordinates drifted apart (clicks missed and typing never focused the
  password field). Role `Desktop` surfaces now keep halftone `StretchBlt` fit
  scaling while live-resized App windows keep the 1:1 anchored frame.
- App windows mode created a separate host window for the macOS menu bar strip; the menu bar slot no longer produces a surface in either stream view, leaving only application windows and their owned sheets/popups.
- Moving a window over other windows could copy overlapping guest frames into other host windows, producing repeated/layered window fragments (including panels such as FaceTime sign-in or the guest clipboard HUD that had no surface of their own); native caption moves keep every surface's own buffer intact, ownerless app sheets and small ownerless popups are promoted to application windows, occlusion captures and confirmations are skipped while guest geometry settles or a host resize reconciles, and a zoom transition or resize repaints affected surfaces from a synchronized full frame.
- In App windows mode the host Windows/Super key and key combinations held with it were forwarded to the guest as Cmd shortcuts and conflicted with Windows hotkeys; they now stay with the host, while Ctrl still acts as guest Cmd outside terminal applications.
- Starting a VM in App windows mode at the macOS login screen left no surface until the user switched to Mac mode; App windows now presents the full login desktop as a **Sign in** window until the Aqua session appears, then switches to the application windows while keeping the selected view.
- App windows mode honored a Raw modifier preset instead of the Windows shortcut layout; it now always maps host Ctrl to guest Cmd outside terminal apps (and keeps raw Ctrl in terminals) so Ctrl+C/V/X/A/Z and clipboard shortcuts work in Mac applications.
- Diagonal and edge resizes, zoom animations and guest-driven window geometry changes could blit stale master frames into surface buffers and the occlusion cache, leaving layered ghost strips in resized or background windows; active resizes apply guest geometry immediately while drawing the previous buffer 1:1 anchored to the fixed edges, block partial blits until the bounds hold briefly and a fresh RFB frame arrives before rebuilding the new crop, keep only the resized surface streaming live while background surfaces stay frozen, and run a full post-drop resync with the resized surface kept live; guest geometry changes are held until their bounds settle and a full RFB refresh supplies a synchronized frame before every surface repaints, and zoomed windows anchor to the current monitor's work area instead of spanning from the invisible guest display.
- Pointer moves over caption, border and corner hit zones were not forwarded, so the guest pointer froze there and jumped at window boundaries; non-client moves are now forwarded like client moves.
- Own App windows were restacked above foreign applications, and focusing another window of a multi-window app could be undone by stale guest stacking; restacking now stays inside the own z-order band and keeps a just-focused window on top, focusing a sibling window cycles the app's windows with the standard shortcut until that window is frontmost, and occlusion cache damage is scoped per visible window so confirmed pixels behind other guest windows are retained and proactively filled into covered surface areas without cache fills ever touching visible pixels.
- Clipboard copies on the host could be lost when another application briefly held the clipboard, text after a files/image payload could be suppressed by a stale echo guard, a stuck guest files/image payload could block host-to-guest text with repeated 409 conflicts, and a late post reply or probe could stamp the wrong state; host capture retries busy reads, typed reads separate absent from unavailable, echo guards and bounded retries with backoff clear stuck slots, probe and capture use separate generations, and Windows clipboard locks are held only for raw byte copies.
- In the guest, host text could be skipped when the real pasteboard differed from the last marker, a failed write still advanced the applied-id marker, a failed upload let host text overwrite a fresh guest copy, and copied file paths could upload as text while files/images were disabled; the guest agent now compares against the actual pasteboard, writes markers only on success, keeps failed fresh copies for retry, detects file payloads even with uploads off, and re-evaluates eligibility every tick.

## [0.6.6] - 2026-12-27

### Fixed

- Per-VM share and staging isolation: every VM beyond the legacy first VM gets `<portable>/share/<vm>` and `<portable>/drag-out/<vm>` (`REIMS_VGPU_WINDOW_DRAG_OUT_DIR`), with its own portal upload batches and drag-in staging; shared-folder mounts overlapping `<portable>/share` are refused. Editing another VM's clipboard switch over the pipe now retunes that VM's live bridge handle immediately, and the QMP socket ownership latch is keyed per VM so a suspend on one VM never blocks input on another.
- Cross-VM hardening on the shared portal: `/dav/.reims-folders` is now generated from each bridge's own folder mounts instead of a guest-writable active-VM file, shared-folder mounts overlapping `vms/` are refused (so a guest cannot DAV-read another VM's `bridge.token`), guest writes/deletes of the host-managed `reims-install.sh` and `ssh-pubkey.txt` are rejected (closing SSH-key and Recovery-script injection between VMs), and a non-active VM's bridge exit is handled by its own session identity so a failed bind is retried instead of silently left dead.
- Every running VM now owns its own guest bridge: `<portable>/guest-tools/<vm>/` carries that VM's token, port, network host and switch, a stable per-VM port is persisted in `vms/<name>/bridge.port` (the first/legacy VM keeps `settings.bridge_port`, additional VMs get collision-free ports), clones get fresh tokens and ports, and GUI sessions run one bridge per live VM. Simultaneous VMs no longer 401 each other or share a payload. A flat `guest-tools/` from an older release is migrated idempotently on boot/CLI before any listener binds.
- CLI-started VMs (`vm create --start`, `vm start`, `vm restart`, `vm resume`) now get a detached per-VM headless bridge daemon (`--serve-bridge`, OS file lock, stop marker, auto-exit when the VM stops or a GUI takes over) so `/tools` and `/bootstrap` work without opening the launcher; `guest status` prints the bootstrap command when the bridge is reachable and guest tools are on.
- Creating a VM with the name of an existing VM now refuses before writing anything, with the same `a VM named <name> already exists (vms/<name>)` error as `vm create` and `vm import`, instead of overwriting `vm.toml`, `bridge.token`, OpenCore and any provision image while leaving the old `autoinstall.json` checkpoint behind (which silently blocked automatic installation); a pre-existing custom storage folder is refused as well, and the VM and storage folders are claimed atomically so concurrent creations cannot overwrite each other.
- Guest tools now install and stay current automatically without manual bootstrap: the root LaunchDaemon reconciles its root-only conf from the manifest-verified `/tools/guest-tools-daemon.conf` (0600 root:wheel) and exits for `launchd` `KeepAlive` to restart its bridge transport whenever the network mode, bridge port, token or a stale local switch changes. REIMSPROV confs no longer bake in `enabled=false`, and every autoinstall VM stages the tools-only REIMSPROV image even when guest tools start off, so turning the switch on later activates the installed daemon automatically. A bounded previous-token list authorizes only the version manifest and conf files after a `bridge.token` rotation, and every previous port in the bounded `legacy_port=` history stays listened on and guestfwd-mapped across consecutive port changes. Toggling guest tools on a running VM flips the live bridge switch immediately, and the dashboard/Setup bootstrap command follows the running bridge's port and is shown whenever guest tools are on and no agent is active (regardless of the clipboard switch). Switching the wizard to an imported disk now clears the offline-provisioning intent.
- Autoinstall VMs created without offline account provisioning now install the guest tools: creation stages an account-free REIMSPROV image carrying the root tools daemon, which installs the per-user agent after the first login, so the shared folder (`~/ReimsShare`) and clipboard sync work without a manual dashboard bootstrap command. The provision detour is skipped when no REIMSPROV image exists instead of typing a missing script and marking provisioning done; it also types `provision-tools.sh` only when the staged image carries it, so account-only images do not fail on a missing tools script, and the status message reflects whether an account, guest tools or neither was installed.
- Nix package wraps the launcher in an FHS environment that supplies the runtime libraries the downloaded prebuilt engine bundles (QEMU, `qemu-img`, `reims-ctl`) link or dlopen, so engines start on NixOS instead of failing on missing shared libraries; `REIMS_PACKAGE_MANAGER=nix` and the default `REIMS_PORTABLE_DIR` move into the FHS profile, and the wrapper exports `REIMS_LAUNCH_TARGET` so launch-at-login entries re-enter it instead of launching the inner store binary. The sandbox cannot elevate (`pkexec`/`sudo`), so privileged host fixes stay with `programs.reims-studio.hostTuning`, group memberships, or the manual commands Doctor prints.
- Autoinstall's typed Recovery fetch line now dials the guest bridge at the VM's network-mode host: NAT VMs use the SLIRP gateway `10.0.2.2` instead of the management NIC's `10.222.0.2` (which does not exist under NAT), so the install script fetch no longer fails with `curl: (52) Empty reply from server`.
- WebDAV advertises DAV classes 1 and 2 in its OPTIONS, PROPFIND and LOCK responses, so macOS `mount_webdav` mounts `~/ReimsShare` read-write instead of read-only (COPY/MOVE remain unimplemented and LOCK/UNLOCK stay the exclusive depth-infinity subset).
- QMP screen capture (CLI `shot`, dashboard preview and tray screenshot) waits for the asynchronously written PPM after `screendump` replies, fixing `no screen dump: No such file or directory` under software Vulkan (`lavapipe`).
- CLI help and coordinate usage errors for `click`, `mouse` and `drag` now state that coordinates are QEMU tablet units `0..32767`, not pixels.
- Linux clipboard sync on Wayland and XWayland: the bundled `reims-clip-tool` now uses its native X11/XWayland backend whenever `$DISPLAY` is reachable and delegates to `wl-copy`/`wl-paste` only on a pure Wayland session without an X server; on GNOME Wayland this stops the `wl-clipboard` helper window from stealing keyboard focus on every clipboard poll (which also cancelled guest drag-outs), and clipboard sync keeps working both ways.
- Host drag-in on Linux X11/Wayland: a guest `no-press` (missed source-panel press) now retries with a fresh panel and lifted button up to three times, a QMP-busy drag start defers instead of aborting, and QMP-busy drop release, cancel and button release wait up to three seconds for the socket; the panel settle wait is 200 ms. Docs describe the engine's native X11/Wayland drag-in and drag-out targets.

## [0.6.5] - 2026-12-26

### Added

- NixOS module `programs.reims-studio.hostTuning` (all fixes enabled by default, each individually toggleable): enables `hardware.graphics` and adds `vulkan-loader` for the Doctor Vulkan check, persists `options kvm ignore_msrs=Y`, sets `vm.max_map_count` (as a default so an explicit sysctl wins), and installs the USB/raw-disk udev rules at the paths Doctor checks.
- Nix package installs `reims-clip-tool` beside the launcher in `libexec/` (with a `bin/` symlink) so clipboard sync finds the bundled helper, and adds `vulkan-loader` to the wrapper `LD_LIBRARY_PATH`; the Vulkan loader probe now searches `LD_LIBRARY_PATH` like the xkbcommon probe.
- Per-VM storage folder: choose a **Storage folder** on the Configure step or pass `--storage-dir <path>` to `vm create`/`vm import`; the VM's system disk, installer image and installer downloads live under `<folder>/<name>/` and `<folder>/installers/` while `vm.toml`, firmware and OpenCore stay in the portable folder. Registration, snapshots, compaction, resize, cloning, deletion and `data migrate` follow the custom folder (inside the data folder it moves with the root and its paths are rewritten; outside it stays external with its absolute paths unchanged).
- Existing-VM storage migration: **Machines → More actions → Move storage…** (or **Change storage folder…** on the active VM's settings card) copies `disk.qcow2` and `installer.img` to another storage folder with byte progress and cancel, verifies the copies, rewrites `vm.toml` and the `reims-ctl` registration, and removes the old copies after commit. Running, suspended, raw-passthrough and clone-backing-parent VMs refuse; the shared installer download cache stays per storage base.
- Linux ARM64 beta AppImage release asset (`reims-studio-linux-arm64-beta.AppImage`): the linux-arm64-beta leg builds an aarch64 AppImage with the aarch64 `appimagetool` and type2 runtime (both pinned and SHA-256-verified), bundles the aarch64 `libxkbcommon-x11` closure, is smoke-tested by extracting `AppRun`, and updates in place like the x64 AppImage; the release report requires it when the ARM64 beta leg ships, and ARM64 AppImage builds select it as their update asset.

### Fixed

- Linux Doctor USB usability probe skips USB hub nodes (`bDeviceClass` 09), matching the upstream passthrough udev rule that excludes hubs, instead of warning about root hubs the user cannot open.

## [0.6.4] - 2026-12-25

### Added

- Linux x64 AppImage release asset (`reims-studio-linux-x64.AppImage`): bundles `libxkbcommon-x11` and the clipboard helper, keeps portable data in `$XDG_DATA_HOME/reims-studio` unless `REIMS_PORTABLE_DIR` is set, points autostart at the AppImage file, and updates itself by replacing the `.AppImage` asset; `release-app.yml` builds it with pinned `appimagetool` and runtime downloads, smoke-tests the extracted `AppRun`, and the release report requires it beside the tarball.
- Nix flake (`flake.nix`, `nix/package.nix`, `nix/module.nix`): source-built `reims-studio` packages for x86-64 and ARM64 Linux, `nix run` app, overlay and NixOS module (`programs.reims-studio.enable`); the wrapper supplies the X11/Wayland libraries including `libxkbcommon-x11` through `LD_LIBRARY_PATH`, appends `/run/opengl-driver/lib`, defaults `REIMS_PORTABLE_DIR` to `$XDG_DATA_HOME/reims-studio`, and marks the build as managed by Nix so the in-app updater refuses to write into the store.
- Prebuilt macOS guest helpers (`crates/app/assets-prebuilt/`: `guest-agent`, `wingeom`, `overlayd`) are committed as the default baseline, so source, dev and Nix builds embed the guest tools like the official release bundles; the release pipeline still replaces them with freshly built, signed macOS artifacts before compiling, and the Nix package keeps the optional `guestAssets` override for a replacement set.
- The Linux `libxkbcommon-x11` probe also searches dirs on `LD_LIBRARY_PATH`, so AppImage and Nix wrapper builds pass the startup check without an FHS `/usr/lib`.

### Fixed

- Copying files in the guest engages a real destination: a folder delivery moves the files into the frontmost Explorer folder and deliberately leaves the OS clipboard untouched - the landed file is the delivery, so the next manual paste cannot produce a second, colliding copy.
- The guest-to-host longpoll no longer spins on the host's own acked echo: the poll position advances past it, so a copy no longer floods acks and exhausts Windows ephemeral ports (which made the bridge look intermittently unreachable).
- Host drag-in is a native drag on both sides: the engine's Windows window owns an OLE drop target that reports enter/over/leave/drop as they happen, the bridge relays them to the launcher, and the guest agent opens a real `NSDraggingSession` through `overlayd` at the drop point. The old SDL drop reports, `/host-drop` routes and paste/click staging are removed; the pointer press targets the guest panel's reported centre and motion waits for the guest's `started` confirmation, so a quick cursor move no longer starts a selection or moves the window under the pointer. Settings still gates the start env on the engine's `host-drop` capability.
- Drag-out works with the current engine's exchange again: the launcher sets `REIMS_VGPU_WINDOW_DRAG_OUT_DIR`, stages dragged files inside `<portable>/drag-out`, and writes `ready` for both the manifest watcher and the direct hand-off. A slower upload superseded by a newer drag can no longer stamp an older generation ready.
- Dragging a folder out of the guest now works like dragging one in: the guest agent expands folders recursively (empty folders included, links skipped), uploads the files flat to the portal with an extended manifest carrying the logical tree, Studio rebuilds the tree inside the drag-out exchange and asks the engine to drag the top-level items, and the engine accepts folders recursively, marking every regular file as from the internet. Single-file drags keep the flat manifest; caps allow 64 top-level items, 1024 files and 2048 folders, 16 GiB together.
- Drag-out no longer refuses folders or files over their names: `.DS_Store` and other dotfiles upload under synthetic portal-safe names instead of stalling the watcher, extended manifest paths are percent-encoded so any macOS name travels (Unicode, emoji, spaces, punctuation, hidden files), and Studio maps each component to a name Windows can store (only characters Windows refuses and edge spaces become `_`, with ` copy` collision names), keeping single-file safe names on the flat manifest.
- Starting the guest agent manually now stops the LaunchAgent copy and holds an exclusive instance lock, clears stale mount-retry stamps and retries the WebDAV mount immediately; a duplicate start exits cleanly instead of racing the running agent over mount and drag state.
- Host clipboard payloads keep their transfer method in the guest overlay journal: window drags post as `Drag`, dashboard and picker sends as `Copy`.
- Guest-to-host files go to a real destination when one is visible: the frontmost Explorer window's folder receives them directly with Finder's ` copy` collision names (identical content is reused), and the OS clipboard is deliberately left untouched; without an Explorer window the files are put on the OS clipboard for a normal paste. A guest without a desktop session falls back to the shared folder.
- Clipboard sync survives bridge restarts and skipped payloads: a host copy is no longer refused as stale right after a policy-forbidden guest payload, a failed host text post is retried instead of being marked as sent, and a new bridge session's payload ids never match the previous session's echo markers.
- The frontmost-app send and a staged guest paste take turns pressing Cmd+V instead of both firing in one tick.

### Changed

- The standalone `reims-guest-bridge` binary is gone: the guest bridge runs only inside the launcher.
- The dormant management relay is gone: bridge and off VMs reach the guest bridge through the management NIC's `guestfwd` link alone, and no management chardevs are rendered.
- The guest bridge no longer accepts the unused `typing` transfer-method spelling, and outcome counters no longer include the retired legacy `<name>.count` file.
- The packetbridge crate no longer carries a legacy TCP port setting: the bridge speaks AF_UNIX only.

## [0.6.3] - 2026-12-19

### Highlights

- ARM64 beta support, launcher update channels and a numbered macOS version picker.
- The launcher follows the host architecture and its own release channel, and offers exactly the macOS families the bundled installer knows (`26.4+` recommended, macOS 27 refused as Apple-Silicon-only).
- Hardening from the full audit: owner-only credentials, same-user sockets, bounded tool runs, typed per-command options.

### Added

- ARM engine channel (beta): `.github/workflows/build-engines-arm.yml`
  builds the arm64 engine on `ubuntu-22.04-arm` - `linux_aarch64` prefix,
  QEMU `aarch64-softmmu`, arm64e guest payload, `reims-ctl` +
  `reims-restore` - and publishes it to the separate `engines-arm-<channel>`
  release with its own `index.json`, `build-state.json` and changelogs.
  Manual runs take `channel`, `publish` and `skip_unchanged`; an
  `engines-arm/**` tag push builds and publishes. The workflow never writes
  the shared `engines-<channel>` release. Beta: untested on real hardware.
- Linux ARM is the usable beta platform end to end: install the ARM engine
  from the ARM channel, then create (and start) an arm64 macOS VM through
  the bundled `reims-ctl` (KVM on ARM Linux). Windows ARM64 has the beta
  launcher but no engine - upstream `reims-vgpu` has no Windows ARM64
  support, so its catalog stays empty.
- ARM64 beta launcher builds: `release-app.yml` gains two
  `continue-on-error` legs (`windows-arm64-beta` on `windows-11-arm`,
  `linux-arm64-beta` on `ubuntu-22.04-arm`) that publish
  `reims-studio-windows-arm64-beta.exe` and
  `reims-studio-linux-arm64-beta.tar.gz` when they succeed, never blocking
  the x64 assets; the x64 asset names are unchanged. The autoupdater maps
  (OS, architecture) to those names and offers nothing when a release lacks
  the beta asset. Untested on real hardware, no support claim.
- Launcher update channels: `stable`, `alpha` and `dev` (Settings, `--channel`,
  persisted as `update_channel`) decide which launcher releases are offered,
  ordered by SemVer with a prerelease below its release; the engine's channel
  subscription stays a separate list.
- Typed per-command options over pipe protocol v3: `--keymap`, `--channel`,
  `--extended-l2`/`--no-extended-l2` and the `data migrate` switches travel as
  `CommandOptions`. An invalid value or two commands' groups are a usage error
  on both sides of the pipe, and a v2 request's flat `keymap` still decodes.
- A shared macOS version model (`latest`, a marketing name, `26`, `26.4`,
  `26.4.1`, a build id) for the CLI, the wizard and the engine range check.
  The wizard's field is an editable picker listing every family the bundled
  installer knows with its number, seeded with `tahoe`; `26.4+` is recommended
  for all Apple apps rather than enforced, and validation follows the
  installer kind (online 10.13-26, offline 11-26 plus build ids, custom any
  parsed selector). Nothing is fabricated past the newest family.
- `platform-parity.toml` and its suite: every crate's OS/arch matrix with
  ratcheted divergence, pure-function and duplicate-body budgets.
- `xtask`, a publish=false crate whose `release-notes` and `build-report`
  subcommands replace the Python helpers with byte-identical output.
- Architecture ratchets for the crate dependency table, attribute hygiene,
  HELP↔dispatch, MCP schema↔parser and MCP documentation drift.
- `fsutil::write_atomic_private` for owner-only credential files, a signature
  catalog with scopes and exclusions and a compiled matcher, and a bounded
  bundled-tool runner that reports a typed timeout.

### Changed

- Engine selection is architecture-aware: the engine contract gains
  `HostArch` (`x86_64`/`aarch64`) and an optional `arch` field on manifests
  and index entries (absent means x86_64). The launcher only offers,
  installs and checks bundles matching the host's OS and architecture. On
  aarch64 it reads `engines-arm-<channel>/index.json` and caches
  `index-<channel>-aarch64.json`; x86_64 keeps `engines-<channel>` and
  `index-<channel>.json`. A missing ARM master index is an empty catalog,
  not an error, and the ARM master fallback never points at the x64 index.
  Old launchers reject the whole index over the field, so ARM entries stay
  out of the shared index (`make_index.py` hard-fails on ARM engine
  prefixes and builds the ARM index with `--arch aarch64`).
- On ARM hosts the x86_64 VM start path is refused with a message naming
  the host and pointing at `reims-ctl` for arm64 macOS VMs (arm64 VM
  creation remains Linux-only); the platform adapter renders only the
  x86_64 command.
- The Vulkan probe lives in `reims_platform::vulkan`, so the app crate no
  longer links `ash` directly.
- Linux and Android AF_UNIX peers must belong to the same user
  (`SO_PEERCRED`); Windows keeps its directory-ACL model.
- Studio state is grouped into domain sub-states while messages stay one
  flat enum.
- `reims-ctl` flags prefer the engine manifest's capability list, backed by
  a probe cache keyed by engine id and tool SHA-256.
- `latest` is no longer suggested in the macOS version list (it is still
  accepted): it resolves to the newest family, which the list names directly.
- Workflow actions are SHA-pinned, localization keys are checked for literal
  usage, and the private ADRs validate through `scripts/adr.py`.
- Nightly adds Miri over the pure core tests, mutation testing and an
  llvm-cov report.

### Fixed

- An update check result from a channel the user left, or one arriving after
  autoupdate was switched off, no longer reopens the card; a ready download
  is discarded on a channel switch instead of blocking the new channel's
  check.
- A manifest listing an unrelated `reims-ctl-*` capability no longer turns
  off QEMU's stream netdev.
- The signature catalog rejects empty patterns, empty exclusions and bare
  uppercase literals that could never match, and Body-scope exclusions are
  covered.
- Apple build ids keep their case through the installer mapping (`25G83`,
  never `25g83`), and dotted prerelease ranges (`26.4-beta.1`) are recognised.

## [0.6.2] - 2026-12-17

### Changed

- Idle footprint: host meters are sampled only while the dashboard (or the
  Configure step) is visible - every 2 s with a VM running, 5 s stopped - the
  idle tick is relaxed to 2 s visible and 5 s hidden, the tray menu is rebuilt
  only when its inputs change, the VM pidfile probe and the Linux tray-watcher
  probe run off the UI thread, animation frames stop while hidden, and hiding
  to the tray releases transient buffers (preview frame, log tails, filtered
  caches). Measured visible idle CPU fell from ~4% to ~1.5% of one core.
- The launcher log buffer is bounded by bytes (1 MiB) as well as by lines.
- Linux TAP statistics now show the kernel dropped counters, and a failed
  clipboard write is retried instead of being acknowledged.
- Windows host facts report physical cores correctly; ARM64 VM creation
  follows one Linux predicate; fullscreen-hotkey and IME settings stored by a
  Windows install stay off on Linux, where their services cannot run.
- The dev profile keeps line tables only, which cut the local build directory
  from ~70 GB to ~31 GB.

### Fixed

- CLI suspend/resume parsed `manifest.json` with the TOML loader, so the
  QEMU-build guard silently never ran; the GUI and CLI now derive one suspend
  identity from `vm.toml`, and legacy Debug-spelled records still validate.
- The DAV share and the `/files` portal reject traversal, separator, control
  and colon/drive-prefixed segments; on Windows a `C:` segment used to replace
  the share root in `Path::join`.
- The guest bounded runner no longer blocks forever on a grandchild holding
  stdout, the Windows `Overlapped` buffer matches the real 32-byte x64 layout,
  and the staged paste hold no longer blocks the async runtime.
- `xrandr` parsing skips unparsable lines instead of aborting, and empty
  `DISPLAY`/`WAYLAND_DISPLAY` values count as unset in every Wayland check.
- A direct-TAP start no longer skips bridge membership silently when the
  adapter state is unknown, and the VM preview is not captured while hidden.

## [0.6.1] - 2026-12-17

### Changed

- UI polish across the whole launcher: the dashboard now keeps the preview
  and telemetry side by side with the cards from the normal two-column width
  upward and stacks them only on narrower windows, machine cards drop the
  repeated page heading, the setup wizard gets grouped Configure sections,
  progress bars for downloads/imports and a compact header on narrow windows,
  and shared chrome, RTL mirroring, wrapping, spacing tokens and empty states
  were tightened across all screens and overlays.
- The dashboard automatic-installation card is hidden when no run can act on
  the active VM (stopped/suspended guest or another VM's stale checkpoint),
  drops its duplicated heading, and the Install step now carries the live
  status and Start/Pause/Resume/Stop controls.
- CI now runs the localization key check (`scripts/check_i18n_keys.py`, with
  recursive bundle discovery and key-name validation) in the scripts job, and
  `.gitattributes` marks `*.ftl` as not detectable so Fluent bundles stay out
  of GitHub language statistics.

### Fixed

- Opening the window from the tray now paints the UI immediately instead of
  showing a blank window until a resize or interaction; the platform window
  layer posts a `WM_SIZE` with the current client dimensions after showing so
  iced clears its damage history and presents a full frame.
- Opening the launcher from the tray is now immediate: tray clicks and menu
  actions arrive through an event-driven subscription instead of waiting for
  the relaxed one-second idle tick to drain them.

### Internal

- Renamed `crates/app/src/provision/provision_script.sh.tmpl` to
  `provision_script.sh`; the template is standalone-parseable shell for CI
  linting while the generated preamble is injected through a placeholder.

## [0.6.0] - 2026-12-16

### Highlights

**This release makes Windows networking fully automatic - the bundled TAP-Windows driver, invisible bridge membership, a direct QEMU tap netdev and a management NIC on its own subnet - completes the unattended macOS install by provisioning the guest account before Setup Assistant, and lands VM cloning, offline provisioning, headless VM authoring, a DNS bridge, an MCP server and a reviewed translation set; the launcher now satisfies the engine gate (`min_launcher_version = "0.6.0"`).**

### Added

- VM cloning: `vm clone` (CLI, GUI and MCP session clones) creates a
  copy-on-write overlay VM with a fresh MAC and renumbered host
  forwards, guarded against running/suspended sources and against
  modifying a disk that still backs a clone.
- `vm provision`: stage an offline first-boot provisioning image
  (REIMSPROV) with typed account settings — the password derives
  the shadow hash in memory only — plus `--status` reads and
  `--clear` wipes. Generation requires `--agree-sla` (the wizard's
  Configure step carries the same fields: full name, account,
  password, appearance, SLA). Prefer `--password-stdin`: a
  `--password <pw>` value lands in argv and shell history.
- Headless VM authoring: `vm create` and `vm import` build a VM
  folder from flags, and `vm set` edits saved settings in
  `vm.toml`, sharing one validation path with the GUI forms.
- Unattended-install MVP (`vm autoinstall`, `recovery_only`):
  checkpointed start/pause/resume/stop/status behind a preflight,
  driven from the GUI and the CLI. Caveat: `start`/`resume` need the
  running GUI (the worker lives in the GUI process); a direct
  headless `--cli start` refuses, while status/stop/pause/preflight
  read the checkpoint without one.
- Automatic guest account provisioning: after the unattended install
  reaches Setup Assistant the runner restarts into Recovery, runs the
  provision script and boots the installed system - first login lands on
  the login window with the account already created.
- MCP server over stdio (`reims-studio --mcp`): 27 tools for
  screenshots, console input, VM lifecycle and snapshots, per-VM
  targeting, held key/button state with TTL release, env-sourced
  `type_secret`, CoW session clones, and asynchronous jobs for
  long-running operations (see `docs/MCP.md`).
- Held guest input on the CLI, mirroring the MCP ledger:
  `key-down`/`key-up`, `button-down`/`button-up` and `release`
  (120 s TTL), and `--vm=<name>` now reaches the newer per-VM
  surfaces too (clone sources, provision, autoinstall, held input).
- Bridge networking: a true bridge mode on Windows (TAP-Windows, or
  Npcap for a physical uplink) and Linux (TAP), alongside the
  existing NAT and a network-off mode; `host raw-disks` lists raw
  disks for passthrough.
- Automatic Windows bridge setup: the TAP-Windows driver is bundled and
  installed silently (one UAC prompt), TAP adapter creation is
  idempotent, bridge membership is created invisibly, the main NIC is a
  direct QEMU tap netdev, and the management NIC runs on its own
  10.222.0.0/24 subnet with a guestfwd to the bridge - the UI shows the
  measured TAP-vs-SLIRP speedup in all seven locales.
- Disk options: extended-L2 qcow2 control (`--extended-l2` /
  `--no-extended-l2` on compact, and at VM creation, where a fresh
  image takes `-o extended_l2=on` with no compat upgrade), disk-cache
  modes, and raw-disk handling in the VM form and CLI.
- `data migrate`: copy the whole portable data folder to a new
  location with preflight gates (space, filesystem, running VMs,
  suspend state), resume markers and stored-path repair — from the
  CLI (`data migrate`, `--check`, `--repair-only`, `--skip-cache`
  for the downloadable engine archives, `--delete-old` for the old
  folder's data after verification), the GUI, a boot auto-repair
  pass and Doctor.
- DNS control: a host DNS/DoH bridge with a guest-side DNS proxy
  and dashboard UI for the mode and upstreams.
- GitHub star affordances: a header button, a first-start card on the
  dashboard, and an About row that takes over once starred.
- Setup skip door and running-VM binding: an existing VM registration
  counts as setup-complete, the wizard footer can skip to the
  dashboard, and boot binds the dashboard to the actually running VM.

### Changed

- USB passthrough: device matching and attach were fixed so
  passthrough devices bind at the right point of the boot sequence.
- Linux parity: Doctor host-fact fixes (including raw-disk
  protection), shared mount/filesystem probes between the Doctor
  and data migration, headless CI under Xvfb, and two new Doctor
  one-click fixes — `bridge-prepare` (creates the shared `reimsbr0`
  bridge Linux bridge-mode VMs attach to) and `raw-disks` (grants
  the account disk-device access via the `disk` group + udev rule).
- Doctor probes run in parallel and Windows feature queries are
  batched, so a Doctor run finishes noticeably faster.
- All six translations were reviewed against `en.ftl`: meaning
  preserved, terminology unified per language, quoted button labels
  aligned with the real UI.

### Fixed

- Guest bridge address in bridge/off mode: the clipboard bootstrap
  command shown in the UI, the guest agent plist and the DNS scripts
  now point at the management NIC's host alias (`10.222.0.2`) instead
  of the SLIRP gateway, which does not exist when the main NIC is
  bridged or absent.
- The guest bridge retries on the periodic tick while its VM stays
  launched, so a bridge that died at adoption (e.g. a bind racing a
  previous launcher's TIME_WAIT sockets) recovers without a VM restart.

## [0.5.3] - 2026-12-13

### Highlights

**This version stabilises the guest-agent identity (stable signing + pinned LC_UUID — macOS permission prompts no longer repeat on agent updates), restores suspend end-to-end (engine manifests advertise `vm-suspend` alongside `host-drop` again and suspend polling survives QMP timeouts), flags outdated guest agents in the dashboard and Doctor, and finally gives every `vm.toml`-only setting a proper control, with clipboard limits enforced by the bridge — while the engine version gate (`min_launcher_version = "0.6.0"`) stays in place until the 0.6.0 launcher.**

- The dashboard now flags an outdated guest agent (its reported
  version vs the embedded one) with a one-click reinstall from
  Guest Tools, and Doctor reports the same state as a finding.
- Doctor completion toasts summarise warnings and call out findings
  that are new since the previous run, with a Review action.
  Saving a different bridge port warns that the installed guest
  agent keeps the old port until guest tools are reinstalled;
  a saved lavapipe graphics mode is shown as lavapipe, and a
  partially failing multi-file drop reports the failed names
  instead of losing them silently.
- Settings that lived only in `vm.toml` gained controls: clipboard
  limits (now enforced by the bridge, not just stored), a shared
  folders editor, target display, verbose, MAC address and
  persistent USB devices.
- Guest binaries are now signed with a stable certificate identity
  and a pinned LC_UUID, so macOS permission prompts (Local Network,
  network volumes) no longer repeat on every guest-agent update —
  live-verified across consecutive signed builds.
- Engine manifests advertise `vm-suspend` alongside `host-drop`
  again (master/development), and suspend outcome polling survives
  QMP read timeouts: a completed migration into postmigrate state
  reconciles on the next suspend/resume instead of losing the
  snapshot marker.

## [0.5.2] - 2026-12-12

### Highlights

**This version makes host drag & drop land in the actual Finder folder, turns the guest overlay panel into a full transfer journal (icons, metadata, destinations, Drag/Copy/Typing method chips), keeps original file names across transfers, and persists the host-drop token so launcher restarts no longer break drops — while the engine version gate (`min_launcher_version = "0.6.0"`) stays in place until the 0.6.0 launcher.**

- Host-drop delivery now targets the real destination: files dropped
  while Finder is frontmost land directly in its front window folder
  (or on the Desktop when no Finder window is open); other apps keep
  the pasteboard path. Every step is visible in the guest overlay
  journal with its destination.
- The guest overlay panel is a full transfer journal: file-type icons,
  compact metadata (size, type, PNG dimensions, age), the destination
  (Finder folder, frontmost app, host clipboard), the transfer method
  (Drag / Copy / Typing) and failure reasons; multi-file batches group
  under one header. The last 50 transfers are kept.
- Transfers keep original file names in both directions — no timestamp
  or counter prefixes. Real name collisions take macOS-style
  ` copy` / ` copy 2` suffixes, and per-payload staging isolation means
  one transfer can never carry another transfer's files.
- The host-drop token persists in `host-drop.token` beside
  `bridge.token`, so restarting the launcher no longer breaks drops
  from a running engine (existing installs rotate once on upgrade and
  need one VM restart). Large documents (e.g. multi-MB `.docx`) no
  longer die at the bridge body cap, and guest uploads retry transient
  failures instead of failing on the first attempt.
- The README feature list is now a four-picture overview (how it works,
  the VM lifecycle, desktop integration, portability); two stale
  contract comments were corrected along the way.

## [0.5.1] - 2026-12-11

### Highlights

**This version adds the Machines page with per-VM management, clipboard sync policies over a long-poll transport, a Windows IME bridge and guest-window fullscreen, disk resize/import flows, resumable downloads and a full log viewer — while keeping the engine version gate (`min_launcher_version = "0.6.0"`) in place until the 0.6.0 launcher.**

### Added

- Machines page (new rail tab between Dashboard and Engine): every VM
  folder under `vms/` as a card — status badge (running, suspended,
  stopped, broken, running-elsewhere), read-only specs, duplicate
  MAC/host-port and missing-installer warnings, and per-VM Start/Stop,
  snapshot create/restore/delete, disk compaction, installer preparation
  and deletion for non-active VMs (the active VM keeps the Dashboard
  flows). Each card expands an Images section with per-file sizes and the
  lazy `qemu-img info` details (format, virtual size, snapshot count,
  overlay) of its system disk. The rail shows a count badge when more
  than one VM exists. Headless: `vm list` prints the same inventory as
  JSON, and `--vm=<name>` targets the per-VM CLI commands
  (status/start/stop/restart/delete, snapshots, compact) instead of the
  default VM.
- VM-specific settings moved from Settings to the Machines tab: the active
  VM's card now expands a "VM settings" section with the sizing/devices,
  display, clipboard and keymap cards that used to live on the Settings
  page. Settings keeps only app-global sections (appearance, engine
  summary, Doctor, host tuning, ports, shell, maintenance). Saving a
  setting that only applies at the next VM start (sizing, disk
  controller, graphics, resolution, display count/shape, audio,
  forwards, automatic guest setup, installer eject) while the VM is
  running pops a toast saying so; settings that apply at once
  (clipboard, keymap, borderless, IME bridge) stay silent.
- Windows IME bridge (Settings → Display, off by default, Windows hosts
  only): text composed with a Windows IME — CJK input methods, the
  emoji panel, voice dictation — normally arrives at the QEMU window
  as synthesized `VK_PACKET` keystrokes the guest keyboard path
  mangles. With the bridge on, the launcher intercepts exactly those
  events when the guest window is focused (a low-level keyboard hook;
  ordinary physical typing is never inspected), coalesces them into
  phrases, and hands them to the guest agent's `/input/type` queue,
  which pastes them into the guest. It needs the guest agent
  connected; without one the hook passes everything through
  untouched, and turning it off unloads the hook entirely. The guest
  agent also quarantines a retained paste snapshot that fails to
  restore (keeping the latest three wedged snapshots on disk for
  recovery) instead of wedging every later inject, and reports the
  last typing failure reason (`input_last_error`) and the wedge
  count (`input_wedged`) in its network report.
- "Send to guest frontmost app" (Guest Tools card): one click puts the
  files from the shared `incoming` folder on the host clipboard — the
  existing typed-clipboard capture then publishes them to the guest,
  where the agent applies them to its pasteboard — and presses Cmd+V in
  the guest so the files paste into whichever guest app is frontmost.
  The press fires only once the bridge fingerprint proves the files were
  published (with a hard deadline and an honest notice if they never
  are); a companion button picks files with a native dialog, copies them
  into `incoming` like a drop, and sends exactly those. Both buttons
  require a running VM, a connected guest agent, and file sync allowed
  host-to-guest by the clipboard policy.
- Engine host-drops over the bridge: files dropped onto the engine
  window are received by the guest bridge and staged into the guest's
  frontmost application, joining the clipboard send path above instead
  of needing a separate copy step.
- Guest-window fullscreen: the dashboard action bar and the tray menu
  gain a Fullscreen toggle for the running VM, plus a headless
  `vm fullscreen` CLI command (JSON `{fullscreen, changed}`) that flips
  the guest window directly. Entering strips the frame styles and fills
  the window's monitor (saving the windowed placement first); exiting
  restores it, or falls back to 85% of the work area when no placement
  was saved. The applied state is derived from the window's actual
  state each tick, so a fullscreen set by the engine or the CLI is
  adopted, not fought. On Windows an optional global hotkey
  (Settings → Display, default `Ctrl+Shift+F`, off until enabled)
  toggles fullscreen while the guest window is focused; on Linux the
  X11 window path supports the toggle but no global hotkey is
  registered yet, and native Wayland sessions cannot manipulate the
  guest window at all. On Windows, Esc pressed while the fullscreen
  guest window is focused exits fullscreen (the Esc keydown is
  swallowed, never sent to the guest; Esc aimed at any other window
  is untouched), so a fullscreen guest on the only monitor can always
  be left without the tray, the hotkey, or the CLI — no opt-in needed.

- Clipboard sync policies with a longpoll transport: each VM gains a
  stored `[clipboard]` policy in `vm.toml` (master switch, direction —
  both ways, host-to-guest only, or guest-to-host only — per-kind
  text/files/images toggles and byte limits; a VM without the table
  keeps deriving its policy from the legacy `clipboard_files` flag).
  The guest bridge enforces the policy on every clipboard endpoint
  (disabled answers 503, a forbidden kind or direction 403), counts
  accepted posts per direction/kind behind `/clipboard/stats`, and
  stamps the policy on its meta responses; Settings gains a Clipboard
  card, the wizard mirrors the master/kind toggles, and the dashboard
  Guest Tools card summarizes the policy and shows "Clipboard off"
  when disabled. Host and guest no longer poll for clipboard changes:
  both sides longpoll the bridge (`since`/`wait` on `/clipboard/meta`
  and `/clipboard.json`), so changes land immediately without the
  fixed tick cadence. Breaking note: a `vm.toml` carrying a stored
  `[clipboard]` table is rejected by older builds (unknown field) —
  remove the table before downgrading.
- Full dashboard log panel: the collapsed launcher log expands into a
  searchable, resizable viewer with App/QEMU/Serial tabs (the VM-launch
  output rides along on the App tab), an errors-only filter with a match
  pager, tail-follow for the live QEMU and serial logs, copy-visible /
  copy-all behind a large-text confirmation, and an unseen-errors badge
  while collapsed. Pausing now freezes the view instead of dropping new
  lines.
- After a diagnostics export the launcher now opens a summary dialog
  instead of only a status line: the matched log signatures in plain
  language (with the redacted matching line), the non-passing Doctor
  findings, the archive's file list with sizes, the bundle summary, and
  a short sending checklist — plus copy-summary (re-redacted),
  copy-archive-path and show-reports-folder actions. When no Doctor run
  is stored yet, the export runs a fresh diagnosis first, like the CLI.
- Resumable engine-bundle and launcher-autoupdate downloads: an interrupted
  download keeps its `.part` file (plus a `.part.meta` sidecar naming the URL,
  SHA-256 and expected size) and the next attempt continues it with an HTTP
  `Range` request instead of starting over. A resumed download whose checksum
  verification fails — or whose sidecar no longer matches the request — is
  discarded and fetched once from scratch; cancelling keeps the partial file
  so a later retry still resumes where the download stopped.
- Engine/launcher version compatibility gating: engine manifests and index
  entries gain an optional `min_launcher_version` (sourced from
  `engine-meta.toml`, currently `0.6.0`). A launcher older than the stated
  version no longer offers, installs, applies or headlessly accepts such a
  bundle — the newest compatible subscribed build is offered instead, with
  one log line when the newest build was skipped, and a bundle whose
  unpacked manifest disagrees with its catalog entry is refused and cleaned
  up. Bundles without the field (everything published before it existed)
  remain compatible with every launcher, and ABI versions outside the
  supported range are skipped the same way. Note: engines carrying the
  field must only be published once the 0.6.0 launcher is released, because
  older launchers reject the whole index/manifest over the unknown field.
- Engine bundles now ship third-party licence texts under `licenses/`:
  the flat `reims-util.LICENSE` kept from before, plus a `third-party/` tree
  for QEMU, reims-vgpu and reims-util, and on Windows the licence of every
  shipped MSYS2 runtime DLL under `third-party/msys2/<package>/` (in-tree
  texts where a package installs none). Every copy is guarded, so a pin
  that lacks a text warns instead of failing the build; the manifest hashes
  the licence files like every other bundle file.
- Static multi-display VMs: a VM can now have 1 to 4 displays (Configure and
  Settings, Display section), each in its own window. The count is registered
  with `reims-ctl create --displays` (an engine whose `reims-ctl` lacks the
  flag refuses the registration rather than silently booting one display) and
  a changed count re-registers the VM at the next start. Every display uses
  the same resolution for now — per-display resolutions are not yet offered —
  and Safe Mode (VMware SVGA) stays single-display. Plugging displays in or
  out while the VM runs is not part of this change.
- `vm delete`, `vm restart` and force-stop on the headless CLI: `vm restart`
  stops the running VM gracefully (ACPI grace, then QMP quit) and starts it
  again, refusing a suspended VM instead of booting over its saved state;
  `vm force-stop` (or `vm stop --force`) powers the VM off at once through
  `reims-ctl stop --force`, with the same QMP quit fallback; `vm delete`
  (needs `--yes`, `--keep-files` leaves `vms/<name>` in place) drops the
  `reims-ctl` registration and removes the VM folders, refusing while the
  VM runs. A restart that stops the VM but fails to start it again reports
  `stopped: true`, and a CLI-driven delete/restart over the single-instance
  pipe records an event flag for the GUI (consumption follows in a later
  step).
- The same three operations in the GUI: the dashboard gains Restart and
  Force stop next to Suspend (force-stop behind a confirmation dialog) and
  a danger row with a Keep disk files switch and a Delete VM button, also
  confirmed — a full delete returns the launcher to setup, while keeping
  the files stays on the dashboard. The tray menu gains Restart while the
  VM runs, and a delete/restart done from the CLI while the launcher is
  open is reconciled on the next tick (the run state resets, or the new
  boot is adopted with its real start time) instead of leaving stale
  badges behind.
- Configurable system disk size at VM creation: the Configure step now offers
  a disk slider (32 GiB to the portable volume's free space, capped at
  4096 GiB) alongside RAM and vCPUs, defaulting to 128 GiB and accepted in
  `vm.toml` over 32..=16384 GiB. The choice is stored in `disk_size_gib`
  (absent at the default, so older `vm.toml` files read as 128 GiB) and sizes
  the thin qcow2 created for a fresh VM; picking more than the free space
  shown only warns, since the thin disk grows on demand. Resizing an
  existing disk is not part of this change.
- Disk resize for an existing VM (`vm resize SIZE` / `disk resize SIZE` on
  the CLI, Resize disk in the dashboard Snapshots card): grows the stopped
  VM's qcow2 with `qemu-img resize` to an absolute size (`256G`) or by a
  delta (`+64G`, units `M`/`G`, capped at 16 TiB), refusing overlays and
  shrinking; internal snapshots are allowed. A `disk-resize.json` marker
  beside the disk tracks the pending guest expansion, and the dashboard
  banner (or the CLI output) prints the Terminal command that expands the
  guest APFS container into the new space — the command is never typed
  into the guest automatically. The saved `disk_size_gib` follows when the
  new size is a whole GiB count.
- Import an existing disk at VM creation: the Configure step's new
  Existing disk source takes a qcow2, raw or VMDK image you already have
  (detected by `qemu-img`, never by extension), converts it to
  `disk.qcow2` in the new VM's folder with progress and cancel, and only
  then registers and starts the VM. Linked overlays, internal snapshots,
  raw devices, this VM's own folder and a running donor VM's disk are
  refused before anything is written, and the source file is never
  modified.
- VM sizing and device settings in Settings: a Machine card edits RAM
  and vCPUs, the disk controller (NVMe/SATA — refused while the installer
  is attached), graphics (reims-vgpu/Safe Mode), resolution, audio and
  automatic guest setup, saving each to `vm.toml` at once for the next
  start. Registration now passes the configured `--audio` choice instead
  of always enabling sound, and applies a non-default disk controller
  with `reims-ctl set --disk-controller` after `create` (a tool without
  the flag refuses a non-default controller instead of booting the wrong
  bus).
- System tray status icon and Screenshot item: the tray icon gains a
  status dot (green running, orange busy, orange pause bars when
  suspended, a grey ring when stopped) with a matching
  `Reims Studio — {state}` tooltip, and the tray menu gains a
  Screenshot item that copies the guest screen to the host clipboard.
  The menu is reordered (safe items first, the state-changing
  Suspend/Restart/Stop group below, Quit last) and gains an explicit
  graceful Stop item.
- True hide to tray on window close: closing the window now hides it
  (`ShowWindow(SW_HIDE)` on Windows; minimize plus skip-taskbar on
  Linux/X11) instead of only minimizing, falling back to minimize
  wherever a tray icon or hide support is missing. The preference
  moved from Appearance to the new Shell settings card and its
  persisted key migrated from `tray_minimize` to `tray_hide`.
- `--background` and `--start-vm` launch flags, plus launch-at-login:
  `--background` opens the GUI hidden in the tray (a second such
  launch against a running instance exits silently, without focus),
  `--start-vm` starts or resumes the VM once after opening, and the
  Shell card can register either at every login (Startup shortcut on
  Windows, autostart entry on Linux, always with `--background`) or
  start the VM whenever the app launches.

### Changed

- Aspect lock registers the resolution as a shape (`--resolution 16:9`)
  instead of passing `REIMS_VGPU_WINDOW_LOCK_ASPECT=1` at start: the
  engine window now keeps the shape natively, resizing in whole steps
  and opening at most 1080px high, so a locked 3840x2160 or 2560x1440
  preset opens at 1920x1080. A resolution whose shape needs steps
  larger than the engine allows (1366x768, 3440x1440) falls back to the
  plain size — with the launcher snapping the window back as before,
  and the Configure/Settings note naming the nearest shape that fits —
  and against a pre-shape engine bundle the legacy env switch is still
  passed at start, so older bundles keep working. Toggling the lock or
  changing the (auto-resolved) resolution now re-registers the VM at
  the next start, since the shape is baked into the registration; a lock
  changed while the VM is suspended is applied on resume instead (through
  `reims-ctl set --resolution`, when the display count is unchanged).

### Fixed

- On native Wayland the "guest-window options cannot work" warning no
  longer fires for a shaped VM: the shape is kept by the engine window
  itself, so only borderless mode and the aspect-lock fallback snap
  still need X11 or XWayland.
- Diagnostics exports now recognise the new engine's host-memory limit
  refusal as `HOST_MEMORY_LIMIT` (an allocation refused past the limit
  derived from guest RAM; raising the VM's RAM is the lever) and the
  low-memory hint also matches its OS out-of-memory forms
  (`out-of-host-memory`, `outofmemory`, and related wordings) — counts
  telemetry codes alone still produce no finding.
- Windows clipboard reads now decode BI_BITFIELDS DIB images from the
  host clipboard instead of dropping them, so host-to-guest image pastes
  keep working with apps that copy in that layout.
- Suspend/resume over the single-instance pipe waits longer before
  giving up, and an empty retained clipboard slot in the guest agent no
  longer wedges later pastes — the staged-paste path reports its last
  failure instead of blocking silently.

## [0.5.0] - 2026-12-10

### Highlights

**This version ports the GUI to iced 0.15 with the vello-cpu software renderer — no GPU required, and far lighter on memory.**

### Breaking

- The GUI moves from iced 0.14 (wgpu + tiny-skia) to iced HEAD
  (`0.15.0-dev`, pin `82c1e9e`) with vello-cpu as the only renderer:
  wgpu and tiny-skia are no longer built, and no GPU adapter is
  required — the software path is now the built-in default instead of
  an opt-in backend. Page-level scrolling is no longer smooth (smooth
  scroll is off for full-page scroll areas only; bounded areas stay
  smooth as before) — on the software renderer it felt like swimming.
  Builds currently depend on git pins (iced HEAD and the shadcn-iced
  port fork) until iced 0.15 ships.

Measured before/after (release binaries; idle on the first screen):

| Metric | Before: 0.14 / wgpu | After: 0.15-dev / vello-cpu |
| --- | --- | --- |
| RAM, Private Bytes (Windows) | 243–250 MB | ~16 MB |
| RAM, Working Set (Windows) | 165–175 MB | ~38 MB (≈×5) |
| Windows `.exe` size | 15.99 MB | 13.11 MB (−18%) |
| Linux binary size | 20.18 MB | 17.65 MB (−13%) |
| Linux `tar.gz` size | 9.13 MB | 8.08 MB (−11%) |

The previous software fallback (tiny-skia) measured 22–30 MB Private
Bytes on the same screens; the figures above compare against the
previous default GPU path. On a minimal skeleton app the same switch
measured 195 → 7 MB Private Bytes and 51 → 24 threads.

## [0.4.2] - 2026-12-10

### Added

- Bundled `reims-clip-tool` clipboard helper on Linux, shipped beside the
  launcher (and staged there by the Linux autoupdater): it owns the X11
  side natively and delegates to `wl-copy`/`wl-paste` on Wayland.
  Platform clipboard access goes through this helper alone — system
  tools are used only inside the helper's Wayland delegation — and when
  no helper is present or it fails, guest files/images fall back to the
  staged `clipboard-guest/<id>/` folder, so host↔guest clipboard
  transfer still works on minimal installs with no clipboard tool.
- Doctor probe for `libxkbcommon-x11.so.0` on Linux: a missing library
  is now a blocker naming the `libxkbcommon-x11-0` package (Debian/
  Ubuntu: `sudo apt install libxkbcommon-x11-0`) instead of the GUI
  panicking before any window opens. The base `libxkbcommon.so.0` does
  not satisfy winit's `xkbcommon-dl` loader.
- Doctor probe for `kvm.ignore_msrs` on Linux: the finding now reads
  `/sys/module/kvm/parameters/ignore_msrs` and reports whether
  unsupported MSR accesses are ignored (as USB passthrough recommends),
  warns when the parameter reads off, or unreadable on a KVM-capable
  host, instead of leaving it an unchecked manual recommendation.
- Tray watcher diagnostics on Linux: startup now logs once when no
  `StatusNotifierWatcher` host is found or the host cannot be verified
  (and logs when a retry later finds one), and Settings shows a hint
  when no tray host is detected, instead of the tray icon silently
  never appearing on desktops such as stock GNOME.

### Fixed

- Portable root on Linux now also resolves beside the executable when a
  `settings.toml`, `engines/` or `vms/` there marks a portable root:
  a menu launch starting in `$HOME` finds its engines, VMs and cache in
  the bundle folder instead of the home directory.
  `REIMS_PORTABLE_DIR` still wins when set.
- Xfce fallbacks for system appearance and display scaling on Linux:
  follow-system theme detection now reads the Xfce `xfconf` theme name
  (only an explicit `-dark`/`-light` marker counts; a bare name falls
  through), and monitor scaling falls back to Xfce `xfconf-query`
  (`/Xft/DPI`, then `/Gdk/WindowScalingFactor`) when `xrdb` yields no
  usable `Xft.dpi`, before GNOME `gsettings` — so HiDPI recommendations
  are no longer stuck at 100% on Xfce.

## [0.4.1] - 2026-12-10

### Added

- Doctor one-click fix for the `Microsoft-Hyper-V-Hypervisor` blocker on
  Windows: enabling `HypervisorPlatform` alone was not enough for WHPX, so
  the fix now enables both features elevated (with the required restart),
  matching the complete Linux fix set. The finding also gained a help
  entry.

### Fixed

- `--cli` commands against a running instance that never replies now time
  out and report the failure instead of hanging forever (the Windows pipe
  client ignored its reply timeout); the instance endpoint also hashes a
  canonicalized root path, so spelling variants of one portable folder no
  longer look like two instances.
- Host→guest clipboard capture on Linux X11 sessions: the sequence probe
  preferred `wl-paste` unconditionally, pinning capture at zero when
  wl-clipboard was installed but unused; it now prefers `xclip` on X11 and
  falls through when the first tool fails, like reads and writes already did.
- Doctor color depth on Linux is probed (`xdpyinfo`) instead of invented
  as 32-bit; when no probe can read it, the finding warns "unknown"
  instead of reporting a passing depth.
- A shared NTFS portable folder on Linux is no longer reported as an
  unrecognized filesystem (`ntfs3`/`fuseblk` are supported).
- Borderless guest window on Linux now fills the target display and
  restores the original geometry on exit, matching Windows; window
  discovery picks the largest visible guest window on both OSes.
- A failed update download no longer overwrites a previously downloaded
  update: archives are verified before publishing, not after.
- Host probes (Doctor, monitors) are bounded by a timeout and degrade to
  "unknown" instead of hanging the launcher when a tool wedges.
- Suspend resume/quit failures and a failed disk-compaction rollback are
  now reported in the error instead of being silently swallowed.

## [0.4.0] - 2026-12-09

### Added

- Display and clipboard preferences in `vm.toml` (wizard Configure step and
  Settings → Display & sharing): lock the guest window to the guest
  resolution's aspect ratio, resolve the guest resolution from the target
  display at every start (`target_display`, stored resolution as fallback),
  borderless guest window while the VM runs, and typed clipboard sync for
  files and PNG images between host and guest (opt-in; the host OS
  clipboard on Windows, `wl-copy`/`xclip` elsewhere when present, a staged
  folder otherwise).
- Additional named shared folders: `[[shared_folders]]` entries in
  `vm.toml` mount beside ReimsShare in the guest at `~/ReimsShare-<id>`,
  read-only supported; listed read-only in Settings.
- Diagnostics export: About → Export diagnostics bundle and
  `reims-studio --cli diagnostics export [path.zip]` write a redacted zip
  (summary, Doctor findings, known log-signature findings, the VM config
  when readable, and tailed logs — the GUI bundle also includes the in-memory launcher
  log) to `reports/` by default; the CLI accepts an explicit path. The copied About
  diagnostics text is redacted the same way (paths, tokens, MAC/UUID/
  serial-like values).
- Unicode typing: the CLI `type` command queues text that has no QMP qcode
  for the guest agent to type through the guest's own input stack.
  Interactive typing in the engine window is unchanged.
- Architecture boundary tests (`crates/app/tests/architecture.rs`):
  Win32 confinement to the platform layer, process-spawning and
  console-printing surfaces, crate dependency direction, and a source
  file-size ratchet.

### Fixed

- Registration now passes `--graphics` to `reims-ctl create` when the
  bundled tool supports it, so Safe Mode (`vmware-svga`) actually takes
  effect at start instead of only in the rendered `--check` command; a
  graphics change also refreshes a stale registration. An engine without
  the flag refuses Safe Mode with a clear error instead of silently
  booting the accelerated device.
- Suspend/resume reconcile unknown QMP outcomes: a migration whose
  connection dropped is classified from `query-migrate` before anyone
  continues or quits the source (completed → seal and quit, failed →
  resume the guest, unknown → leave the VM paused with a pending marker
  for the next attempt), and a lost resume `cont` reply is verified
  against the guest's actual state.
- Files dropped onto the launcher window are bounded (256 entries,
  2 GiB per file, 4 GiB total), symlinks are skipped instead of followed,
  and copies rename into place so the guest never sees a partial file.
- Guest shared-folder sync no longer depends solely on the kernel
  WebDAV mount: the mount itself now works headlessly on current macOS
  (credentials travel in an fd-3 descriptor, never in the URL), behind a
  canonical symlink with a probe watchdog that flips to HTTP manifest
  sync (`/dav-manifest/<id>`, conflict-counted) when the mount hangs, and
  the background-sync lock carries the owner pid so a lock orphaned by an
  agent restart is taken over at once (a pid-less leftover instead fails
  safe and stays held until removed). WebDAV `LOCK`/`UNLOCK` are
  implemented for real (a locked path rejects writes that do not present
  the lock token) instead of advertised only — advertised honestly as
  DAV class 1, with `COPY`/`MOVE` not implemented — and guest clipboard
  files/images move through
  AppKit pasteboard APIs because the classic AppleScript idioms are
  rejected on current macOS.
- Queued unicode typing inserts through a staged-paste handshake (the
  guest stages the text with stealth pasteboard markers, the launcher
  presses Cmd+V over QMP, the guest restores the user's clipboard), so
  it no longer needs Accessibility permission in the guest; the guest
  also reports its frontmost window to the bridge, which stores the
  latest report at `GET /active-window` for host automation/clients.
- The single-instance pipe between the GUI and `--cli` now bounds its
  handlers (64 concurrent, 64 KiB per request line, 30-second read
  timeout on both platforms), so a stuck client can no longer hold the
  GUI's command path open indefinitely.
- The cached QMP session is keyed by its dial endpoint alone: callers
  that disagree on the legacy TCP port no longer split one connection
  into two (which dropped keystrokes to greeting races), while the
  configured port remains the TCP fallback when no socket answers.

## [0.3.0] - 2026-12-07

### Added

- Interface language (i18n): the entire GUI — setup wizard, dashboard,
  Engine/Settings/About pages, Doctor findings and fixes, fix-help
  walkthroughs, tray menu, statuses, toasts and launcher logs — renders
  in English, Russian, Spanish, French, German, Brazilian Portuguese
  and Arabic (Fluent bundles, English fallback; Arabic gets frame-level
  RTL mirroring and full CLDR plurals). The welcome step opens with a
  language picker — the system language is pre-selected and badged,
  each row greets in its own language — and the choice persists in
  `ui_settings.toml` (`language = "ru"`), changeable later in Settings.
  See [docs/I18N.md](docs/I18N.md).
- Reachable guest services: the wizard can forward the guest's SSH
  (this PC only, 127.0.0.1:2222), file sharing (every host interface,
  port 1445) and Screen Sharing (every interface, port 5900) into the
  guest over user networking — from the next start, and reachable from
  other devices on the host's network without a second network card.
  The forwards are saved per VM (`forwards` in `vm.toml`); the
  dashboard's Network section edits them (presets, custom ports,
  per-forward bindings) and shows the addresses the guest agent
  reports about itself. A VM may also opt in to having the one-time
  guest-tools setup typed into the guest automatically at the
  installed system's first start, instead of a manual copy-paste.
- macOS-style guest key chords: the CLI `key` command now accepts
  `cmd`/`command`/`meta`/`super`/`win` (sent as ⌘) and `option` (sent as
  ⌥) spellings — trimmed and case-insensitive — instead of letting QEMU
  reject the chord. A per-VM keymap (`keymap` in `vm.toml`, edited in
  Settings → Keyboard shortcuts with per-modifier remapping and a live
  preview, or per-invocation via `--keymap mac`) makes the host's Ctrl
  send Cmd to the macOS guest; the default stays raw. Acceptance by the
  bundled QEMU is pinned by an ignored real-QEMU test, and the chords
  were verified against a booted macOS guest (Spotlight, copy via
  Cmd+C). Interactive typing in the QEMU display window is unaffected:
  that path belongs to the engine's display layer, not the launcher.
- Engine update offers: when a subscribed channel publishes a build
  newer than the VM's recorded engine, the dashboard offers it —
  changelog summary, download, and apply after stopping the VM (a
  running or suspended VM parks the offer as ready-to-apply; older
  builds are never offered). Settings → Engine updates chooses the
  subscribed channels, Master on by default (`engine_update_channels`
  in `ui_settings.toml`), and the Engine page badges the newer build.
- Custom guest key bindings: exact per-VM bindings (`[[keymap.bindings]]`
  in `vm.toml`) remap one host chord to a guest chord — e.g.
  `alt+space → cmd+space` opens Spotlight — checked before the
  modifier rows, guest side literal. Settings → Keyboard shortcuts
  edits them (live preview, quick chips for the common pairs); each
  modifier row there offers Ctrl/Alt/⌘Cmd/Shift/ignore targets, so a
  global Ctrl→Cmd swap is a single toggle, and the Custom preset tab
  actually selects custom mode. Bindings apply to CLI `key` chords
  only. Verified against a booted macOS guest.

## [0.2.1] - 2026-12-06

### Added

- `drag <x1> <y1> <x2> <y2>` CLI command: press at the first point, move to the
  second (interpolated over one QMP connection) and release, next to
  `click`/`mouse` for guest drag-and-drop automation.
- Per-channel engine catalog: master/development/patched builds listed
  separately with per-build changelogs; newly published builds appear after a
  silent background refresh instead of a manual one.

### Changed

- Master and development engines are built from the gated-capture reims-vgpu
  fork and the merged QEMU head (the master engine was republished from them).
- The QMP socket is resolved the way current reims-ctl creates it (runtime
  directory, FNV-1a hash of the canonical VM path, in-directory `qmp.sock`
  fallback), so suspend/resume, `shot` and guest input work against current
  engine bundles.
- Appearance follows the OS theme detected off the UI thread; About, Settings
  and dashboard cards pack by natural height on wide windows, and the expanded
  launcher log no longer collapses its column.
- Guest tools rebuilt as vertical Clipboard/Shared-folder sections with honest
  agent status and automatic one-time agent bootstrap over QMP.

### Fixed

- Guest clipboard agent: scripts are written with LF endings (a Windows
  checkout embedded CRLF that crash-looped the agent in the guest) and the
  agent installs into `~/.local/bin` instead of `/usr/local/bin`, which
  standard macOS users cannot write — clipboard sync works in both directions.
- The guest bridge answers `401` with a `WWW-Authenticate: Basic` challenge,
  so Finder/`mount_webdav` retry with the bridge token and the shared folder
  mounts at `~/ReimsShare`.
- `click` sends move, press and release as separate QMP commands; bundled into
  one command the USB tablet polls them away and the guest never sees the click.
- Bundled-tool spawns no longer flash a console window on Windows.
- The duplicated Windows/WHPX doctor header (missing icon fallback) is fixed.

## [0.2.0] - 2026-12-06

### Added

- Disk snapshots from the Snapshots card: list (newest first), create, restore
  and delete via `qemu-img snapshot` on the stopped VM.
- Disk compaction from the Snapshots card: preserves qcow2 options, verifies
  the result, refuses linked overlays, snapshots and low space.
- VM suspend/resume from saved state; suspended badge, Resume/Discard actions,
  edits blocked while suspended.
- Drag files onto the launcher window into the shared `incoming/`; the guest
  agent mounts it at `~/ReimsShare` over WebDAV.
- Release notes and the CI report are one plain list: commits since the
  previous tag grouped by `Area:` (direct commits and PRs alike, refs
  linked), then changelog/compare/previous-release links. The release
  page carries only the platform files and one merged `SHA256SUMS`, which
  the autoupdater verifies against.
- `--cli` headless surface over the same core: `doctor`, `runtime list|check`,
  `vm status|start|stop|suspend|resume|discard-suspend`,
  `installer eject|attach`, `snapshot list|create|restore|delete`, `compact`,
  `shot <path.png>`, raw `qmp <json>`, `update check`, with `--json`, `--yes`
  and `--portable`. A running GUI serves commands over a per-portable-folder
  named pipe (single-instance handoff: a second launch focuses the window);
  without an instance, commands run in-process.
- CLI input sugar for guest automation: `key <chord>`, `type <text>`,
  `click <x> <y>` and `mouse <x> <y>` over QMP `send-key`/`input-send-event`.
- GitHub release autoupdate: startup and periodic checks, a floating progress
  card with ring, percent and speed, SHA256SUMS-verified download and a
  helper-script executable swap, with a Settings kill-switch.
- System tray on Windows and Linux: Open, Start/Stop/Suspend/Resume by VM
  state, Quit, plus optional close-to-tray minimize.
- GPU rendering via wgpu with a tiny-skia fallback; the guest preview is
  downscaled at capture so scrolling stays smooth.
- Appearance presets (base colour, accent, corner radius) persisted in
  `ui_settings.toml`; the OS appearance is the default until the user picks.
- Installer boot guard: booting with the installer image attached asks for
  confirmation instead of starting the installer over an installed system.
- Engine manifest capabilities: builds advertise features (e.g. `vm-suspend`)
  and the launcher gates suspend/resume on them.
- The launcher adopts a VM that is already running (started externally or
  before a restart) and relaxes its idle tick from 250 ms to 1 s.

### Changed

- Internal architecture, no behaviour change: `Studio` fields grouped into
  named domain sub-states (`form`, `vm`, `snapshots`, `suspend`, `preview`,
  `installer`, `engine_install`, `bridge`, `gpu`, `doctor`, `metrics`,
  `theme`, `update`, `tray`); the autoupdate candidate now lives only inside
  `UpdateState` (failed downloads keep it for Retry); engine resolution
  unified for boot and `--cli`; `update_check` and `host_facts` split into
  submodules; crate-internal `super::*` imports replaced with explicit ones.

### Fixed

- Linux CI: Windows updater helpers are no longer dead code
  (`cfg(any(windows, test))`).
- Nightly: installs pinned `cargo-nextest`; env-gated ignored tests skip
  instead of failing; golden regeneration behind `REIMS_BLESS_GOLDEN=1`.
- CI parity: Windows runs the same gates as Linux (MSRV on both OSes); the
  Linux release smoke-tests the extracted tarball.
- Snapshots card: chain/creation/age/size/usage table, naming, restore/delete
  confirmations; live progress in compaction/suspend toasts.
- Engine switches no longer recreate `disk.qcow2` or reset `OVMF_VARS.fd`.
- Stale `reims-ctl` registrations (portable folder moved, engine changed,
  installer mismatch) are recreated before start instead of pointing at dead
  paths.
- The recorded engine is remembered across catalog misses and refreshes;
  `--check` verifies the recorded engine instead of the cached channel build.
- Installer eject preserves the live OVMF variables and clears the installer
  badge immediately; VM stop uses an 8 s ACPI grace then QMP `quit` instead of
  the 90 s ctl timeout.
- Suspend snapshots are sealed and validated by semantic fingerprint
  (RAM/vCPUs/resolution/graphics/disk bus and engine/QEMU revisions), not the
  volatile ctl config; resume restores the `-L` firmware path.
- Engines page scrolls instead of clipping the detail card; engine changelog
  containers are bounded.
- Engine factory: a channel's first publish can start from an empty catalog;
  pinned upstream revisions (reims-vgpu, QEMU Windows/Linux) bumped.

## [0.1.1] - 2026-12-05

### Added

- Guest bridge in-process: clipboard sync and file portal with no separate
  binary; dashboard loopback health probe, bidirectional clipboard sync.
- `docs/ENGINE.md`: engine factory, repository variables, channel/tag naming,
  `build-state.json` contract.
- `SECURITY.md` and a private reporting link in the issue chooser.
- `CHANGELOG.md` and the process above.
- Nightly workflow for ignored GPU, network and binary tests.
- CI: MSRV, scripts, workflow and Python gates; smoke test of the published
  launcher on a generated portable folder.
- Build-provenance attestations for release assets.
- `docs/UI_STYLE.md` contract; UI changes must follow it and attach
  dark/light screenshots.
- Branding: embedded `reims-studio.ico`, runtime PNG window/taskbar icon,
  Linux `.desktop` entry with PNG/SVG icons.

### Changed

- `cargo deny check` is the only advisory source; `cargo audit` retired.
- Release artifacts: Windows `.exe`, Linux `reims-studio-linux-x64.tar.gz`,
  one merged `SHA256SUMS`, `LICENSE`/`NOTICE` with the binaries.
- Single publish job creates releases (no leg races, no write token in build
  legs).
- Actions pinned to commit SHAs, updated by grouped Dependabot PRs.
- Engine `patched` channel fails when `patches/` is empty.
- Version normalized once per release (`v1.2.3` tag push = `1.2.3` dispatch).
- Setup wizard: 7 → 5 steps (Configure merges version/source/sizing; Summary
  removed, **Open dashboard** on Install, enabled once the VM runs).
- Welcome is a product hero (logo + pitch); engine details show readable
  dates and short copyable commit SHAs.
- Recovery checklist: modal removed, lives on Configure after VM creation.
- Doctor advisory confirmation: highlighted row, survives re-runs with
  unchanged findings.
- Configure sizing from host facts: RAM slider (8 GiB recommended, 3/4 below
  8 GiB, 2 GiB floor), vCPU up to logical CPUs (physical cores, cap 8),
  resolution dropdown defaulting to the probed native resolution
  (Windows WMI, Linux `xrandr`).

### Fixed

- Snapshots pass the tag as `qemu-img snapshot -c`.
- OVMF validation: `OVMF_CODE.fd`/`OVMF_VARS.fd` sizes need not match;
  missing/empty still rejected.
- Guest gateway `10.0.2.2` (old `10.222.0.2` was unreachable).
- Clipboard token from the portable VM folder (old `reims-ctl` copy: 401 on
  every bridge request).
- Blank screendump on shutdown no longer replaces the last good preview;
  QMP stop errors are not preview failures.
- Attached installer shows ready on launch (was "Installer not prepared").
- UI smoke captures the window with `PrintWindow`, not the screen.
- No frozen UI on VM start: registration, QEMU launch, bridge startup and
  OpenCore settings run off the UI thread.
- Doctor keeps the advisory acknowledgement across re-runs.
- Doctor reads firmware virtualization, CPU extensions and hypervisor
  separately (no WHPX inference); unreadable flag is a warning.
- Under 4096 MiB free RAM is an advisory warning, not a blocker.
- Removed `intel_uhd` Doctor warning and auto video-decode disable (upstream
  reims-vgpu #142 closed; the apple-gfx path no longer exists).
- Catalog: both hosts default to `master`; a 404 retries the published
  `engines-master/index.json`; fetch errors name the URL.
- Engine releases cumulative: archives and per-build changelogs accumulate,
  `index.json` keeps earlier builds; engine ids are UTC stamps
  (`win64-master-20261202T180000Z`).
- Engine build state records `build_id`; new `engine_id` format covered by
  Python and Rust contract tests.
- Ignored e2e test: setup wizard from Welcome to VM creation on a real engine
  bundle (`REIMS_E2E_PORTABLE_ROOT`).

