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

Guest tools on the dashboard open the shared folder, copy its path and copy a bootstrap command that installs the clipboard agent in the guest. A per-VM switch (on by default) controls the automation: on, the launcher serves the agent and its updates from a host-only directory the guest cannot write; off stops serving them without uninstalling anything already in the guest. The guest bridge runs inside the launcher and synchronises the clipboard under the per-VM policy (text by default; files and images opt-in) in both directions; its badge reports a loopback health probe. The log reader shows 72 lines with deduplication, pause, a page slider and copy buttons, collapsed by default. No scrolling widget is used inside the log itself; the page scrolls as a whole. Logs stay in memory.

Diagnostics export (redacted zip, from About or `--cli diagnostics export`) is delivered; crash decoding is delivered as a catalog-driven analyzer over the exported logs (GPU device-lost, Vulkan floor, WHPX unavailable, closed QMP, host-memory limit, out-of-memory) — the catalog is embedded in the launcher, not downloaded. Snapshots are internal `qemu-img` snapshots of `disk.qcow2`, not copies of OpenCore, OVMF variables or configuration.

Host integration: `reims_platform::host_mutations` records every persistent change outside the portable folder in a `host-mutations.json` manifest plus capped journal (atomic write, 0600 on Unix and the portable folder ACL on Windows; a sibling lock file serializes writers). `reims-studio --cli host integration list|status|cleanup [--json]` reports recorded entries and statuses (`applied`, `present`, `missing`, `stale`, `failed`); cleanup without `--yes` prints the plan and changes nothing, and with `--yes` removes owned entries in reverse order and reports removed, already-absent, skipped, failed and remaining (stop running VMs first). Probes report pre-existing or user-created targets as `present` and they are never adopted or deleted (the fixed launch-at-login entry managed by its toggle is the exception); `list`, `status` and Settings list manifest entries only. Host-modified files are `stale` and left in place; a failed apply rolls back and records no entry; cleanup also reverts residual owned state when the primary probe is absent. Settings → Host integration lists the entries and offers **Clean up all host integration** behind a confirmation list, runs cleanup off the UI thread, and is localized in all seven locales and RTL-safe. Tests drive the layer through a runner trait without touching the real host, covering cleanup of only manifest-owned entries, residual cleanup, uplink ownership, rollback and script error propagation.

## Stream display profile and App windows

The Stream display profile (App windows and Mac mode) is shipped on Windows x64 as a preview controlled from the CLI: `reims-studio --cli stream start [app_windows|mac_mode] [--vm <name>]`, `stream status [--json]`, `stream view <view>`, `stream pause` and `stream resume` drive a headless VM whose display is read over QEMU VNC and presented as native host surfaces — one per guest application window, or the full desktop as one Mac mode window (see [APP-MODE.md](APP-MODE.md)). Master and development x64 engine bundles advertise the `window-stream` capability and ship the QEMU keymaps under `share/qemu/keymaps/`; the launcher refuses Stream start without the capability and the probed `reims-ctl start` flags. The guest agent streams window snapshots, deltas, heartbeats and events to the bridge's `/windows` feed (bearer-gated, 256 KiB cap, 3-second staleness), while the legacy `/active-window` route remains for the dashboard. Streamed surfaces reuse the native host drag-in relay and the guest drag-out exchange. `vm.toml` stores the `default_view_mode` preference and the Stream `[power]` policy (`idle_pause`, `idle_pause_delay_secs`, `wake_on_input`); suspend is refused while a Stream session is active and hibernation is disabled. The ephemeral `vms/<name>/runtime/` files (`stream.endpoint`, `stream.password`, `session.view`, `vnc.sock`) are removed on stop, while `apps.json` and `app-icons/` are reserved for the planned app library.

## Known limitations

- `FAT32` is rejected. `exFAT` needs periodic compaction.
- Windows needs the VA-API module for video acceleration. Video encoding is unavailable on Windows; NVDEC is Linux-only.
- The launcher UI is software-rendered (`vello-cpu`); full-page scrolling is not smoothed.
- Kernel releases before 7.2 are rejected (udmabuf over large pages is malformed); AMD GPUs need `/dev/udmabuf` writable by the `kvm` group.
- The GPU selection layer is ignored when the launcher runs elevated.
- GPU driver bugs are tracked upstream, not fixed in the launcher.
- The `patched` channel applies `patches/*.patch`; the repository ships no patches yet, and the build fails while `patches/` is empty.
- Bridge mode is **wired-only**: Wi-Fi uplinks are refused on both operating systems (an AP in client mode will not carry the guest MAC without WDS), and Windows bridge mode additionally needs a capture driver (the bundled TAP-Windows, installed silently by Doctor, or Npcap ≥ 1.83). Linux bridge mode needs `iproute2`, `/dev/net/tun` and a `pkexec` prompt at cold start.
- On Windows, a non-Default `disk_cache` refuses registration with current engine bundles: none advertises the `win32-native-aio` capability the gate requires (see [ENGINE.md](ENGINE.md)).
- A raw-passthrough VM has **no internal snapshots and no compaction**: snapshots/compaction operate on the qcow2 image, and a raw host device is neither. Its stored device path is absolute and host-specific — re-pick the device after moving the folder to another machine.
- Unattended install is **`recovery_only`** (phase 1): it boots Recovery, erases and installs, then pauses at the Setup Assistant for the user; `start`/`resume` require the running GUI.
- Enabling extended L2 during compaction upgrades a `compat=0.10` (v2) image's compat to 1.1 in the rewritten file; the rest of the image's creation options are preserved, and the choice is recorded back into `vm.toml`.
- Host-integration cleanup removes only manifest-owned entries: stale files modified on the host stay in place, entries recorded on the other platform are left for that platform, and Windows TAP cleanup removes the adapter and bridge membership but leaves the driver package in the Windows DriverStore.
- App windows/Stream mode is a Windows-host preview controlled from the CLI: Linux Wayland/X11 presentation backends, UI controls (Apps page, view/profile picker, Stream status and power cards), guest app management and MCP tools are planned and not delivered. It requires an engine advertising `window-stream`, a signed-in macOS Aqua session (no auto-login), a running launcher for the control commands and one Stream session per launcher; a running Stream VM is not re-adopted after a launcher restart.
- In the Stream profile suspend and hibernation are unavailable, and user resize or move of streamed windows is not forwarded to the guest (surfaces return to guest bounds). `headless_max_res`, per-VM key bindings and the CLI `--keymap` override are not wired into Stream yet.

## Acceptance criteria

- A VM created on Windows boots on Linux from the same folder, with paths over 260 characters and Cyrillic names.
- macOS survives snapshot rollback with correct RTC and HTTPS.
- QCOW2 compaction is a guarded launcher action (stopped VM only; refuses linked overlays, snapshots and low free space, preserving qcow2 options and verifying the result).
- No orphaned `reims-vgpu-compile` processes remain after shutdown.
- The log buffer keeps the UI responsive after a GPU crash, and deduplicates repeating lines.
- Host-integration cleanup removes only manifest-owned entries and leaves user-modified or unowned host state alone; a failed host-mutation apply rolls back its partial change and records no entry (covered by the host-integration cleanup and failed-apply tests).
- On a Windows host, a VM started in the Stream profile through a `window-stream` engine presents guest application windows as native host surfaces, switches App windows and Mac mode without restarting or reconnecting, pauses and resumes with a full-frame resync, refuses suspend while active, routes legacy QMP through the active multiplexer and removes its runtime files on stop.