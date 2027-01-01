# Product Architecture

Reims Studio is a host launcher plus CI-built engine bundles. The launcher never links against the engine.

```text
Reims Studio (host)
├── Launcher / GUI          — setup, VM wizard, engine channels, debug panel
├── Stream engine           — headless VM display over RFB + native host
│                             application windows (Win32, Wayland and X11 backends)
├── Platform adapter        — host checks, process control, VM command generation
├── Host mutations          — owner-only manifest/journal and cleanup of
│                             persistent host-side changes
├── Engine manager          — downloads, verifies, unpacks and updates engines
├── Guest bridge            — file portal and clipboard sync (NAT: via 10.0.2.2;
│                             bridge/off: via the management NIC's guestfwd, see below)
├── Packetbridge            — user-space Ethernet bridge to a physical uplink
│                             (Windows capture hub, Linux kernel TAP) + management
│                             chardev listener pair
├── MCP server              — stdio tools for agent clients (`--mcp`, see MCP.md)
├── Autoinstall worker      — recovery-only unattended install inside the GUI process
├── Data migration          — copy/repair the portable folder (`data migrate`)
└── Optional GPU layer      — only for identical GPU IDs or old loaders
        ↕ CLI / env / stderr / QMP
Engine bundle (CI-built, pinned)
├── qemu-system-x86_64, qemu-img
├── reims-vgpu-compile
├── Vulkan and VA-API runtime files
└── firmware and guest assets
```

The process boundary isolates the launcher from upstream changes.

## Engines and channels

Engines are immutable bundles published on GitHub Releases. Each bundle has a `manifest.json` with checksums, source revisions, ROM filename, an optional video-disable property, VA-API driver, supported macOS range, an ABI version and an optional `capabilities` list (`host-drop` for live host drag-in, `vm-suspend`, `window-stream`, and `win32-native-aio`; see [ENGINE.md](ENGINE.md) for the per-channel sets). The launcher reads this manifest instead of hardcoding names.

`win32-native-aio` is the capability a Windows bundle needs before a VM may register with a non-Default `disk_cache` (`cache=` on the system disk): registration refuses any other cache mode on Windows when the bundle does not advertise it. No build-engine leg currently emits the capability (see [ENGINE.md](ENGINE.md)), so on Windows every non-Default `disk_cache` is refused at registration today; the gate is in place for the day a Windows leg unions it in.

Contract fork, stated plainly: new QEMU/reims-ctl arguments are routinely added **without** bumping `abi_version`. The mitigation is runtime probing — the launcher reads the installed tool's `--help`
(`--graphics`, `--forward`, `--displays`, `--disk-controller`, `--disk-cache`, the `WIDTH:HEIGHT` resolution-shape grammar, `-netdev help` for the `stream` netdev) and refuses or falls back honestly when a flag is missing, instead of trusting the ABI number alone. `abi_version` still gates bundles outside the supported range, but it is a coarse floor, not a feature matrix.

| Channel | Default on | Purpose |
|---|---|---|
| `master` | Windows and Linux | Stable upstream revision |
| `development` | opt-in | Latest WHPX and iGPU fixes |
| `patched` | opt-in | Reviewed local patches |

`patched` means the engine build applies every `patches/*.patch` to the pinned upstream `reims-vgpu` checkout and every `patches/qemu/*.patch` to its `vendor/qemu` checkout with `git apply --check` first. Both directories must exist and contain at least one patch; the build fails otherwise, so an unpatched engine is never published under the `patched` name. The repository ships three reviewed patches on top of upstream `reims-vgpu` master `95761eed4` — the per-start `REIMS_VGPU_HEADLESS_MODE` override, the Windows pool-suspend gate, and the follow-up height range (`360..=7680`) matching the launcher minimum — and one QEMU patch on top of upstream QEMU `v11.2.0` `a5c3a4f942` carrying the VNC refresh latency and 1 ms USB keyboard polling change (the old fork commit `abda115eac`); see [ENGINE.md](ENGINE.md). The `metal2vulkan` capture-replay row remains outside the patch queues until it lands upstream or gets its own carrier.

The channel is stored in `settings.toml` and survives restarts. Each channel has its own release tag per architecture: `engines-<channel>` for x64 and the parallel `engines-arm-<channel>` for ARM bundles, so the launcher downloads `index.json` from the tag matching its host architecture (cached as `index-<channel>.json` on x86_64, `index-<channel>-aarch64.json` on aarch64) and then filters engines by host, architecture and channel. A release keeps every build: `index.json` accumulates entries, archive names carry the UTC build stamp (`win64-master-20261202T180000Z`), and each build publishes its own `CHANGELOG-<build-id>.md`. Updates download to `.part` files, verify SHA256, then replace the active engine folder.

Engine update offers mirror the launcher autoupdate: the dashboard banner offers the newest build strictly newer than the VM's recorded engine (`engine.id` + bundle manifest, never the catalog selection), but only from channels the user subscribes to. The subscription lives in `ui_settings.toml` (`engine_update_channels`, comma-separated; absent defaults to Master only, empty turns offers off) and is edited in Settings → Engine updates. Subscribed channels beyond the current catalog channel are fetched silently and merged for evaluation only, without disturbing the Engine page's current-channel list. Downloading reuses the verified engine install; applying (reprovisioning `engine.id`) waits until the VM is stopped and not suspended.

## Portable layout

```text
ReimsStudio/
├── reims-studio.exe | reims-studio
├── reims-clip-tool (Linux only, clipboard helper sidecar)
├── settings.toml, ui_settings.toml
├── host-mutations.json             owner-only manifest + journal of host-side changes made by the launcher
├── ui_booting.flag (exists only while the UI starts), setup_done.flag
├── engines/<engine_id>/            e.g. win64-master-20261202T180000Z
│   ├── manifest.json
│   ├── bin/
│   ├── vaapi/
│   └── firmware/                   OVMF_CODE.fd, option ROM
├── cache/
│   ├── <engine_id>.tar.zst         verified download, kept for offline reinstall
│   └── shaders/default/
├── installers/                     downloaded macOS installers
├── reims-ctl/vms/<name>/           generated registrations (absolute paths; repaired
│                                   in place when the folder moves — see below)
│   ├── bridge.sock
│   │                                 packetbridge AF_UNIX endpoint (Windows capture-hub
│   │                                 bridge path; sun_path fallback lives under the
│   │                                 temp dir instead)
│   └── qmp.sock (or temp-dir fallback)  QMP endpoint of the running VM
├── share/                          guest-facing files (flat for the first/legacy VM, share/<vm>/ for additional VMs),
│                                   incl. apply-dns.sh / disable-dns.sh /
│                                   reims-dns-proxy.plist (guest DNS proxy, see below) and
│                                   .apps-inbox/<uuid>/<name> installer staging (cleaned after
│                                   each install, on bridge start when stale, and on VM stop)
├── .reims-migration-incomplete     present only while a `data migrate` copy into
│                                   this folder has not reached its commit point
└── vms/<name>/
    ├── vm.toml, smbios.toml
    ├── disk.qcow2, OpenCore.qcow2, OVMF_VARS.fd
    │       (disk.qcow2 and installer.img follow an optional custom
    │        `storage_dir` instead: <storage_dir>/<name>/ and
    │        <storage_dir>/installers/ for downloads; an existing VM
    │        moves those two files with **Move storage…**, keeping the
    │        contract, boot files and tokens here)
    ├── OVMF_CODE.fd (optional local copy)
    ├── autoinstall.json            unattended-install checkpoint (when autoinstall ran)
    ├── .reims-studio-provision.img offline first-boot provisioning image (REIMSPROV)
    ├── .reims-studio-provision-staged / -wipe / -ready
    │                                 provision lifecycle markers (staged = awaiting
    │                                 first boot, wipe = a wipe could not finish,
    │                                 ready = boot-ok serial marker observed)
    ├── .reims-mcp-session.json     MCP session-clone marker (ownership authority
    │                                 for `session_delete`; absent on normal VMs)
    ├── app-icons/<bundle>.ico      PNG-in-ICO app icons (engine default `icon_dir`;
    │                                 used by Windows Start menu shortcuts; survive stop)
    └── runtime/                    Stream profile ephemeral state (created on Stream start)
        ├── stream.endpoint         published VNC endpoint line (unix:<path>)
        ├── stream.password         per-launch VNC password (owner-only, removed on stop)
        ├── session.view            current Stream view (app_windows | mac_mode)
        ├── vnc.sock                QEMU VNC AF_UNIX socket (or temp-dir fallback for long paths)
        ├── apps.json               host app registry v1 (atomic, owner-only); survives stop
        └── app-icons/<sha>.png     cached 256x256 PNG app icons; pruned with the registry
```

There is no `portable.flag`: portability comes from every path being relative to the launcher, plus UTF-8 names and the `longPathAware` manifest. The portable root resolves as `REIMS_PORTABLE_DIR` when set, else the binary's own directory when a `settings.toml`, `engines/` or `vms/` beside it marks a portable root (so a Linux menu launch starting in `$HOME` still finds the bundle beside the binary), else the current directory; `REIMS_PORTABLE_DIR` (or `Path=` in the .desktop entry) still overrides it explicitly.

