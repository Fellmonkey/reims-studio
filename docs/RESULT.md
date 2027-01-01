# Delivered Result

A Reims Studio release publishes a launcher, engine bundles and a JSON engine index. The user receives a portable folder that runs without compilation.

## Release artifacts

| Artifact | Description |
|---|---|
| `reims-studio-windows-x64.exe` | Windows x64 launcher, MSVC, UTF-8 and `longPathAware`, `asInvoker`, published as an executable file |
| `reims-studio-linux-x64.tar.gz` | Linux x64 launcher with the executable bit preserved, the bundled `reims-clip-tool` helper beside the launcher, the layer `.so` and its JSON, the `reims-studio.desktop` desktop entry, branded icons under `icons/`, and `LICENSE`/`NOTICE` |
| `reims-studio-linux-x64.AppImage` | Linux x64 AppImage built from the same release leg: launcher and `reims-clip-tool` under `usr/bin`, the layer pair, desktop entry and icons, `LICENSE`/`NOTICE`, and a bundled `libxkbcommon-x11` stack under `usr/lib/reims-studio/lib`; `AppRun` sets `LD_LIBRARY_PATH` and defaults `REIMS_PORTABLE_DIR` to `$XDG_DATA_HOME/reims-studio` |
| `reims-studio-windows-arm64-beta.exe` | Windows ARM64 **beta** launcher (same packaging as the x64 exe); published only when its non-blocking beta leg succeeds, untested on real hardware, no support claim |
| `reims-studio-linux-arm64-beta.tar.gz` | Linux ARM64 **beta** launcher with the x64 tarball layout; same beta caveats as the Windows ARM64 asset |
| `reims-studio-linux-arm64-beta.AppImage` | Linux ARM64 **beta** AppImage with the x64 AppImage layout and the aarch64 `libxkbcommon-x11` stack; published only when its non-blocking beta leg succeeds, same beta caveats |
| `SHA256SUMS` | Checksums of the launcher files the release actually carries (x64 always; the ARM64 beta legs only when they succeeded), merged by the single publish job (the only checksum asset; the autoupdater verifies against it) |
| Engine archives | Per OS, channel, architecture and pinned revision (`win64-<channel>-<revision>.tar.zst`, `linux64-...` under `engines-<channel>`; `linux_aarch64-...` under the separate ARM release `engines-arm-<channel>`, beta); SHA256 in the matching `index.json` ([ENGINE.md](ENGINE.md#arm-channel-beta)) |
| `index.json` | Available engines, checksums, supported macOS range; one per channel and architecture (`engines-<channel>` for x64, `engines-arm-<channel>` for ARM) |
| `build-state.json` | Last built upstream revisions per channel release |
| Guest assets | OVMF, option ROM, OpenCore template, guest kexts (inside the x64 engine bundle; the ARM bundle carries the arm64e guest payload instead) |

The GPU-selection layer (`VkLayer_reims_gpu_select`) is not a loose release
asset: the launcher points `VK_ADD_LAYER_PATH` at the engine bundle's `bin/`,
which carries its own copy, and the Linux tarball and AppImage also pack the
layer inside the bundle.

Every launcher asset carries build provenance attested by
`actions/attest-build-provenance`; verify one with
`gh attestation verify <file> -R Fellmonkey/reims-studio`. `LICENSE` and
`NOTICE` travel inside the Linux tarball and AppImage; the Windows launcher is
a single `.exe` asset. The release report requires the x64 Linux leg to ship
both the tarball and the AppImage and checks both against the merged
`SHA256SUMS`; an ARM64 beta leg that arrives must also ship its AppImage
(missing one drops the optional beta leg with a warning, like a missing main
asset). `scripts/build_appimage.sh` picks the x86_64 or aarch64 tooling and
`libxkbcommon-x11` closure from the leg's suffix, with pinned `appimagetool`
and type2 runtime downloads verified by SHA-256.

### Linux packaging, AppImage and NixOS

A process started from an AppImage is detected through the runtime's `APPIMAGE`
variable: autostart entries point at the `.AppImage` file (never the ephemeral
`/tmp/.mount_*` copy), and the launcher update picks the `.AppImage` release
asset and replaces the file in place through the same wait-move-relaunch
helper the portable tarball uses. A release that does not carry the `.AppImage`
asset offers no update to an AppImage build instead of downloading the tarball.

The repository is also a Nix flake (`flake.nix`, `nix/package.nix`,
`nix/module.nix`): `packages.<system>.reims-studio` builds the launcher from
source and wraps it in an FHS environment (`buildFHSEnv`) for x86-64 and ARM64
Linux; `apps.default` runs it; `overlays.default` exposes `pkgs.reims-studio`;
`nixosModules.default` adds `programs.reims-studio.enable` (plus optional
`package` and `hostTuning`, default true). The FHS root supplies the
X11/Wayland libraries (including `libxkbcommon-x11`), the Vulkan loader and
every runtime library the downloaded prebuilt engine bundles (QEMU, `qemu-img`,
`reims-ctl`) link or dlopen, so they run on NixOS without `/usr/lib`
workarounds; host GPU drivers and Vulkan ICDs stay under `/run/opengl-driver`,
which is on `LD_LIBRARY_PATH` and in the FHS loader path. The wrapper defaults
`REIMS_PORTABLE_DIR` to `$XDG_DATA_HOME/reims-studio` and sets
`REIMS_PACKAGE_MANAGER=nix` so the in-app updater refuses to overwrite the
store and names Nix as the update path. `reims-clip-tool` is installed beside
the launcher in `libexec/` (with a `bin/` symlink) so clipboard sync resolves
it. `hostTuning` is a set of independent fixes, all enabled by default:
`vulkan` (enables `hardware.graphics` and adds `vulkan-loader` to
`hardware.graphics.extraPackages`), `kvmIgnoreMsrs` (persists
`options kvm ignore_msrs=Y`), `maxMapCount` (sets `vm.max_map_count = 4194304`),
and `udevRules` (installs the USB passthrough and raw-disk rules at
`70-reims-ctl-usb.rules` and `71-reims-ctl-disk.rules`, the paths Doctor reads).
Doctor's USB usability probe skips hub nodes (`bDeviceClass` 09) because the
upstream passthrough rule intentionally excludes hubs, and the Vulkan loader
probe also accepts a loader from `LD_LIBRARY_PATH` (the Nix package wrapper
supplies it). Source checkouts commit the prebuilt macOS guest helpers under
`crates/app/assets-prebuilt/`, so the
default source
and Nix builds embed them like the official bundles; `guestAssets` (a directory
with `guest-agent`, `wingeom` and `overlayd`) can override that baseline.

`signatures.json` is a `reims-core` contract format: the launcher embeds its six-entry catalog in the diagnostics analyzer, and `crates/core/tests/fixtures/signatures.json` is a three-entry format sample. A catalog published with engine releases is not shipped yet.

## Launcher release channels

The launcher update check follows a release channel stored as
`update_channel` in `ui_settings.toml` (`stable` by default, `alpha` or `dev`
opt-in through Settings → Appearance or `update check --channel <channel>`).

- `stable` reads GitHub's `releases/latest`, which never returns a
  prerelease.
- `alpha` and `dev` read the recent releases list and accept only tags with
  an `-alpha…`/`-dev…` suffix; any other suffix (`-rc.1`) is never offered.
- `release-app.yml` publishes a tag with a prerelease suffix as a GitHub
  prerelease, so a prerelease cannot reach stable users.
- Versions compare with SemVer precedence (`0.7.0-alpha.1 < 0.7.0-alpha.2 <
  0.7.0`); build metadata is ignored.
- The platform asset is `reims-studio-linux-x64.AppImage` on x86-64 Linux or
  `reims-studio-linux-arm64-beta.AppImage` on ARM64 Linux when the running
  process was started from an AppImage; every other build uses the portable
  asset names.

Two channel axes exist and are independent:

| Axis | Values | Where |
|---|---|---|
| Launcher updates | `stable`, `alpha`, `dev` | `ui_settings.toml` `update_channel`; release tags `vX.Y.Z`, `vX.Y.Z-alpha.N`, `vX.Y.Z-dev.N` |
| Engine bundles | `master`, `development`, `patched` | `settings.toml` `channel`; `engines-<channel>` releases |

`stable` never sees a prerelease of the launcher; engine `master` is the
default and has nothing to do with launcher `stable`.

## First-run flow

1. Start the launcher. The UI runs on the `vello-cpu` software renderer (no GPU required); `ui_booting.flag` is removed after three seconds.
2. Select the engine channel in `settings.toml`. Both hosts default to `master`, the only published release; other channels fall back to it when their release is absent. On ARM hosts the catalog comes from `engines-arm-<channel>` instead, and a missing ARM master index is an empty catalog, not an error.
3. Doctor runs automatically in the background on every start; the setup wizard still shows it as a step with inline fixes. Settings keeps a visible result card and a **Run host checks** button. Persistent host changes from launch at login, Doctor fixes and Linux bridge-mode TAP preparation are recorded in the owner-only `<portable>/host-mutations.json`; **Settings → Host integration** or `reims-studio --cli host integration cleanup --yes` inspects statuses and removes only manifest-owned entries.
4. Create a VM. A thin 128 GiB disk goes directly on NVMe. RAM, vCPU count, resolution, HiDPI, MAC and USB IDs live in `vm.toml`. The Configure step also carries a per-VM **Storage folder** (`storage_dir` in `vm.toml`; empty keeps the disk, installer image and installer downloads in the portable folder, a chosen absolute folder puts them under `<folder>/<name>/` and `<folder>/installers/`; an existing stopped VM can be migrated later from **Machines → More actions → Move storage…** or the active VM's settings card), plus: **network mode tabs** (NAT / Bridge / Off, with the uplink picker in Bridge mode — the missing capture driver is named inline on Windows, and Linux bridge prerequisites are Doctor's business; full treatment in [BRIDGE.md](BRIDGE.md)); an optional **raw disk passthrough** choice (pick from probed candidates or type the device path, validated as a raw device path); an optional **unattended install** toggle (`recovery_only`, with its own Apple SLA checkbox that must be accepted before the form validates, plus a guest language field); and optional **offline provisioning** fields (full name, account name, password — held in memory only, never written to `vm.toml` — appearance auto/light/dark, and its own SLA acceptance).
5. Attach the macOS installer, boot with `ScanPolicy=983811`, then follow the mandatory Recovery checklist and the Post-Install steps.

## Post-Install checklist

- In Recovery Terminal run `defaults write "/Volumes/<Disk>/Library/Preferences/.GlobalPreferences" METAL_ERROR_MODE -int 5`.
- Use **Eject Installer** to detach the installer, switch `ScanPolicy` from `983811` to `983299`, and change OpenCore `Timeout` from `5` to `2` with `ShowPicker=true`.

## Diagnostics

The debug panel works over TCP QMP and unbuffered `stderr`. It provides shutdown, reset, kill, screendump, USB hotplug, Safe Mode, GPU isolation and verbose boot.

The dashboard shows a live VM preview from QMP screendump and three multi-state meters: RAM (guest reserved, system, available), CPU (guest vCPUs, busy, idle) and storage (VM disk, other files, free). GPU VRAM and shader counts are planned, not delivered.

Guest tools on the dashboard open the shared folder, copy its path and copy a bootstrap command that installs the clipboard agent in the guest. A per-VM switch (on by default) controls the automation: on, the launcher serves the agent and its updates from a host-only directory the guest cannot write; off stops serving them without uninstalling anything already in the guest. The guest bridge runs inside the launcher and synchronises the clipboard under the per-VM policy (text by default; files and images opt-in) in both directions; its badge reports a loopback health probe. Host capture retries a busy clipboard read without advancing the sequence, bounds guest files/image retries with backoff so a stuck payload does not block text, holds the Windows clipboard lock only for raw byte copies, and the guest agent applies host text against the actual pasteboard and keeps a fresh guest copy when its upload fails; the rebuilt guest agent is bundled. The log reader shows 72 lines with deduplication, pause, a page slider and copy buttons, collapsed by default. No scrolling widget is used inside the log itself; the page scrolls as a whole. Logs stay in memory.

Diagnostics export (redacted zip, from About or `--cli diagnostics export`) is delivered; crash decoding is delivered as a catalog-driven analyzer over the exported logs (GPU device-lost, Vulkan floor, WHPX unavailable, closed QMP, host-memory limit, out-of-memory) — the catalog is embedded in the launcher, not downloaded. Snapshots are internal `qemu-img` snapshots of `disk.qcow2`, not copies of OpenCore, OVMF variables or configuration.

Host integration: `reims_platform::host_mutations` records every persistent change outside the portable folder in a `host-mutations.json` manifest plus capped journal (atomic write, 0600 on Unix and the portable folder ACL on Windows; a sibling lock file serializes writers). `reims-studio --cli host integration list|status|cleanup [--json]` reports recorded entries and statuses (`applied`, `present`, `missing`, `stale`, `failed`); cleanup without `--yes` prints the plan and changes nothing, and with `--yes` removes owned entries in reverse order and reports removed, already-absent, skipped, failed and remaining (stop running VMs first). Probes report pre-existing or user-created targets as `present` and they are never adopted or deleted (the fixed launch-at-login entry managed by its toggle is the exception); `list`, `status` and Settings list manifest entries only. Host-modified files are `stale` and left in place; a failed apply rolls back and records no entry; cleanup also reverts residual owned state when the primary probe is absent. Settings → Host integration lists the entries and offers **Clean up all host integration** behind a confirmation list, runs cleanup off the UI thread, and is localized in all seven locales and RTL-safe. Tests drive the layer through a runner trait without touching the real host, covering cleanup of only manifest-owned entries, residual cleanup, uplink ownership, rollback and script error propagation.

## Stream display profile and App windows

The Stream display profile (App windows and Mac mode) is a preview on Windows x64 and Linux x86-64, controlled from the CLI, the Apps page and `--launch-app`/`--install-app`. `reims-studio --cli stream start [app_windows|mac_mode] [--vm <name>]`, `stream status [--json]`, `stream view <view>`, `stream pause` and `stream resume` drive a headless VM whose display is read over QEMU VNC and presented as native host surfaces - one per guest application window, or the full desktop as one Mac mode window. Windows uses the Win32 surfaces: App windows are borderless 1:1 windows (`Native` geometry policy, no fit shrink; Mac mode keeps the fit transform) with a rounded corner region, native caption-band dragging, live host edge/corner resizing synced to the guest window through guest-absolute synthetic pointer drags, per-window offsets (including other monitors, with the guest window not moved), per-window detected traffic-light geometry handled locally (close forwarded to the guest, minimize to the taskbar, green zoom as a deferred Option-click at the detected zoom center instead of macOS fullscreen, unclassified cluster clicks swallowed) and non-pointer focus raising via the guest `raise_window` job, while sheets and popups are owned borderless windows; Linux ships Wayland (`xdg_toplevel`, `FocusLive`) and X11 (`MIT-SHM` with `PutImage` fallback, `Mirror`) presentation backends selected from the session environment (`WAYLAND_DISPLAY` first, otherwise `DISPLAY`), with live verification on Linux desktops still pending. Master and development x64 engine bundles advertise the `window-stream` capability and ship the QEMU keymaps under `share/qemu/keymaps/`; the launcher refuses Stream start without the capability and the probed `reims-ctl start` flags. The guest agent streams window snapshots, deltas, heartbeats and events to the bridge's `/windows` feed (bearer-gated, 256 KiB cap, 3-second staleness), while the legacy `/active-window` route remains for the dashboard. Streamed surfaces reuse the native host drag-in relay and the guest drag-out exchange on all three backends (OLE on Windows, XDND on X11, `wl_data_device` on Wayland). `vm.toml` stores the `default_view_mode` preference, the Stream `[power]` policy (`idle_pause`, `idle_pause_delay_secs`, `wake_on_input`) and `pkg_helper`; suspend is refused while a Stream session is active and hibernation is disabled. The ephemeral `vms/<name>/runtime/` files (`stream.endpoint`, `stream.password`, `session.view`, `vnc.sock`) are removed on stop, while the app registry (`runtime/apps.json`) and icon caches (`runtime/app-icons/<sha>.png`, `vms/<name>/app-icons/<bundle>.ico`) persist.

The **Apps page** sits between Machines and Engine and shows the active VM's Stream status card, the Window / App windows / Mac mode view control, state-driven gate cards (no capability, Window-profile start/switch, stopped VM, inactive session, waiting for login, Stream failed, agent not reporting) and the live app library: search, loading/empty/search-empty/error states, registry tiles with cached PNG icons or placeholders, version, Running/Installing/Failed badges, window counts, inline errors, Open/Show/Uninstall actions, install (`.dmg`/`.pkg`/`.app`) and uninstall dialogs, progress banners and toasts. **Settings** carries the **App windows** card (preferred view, `headless_max_res`, capability row, package-helper toggle), the **Power** card (idle pause, delay, wake-on-input note) and the **Shortcuts and file types** card (Windows/Linux per-app shortcuts, `.dmg`/`.pkg` associations, `.app` folder verb on Windows, repair/remove-all with confirmation, ownership status); switching display profiles on a running VM asks for a restart confirmation. All new strings ship in the seven locales and RTL layouts.

**Host app registry and flows.** The launcher owns `vms/<vm>/runtime/apps.json` (schema v1, atomic owner-only write, strict validation), caches 256×256 PNG icons and PNG-in-ICO engine icons, and stages installers under the VM share's `.apps-inbox/<uuid>/<name>` (`.part` + rename, streamed SHA-256, 32 GiB / 100,000 entries / depth 64, symlink checks, cleanup after each install, stale cleanup at bridge start and full cleanup on VM stop). Every bridge session attaches a fresh `AppsJobService`; the Apps page and CLI drive refresh/list, install `.dmg/.pkg/.app`, open, show/raise and uninstall for managed apps, and map guest errors to localized notices. `list_apps` also scans `/System/Applications`, `/System/Applications/Utilities` and `/System/Cryptexes/App/System/Applications`; these system apps are listed read-only (`managed: false`) and can be opened, launched and given host shortcuts, while installs/uninstalls are limited to `/Applications` and `~/Applications` (uninstalling a system bundle returns `InvalidPath` with `detail.path`). The rebuilt guest agent is bundled. **CLI:** `app list [--json] [--vm]` (local-only), `app install <path>`, `app open <bundle|path>`, `app remove <bundle> --yes` (without `--yes` an exit-2 dry-run refusal) and `app sync` (the last four need the running launcher).

**`--launch-app <target> [--vm <name>]` and `--install-app <path> [--vm <name>]`** hand a request to a running instance over single-instance pipe protocol v4 (`launch_app` and additive `install_app`; older requests still decode) or cold-start hidden in the tray (`--tray` is the hidden tray start) with the request pending. The generalized open/install flow starts a stopped VM in Stream / App windows for that request only, switches a live Mac mode session, wakes a paused session and waits for `live` within a 240 s budget (one active request, four queued, 3 s duplicate suppression per kind), reporting failures, Window-profile VMs, waiting-for-login, timeouts, busy or helper-off installs and invalid paths through localized notices, the log and a tray red-dot attention badge with an `Action needed` tooltip suffix (the tray stack has no native notification popups). Once live, launch queues a guest `launch` job (`stream-launch-app-not-found`/`stream-launch-app-failed` on failure) and install stages on the next app tick and runs the same `install`/`install_pkg` jobs as the Apps page; `--install-app` is also the command registered for `.dmg`/`.pkg` file associations and the `.app` folder verb.

**Host shortcuts and file associations** go through `reims_platform::host_mutations` (`MutationSpec::AppShortcut`, `MutationSpec::AppFileAssociations`) with manifest ownership: Windows Start menu `.lnk` shortcuts under `Programs\Reims Studio Apps\` and per-user `HKCU\Software\Classes` `.dmg`/`.pkg` associations plus the classic `.app` folder verb; Linux `.desktop` entries (shared `app_id` with `StartupWMClass`, optional hicolor PNG icon), XDG MIME XML/handlers and `xdg-mime default` only when no foreign default exists. Foreign or modified records are refused and never removed; owned shortcuts are retired when an app is uninstalled; repair and remove-all are available in Settings. Live verification on Windows covered `app sync`/`app list`, `.app` install (including the `--install-app` pipe path), open (including a system app), uninstall, and Settings per-app shortcut creation/removal plus `.dmg`/`.pkg` and `.app` verb association registration/cleanup (registry and manifest checked); real `.dmg`/`.pkg` installs, the package-helper flow, opening a shortcut or associated file end to end in Explorer, Linux desktop shortcuts and Linux Stream remain pending live verification.

## Known limitations

- `FAT32` is rejected. `exFAT` needs periodic compaction.
- Windows needs the VA-API module for video acceleration. Video encoding is unavailable on Windows; NVDEC is Linux-only.
- The launcher UI is software-rendered (`vello-cpu`); full-page scrolling is not smoothed.
- Kernel releases before 7.2 are rejected (udmabuf over large pages is malformed); AMD GPUs need `/dev/udmabuf` writable by the `kvm` group.
- The GPU selection layer is ignored when the launcher runs elevated.
- GPU driver bugs are tracked upstream, not fixed in the launcher.
- The `patched` channel applies `patches/*.patch` to the pinned upstream `reims-vgpu` master (`95761eed4`) and `patches/qemu/*.patch` to its pinned upstream QEMU `v11.2.0` (`a5c3a4f942`); the queues carry the `REIMS_VGPU_HEADLESS_MODE` override with its 360-height follow-up, the Windows pool-suspend gate, and the QEMU VNC refresh latency / 1 ms USB keyboard polling patch (the former Fellmonkey QEMU fork commit `abda115eac`). The channel still advertises only `host-drop`, and neither `patched` nor a master/development build with the queued QEMU patch has been run or published yet. Master/development now default to upstream QEMU `a5c3a4f942` and apply the QEMU patch through the queue, while they still use the Fellmonkey `reims-vgpu` fork for the `metal2vulkan` capture-replay row. The GitHub `VGPU_REF`/`QEMU_REF`/`QEMU_REF_WINDOWS` variables point at those upstream pins, but no `patched` build has been run yet (see [ENGINE.md](ENGINE.md)).
- Bridge mode is **wired-only**: Wi-Fi uplinks are refused on both operating systems (an AP in client mode will not carry the guest MAC without WDS), and Windows bridge mode additionally needs a capture driver (the bundled TAP-Windows, installed silently by Doctor, or Npcap ≥ 1.83). Linux bridge mode needs `iproute2`, `/dev/net/tun` and a `pkexec` prompt at cold start.
- On Windows, a non-Default `disk_cache` refuses registration with current engine bundles: none advertises the `win32-native-aio` capability the gate requires (see [ENGINE.md](ENGINE.md)).
- A raw-passthrough VM has **no internal snapshots and no compaction**: snapshots/compaction operate on the qcow2 image, and a raw host device is neither. Its stored device path is absolute and host-specific — re-pick the device after moving the folder to another machine.
- Unattended install is **`recovery_only`** (phase 1): it boots Recovery, erases and installs, then pauses at the Setup Assistant for the user; `start`/`resume` require the running GUI.
- Enabling extended L2 during compaction upgrades a `compat=0.10` (v2) image's compat to 1.1 in the rewritten file; the rest of the image's creation options are preserved, and the choice is recorded back into `vm.toml`.
- Host-integration cleanup removes only manifest-owned entries: stale files modified on the host stay in place, entries recorded on the other platform are left for that platform, and Windows TAP cleanup removes the adapter and bridge membership but leaves the driver package in the Windows DriverStore.
- App windows/Stream mode is a preview: Windows live checks covered the borderless 1:1 App windows (including the synced engine bundle), native caption drag and per-window offsets, live 1:1 edge/corner resize on all four edges and corners with live host frames and guest sync, traffic-light zoom/restore on TextEdit, Finder and Terminal without entering macOS fullscreen, reveal repainting after zoom/restore, non-pointer focus raising including sibling-window cycling for multi-window apps, band-scoped restacking and clipboard round trips; video-stream smoothness and the Linux Wayland and X11 presentation backends are implemented and selected from the session environment but their live verification on Linux desktops is still pending. App management is wired end to end and live Windows checks covered registry sync/list, `.app` install, open (including a system app) and uninstall; real `.dmg`/`.pkg` installs, the opt-in package-helper `.pkg` flow, opening a shortcut or associated file end to end in Windows Explorer, and Linux GNOME/`xdg-mime` shortcuts and associations are covered by tests only and still need live verification; MCP tools for Stream, guest windows and apps are available (see [MCP.md](MCP.md)) and follow the same running-launcher requirement as the CLI. `installer.img` is never removed automatically, and there is no guest trim action: macOS has no user-space command to force APFS TRIM, so only offline compaction/compression is offered (reserved guest `shrink_preflight`/`shrink` operations are not wired). App installs/uninstalls are limited to `/Applications` and `~/Applications` (system apps are read-only; `.pkg` requires the package helper, off by default; staged inputs are capped at 32 GiB/100,000 entries with no cancel of an in-flight job); host shortcuts/associations are owned manifest entries only, foreign defaults/UserChoice are never overwritten, missing icons fall back to platform defaults, and there is no host shortcut creation for an app until it is in the registry. It requires an engine advertising `window-stream`, a signed-in macOS Aqua session (no auto-login), a running launcher for the control commands and one Stream session per launcher; a running Stream VM is not re-adopted after a launcher restart.
- In the Stream profile suspend and hibernation are unavailable; on Windows a host move of an App window is a per-surface offset not reported to the guest (the guest window stays in place and the offset resets on close), host edge-resize follows the guest through synthetic pointer drags (clipped edges, app minimum/maximum sizes and covering windows snap the host window to the final guest bounds; guest pixels covered in the guest frame remain black until the guest repaints them), the green button zooms in the guest instead of entering macOS fullscreen, and HiDPI plus second-monitor scaling are not per-monitor DPI aware, and guest window geometry still drives host placement; Wayland has no global window positioning or fractional scaling yet, X11 drag does not support INCR/`XdndProxy`, and outcomes needing attention use the tray badge instead of native notifications. Clipboard sync follows the active mirror only and reads files and images separately. `headless_max_res` is passed per Stream start as `REIMS_VGPU_HEADLESS_MODE`, while per-VM key bindings and the CLI `--keymap` override are still not wired into Stream input yet. App jobs for a non-active `--vm` update the registry/notice/log/tray badge but not the active Apps page, and one calculator launch by bundle id did not create a host window in the smoke run (not confirmed as a defect).

## Acceptance criteria

- A VM created on Windows boots on Linux from the same folder, with paths over 260 characters and Cyrillic names.
- macOS survives snapshot rollback with correct RTC and HTTPS.
- QCOW2 compaction is a guarded launcher action (stopped VM only; refuses linked overlays, snapshots and low free space, preserving qcow2 options and verifying the result). `--compress` rewrites with `-c` and `compression_type=zstd` after the same preflight, and `installer.img` removal is opt-in with confirmation and refuses a running VM or a suspend whose media includes it.
- No orphaned `reims-vgpu-compile` processes remain after shutdown.
- The log buffer keeps the UI responsive after a GPU crash, and deduplicates repeating lines.
- Host-integration cleanup removes only manifest-owned entries and leaves user-modified or unowned host state alone; a failed host-mutation apply rolls back its partial change and records no entry (covered by the host-integration cleanup and failed-apply tests).
- On a Windows host, a VM started in the Stream profile through a `window-stream` engine presents guest application windows as native host surfaces, switches App windows and Mac mode without restarting or reconnecting (from the Apps page or CLI), pauses and resumes with a full-frame resync, refuses suspend while active, routes legacy QMP through the active multiplexer and removes its runtime files on stop. Linux hosts select the Wayland or X11 presentation backend from the session environment; the Apps page shows the Stream status card, view control, gate cards and live app library, Settings saves the App windows (including the package helper), Power and Shortcuts and file types preferences, and `--launch-app`/`--install-app` run the start/wake/switch flow to a `live` App windows session and hand the open/install to the guest app pipeline with tray attention on failure. App windows are borderless 1:1 host surfaces with native caption-band drag, per-window offsets, host edge/corner resize and detected traffic-light controls; focusing an App window selects the smart modifier context from that window's app and raises the guest window without moving the guest pointer; host clipboard capture retries busy reads and bounds guest files/image retries so stale payloads do not block text.
- Guest app jobs on the guest bridge follow the allowlist and lease/TTL/idempotency contract (`/apps/*`, root-only `install_pkg` with `pkg_helper=1` opt-in written from `VmConfig.pkg_helper`), validate `.apps-inbox` paths and Mach-O architectures, and return strict result envelopes within the documented limits. The launcher attaches a fresh service per bridge session, keeps the per-VM registry and icon caches, drives the Apps page and `app` CLI from them, lists system apps read-only, and stages/cleans `.apps-inbox` inputs; host shortcuts and associations are manifest-owned records with repair and owned-only removal, and the host/fake-runner tests cover them without touching the real host.