Linux wrapper packaging sets `REIMS_PORTABLE_DIR` when the executable lives on a read-only or temporary filesystem: the AppImage `AppRun` and the Nix package wrapper both default it to `$XDG_DATA_HOME/reims-studio` (fallback `~/.local/share/reims-studio`) unless the user already set it. Both wrappers also export `LD_LIBRARY_PATH` with the bundled/provided `libxkbcommon-x11` (the AppImage carries the library and its closure; the Nix package wraps the launcher in an FHS environment whose `/usr/lib` supplies the X11/Wayland stack, `libxkbcommon-x11`, the Vulkan loader and the runtime libraries the downloaded prebuilt engine bundles link or dlopen, while its wrapper points `LD_LIBRARY_PATH` at the launcher's nixpkgs libraries plus `/run/opengl-driver/lib`), and the Linux xkbcommon Doctor probe searches `LD_LIBRARY_PATH` entries after the FHS library directories, so the GUI check passes in both layouts. When running from an AppImage, autostart entries and self-update target the `.AppImage` file (`APPIMAGE`) rather than the mounted executable; the Nix FHS wrapper exports `REIMS_LAUNCH_TARGET` so autostart entries target the wrapper rather than the inner store binary, and sets `REIMS_PACKAGE_MANAGER=nix`, which makes the in-app updater refuse and point at Nix instead of writing into the store. `ui_booting.flag` is written before the first frame and removed after three seconds, so a leftover file marks an unclean exit. `setup_done.flag` records a finished wizard and hides the setup rail on the next start. `settings.toml` holds launcher-wide settings, `ui_settings.toml` the theme.

Host probe results are described by the `host_profiles/<fingerprint>.toml` contract. The file is not written by the launcher yet; profiles are marked as a planned cache.

## Host mutations (host integration)

Every persistent change the launcher makes outside the portable folder goes through one platform-layer module, `reims_platform::host_mutations`. It records each mutation in `<portable>/host-mutations.json`, a manifest plus a capped journal written atomically (mode 0600 on Unix; on Windows the file inherits the portable folder's ACL) with a sibling `.host-mutations.lock` serializing manifest writers across processes. Typed operations verify the host, report a status, can be dry-run and remove only state the manifest says the launcher created. Host commands run through a runner trait, so tests exercise apply, verify, rollback and cleanup against a fake host without touching the real one.

| Platform | Operation | Host state |
|---|---|---|
| Windows | Launch at login | Startup shortcut `ReimsStudio.lnk`; managed by the Settings toggle, including legacy entries of that name |
| Windows | Doctor fix `whpx` | Windows Hypervisor Platform optional feature |
| Windows | Doctor fix `hyperv_hypervisor` | Hyper-V hypervisor and Hypervisor Platform features |
| Windows | Doctor fix `tap-windows` | Bundled TAP-Windows driver staging and install, TAP adapter and network bridge membership, in one UAC prompt |
| Windows | Bridge-mode TAP membership | TAP bridge membership check/prepare at bridge start |
| Windows | App shortcut | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Reims Studio Apps\<name> (<bundle>).lnk` targeting the launcher with `--launch-app <bundle>` and the `.ico` icon |
| Windows | App file associations | `HKCU\Software\Classes`: `.dmg` → `ReimsStudio.MacDiskImage`, `.pkg` → `ReimsStudio.MacPackage` open commands, and the `.app` folder verb `Install in Reims Studio` under `Directory\shell` |
| Linux | Launch at login | `~/.config/autostart/reims-studio.desktop` (or `$XDG_CONFIG_HOME/autostart`) |
| Linux | App shortcut | `$XDG_DATA_HOME/applications/<app_id>.desktop` (shared Wayland `app_id`) with `--launch-app <bundle>`, optional PNG icon in `hicolor/256x256/apps/<app_id>.png` |
| Linux | App file associations | `$XDG_DATA_HOME/mime/packages/reims-studio-macos.xml`, `reims-studio-install-{dmg,pkg}.desktop` handlers, `update-mime-database` and `xdg-mime default` |
| Linux | Doctor fix: `udmabuf` module | loads `udmabuf` and writes `/etc/modules-load.d/reims-studio.conf` |
| Linux | Doctor fix: `udmabuf.list_limit` | writes `32768` to `/sys/module/udmabuf/parameters/list_limit` and `/etc/modprobe.d/reims-studio-udmabuf.conf` with `options udmabuf list_limit=32768` |
| Linux | Doctor fix: `kvm` group | adds the invoking account to the `kvm` group |
| Linux | Doctor fix: `vm.max_map_count` | writes `vm.max_map_count` and `/etc/sysctl.d/99-reims-studio.conf` |
| Linux | Doctor fix: MGLRU `min_ttl_ms` | resets the value and writes `/etc/tmpfiles.d/reims-studio-min-ttl.conf` |
| Linux | Doctor fix: `kvm.ignore_msrs=Y` | writes `/etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf` |
| Linux | Doctor fix: USB passthrough | writes `/etc/udev/rules.d/70-reims-ctl-usb.rules` |
| Linux | Doctor fix: raw disks | adds the invoking account to the `disk` group and writes `/etc/udev/rules.d/71-reims-ctl-disk.rules` |
| Linux | Doctor fix: shared bridge | creates and brings up the `reimsbr0` bridge |
| Linux | Bridge-mode TAP | per-VM kernel TAP preparation at bridge start and teardown at stop; cleanup also detaches an uplink attached by a VM start |

| Status | Meaning |
|---|---|
| `applied` | Recorded in the manifest and present on the host as created |
| `present` | Present on the host but not owned or recorded; probes return it for a concrete mutation and it is never adopted or deleted |
| `missing` | Recorded in the manifest but no longer present on the host |
| `stale` | Recorded but changed on the host since creation; cleanup refuses to delete it |
| `failed` | The last operation failed; retry is possible |

Ownership is strict: only operations in the manifest are recorded and cleaned up; `list`, `status` and Settings show manifest entries, while a probe for a concrete mutation reports a pre-existing target as `present`. Pre-existing or user-created entries are never adopted or deleted; the launch-at-login toggle is the exception that manages its fixed app-named entry, including legacy entries. A recorded file whose content changes on the host becomes `stale` and cleanup leaves it in place. A failed apply rolls back partial work and records no manifest entry; cleanup also reverts residual owned state when a primary probe is already absent (for example a group membership or an attached uplink). Cleanup removes entries in reverse order and keeps `failed` and `stale` entries for retry or attention; it does not check live VM sessions, so stop running VMs before cleaning up. Windows TAP cleanup removes only the recorded adapter, its bridge membership and PnP device, and leaves the driver package in the Windows DriverStore, which other software may share.

App shortcuts and file associations are `MutationSpec::AppShortcut` (id `app-shortcut:<bundle>`) and `MutationSpec::AppFileAssociations` (kind `app-file-associations`) entries recorded with fingerprints, so only manifest-owned entries are updated or removed. An unowned existing target (a foreign `.lnk`/`.desktop`, a foreign `xdg-mime` default, or another `.dmg`/`.pkg` default) is reported and refused, never adopted or overwritten; a recorded target changed on the host becomes `stale` and cleanup refuses it. Windows edits only per-user `HKCU\Software\Classes` (no `UserChoice`/Default Apps hash and no `DefaultIcon`); Linux refuses to replace an existing default handler, requires `xdg-mime` and `update-mime-database`, and strips only its own handler token from `mimeapps.list` on removal. The shared app-id helper `reims_platform::app_identity::{sanitize_app_id_part, desktop_app_id}` produces the same `reims-<bundle>` identity used for Wayland `app_id`/`StartupWMClass` and the `.desktop` filename.

Elevation stays explicit and per action: each Doctor fix asks for Windows UAC or Linux `pkexec` (with `sudo` fallback) at apply time, and Linux bridge-mode TAP preparation uses the existing bounded privilege path at bridge start. The layer adds no services, drivers or background helpers and never elevates implicitly.

`reims-studio --cli host integration list|status|cleanup [--json]` inspects entries and statuses; cleanup prints the plan and requires `--yes` to execute, and `--portable <dir>` selects the portable folder. JSON output includes the manifest path, entries and statuses, cleanup steps and counts; a cleanup run reports `removed`, `already_absent`, `skipped`, `failed` and `remaining`. Settings shows a **Host integration** card with the recorded mutations, their statuses and a **Clean up all host integration** action that first lists what will be removed, confirms, runs off the UI thread and reports removed and failed counts; it is localized in all seven locales and RTL-safe.

Exceptions to the portable-folder promise: the explicit launch-at-login entry, explicit app shortcuts and file associations, and explicit Doctor host fixes or Linux bridge-mode TAP preparation above (tracked in the manifest once they create host state); launcher self-update, which replaces the executable in place and extracts shipped extras beside it on Linux, not recorded as a host mutation; user-chosen outputs and destinations (diagnostics export, screenshots, custom storage folder, data migration destination) and transient runtime sockets/temp files; on NixOS the Nix module configures host prerequisites declaratively instead of the launcher; and the reboot/restart command, a one-shot elevation action rather than a persistent mutation. See [TROUBLESHOOTING.md](TROUBLESHOOTING.md) for cleanup limits.

## Runtime model

The VM uses `q35`, `max-ram-below-4g=1G`, UTC RTC with host clock, `threads=1`, non-empty OVMF code and variable-store files, `ide.0` for OpenCore, `ide.1` for the installer and NVMe at `addr=0xa` for the system disk.

Networking is mode-dependent (full treatment in [BRIDGE.md](BRIDGE.md)): NAT keeps the tool's own `user` netdev with the stored forwards as `hostfwd`s; bridge mode puts the main NIC (`virtio-net-pci,addr=0x4,ctrl_vq=off`) on a `stream` netdev over the packetbridge chardev on the Windows capture-hub path (or a `tap` netdev on a TAP-Windows uplink), or on a kernel `tap` netdev (same device id, `script=no,downscript=no`) on Linux; off removes the main NIC. Bridge and off additionally own a management pair — a plain `user` netdev (`ipv6=off`, `10.222.0.0/24`) whose `guestfwd` rule reaches the launcher's guest-bridge server (the management link) — recognized by the owned ids `reimsbridge0*` / `reimstools-*`, which is how stale registrations are detected and stripped. A staged provision image attaches as a USB drive (`-drive if=none,id=reimsprov` + `usb-storage,id=reimsprov-dev` on `xhci.0`) merged into the registration's `extra_args` after registration and stripped again at wipe time. A raw-passthrough VM boots from the host device instead of an image (`-drive if=none,id=disk0,format=host_device,file=<device>,…,cache=<mode>`); every system disk carries the stored `disk_cache` as `cache=` (`writeback` for the historical Default, `none`/`unsafe`/`writeback` explicitly on request — on Windows the non-Default modes additionally need the `win32-native-aio` engine capability, above).

Safe Mode (`vmware-svga`, 1080p maximum) isolates boot-chain faults. `lavapipe` isolates GPU-driver faults. The guest frame buffer is released with the engine process; the launcher does not capture or grab keyboard input. Key chords the launcher itself sends go through one parser (`qmp.rs`): spellings from both platforms (`cmd`/`meta`/`super`/`win`, `option`, `control`, any case, padded with spaces) normalize to the QEMU qcodes this build accepts (`meta_l`/`meta_r` — QEMU has no bare `meta`). For the CLI `key` command, an exact per-VM binding (`[[keymap.bindings]]` in `vm.toml`, matched by canonical spelling) runs first and its guest chord is taken literally; unmatched chords use the per-VM modifier mapping (`keymap` in `vm.toml`: what Ctrl, Alt/Option, Windows/Super and Shift each become in the guest — every row offers every target — with Raw and macOS-shortcuts presets; the CLI `--keymap raw|mac` flag overrides the modifier rows for one invocation, bindings preserved). The guest paste chord and autoinstall typing bypass bindings and use the modifier mapping alone. Interactive typing in the QEMU display window is untouched by all of this — it is the engine's display layer, and the launcher does not grab keyboard input. Display preferences live in `vm.toml` too: `lock_aspect_ratio` registers the resolution as a shape (`--resolution 16:9`, rendered `resolution=16:9` on the device) the engine window keeps natively, resizing in whole steps of the shape and opening at most 1080px high (a locked 3840x2160 or 2560x1440 opens at 1920x1080); a shape whose step exceeds 256px either way (1366x768's 683:384, 3440x1440's 43:18) registers as a plain size instead — against a pre-shape engine (one whose `reims-ctl` has no shape grammar) the launcher keeps passing the legacy `REIMS_VGPU_WINDOW_LOCK_ASPECT=1` env at start, and where no shape was emitted it snaps the guest window back once a resize has settled (never mid-drag, and not when `auto_resolution` is on, where the stored size may not be the guest's actual one), with the Settings/Configure note naming the nearest shape that fits; `auto_resolution` resolves the guest size from the target display at every start (stored resolution as fallback, Safe Mode capped at 1080p); `borderless` removes the guest window frame while the VM runs and restores it on stop. All guest-window work goes through `reims_platform::guest_window`. Wayland-native sessions: the launcher works; guest-window discovery/borderless (and the aspect-lock fallback snap) need X11 or XWayland, while a shaped window keeps its shape natively.

VM processes are owned by `reims-ctl` from the engine bundle: the launcher starts, stops and inspects a VM through that CLI and keeps no process supervisor of its own. Normal stop passes a bounded `--timeout` to `reims-ctl stop` so macOS receives the shutdown keys, power button and driver `x-stop-request` before any fallback; older engines without `--timeout` keep the legacy plain stop, and a hung tool child is reaped before the single QMP `quit` fallback. It does keep three pieces of long-lived session state around the QMP client (`qmp.rs`, shared by preview, suspend/resume and input): a **registry of open packetbridge sessions** keyed by VM name (bridge handles plus the Linux TAP this session created must outlive the start worker thread and die with the VM — stop paths close through it, and a launcher crash leaves a running VM's main-bridge chardevs without a carrier until the next start reopens them); the **elevated Linux TAP preparation** at bridge start (one bounded `pkexec`/`sudo` `ip` sequence when the plan is not already satisfied — see [BRIDGE.md](BRIDGE.md); the shared bridge and TAP state are recorded through `reims_platform::host_mutations`); and the **autoinstall worker registry**, whose threads live in the GUI process (checkpointed in `autoinstall.json`, adopted by the tick) — which is why `vm autoinstall start|resume` require a launched GUI while a direct headless `--cli` refuses.

The guest bridge is an authenticated HTTP portal on loopback, reachable from the guest through the SLIRP gateway `10.0.2.2` in NAT mode, or through the management NIC's `guestfwd` rule in bridge/off modes (that SLIRP subnet's host alias `10.222.0.2` is reached on-link; see [BRIDGE.md](BRIDGE.md)). It runs inside the launcher process and serves file transfer and bidirectional clipboard sync: the host clipboard is polled and pushed to the bridge, and bridge updates are written back to the host clipboard. The dashboard badge reports a loopback health probe, not merely VM state. The same portal serves the shared folder over WebDAV (advertises DAV classes 1 and 2 at `/dav` — class 2 is required for macOS `mount_webdav` to mount read-write — with PROPFIND/GET/PUT/MKCOL/DELETE plus LOCK/UNLOCK as an exclusive depth-infinity subset, no COPY/MOVE, with the bridge token as Bearer or Basic credential; locks are real — a locked path rejects writes that do not present the lock token) which the guest agent mounts at `~/ReimsShare` — through an fd-3 credential descriptor (`mount_webdav -S -a 3`: the token travels as the descriptor password, never in the URL, and no tty is needed) behind a canonical symlink that flips to a locally synced directory when a watchdog probe finds the mount unresponsive, so one stable path always resolves; additional named folders from `shared_folders` in `vm.toml` are served under `/davf/<id>/` (read-only folders reject writes) and mounted beside it at `~/ReimsShare-<id>` from a manifest the bridge generates from its own mounted folders (never from a guest-writable file), with the same symlink treatment. Each VM beyond the legacy first VM gets `<portable>/share/<vm>` as its guest-facing root; files picked from the dashboard's file dialog are copied into the active VM's `share/incoming`; the copy is bounded (256 entries, 2 GiB per file, 4 GiB total), skips symlinks instead of following them, and renames into place so the guest never sees a partial file. With files/images enabled in the clipboard policy (`[clipboard]` in vm.toml, derived from the legacy `clipboard_files` flag when absent), clipboard files and PNG images sync in the allowed directions through typed `/clipboard.json` payloads with size caps and applied-receipts; the touch points are `reims_platform::clipboard` on the host (Windows OS clipboard, images published as both `CF_DIB` and a registered PNG format; on Linux the bundled `reims-clip-tool` helper beside the launcher (it serves X11 and XWayland natively and delegates to `wl-copy`/`wl-paste` only on pure Wayland without a reachable X server; the platform goes through the helper alone, so system tools are used only inside that delegation), and only when the helper is absent or fails are guest files staged to `clipboard-guest/<id>/`) and the agent's pasteboard watch in the guest, which reads and writes the pasteboard through AppKit (`NSPasteboard`/`NSURL`/`NSData`/`NSImage`) — the classic AppleScript clipboard idioms (`«class PNGf»`, `set clipboard to POSIX file`) do not compile or are rejected on current macOS. Echo guards (host sequence numbers, posted-payload fingerprints, applied ids) keep a payload from bouncing: host capture retries a transient busy text read on the next tick without stamping the sequence; typed capture reads return `ClipboardRead` (`Present`, `Absent`, `Unavailable`) so an absent format commits a new sequence while a busy clipboard keeps the old one; host text is guarded against self-echo before its post reply; typed payloads clear stale text guards; guest files/image retries are bounded (three attempts, tick backoff, staged fallback) so a stuck payload cannot block host-to-guest text; repeated long-poll errors and post conflicts back off; probe and capture use separate pending slots and generations (`HostClipboardSequence` probes never consume capture state); forbidden guest payload kinds are re-offered when policy allows them again; and clipboard state resets when the active mirror changes. On Windows the clipboard platform code lives in `clipboard/windows.rs`: format availability is checked before opening, only raw bytes are copied under the lock, and DIB-to-PNG and file-list parsing run after the clipboard closes. The guest agent applies host text against the actual pasteboard rather than a stale marker, writes its applied-id marker only after a confirmed apply, keeps a fresh guest copy whose upload failed (skipping the host apply that tick), detects file payloads by paths or file-url/native file-list types even when files/images uploads are disabled so paths are not uploaded as text, re-evaluates size eligibility each tick, and its change gate opens once on change/policy/retry even when both typed uploads are off. Unicode text the QMP key path cannot express queues through `/input/type` and is inserted by the guest agent (`/input/drain`) via a staged-paste handshake: the agent snapshots the pasteboard, stages the text with stealth markers (transient/autogenerated/concealed types), asks the launcher over `/input/paste` to press Cmd+V through QMP, holds briefly, then restores the snapshot if nobody copied meanwhile — no Accessibility grant needed (the legacy System Events keystroke remains only as a fallback). The agent also reports its frontmost app and, when a small compiled helper is present, the full on-screen window list to `/active-window`; the bridge stores the latest report and serves it at `GET /active-window`, and the launcher polls it (every 8 ticks while the VM runs) so the dashboard shows the guest's frontmost app and window count in its Network section — a frontmost-app change also lands in the launcher log. The same helper's v2 stream posts window snapshots, deltas, heartbeats and events to `POST /windows`; the bridge merges that feed (3-second staleness) and serves `GET /windows`, and the Stream engine watches it in-process (see "Stream display profile and host application windows"). WebDAV uploads stream to a temporary file and are renamed into place, capped at 2 GiB. Where the kernel WebDAV mount cannot work headlessly (current macOS `webdavfs` rejects the token-carrying URL and its fallback needs an interactive `/dev/tty` password), the agent falls back to HTTP manifest sync: it pulls `/dav-manifest/<id>`, downloads and uploads changed files over `/dav/` against an mtime+size state file, counts conflicts in its network report instead of overwriting silently, and runs the pass in the background under a `flock` on `sync.lock` in the agent state directory (the mount tick uses `mount.lock` the same way): the lock dies with its holder process, so a crashed agent never strands it. The guest agent also reports its interface addresses and default gateway to the bridge (`/network`) on every mount-tick cycle; the dashboard shows the last report. Separately, the VM config may forward host ports into the guest (`forwards` in `vm.toml`, three wizard presets by default off): registration passes them to `reims-ctl create --forward`, which renders them as `hostfwd`s on the same user netdev — a guest service becomes reachable from the host's network (or, on loopback, from this host alone) with no second network card and no host-side tap, bridge or driver. A registration whose saved forwards differ from the config's is stale and is recreated, as is one whose MAC would change: re-registration preserves the MAC the previous registration gave the VM. The dashboard's Network section edits the forwards of the existing VM (saving the config, applying at the next start); forwards bound to every interface are the only ones that can make a firewall prompt for QEMU, loopback forwards never do. DNS control rides the same portal: the bridge answers the guest's DNS questions at `POST /dns-query` (bridge-token gated, `application/dns-message`) from the host resolver policy (`dns` in `vm.toml`: off / system / DoH with configured upstreams), and a guest-side proxy daemon (`guest-agent --dns-proxy`, a separate root LaunchDaemon on 127.0.0.1:53) forwards the guest's lookups to it once `apply-dns.sh` (staged into the share) points the guest resolver there; `disable-dns.sh` removes it again. The dashboard network card reports the proxy's state (pending / active / stale / still-active-after-off / off badges derived from the agent's report) and offers copyable apply/disable commands — the mode itself is edited there, not in Settings.

### Drag and drop

File drags are native on both sides on Windows, Linux X11 and Linux Wayland hosts: the engine window's own drop target (OLE on Windows, XDND on Linux X11, a `wl_data_device` on Linux Wayland) reports live host drag enter/over/leave/drop events (with the host paths and normalized pointer position) to the bridge's `POST /host-drag` route, and the launcher's drag-in coordinator stages the dragged files/folders under `share/.drag-in/<id>`, queues a `DragInCommand` for the guest agent, and answers the engine's drop only with the effect the guest accepted. The guest agent hands the command to `overlayd`, which shows a small source panel at the guest drop point, starts a real AppKit `NSDraggingSession`, and reports `ready id x y`, `started id`, `ended id accepted` or `failed id reason`; the coordinator presses the panel's reported centre, waits for `started` before moving the pointer, and releases at the drop point (or sends Escape and releases on failure/timeout/cancel), so a missed press can never drag whatever app is underneath; a guest `no-press` retries with a fresh panel up to three times, and a QMP-busy start defers and retries while a QMP-busy release or cancel waits briefly for the socket. The old `/host-drop` paste/click pipeline is gone. In the other direction the launcher stages guest-drag files and folders inside `<portable>/drag-out/<vm>` (the per-VM exchange named to the engine by `REIMS_VGPU_WINDOW_DRAG_OUT_DIR`), writes a generation-stamped `request` and, once the bytes are whole, `ready`; folders are uploaded flat with an extended manifest carrying their percent-encoded logical tree (upload names fall back to portal-safe synthetics so `.DS_Store` and other names the portal refuses still travel), and the launcher decodes it and maps each component to a host-safe name before rebuilding the tree inside the exchange; the engine drags the top-level items. The engine takes it only while the guest drag is held at the window's edge and runs the host's own drag (OLE on Windows, XDND on Linux X11, a `wl_data_source` on Linux Wayland), returning `taken` and `result` (`dropped`/`cancelled`). The launcher coordinator, guest bridge and guest agent code are host-OS-neutral, and the pure drag-in protocol/session logic is unit-tested on every host; macOS hosts still have no host drag target of their own.

### Guest overlay (`overlayd`)

When the prebuilt helper is present, the guest agent also runs `overlayd`, a small resident Swift panel (`guest-agent/overlayd.swift`, `NSPanel` at status-bar level over an `NSVisualEffectView` that follows the guest's light/dark appearance) that shows the agent's live state inside the guest: bridge health, the in-flight transfer (file, byte progress for host→guest downloads, working **Cancel**), the latest clipboard events with outcomes (including guest→host reject reasons such as `policy-files-off` or `too-large`), and the guest→host counters plus the cached clipboard policy. The agent publishes `~/.local/share/reims/overlay-state.json` atomically every tick; the helper polls it every 250 ms, exits when the agent dies (the same orphan bound as `wingeom`), and is restarted by the agent on its 15-tick cadence when killed. Like `wingeom` it is a prebuilt x86_64 binary embedded into the launcher at build time and served from `/files/overlayd` (there is no guest-side `swiftc` fallback), so the panel only exists on x86_64 guests; a launcher build without the embedded helper refuses guest preparation instead of installing silently. It is also not shown before login or on the lock screen (the agent keeps syncing meanwhile, and the panel reappears on the next show after unlock).

Its configuration lives in `~/.local/share/reims/overlay.conf` (created with defaults by the install script and by the agent on first start; an existing file is never overwritten). The helper re-reads it whenever its mtime changes, so edits apply without restarting the helper; invalid values fall back to the default for that key only:

| Key | Default | Meaning |
|---|---|---|
| `position` | `top-right` | Panel corner: `top-right`, `top-left`, `bottom-right`, `bottom-left` |
| `autohide_secs` | `6` | Seconds after a finished transfer before the panel hides itself; `0` never autohides |
| `clickthrough` | `0` | `1`: clicks pass through the panel background to the guest app underneath; the action buttons (Open ReimsShare, Cancel while a transfer runs, Hide) stay clickable |
| `show_on_start` | `1` | Evaluated when the helper starts: `0` starts hidden and only appears on a transfer or a new clipboard event |

Booleans accept `1/0`, `true/false`, `yes/no`, `on/off`. The panel is placed on the screen containing the centre of the frontmost app's first layer-0 window (falling back to the main screen), re-evaluated on every show and poll, so on multi-display guests it follows the display in use. When macOS Reduce Motion is on, the panel's fade show/hide and the indeterminate progress spin are disabled (instant show/hide). To dismiss the panel use **Hide**; to turn the helper off for good, remove its execute permission (`chmod -x ~/.local/share/reims/overlayd`) — merely killing it (`pkill -x overlayd`) only hides it until the agent's next 15-tick check restarts it. Unloading the agent (`launchctl unload` of the LaunchAgent plist) stops the panel together with all sync, which is rarely what is wanted.

### GPU selection

`gpu_select` in `settings.toml` accepts `VID:DID` (for example `10de:2204`). When set, the launcher enables `VkLayer_reims_gpu_select` for QEMU, points `VK_ADD_LAYER_PATH` at the engine's `bin/` and passes `REIMS_GPU_SELECT`. Empty means the host default. The layer is skipped in Safe Mode.

## Stream display profile and host application windows

The **Stream** display profile runs the same VM and the same `disk.qcow2` as the
default **Window** profile but takes a different display path: `reims-ctl start --headless`
starts QEMU without an engine window, VNC on the `display=gfx` head
is exposed on an AF_UNIX socket (`vms/<name>/runtime/vnc.sock`, with a
temp-dir fallback when the path exceeds `sun_path`) protected by a per-launch
password, and the launcher reads the framebuffer over RFB and presents native
host surfaces. **App windows** shows one host surface per visible guest
application window (plus owned sheet/popup surfaces) and, when the snapshot
carries a valid `menubar` slot, a synthetic topmost non-activating menu bar
surface (`MENUBAR_SURFACE_ID`) cropped from the master frame with pointer input
forwarded to the guest; **Mac mode** shows the whole guest desktop in one
surface (including the menu bar strip, with no synthetic menu bar node).
`default_view_mode`
in `vm.toml` (`window` default, `app_windows` or `mac_mode`) stores the
preference for the next start; `stream start [app_windows|mac_mode]` overrides
it for one start without rewriting `vm.toml`. Inside Stream, App windows and
Mac mode switch in place with no QEMU restart and no RFB reconnect; changing
between the Window and Stream profiles needs a stop and start. Snapshot stream plans carry two diagnostic correlation fields alongside the platform-facing plan: `frame_seq` (RFB damage sequence, one step per `FramebufferUpdate` with pixel damage, shared by all rectangles of that update; unrelated RFB messages do not advance it and a new connection restarts it) and `geometry_seq` (the guest `/windows` snapshot sequence, `None` before the first snapshot); backends may ignore them and the strict `/windows` v2 wire schema is unchanged. The start gate
is the `window-stream` manifest capability plus the probed `reims-ctl start`
flags (`--headless`, `--extra-args`, `--env`); there is no silent fallback to
the Window profile. The per-start fragment adds `--env
REIMS_VGPU_HEADLESS_MODE=<W>x<H>` from the VM's configured resolution capped by
`headless_max_res` (never enlarging a smaller configured size; clamping larger
ones along their shape), without writing the registration or `vm.toml`. Suspend
records carry `display_profile` (`window` or
`stream`; a record without the field reads as `window`), and resuming a
snapshot under the other profile is refused (`SuspendResumeRefusal::ProfileMismatch`,
"suspend snapshot was captured in <stored> profile; the VM is
configured for <current>"); App windows and Mac mode share the Stream profile.
Suspend itself is refused while a Stream session is active (the GUI notice
`act-stream-suspend-refused`, the pipe/CLI refusal "cannot suspend VM <vm>
while its Stream session is active; stop the VM first"), and hibernation is
disabled (`hibernate_after_ms = None`, unsupported/unverified).

`crates/app/src/stream_engine` owns one Stream session per launcher process
(the GUI process, or the pipe server inside it). The `reims-stream-engine` OS
thread runs the session state machine (`reims-stream::session_sm`), window
tree/layout (`WindowTree`, `SurfaceRegistry`, `LayoutSolver`) and blits into
the shared master frame, publishes `StreamUiSnapshot` at 2–4 Hz and batches
host input; the `reims-stream-rfb` thread owns the blocking RFB 3.8
connection and shared framebuffer; the `reims-qmp-mux` actor owns the VM's
single QMP socket; the platform `PresentBackend` owns the Surface Host Thread;
the bridge's `/windows` feed is read in-process as a latest-wins watch view.
Present plans emit fresh master blits plus a safe per-window occlusion cache:
confirmed `clean` pixels stay available behind other guest windows, fresh RFB
damage invalidates only the cached pixels of windows whose visible region
changed, captures go to `pending` and are promoted only after a later
window-feed update (including heartbeats), and capture/confirmation is skipped
while guest geometry is settling, a host move or resize is active, a full
resync is pending, or a host move/resize is reconciling. Cache fills only paint
occluded (non-visible) regions and never replace visible master pixels;
confirmed pixels of covered regions are proactively filled into the surface
buffer after promotion so a host-moved covering window reveals stored window
pixels instead of black. Window-list deltas update metadata in place and a
title-only update sends no Present; a full redraw is reserved for stack
changes, view switches, showing surfaces, `Reconfigure`, synchronized geometry
resyncs and session resync. Guest-driven geometry changes of existing windows
pass a 100 ms settle guard and keep the previous placement presented (all
surface blits frozen) while the bounds fluctuate; once settled the engine
requests a full (non-incremental) RFB refresh and commits the final placements
together with a full redraw of every surface from the synchronized frame (or
after a 300 ms fallback), so animation frames never poison background windows
or the occlusion cache. Active host resizes apply guest geometry immediately
and queue a pending resize expose: the resized surface's previous buffer is
drawn 1:1 anchored to the fixed edges while partial blits stay blocked until
the bounds hold briefly (50 ms) and a fresh RFB frame arrives, then the full
new crop is exposed; other surfaces stay frozen during the drag. After the
drop the engine requests a full RFB refresh with the resized surface live so
its frames keep streaming while the background resync completes, and the host
rectangle reconciles to the final guest bounds. While the user moves a surface
the active geometries apply immediately and a clipped move that rebuilt its
buffer keeps its immediate expose. Ownerless app sheets
and small ownerless popups are promoted to App nodes so panels such as a
sign-in dialog or the guest clipboard HUD have their own host surface instead
of being baked into other windows' master crops. A user move/resize event only
reports the geometry effect. Own surface windows are restacked only
inside their own z-order band (anchored below a foreign window or the active
foreign foreground window, never `HWND_TOPMOST`) and only when the desired guest
order or active surface set changes, so a host activation is not undone by a
stale guest order; a just-focused own window stays first for a short grace
while guest stacking catches up. Traffic-light button centers are detected from
the window's title strip (standard and inset styles, cached per surface, with
the last known or standard centers as fallback) and travel in the placement.
The RFB reader reuses one read buffer and pointer moves coalesce per engine
tick.

**QMP multiplexer.** One `QmpMuxHandle` per VM serialises every command on the
single QMP connection. The queues are `Input` (queue 64, overflow
evicts the oldest movable absolute-pointer or wheel batch only — key and
button events including key-up/button-up are never evicted), `Control`
(queue 32, drop-new with `QmpBusy`, except lifecycle `stop`/`cont`
which bypass the cap and get an 8 s timeout instead of the 3 s command
timeout) and `Preview` (capacity 1, latest-wins with `Evicted`).
The actor always takes Input while non-empty, then Control, then Preview, with
one waiting Control admitted after 16 consecutive Input commands; a timeout,
protocol error or disconnect closes the connection, fails the in-flight
command without resending it and reconnects with backoff. Legacy QMP callers
(shared `qmp::with_qmp_session` — CLI input, drag-in coordinator, typing,
paste, autoinstall, preview `screendump`) are routed through the active mux
registered for that socket path: `screendump` at Preview, everything else at
Control; success payloads, QMP error objects and the `QmpBusy` message keep
their shapes, and `socket_owned_for` returns false while a mux owns the socket
so preview capture is not skipped. Long-lived `connect_unix` users (suspend
migration, `vm status` queries, `qmp_quit`) stay direct and are not routed.

**Presentation backend.** `reims_platform::present::PresentBackend` owns one
Surface Host Thread; `kind()` names the host window system, `policy()` the
geometry policy and `start(HostGeometry, DragSink)` returns command and event
channels. `PresentCommand` carries `Present { plan, frames }` (placements
front-to-back, per-surface blits read through `FrameSet`, cursor, focus hint),
surface show/hide/close/focus/raise, `SetDropTarget`, `StartDragOut`,
`Reconfigure`, `SetDisplay`/`SetTitle`/`SetIcon` and `Shutdown`;
`PresentEvent` returns host input, focus/blur, close requests, user resize and
move, drag-out results and faults. `GeometryPolicy::Mirror` (X11) places each
guest window rectangle in host logical pixels with fit scaling and keeps
sheets/popups ordered above their owners; `GeometryPolicy::Native` (Win32) maps
App-window guest points one-to-one to host logical pixels relative to the
work-area origin without fit shrink or centering (Mac mode keeps the fit
transform); `GeometryPolicy::FocusLive` (Wayland) keeps compositor-managed
geometry and stacking and never uses global coordinates. Win32 is implemented
on one thread with a Win32 message pump, GDI 32bpp top-down DIBSection
surfaces, per-monitor DPI awareness, AUMID/title/ICO icon identity, OLE drop
target and cursor handling, and drag-out through `drag_files`. Win32 App
windows are borderless top-level windows (`WS_POPUP | WS_SYSMENU |
WS_MINIMIZEBOX` with `WS_EX_APPWINDOW`) with owned borderless sheets/popups,
best-effort DWM corner/border attributes disabled and a rounded window region
(~10 logical px) refreshed on size/DPI; Mac mode keeps a framed overlapped
window. Painting copies 1:1 with `BitBlt` when the client matches the DIB;
while a live App-window resize runs ahead of the guest, the frame is drawn 1:1
anchored to the fixed edges and uncovered strips are filled with the window's
dominant background colour instead of `StretchBlt`. Fit-scaled desktop surfaces
(Mac mode and the login **Sign in** window, role `Desktop`) keep halftone
`StretchBlt` scaling so the rendered desktop and pointer mapping stay aligned.
The Win32 command queue keeps every
incremental `Present` (no capacity drop). Each App window carries a per-surface
host offset: the initial show is clamped into the primary work area, the target
is `desired + offset` and is applied only when it changes and no native
move/size loop owns the window. Caption drags run Windows' native modal move
loop (`DefWindowProcW` on `HTCAPTION`) when full-window dragging is enabled
and a capture-driven live loop when the system setting is off; both update the
offset from `WM_MOVE` while the guest window stays in place, keeping negative
multi-monitor coordinates and carrying owned sheets and popups with their
owner; the offset is discarded with the window. A zoomed guest window (nearly the full guest
display) re-anchors the host window at the work-area origin of the monitor it
currently occupies and restores the previous offset when unzoomed, so zooming
on a second monitor fills that monitor instead of spanning from an invisible
guest origin. A title-bar or border interaction activates the host window first
(so it stays above foreign windows on the second monitor), and guest cursor
updates cannot replace the resize cursor while a host move or resize is active.
Non-client pointer moves over the caption, border and corner zones are
forwarded like client moves so the guest pointer tracks continuously across
window boundaries. Hit testing converts client pixels to guest window points
and uses the placement's detected traffic-light centers (standard close
(15.5, 15.5), minimize (38.5, 15.5), zoom (61.5, 15.5), inset Finder-style
circles a little further in; close stays forwarded to the guest, minimize maps
to `HTMINBUTTON` for host minimize to the taskbar, zoom maps to `HTMAXBUTTON`
for a deferred synthetic Option-click at the detected zoom center, and the
remaining button cluster is swallowed as `HTBORDER` so a stray raw click cannot
enter macOS fullscreen). The title band (guest y < 28 pt, right of the button
cluster) is `HTCAPTION` with `DragDetect`: a real drag lets `DefWindowProcW`
run Windows' native move loop (the guest window does not move and the host
offset absorbs the travel, so every surface keeps its complete independent
buffer), while a click without drag, a double-click and right/middle caption
clicks are forwarded to the guest. Each App window resizes from its host edges
and corners with Windows' native modal size loop (`WM_SYSCOMMAND`/`SC_SIZE`;
edge band and corner diagonal hit zones, resize cursors) when full-window
dragging is enabled, or a capture-driven live loop when it is off. Both paths
drive a synthetic guest pointer drag in absolute guest display points from each
proposal that starts at the clicked edge/corner and follows the moved edges,
while the host frame stays 1:1 anchored to the fixed edges with uncovered strips
filled from the window's dominant background colour. A window timer and
`WM_SIZING` drain queued Present commands during the native modal loop; the
resized window rebuilds its crop and streams live frames after the guest bounds
hold briefly and a fresh frame arrives, other surfaces stay frozen during the
drag, and a completed drag reconciles the host rectangle to the final guest
bounds after a short guard while the post-drop full resync completes.
Focusing a host surface selects the smart modifier context from that surface's
application bundle (terminal bundles keep raw Ctrl) with the guest frontmost
app as fallback; in App windows the Windows shortcut layout is always used
(Ctrl maps to guest Cmd outside terminals, raw Ctrl in terminals) and the host
Windows/Super key is mapped to None with keys pressed while it is held
suppressed, so Windows hotkeys stay on the host while Ctrl shortcuts and the
clipboard work in Mac applications. While the session is at the macOS login
screen (`Degraded{NoAquaSession}`) App windows presents the layout as Mac mode
under a **Sign in** window and switches to application surfaces once signed
in, without changing the user's selected view. In App windows focus emits a
raise effect and
submits the guest's `raise_window` job without moving the guest pointer, and
when the focused window is not the frontmost window of its application the
engine cycles the app's windows with `Cmd+`` (bounded) until that window is
frontmost, so keys typed after switching reach the focused window.

`backend_for_host()` selects the backend by host and session: Windows always
gets Win32; on Linux a non-empty `WAYLAND_DISPLAY` selects the Wayland backend
(even when `DISPLAY` is also set for XWayland), otherwise a non-empty `DISPLAY`
selects the X11 backend, and a session with neither gets an `UnsupportedBackend`
naming X11 whose `start` fails with `PresentError::Unsupported`. Each backend
owns one Surface Host Thread and returns `PresentError::Initialize` when its
connection or setup fails. The Linux backends are implemented but still await
live verification on real Wayland and X11 desktops:

- **Wayland** (`PresentKind::Wayland`, `FocusLive`): one calloop event loop on
  its own `wl_display`; `xdg_toplevel` surfaces presented through double-buffered
  `wl_shm` buffers with `wp_viewporter`; `wp_fractional_scale_v1` is bound but
  fractional scaling is not applied in the MVP; client-side decoration requested through
  `xdg_decoration` (on GNOME the guest's own title bar/traffic lights are the
  only chrome); `xdg_activation` for focus and raise, `wp_cursor_shape_v1` for
  the default cursor and shm cursors for custom images; `wl_data_device`
  drag-in (URI-list offers) and `wl_data_source` drag-out (requires data device
  manager v3). There is no global positioning: the compositor owns placement,
  z-order and decoration. Host-side drag/resize uses the client-side zones: a
  6 px border resizes, a 28 px title strip to the right of the top-left 80 px
  traffic-light zone moves an app window, and a sheet moves by its title strip;
  Mac mode and popups have no host drag/resize zone.
  `SetIcon` is a no-op (Wayland maps `app_id` such as `reims-<bundle>` to a
  `.desktop` file), and unknown protocols degrade to no-ops.
- **X11** (`PresentKind::X11`, `Mirror`): one Surface Host Thread with its own
  X11 connection polling non-blockingly; app windows are managed top-level
  windows, sheets are transient dialogs, popups are override-redirect utility
  windows. Pixels go through MIT-SHM 1.2+
  (`CreateSegment`/`ShmPutImage`) and fall back to core `PutImage` when SHM is
  unavailable; input covers the keymap-selected keysyms, mouse buttons/wheel and
  focus, cursors are 1-bit core X11 cursors, and `ConfigureNotify` reports user
  move/resize (`ResizedByUser`/`MovedByUser`). Drag-in is XDND version 5 as a
  target (URI-list, INCR and `XdndProxy` unsupported) and drag-out is an XDND
  version 5 source with a helper window and a dedicated worker thread in a
  separate connection. `SetIcon` is a no-op and `WM_CLASS` is fixed to
  `reims-studio`/`ReimsStudio`.

**Guest window feed.** `wingeom` v2 prints NDJSON (`hello`, `snap`, `delta`,
`hb`, and NSWorkspace `activate`/`launch`/`terminate`/`space` events) from the
user Aqua session; the guest agent validates the envelopes and posts each line
to the bridge's `POST /windows` with the bridge bearer token. The bridge's
`WindowsFeed` (256 KiB body cap) merges snapshots and deltas into one
normalized snapshot with ordered ids, ignores duplicate sequences and asks for
a fresh snapshot on a gap or a new helper instance; staleness is measured from
the last accepted message of any kind and expires after 3 s (`GET /windows`
returns `stale`, `age_ms`, `revision` and the merged snapshot). The legacy
`/active-window` route remains for the dashboard's frontmost app and window
count.

**Guest menu bar feed.** When Accessibility is trusted, the same `wingeom` v2
helper also emits separate full-snapshot NDJSON lines
(`{"v":1,"type":"menubar",...}`) for the frontmost application's AX menu bar
(title, enabled, optional display shortcut and nested children), bounded to 32
menus, 512 item nodes, item depth 4, 128-byte titles, 32-byte shortcuts and a
64 KiB line, with its own menu sequence independent of `/windows`. The guest
agent recognises the separate envelope and forwards those lines raw to
`POST /menubar`; they never enter the window tracker or `/windows`. The
bridge's `MenubarFeed` (128 KiB body cap) accepts strict v1 full snapshots
only: a new helper instance resets the state, a sequence at or below the last
accepted one is refused as stale (`409 {"error":"stale_seq"}`), bad JSON or
schema violations answer `400`, and oversized bodies answer `413`. Freshness
expires after 3 s and `GET /menubar` returns the snapshot with `stale`,
`age_ms` and `revision`. The feed is optional on `BridgeConfig`; without one
both `/menubar` routes answer `503`. The strict `/windows` v2 schema and merge
rules are unchanged. App windows presents the menu bar strip itself as a
synthetic surface cropped from the master frame independently of this AX feed,
which remains available for a future native menu bar.

**Guest app jobs.** `crates/guest-bridge/src/apps_jobs.rs` implements two
independent in-memory job channels selected by the bearer-gated routes
`GET /apps/poll` + `POST /apps/result` (user channel) and
`GET /apps/root/poll` + `POST /apps/root/result` (root channel). A channel
service is attached per bridge session through `BridgeConfig::with_apps_jobs`;
queues, leases and history are memory-only and disappear with the bridge
process (a new `AppsJobService` per session). Jobs carry a v1 envelope with a
lowercase UUID v4, an allowlisted operation, strict arguments, a TTL and a
lease (`min(ttl, 30 s)`), are redelivered with the same id after the lease
expires, and accept one idempotent result body per id (canonical-JSON
comparison); pending jobs per channel cap at 16, history at 64 entries kept for
10 minutes, and result bodies at 4 MiB. Without an attached service the routes
answer `503 Service Unavailable` (`apps jobs disabled`). The wire contract is
[BRIDGE.md](BRIDGE.md#guest-app-jobs-apps-and-appsroot).

The user channel allowlists `list_apps`, `launch`, `install`, `uninstall`,
`raise_window`, `resize_window`, `shrink_preflight` and `shrink`. The guest
agent's Aqua-session worker long-polls as `guest-agent`, executes one job at a
time, caches recent results in `apps-results.json` for idempotent redelivery,
and implements the operations with a pure Rust Mach-O/FAT parser for
architecture checks (optional `lipo` fallback from the Command Line Tools,
never `/usr/bin/lipo`), XML plist parsing (binary plists via `plutil`), strict
`.apps-inbox/<uuid-v4>/<name>` staging validation with `lstat`/symlink checks
under the share root, `.dmg`/`.app` installation (`hdiutil` attach/detach,
`ditto`, ad-hoc `codesign`), AppKit activation and Accessibility-based
raise/resize; the reserved `shrink_preflight`/`shrink` operations remain allowlisted but are not wired by the launcher. The root channel allows only `install_pkg`: the root
tools daemon long-polls `/apps/root/*` only when `pkg_helper=1` is set in its
root-only `guest-tools-daemon.conf` (opt-in, off by default), verifies the
staged `.pkg` path and SHA-256, runs `installer -pkg` without a shell, requires
the success result to carry `"elevation":"root_helper"`, and caches results in
`pkg-results.json`. The launcher writes `pkg_helper=1|0` into the root conf
from `VmConfig.pkg_helper` in every generator (VM create/settings/clone/migrate,
offline provisioning and live bridge payload re-staging), and the **Package
helper** toggle in Settings updates it. Every launcher bridge session — GUI,
headless CLI bridge and the `--serve-bridge` daemon — attaches a fresh
`AppsJobService`, so the routes answer `503` only for a bridge constructed
without one. `crates/app/src/bridge/apps.rs` (`AppsJobClient`) is the typed
client over the service (`list_apps`, `launch`, `install`, `install_pkg`,
`uninstall`, `raise_window`, `resize_window`).

**System applications.** The guest agent's `list_apps` scans `/Applications`,
`~/Applications` and the read-only system roots `/System/Applications`,
`/System/Applications/Utilities` and `/System/Cryptexes/App/System/Applications`
(one nested directory level, never inside a `.app` bundle), deduplicating by
bundle id and path with priority `/Applications` → `~/Applications` → system
roots. System entries appear in the registry with `managed: false`; the host
validates guest app paths against user and system roots (`valid_guest_app_path`)
but install paths only against user roots (`valid_guest_install_path`), drops a
forged managed system entry on load, and the guest returns `InvalidPath` with
`detail.path` when asked to uninstall a system bundle. Launch, open and host
shortcuts are allowed for system apps; install and uninstall are not.

**Host app registry and app flows.** `crates/app/src/apps_registry.rs`
(`icons.rs`, `staging.rs`) owns the per-VM registry
`vms/<vm>/runtime/apps.json` (schema v1, atomic owner-only write, strict load
validation; unknown schema or corrupt files load empty), caches 256×256 PNG
icons in `runtime/app-icons/<sha>.png` and PNG-in-ICO files in
`vms/<vm>/app-icons/<bundle>.ico` (the engine's default `icon_dir`), prunes
unused icons after every save, and stages installers under the VM share's
`.apps-inbox/<uuid-v4>/<name>` (`.part` plus atomic rename, streamed SHA-256,
32 GiB and 100,000-entry/depth-64 limits, symlink/escape checks, free-space
check of twice the size plus 1 GiB; cleanup after each attempt, stale entries
older than 24 hours at bridge start, the whole inbox on VM stop). Registry
merging keeps `managed` records until uninstall, mirrors `list_apps` updates and
removes apps that disappeared from the guest.

`crates/app/src/actions/update/apps.rs` and `apps/{jobs,install,problem}.rs`
drive the flows: enqueue through `AppsJobClient`, await with `Task::perform`,
allow one active install/uninstall/refresh job per VM with `launch`/`raise`
queued in order, sync running apps and window ids from the `/windows` feed, run
icon follow-up `list_apps` calls in chunks of at most 48, auto-sync when the
Apps page opens or a session goes live, map every guest error code to an
`apps-error-*` notice (and the helper-off refusal to the actionable banner),
and show progress banners, placeholder tiles and toasts. The `--launch-app`
hook enqueues a `launch` job on the VM's service and reports asynchronous
failures with `stream-launch-app-not-found`/`stream-launch-app-failed` plus
tray attention; an uninstall success or `NotFound` retires the app's owned host
shortcut. `state/apps_state.rs` holds the pending jobs, deferred waits/installs,
install dialog and running-app view.

**Installing from the host and pipe v4.** The single-instance pipe protocol v4
adds the additive `install_app` request (`cmd: ["install_app"]`, installer path
in `args[0]`, optional `vm`) beside `launch_app`. Top-level
`--install-app <path> [--vm <name>]` validates the host path (absolute or
relative resolved against the cwd, existing regular `.dmg`/`.pkg` file or
`.app` directory, no symlinks, no control characters, at most 4096 bytes;
invalid input exits 2), forwards `install_app` to a running instance (accepted
exits 0, refused exits 1) or cold-starts hidden with the Apps stage and the
install pending. `crates/app/src/launch_app.rs` and `launch_app/flow.rs`
generalize the open flow to `RequestKind::{Open, Install}`: both share the VM
start, view switch, wake and login checks, 240 s budget, one active request,
four queued and 3 s duplicate suppression (deduplicated separately per
request kind). `request_app_install` validates path, busy state, package
helper and live session, then stages on the next app tick and reuses the same
install job pipeline; external install/uninstall failures also set the tray
attention badge through `report_external_app_failure`. The CLI `app`
commands (`crates/app/src/cli_cmd/app.rs`) expose `list` (local-only, reads the
registry), `install`, `open`, `remove --yes` (without `--yes` an exit-2
dry-run refusal) and `sync` over the same pipe handlers in
`actions/update/apps/pipe.rs`; GUI-backed commands require the running
launcher.

**Host shortcuts and file associations.** `crates/app/src/app_integration.rs`
(`installer.rs`) sits over `reims_platform::host_mutations`: it builds
`MutationSpec::AppShortcut` and `MutationSpec::AppFileAssociations` entries,
resolves the launcher path (Windows `current_exe()`; Linux
`REIMS_LAUNCH_TARGET` → `APPIMAGE` → `current_exe()`), maps manifest probes to
`Off`/`Active`/`NeedsRepair`/`Conflict`/`Failed`/`Unsupported` rows and an
overall summary, and offers apply/remove per app, apply/remove all, repair of
recorded entries, and owned-only shortcut retirement after uninstall. App
shortcuts run the launcher with `--launch-app <bundle>`; file associations run
it with `--install-app` for `.dmg`/`.pkg` (and the `.app` folder verb on
Windows). Status and actions live in `state/shortcuts_state.rs`,
`actions/update/apps/shortcuts.rs` and `ui/screens/settings/shortcuts.rs`
(confirm dialog through the settings overlay); the Host integration card and
cleanup also see the recorded app entries.

**MCP tools and `windows list`.** `crates/app/src/mcp/tools_stream.rs` (schemas
in `tools_schema.rs`, documented in [MCP.md](MCP.md)) exposes the same CLI
dispatch as MCP tools: `stream_status`, `stream_start` (`view` optional),
`stream_view`, `stream_pause`, `stream_resume`, `app_list`, `app_install`
(`path`), `app_open` (`target`), `app_sync`, `app_remove` (`bundle`, requires
`confirm: true`) and `windows_list`. Audit lines stay content-free (tool, VM
and a length only). `crates/app/src/cli_cmd/windows.rs` implements the
local-only `windows list [--json] [--vm <name>]` command: it reads
`vms/<vm>/bridge.port` and `bridge.token` and fetches the guest bridge's
`/windows` v2 snapshot over loopback with a bounded response, exposing the
feed fields plus `vm`, and reporting missing bridge state clearly.

**App launch hand-off, tray and pipe v4.** The single-instance pipe protocol is
version 4: the request envelope gained an additive optional `target` field and
the `launch_app` command, plus the additive `install_app` request
(`cmd: ["install_app"]`, installer path in `args[0]`, optional `vm`; versions
1–3 still decode; older command requests serialize byte-for-byte as before,
and a compact v4 alias is also accepted). On the GUI command line, `--tray` is
the hidden tray start (same as `--background`), `--launch-app <target>
[--vm <name>]` validates the target (bundle identifier or absolute `.app`
path) and optional VM name, and `--install-app <path> [--vm <name>]` validates
an existing host `.dmg`/`.pkg` file or `.app` directory (relative paths resolve
against the current directory, symlinks and invalid paths are usage errors).
Both send their pipe request to a running instance and exit with 0 on
acceptance or 1 on refusal without starting the UI; with no running instance
they start hidden in the tray (or visible on the Apps page when the tray is
unavailable) with the request pending. The GUI `--portable <dir>` option sets
the portable root before the root or pipe endpoint resolves.
`crates/app/src/launch_app` (with the pure state machine in
`launch_app/flow.rs`) handles `RequestKind::{Open, Install}` through one flow:
one active request plus a queue of four, duplicates for the same VM and target
within 3 s or while already queued ignored (open and install deduplicated
separately), and the whole start/wake/wait-for-live flow bounded to 240 s. It
starts a stopped VM in the Stream profile in App windows for that request only
(without rewriting `vm.toml`), switches a live Mac mode session to App windows,
wakes a paused session once, waits for `live`, and reports terminal states as
localized notices (`stream-launch-*`/`stream-install-*`), log lines and a tray
attention flag: unknown VM, missing `window-stream`, hibernated VM,
Window-profile VM (`NeedsStreamProfile`, without restarting it automatically),
waiting for login, Stream/start failures, timeout, invalid install target, busy
or helper-off install or a full queue. Once the VM is `live`,
`request_app_open` queues a `launch` job on the VM's app job service and
`request_app_install` validates busy state, package helper and live session and
defers staging to the next app tick (`DeferredInstall`); asynchronous launch
and install failures also raise the tray badge. The current tray stack has no
native notification API, so attention is a red dot on the tray icon plus an
`Action needed` tooltip suffix; opening the window clears it.

**Apps page and view controls.** The Apps page (`ui/screens/apps/mod.rs`,
`tiles.rs`, `modals.rs`) is a pure view over `Studio` backed by
`Studio.apps` (`apps_state.rs`: pending jobs, deferred waits/installs, install
modal, confirmation and running apps), the Apps message handlers in
`actions/update/apps.rs` (`Domain::Apps`) and the shared decision table in
`state/view_choice.rs` (persist on a stopped VM, switch live on an attached
Stream session, or ask for a restart when the running profile differs). It
shows the Stream status card, the Window / App windows / Mac mode control,
gate cards in priority order (no capability, Window-profile start/switch, VM
stopped, session inactive, waiting for login, Stream failed, agent/window feed
not reporting) and the real app library: search, loading/empty/search-empty/
failure states, registry tiles with cached PNG icons or placeholders, version,
Running/Installing/Failed badges, window count, inline errors, Open/Show/
Uninstall actions, install and uninstall dialogs, progress banners and toasts.
The display-profile restart confirmation is `Modal::ViewSwitchRestart`;
Settings adds the **App windows** card (preferred view, `headless_max_res`,
capability row, package-helper toggle) and the **Power** card (idle pause,
delay, wake-on-input note) in `ui/screens/settings/stream.rs`, and the
**Shortcuts and file types** card in `ui/screens/settings/shortcuts.rs`
(backed by `state/shortcuts_state.rs` and
`actions/update/apps/shortcuts.rs`, confirmation overlay
`screens::settings::shortcuts_overlay`). `Studio.shortcuts` holds the host
integration summary/loading/confirm state; the Host integration card continues
to list the same manifest entries and cleanup removes the owned app entries.

**Runtime and lifecycle.** `vms/<name>/runtime/` holds the ephemeral
`stream.endpoint`, `stream.password`, `session.view` and `vnc.sock` described
in *Portable layout*. `start_vm_stream` prepares the folder, publishes the
endpoint, installs the VNC password through QMP `set_password` (never argv) and
runs `reims-ctl start --headless` with `--extra-args` set to
`-vnc <endpoint>,password=on,display=gfx -set drive.disk.detect-zeroes=on`;
`StreamSession` then owns the engine, the QMP mux (registered as the active
mux), the `/windows` feed and the per-VM drag relay. One session slot exists per
launcher process; a second VM is refused until the first session stops.
`stream start`, `view`, `status`, `pause` and `resume` are CLI commands answered
by the running launcher over the single-instance pipe (without a launcher only
`stream status` runs, from disk state); the `--launch-app`/`--install-app` flow
is ticked from `Message::Tick` while active and reuses the same VM start and
session attach path, while `app` CLI commands and pipe `install_app` are
handled by the app pipe handlers. Starting a bridge session clears stale
`.apps-inbox` directories older than 24 hours; stopping a VM resets the app job
service, clears the VM's inbox and forgets its pending UI jobs. `vm start`/`restart` select the Stream
profile when `default_view_mode` says so, and `vm stop`/`force-stop`/`restart`/
`delete`, the liveness watchdog and `Message::Exit` shut the session down
first. Exiting the launcher stops the engine, mux and bridge but leaves the VM
process running; boot/tick adoption only reattaches bridges, so a running
Stream VM is not reattached after a restart and `stream start` refuses it until
the VM is stopped. Pause sends QMP `stop`, disables RFB requests and buffers
input (input wakes the guest); resume sends `cont`, immediately issues a
non-incremental full refresh (`request_full_refresh_now`) and returns to live
only after a full frame plus a fresh window-feed signal (a heartbeat counts
without a newer snapshot sequence). Guest-aware idle pause comes from
`VmConfig.power` (`idle_pause`, `idle_pause_delay_secs` converted to
milliseconds, `wake_on_input`; defaults on, 300 s, on): it pauses only when no
app windows are visible, no recent guest input, no running jobs, no
installer/provision/migration activity, no active audio and the view is not
Mac mode. Drag-in on a streamed surface reuses the native drop target →
`DragSink` → `DragInRelay` path and drag-out reuses the existing exchange and
host drag files. The full user-facing contract is [APP-MODE.md](APP-MODE.md).

## Diagnostics and safety

- **Doctor** is the first setup step and also runs in the background on every launch once setup is done. It runs `reims_platform::preflight` plus real host probes from the `host_facts` module (one PowerShell/WMI call on Windows in `host_facts/windows.rs`, `/proc` and `/dev` probes on Linux in `host_facts/linux.rs`, Vulkan capability in `host_facts/vulkan.rs`) and offers inline fixes from `host_setup/`; applying a fix goes through `reims_platform::host_mutations` and records the result in the host manifest. Findings are re-run on demand; a stale result is not reused. The run never blocks navigation: Settings shows the last run, its verdict and a **Run host checks** button. Beyond the classic host facts, current findings include `capture-driver` (Windows warning when no capture driver is usable — neither TAP-Windows nor Npcap; bridge VMs only; the `tap-windows` fix installs the bundled TAP-Windows driver silently and joins it to the physical adapter automatically), `bridge-linux` (Linux TAP prerequisites missing for a stored bridge VM; the `bridge-prepare` fix creates the empty `reimsbr0` bridge), `qemu-stream` (the installed QEMU lacks the `stream` netdev bridge/off modes need), `raw-disks` (no raw device reachable; on Linux the same-coded fix grants the account the `disk` group plus a udev rule, on Windows there is no autofix — the candidate listing is manual), `guest-agent` (missing/outdated agent), `host-dns` (guest DNS proxy pending/stale), `clip-tool-missing` (Linux clipboard helper not bundled), `usbdk-unverified` (a VM configures USB passthrough but WinUSB/UsbDk presence cannot be verified), `monitors-unknown` (native Wayland: sysfs-approximate monitor enumeration), and the data-folder pair `data-paths-stale` / `data-migrate-incomplete` (registrations still naming the previous folder location — boot auto-repair or `data migrate --repair-only` rewrites them — and a leftover incomplete-migration marker).
- **Toasts** are animated, locally themed notifications owned by `ui/toast.rs`. They are non-blocking; the log buffer remains the durable record.
- **Recovery checklist** is shown once, on the Configure step, right after the VM is created: erase the largest `QEMU HARDDISK Media` as APFS before reinstalling macOS. The wizard stays on Configure until the user presses **Continue to macOS installer**, so the steps are visible before the installer download starts.
- **Headless checks** validate a portable folder without a display: `--check` verifies engine selection, manifest, OVMF pair and the rendered QEMU command; `--e2e` additionally re-hashes the engine archive. They are used by the e2e tests and release automation.
- **Diagnostics export** writes a redacted zip (`reports/` in the portable folder, or `--cli diagnostics export [path]`) with the summary, Doctor findings, known log-signature findings, the VM config when readable, and tailed logs. Redaction (paths, tokens, MAC/UUID/serial-like values) lives in `diagnostics.rs` and applies to the About copyable text as well.
- **Architecture boundaries** are enforced by ratchet tests in `crates/app/tests/architecture.rs`: Win32 bindings stay in `reims-platform` (three named app glue files excepted), process spawning stays in known modules, console printing stays on the CLI surface, crate dependencies point downwards, and source files stay reviewable in size. Crossing a boundary means adding the file to the allowlist deliberately. The ratchets scan Rust sources only — including the guest agent crate (`crates/guest-agent`), whose macOS spawns (mount probe/`mount_webdav`, bounded probes, helper supervision) are allowlisted there. The guest agent is a compiled Rust binary (the `reims-clip-tool` precedent: a typed core that builds on every host platform with the platform backend behind `cfg`): the release pipeline builds it plus the `wingeom`/`overlayd` Swift helpers for x86_64-apple-darwin first and embeds all three into the launcher executable via `include_bytes!` (staged from the committed baseline in `crates/app/assets-prebuilt/` by `build.rs`, which the release pipeline overwrites with freshly built signed artifacts; a checkout with that directory removed embeds empty placeholders and `prepare_guest_agent` refuses with a clear "not bundled" error). `prepare_guest_agent` writes the embedded binaries, their version manifest (the agent's version, size and SHA-256 plus one hashed entry per helper, plist, user conf and root-daemon conf), the static LaunchAgent, the served user conf (bridge host, port, token, clipboard cap, enabled switch, `legacy_port=` history) and root-daemon conf (`guest-tools-daemon.conf`: host, port, token, `min_uid`, `legacy_port=` history, no baked-in switch), and the generated install/DNS scripts into `guest-tools/` - a host-only directory outside every shared folder, served over the bearer-gated `/tools/` route (the guest can write the share, so it must never be able to replace the tools it is asked to run). `guest-tools/<vm>/` holds that VM's payload (token, port, network host and switch); every running VM owns a stable per-VM bridge port in `vms/<name>/bridge.port` and its own bridge listener, with the first/legacy VM keeping `settings.bridge_port` so installed guests survive the migration from a flat `guest-tools/` directory. The guest install fetches them from there, smoke-checks `guest-agent --version` before reloading the LaunchAgent, and removes stale legacy agent files and lock files. The installed agent also self-updates: it compares its own version and the covered files with that manifest at start and on a slow interval, downloads each changed file with a bounded, hash-verified transfer into a temp file beside its destination, atomically renames it and exits so launchd's `KeepAlive` starts the new one - never downgrading and never publishing a file after a failed, partial or mismatching download. The static plist carries no token or port, so a conf change is a small rewrite, not a plist reload; every previous port from the bounded `legacy_port=` history stays listening (and guestfwd-mapped) until the agent and root daemon have migrated. Rollback after an update is reinstalling the previous launcher release; the on-disk state under `~/.local/share/reims/` survives either way.

A root LaunchDaemon (`studio.reims.guest-tools`, `guest-agent --tools-daemon`) is installed once from the REIMSPROV Recovery image by `provision-tools.sh`, with a root-only (0600, root:wheel) conf under `/Library/Application Support/Reims/guest-tools/`. Both `[provision]` and autoinstall VMs stage this payload regardless of the initial `guest_tools` switch; CLI `vm provision --no-guest-tools` stages the same root-daemon-only subset. Manual-install VMs with neither REIMSPROV path use the dashboard's bootstrap command (shown whenever guest tools are on and no agent is active), or `vm provision` before first boot to get the native root daemon. The autoinstall provision detour is skipped when no image exists and types only the scripts present on the staged image. At every boot the root daemon resolves the console user from `/dev/console`, waits for the bridge, verifies the tools manifest from `/tools` only, reconciles its own root-only conf from the manifest-covered `guest-tools-daemon.conf` (atomically, 0600 root:wheel) and exits for `KeepAlive` to restart its transport whenever host, port, token or a stale local `enabled=false` changed, then installs the user's agent/helpers/conf/LaunchAgent with that user's ownership and bootstraps it with `launchctl asuser`. It idles when the VM's `guest_tools` switch is off (the bridge answers 403) and never writes `enabled=false` or unloads/deletes the user agent. The switch in `vm.toml` (on by default) is the only control release users need: flipping it on a running VM updates the live bridge switch immediately; off stops serving tools and updates, on keeps them current. A bounded previous-token list in `vms/<name>/bridge.previous-tokens` (owner-only) lets installed agents reconcile their confs after a `bridge.token` rotation, but authorizes only the manifest and conf files on `/tools/`, never binaries, bootstrap or clipboard routes.

The debug panel works over TCP QMP and unbuffered `stderr` and provides shutdown, reset, kill, screendump, USB hotplug, Safe Mode, GPU isolation and verbose boot. The log reader shows 72 deduplicated lines in a text block with pause and copy buttons; logs live in memory only and nothing is written to disk. The QMP client shared by the screen preview and suspend/resume — connection (Unix socket first, TCP fallback), greeting and reply framing — lives in `qmp.rs`; `screen.rs` and `suspend.rs` only send their own commands over it.

After setup the shell has four labelled pages — **Virtual machine**, **Engine**, **Settings** and **About** — with Exit at the bottom of the rail. Rerunning the wizard is a Settings action, not a navigation entry. Icon-only controls use shadcn-iced tooltips (`bg-foreground`/`text-background`) so captions follow the active theme; theme switching uses sun/moon icon buttons.

The dashboard puts the live VM preview and resource meters on the left, and the machine, guest tools, inspector and collapsed launcher log on the right. Guest tools expose the shared folder, the guest bridge URL and a one-line bootstrap command for clipboard sync; the log opens only when asked for.

The dashboard samples host RAM, CPU load and the portable folder's volume in `platform::metrics` only while it is visible: every two seconds with a VM running and every five seconds with it stopped; other screens do not sample. It draws them as multi-state bars (guest reservation, rest of system, free). Its VM preview is a read-only QMP `screendump` polled on a short cadence while QEMU runs and the window is visible (never while hidden in the tray); the last frame stays visible when the VM stops. GPU VRAM and shader counts are planned, not delivered.

Snapshots call `qemu-img snapshot -c`/`-a`/`-d` on `disk.qcow2` and are listed with `qemu-img info --force-share --output=json`; they are internal disk snapshots, not copies of OpenCore, OVMF variables or the configuration. Suspend saves the whole running guest over QMP file migration (`mapped-ram`, multifd) into `suspend.vmstate` plus a sealed `suspend.json` fingerprint of hardware shape, configuration hash and attached media; the hash is diagnostic, not authenticated (the metadata is plain JSON), so resume validates the semantic fields one by one rather than trusting the hash, then starts QEMU with `-incoming defer`, restores the original extra arguments, migrates back in and continues. Before dispatching the migration the launcher journals a pending marker; if the QMP connection drops, the outcome is reconciled from `query-migrate` (completed → seal and quit, failed → resume the guest, unknown → leave the VM paused and keep the marker for the next attempt), and a lost `cont` reply on resume is verified against the guest's actual state instead of failing a working resume. It is offered only when the engine manifest advertises the `vm-suspend` capability. Master and development builds (the device-snapshot forks with QEMU VMState/WHPX suspend support and gated capture-replay) advertise `vm-suspend` together with `host-drop` on both Windows and Linux; patched builds keep the steelbrain pins, whose graphics device blocks migration, so they advertise only `host-drop`. Advertising the capability declares that support — whether capture-replay copies exactly is decided by the engine's own empirical probe at VM start (the Doctor `vm-suspend` finding reports only the probe's preconditions: capability, probed GPU, and no `METAL2VULKAN_CAPTURE_REPLAY` override) — and the dashboard disables suspend instead of failing it when the capability is absent. While a suspend snapshot exists, fresh starts, snapshot changes, compaction and installer eject are blocked until it is resumed or discarded. The dashboard lists them newest first in a table with chain position, formatted creation time, age, saved VM-state size and disk usage context, offers named snapshots, and confirms restore and delete in a dialog while the VM is stopped. qcow2 internal snapshots share clusters with the live disk in creation order; there is no per-snapshot parent pointer in the format or in `qemu-img info`. Disk compaction rewrites `disk.qcow2` with `qemu-img convert`, preserving its creation options, verifying the result with `qemu-img check`, and swapping it in with a backup rename; it refuses linked overlays, images with snapshots, and volumes without room for a second copy plus a 2 GiB margin. With `--compress` (or the Snapshots **Compress clusters (zstd)** checkbox) the same guarded rewrite adds `qemu-img convert -c` and overrides the target `compression_type` to `zstd`, still after the free-space preflight, `qemu-img check` and the journaled swap; the compression choice is per run and not saved in `vm.toml`. The launcher offers no guest trim action: macOS has no user-space command to force APFS TRIM, and the reserved guest `shrink_preflight`/`shrink` operations are not wired. `crates/app/src/disk/installer.rs` and `actions/update/installer_remove.rs` implement opt-in `installer.img` removal: the active machine's Images section opens a destructive confirmation, CLI `installer remove --yes` mirrors it, the path follows custom storage, a running VM and a suspend whose saved media references the installer are refused, and an existing `installer_attached` flag is detached through the post-install update.

Crash signatures: the diagnostics analyzer in `diagnostics/analyze.rs` decodes an embedded `signatures.json` document through `SignatureCatalog` in `reims_core::contracts`. Each entry carries the finding code (`id`), a regular expression, the sentence written to `findings.txt` (`advice`), its severity, and optional line scope and exclusions; the six entries cover GPU device-lost, Vulkan floor, WHPX unavailable, closed QMP, host-memory limit and out-of-memory. `crates/core/tests/fixtures/signatures.json` stays the three-entry format sample used by the contract tests. A catalog downloaded next to `index.json` is not shipped yet.

## UI layer

The GUI uses iced HEAD (`0.15.0-dev`, git pin `82c1e9e`) with `vello-cpu` as the only renderer — `wgpu` and `tiny-skia` are no longer built, no GPU adapter is required, and an explicitly set `ICED_BACKEND` is respected (`vello-cpu`/`vello_cpu`). Smooth scrolling is off for full-page scroll areas only (bounded areas stay smooth). It uses the `shadcn-iced` 0.15-dev fork port components. Builds depend on git pins until iced 0.15 ships.

Stateful `Component` is deprecated in iced, so the launcher does not build its own widgets. Instead:

- Every screen is a pure function `fn(&Studio, &Theme) -> Element<'_, Message, Theme>`; there is no per-screen state and no `update` inside the UI.
- All mutable state lives in `Studio` (defined with `Message` in `state.rs`; startup and boot sequence in `boot/`). `update` (`actions/update/mod.rs`) only routes a `Message` to its domain handler (`actions/update/<domain>` modules, one scenario per function), mapping it to a new state plus a `Task<Message>`, which keeps the reducer testable without a window. `Studio` keeps only shell-level fields at the top level (portable root, stage, catalog selection, pending action, status/toasts/logs, cached `vm_config`); each domain's fields live in a named sub-state struct in `state.rs` (`form`, `vm`, `snapshots`, `suspend`, `preview`, `installer`, `engine_install`, `bridge`, `gpu`, `doctor`, `metrics`, `theme`, `update`, `engine_update`, `tray`, `autoinstall`, `data_migrate`, `host_integration`, `shortcuts`, `apps`, `launch_app`), so the macOS installer flow (`installer`) and engine-bundle installs (`engine_install`) stay visibly separate, and the unattended-install panel (`autoinstall`, a view over the worker registry/checkpoint) and the data-folder migration card (`data_migrate`) each own their state instead of growing loose flags on `Studio`. The Apps page (`ui/screens/apps/`) renders `Studio.apps` and the Stream session status, the Settings shortcuts card renders `Studio.shortcuts` from host-mutation probes and manifest records, while the `--launch-app`/`--install-app` flow keeps its active request, queue, dedup memory and tray attention flag in `Studio.launch_app`. The autoupdate candidate likewise has a single source of truth: it rides inside `UpdateState` — including `Failed`, which keeps it for Retry — instead of a mirrored field on `Studio`. The engine update offer (`engine_update`) similarly carries its candidate inside `EngineUpdateState` (`Available`/`ReadyToApply`), plus the channel subscription and the extra fetched catalogs used only for evaluation.
- Reuse comes from plain functions in `ui/widgets.rs` (for example `field`), `ui/theme.rs` (`card`, `badge`, `muted`, `primary`, icon actions) and `ui/telemetry.rs` (resource meters), not from custom widget types. `ui/toast.rs` is the one local widget wrapper, needed because the stock toast fades text forever under damage tracking.
- Colors and typography come from the shadcn tokens via `ui/theme.rs`, and spacing/size numbers from `ui/tokens.rs`, so light and dark modes share one layout. The shared element alias `Ui` lives in the leaf module `ui/element.rs`, so screens do not depend on the `ui` parent module to name the renderer type.

Reducer and flow tests that need the full launcher state live in the test-only `flow_tests.rs` module, with shared fixtures (booted `Studio`, suspend record, cancelling reader) in `test_support.rs`; on-disk contract fixtures (`EngineManifest`, `EngineRelease`, `Settings`, `VmConfig`) come from the `reims-testkit` dev-dependency instead of hand-built literals. Downloads (engine archives and launcher updates alike) stream through the shared `http::copy_body` loop, which owns the progress counter and cancellation.

The complete UI contract — stack, tokens, typography, layout rules, component
inventory and verification expectations — is [UI_STYLE.md](UI_STYLE.md). A UI
change that contradicts it must update the document in the same pull request.

## Host requirements

The shipped hosts are Windows x64 and Linux x86-64. ARM64 launcher builds are published as a beta (`reims-studio-windows-arm64-beta.exe`, `reims-studio-linux-arm64-beta.tar.gz`, `reims-studio-linux-arm64-beta.AppImage`), untested on real hardware and with no support claim. Beta does not mean stripped down: on Linux ARM the ARM engine from the separate `engines-arm-<channel>` release runs arm64 macOS VMs through `reims-ctl` (KVM), while Windows ARM64 has only the launcher - upstream `reims-vgpu` has no Windows ARM64 support, so its catalog stays empty.

Engine bundles are selected by host OS *and* CPU architecture (`HostArch`; an absent `arch` means x86_64), so an ARM host only accepts `aarch64` bundles from the ARM index and an x64 host only `x86_64`/absent ones from the shared index. On ARM hosts the x86_64 VM start path is refused with an explanation: the platform adapter only renders the x86_64 command (`qemu-system-x86_64`, q35), and arm64 macOS VMs are created and started through `reims-ctl` instead (creation remains Linux-only). See [ENGINE.md](ENGINE.md#arm-channel-beta).

| Windows | Linux |
|---|---|
| Virtualization enabled | `/dev/kvm` and `/dev/udmabuf` accessible |
| `WHvGetCapability` = `Active` | `DISPLAY` or `WAYLAND_DISPLAY` available (Wayland-native sessions: the launcher works; guest-window discovery/borderless/aspect need X11 or XWayland; Stream presentation selects the Wayland backend when `WAYLAND_DISPLAY` is set, else the X11 backend when `DISPLAY` is set) |
| UsbDk or WinUSB | `kvm.ignore_msrs=Y` (Doctor warns when the module parameter reads off or unreadable on a KVM-capable host) |
| Defender exclusions for the VM folder | AMD GPUs need `/dev/udmabuf` writable by the `kvm` group |
| TAP-Windows (bundled; the Doctor fix installs it silently — driver staging plus adapter creation, one elevation prompt, no reboot) or Npcap ≥ 1.83 — bridge mode only (NAT/off never touch it; Doctor warns, the bridge start refuses) | iproute2 (`ip`), `/dev/net/tun` and `pkexec` (sudo fallback) — Linux bridge mode only, for the TAP/`reimsbr0` preparation at start |
| — (the UI is software-rendered; no GPU needed for the launcher) | Software Vulkan only for GPU-isolation diagnostics: Linux forces `VK_LOADER_DRIVERS_SELECT=lavapipe` |
| — | `libxkbcommon-x11-0` (`libxkbcommon-x11.so.0`, the X11 keyboard extension winit dlopens; the Doctor blocker names the package when it is missing) |

Doctor probes the kernel release on Linux and blocks kernels older than 7.2: before that a udmabuf over large pages is malformed and an AMD GPU binds to the wrong guest pages. It also checks the devices above, so a newer kernel alone is neither required nor sufficient. Vulkan 1.3 with `VK_EXT_external_memory_host` is required. With one GPU nothing is overridden. With several GPUs the host loader variables select the target. A standalone selection layer is used only for identical VID:DID pairs or old loaders, and it is ignored under UAC elevation.

Host changes made by Doctor, launch at login or bridge mode are recorded in `<portable>/host-mutations.json`. `reims-studio --cli host integration cleanup --yes` or **Settings → Host integration** removes only manifest-owned entries; stale host-modified files are left in place, and Windows TAP cleanup leaves the driver package in the DriverStore.

## Product guarantees

- Users never compile. Engine bundles are verified before use.
- The UI is always software-rendered (`vello-cpu`): it consumes no GPU
  time and uses ~33 MB working set when idle with no VM, ~64 MB with a VM
  running on the dashboard, and ~44 MB on the setup wizard (Windows 11,
  release build); visible
  idle CPU is ~1.5% of one core and the hidden-to-tray window does no
  measurable work.
- A portable folder survives moves between hosts and filesystems except `FAT32`.
- A snapshot rolls the disk back only; OVMF variables and VM configuration are not part of it.
- Two disk shapes carry path caveats a plain move cannot heal by itself: a **raw-passthrough** VM stores an absolute host device path (`\\.\PhysicalDrive0`, `/dev/sdb`, …) in `vm.toml`, which names a device on the *old* host - moving the folder does not (and cannot) re-point it; pick the device again after a move. A per-VM **custom `storage_dir`** is absolute too: when it sits inside the data folder, `data migrate` copies that folder and rewrites `storage_dir`; when it sits outside, the files stay external and every stored path remains valid. A **clone's** backing reference names the source disk (relative legacy spellings and stale root paths are healed at start; the source must not be rewritten while a clone backs onto it).
- Generated absolute paths (reims-ctl registrations, sealed suspend metadata) are not part of the move guarantee either: they are repaired in place by the boot auto-repair (`repair_paths_at`) and by `data migrate`, which copies the whole folder to a new location behind preflight gates (space, filesystem, running/suspended VMs), verifies the copy, rewrites the stored paths at the new prefix, and removes its `.reims-migration-incomplete` marker only at the commit point — a folder still carrying the marker never finished migrating.
- Host-side changes made by the launcher are recorded in an owner-only manifest; cleanup removes only entries the launcher created, leaves host-modified (`stale`) files in place and rolls back failed applies without recording an entry.