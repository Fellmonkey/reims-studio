# Product Architecture

Reims Studio is a host launcher plus CI-built engine bundles. The launcher never links against the engine.

```text
Reims Studio (host)
├── Launcher / GUI          — setup, VM wizard, engine channels, debug panel
├── Platform adapter        — host checks, process control, VM command generation
├── Engine manager          — downloads, verifies, unpacks and updates engines
├── Guest bridge            — file portal and clipboard sync on 10.0.2.2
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

Engines are immutable bundles published on GitHub Releases. Each bundle has a `manifest.json` with checksums, source revisions, ROM filename, an optional video-disable property, VA-API driver, supported macOS range, an ABI version and an optional `capabilities` list (for example `host-drop` and `vm-suspend`; see [ENGINE.md](ENGINE.md) for the per-channel sets). The launcher reads this manifest instead of hardcoding names.

| Channel | Default on | Purpose |
|---|---|---|
| `master` | Windows and Linux | Stable upstream revision |
| `development` | opt-in | Latest WHPX and iGPU fixes |
| `patched` | opt-in | Reviewed local patches |

`patched` means the engine build applies every `patches/*.patch` to the pinned upstream checkout with `git apply --check` first. The directory must exist and contain at least one patch; the build fails otherwise, so an unpatched engine is never published under the `patched` name. The repository currently ships no patches and the channel is not yet usable (see [ENGINE.md](ENGINE.md)).

The channel is stored in `settings.toml` and survives restarts. Each channel has its own release tag (`engines-<channel>`), so the launcher downloads `index.json` from `engines-<channel>` for the selected channel and then filters engines by host and channel. A release keeps every build: `index.json` accumulates entries, archive names carry the UTC build stamp (`win64-master-20261202T180000Z`), and each build publishes its own `CHANGELOG-<build-id>.md`. Updates download to `.part` files, verify SHA256, then replace the active engine folder.

Engine update offers mirror the launcher autoupdate: the dashboard banner offers the newest build strictly newer than the VM's recorded engine (`engine.id` + bundle manifest, never the catalog selection), but only from channels the user subscribes to. The subscription lives in `ui_settings.toml` (`engine_update_channels`, comma-separated; absent defaults to Master only, empty turns offers off) and is edited in Settings → Engine updates. Subscribed channels beyond the current catalog channel are fetched silently and merged for evaluation only, without disturbing the Engine page's current-channel list. Downloading reuses the verified engine install; applying (reprovisioning `engine.id`) waits until the VM is stopped and not suspended.

## Portable layout

```text
ReimsStudio/
├── reims-studio.exe | reims-studio
├── reims-clip-tool (Linux only, clipboard helper sidecar)
├── settings.toml, ui_settings.toml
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
└── vms/<name>/
    ├── vm.toml, smbios.toml
    ├── disk.qcow2, OpenCore.qcow2, OVMF_VARS.fd
    └── OVMF_CODE.fd (optional local copy)
```

There is no `portable.flag`: portability comes from every path being relative to the launcher, plus UTF-8 names and the `longPathAware` manifest. The portable root resolves as `REIMS_PORTABLE_DIR` when set, else the binary's own directory when a `settings.toml`, `engines/` or `vms/` beside it marks a portable root (so a Linux menu launch starting in `$HOME` still finds the bundle beside the binary), else the current directory; `REIMS_PORTABLE_DIR` (or `Path=` in the .desktop entry) still overrides it explicitly. `ui_booting.flag` is written before the first frame and removed after three seconds, so a leftover file marks an unclean exit. `setup_done.flag` records a finished wizard and hides the setup rail on the next start. `settings.toml` holds launcher-wide settings, `ui_settings.toml` the theme.

Host probe results are described by the `host_profiles/<fingerprint>.toml` contract. The file is not written by the launcher yet; profiles are marked as a planned cache.

## Runtime model

The VM uses `q35`, `max-ram-below-4g=1G`, UTC RTC with host clock, `threads=1`, non-empty OVMF code and variable-store files, `ide.0` for OpenCore, `ide.1` for the installer and NVMe at `addr=0xa` for the system disk.

Safe Mode (`vmware-svga`, 1080p maximum) isolates boot-chain faults. `lavapipe` isolates GPU-driver faults. The guest frame buffer is released with the engine process; the launcher does not capture or grab keyboard input. Key chords the launcher itself sends go through one parser (`qmp.rs`): spellings from both platforms (`cmd`/`meta`/`super`/`win`, `option`, `control`, any case, padded with spaces) normalize to the QEMU qcodes this build accepts (`meta_l`/`meta_r` — QEMU has no bare `meta`). For the CLI `key` command, an exact per-VM binding (`[[keymap.bindings]]` in `vm.toml`, matched by canonical spelling) runs first and its guest chord is taken literally; unmatched chords use the per-VM modifier mapping (`keymap` in `vm.toml`: what Ctrl, Alt/Option, Windows/Super and Shift each become in the guest — every row offers every target — with Raw and macOS-shortcuts presets; the CLI `--keymap raw|mac` flag overrides the modifier rows for one invocation, bindings preserved). The guest-setup typer bypasses bindings and uses the modifier mapping alone. Interactive typing in the QEMU display window is untouched by all of this — it is the engine's display layer, and the launcher does not grab keyboard input. Display preferences live in `vm.toml` too: `lock_aspect_ratio` registers the resolution as a shape (`--resolution 16:9`, rendered `resolution=16:9` on the device) the engine window keeps natively, resizing in whole steps of the shape and opening at most 1080px high (a locked 3840x2160 or 2560x1440 opens at 1920x1080); a shape whose step exceeds 256px either way (1366x768's 683:384, 3440x1440's 43:18) registers as a plain size instead — against a pre-shape engine (one whose `reims-ctl` has no shape grammar) the launcher keeps passing the legacy `REIMS_VGPU_WINDOW_LOCK_ASPECT=1` env at start, and where no shape was emitted it snaps the guest window back once a resize has settled (never mid-drag, and not when `auto_resolution` is on, where the stored size may not be the guest's actual one), with the Settings/Configure note naming the nearest shape that fits; `auto_resolution` resolves the guest size from the target display at every start (stored resolution as fallback, Safe Mode capped at 1080p); `borderless` removes the guest window frame while the VM runs and restores it on stop. All guest-window work goes through `reims_platform::guest_window`. Wayland-native sessions: the launcher works; guest-window discovery/borderless (and the aspect-lock fallback snap) need X11 or XWayland, while a shaped window keeps its shape natively.

VM processes are owned by `reims-ctl` from the engine bundle. The launcher starts, stops and inspects a VM through that CLI and does not keep a QMP client or a process supervisor of its own.

The guest bridge is an authenticated HTTP portal on loopback, reachable from the guest through the SLIRP gateway `10.0.2.2`. It runs inside the launcher process and serves file transfer and bidirectional clipboard sync: the host clipboard is polled and pushed to the bridge, and bridge updates are written back to the host clipboard. The dashboard badge reports a loopback health probe, not merely VM state. The same portal serves the shared folder over WebDAV (DAV class 1 at `/dav`: PROPFIND/GET/PUT/MKCOL/DELETE plus LOCK/UNLOCK as an exclusive depth-infinity subset, no COPY/MOVE, with the bridge token as Bearer or Basic credential; locks are real — a locked path rejects writes that do not present the lock token) which the guest agent mounts at `~/ReimsShare` — through an fd-3 credential descriptor (`mount_webdav -S -a 3`: the token travels as the descriptor password, never in the URL, and no tty is needed) behind a canonical symlink that flips to a locally synced directory when a watchdog probe finds the mount unresponsive, so one stable path always resolves; additional named folders from `shared_folders` in `vm.toml` are served under `/davf/<id>/` (read-only folders reject writes) and mounted beside it at `~/ReimsShare-<id>` from a manifest the launcher writes into the share, with the same symlink treatment. Files dropped onto the launcher window are copied into `share/incoming` and appear there; the copy is bounded (256 entries, 2 GiB per file, 4 GiB total), skips symlinks instead of following them, and renames into place so the guest never sees a partial file. With files/images enabled in the clipboard policy (`[clipboard]` in vm.toml, derived from the legacy `clipboard_files` flag when absent), clipboard files and PNG images sync in the allowed directions through typed `/clipboard.json` payloads with size caps and applied-receipts; the touch points are `reims_platform::clipboard` on the host (Windows OS clipboard, images published as both `CF_DIB` and a registered PNG format; on Linux the bundled `reims-clip-tool` helper beside the launcher (it owns the X11 side natively and delegates to `wl-copy`/`wl-paste` on Wayland; the platform goes through the helper alone, so system tools are used only inside that delegation), and only when the helper is absent or fails are guest files staged to `clipboard-guest/<id>/`) and the agent's pasteboard watch in the guest, which reads and writes the pasteboard through AppKit (`NSPasteboard`/`NSURL`/`NSData`/`NSImage`) — the classic AppleScript clipboard idioms (`«class PNGf»`, `set clipboard to POSIX file`) do not compile or are rejected on current macOS. Echo guards (host sequence numbers, posted-payload fingerprints, applied ids) keep a payload from bouncing. Unicode text the QMP key path cannot express queues through `/input/type` and is inserted by the guest agent (`/input/drain`) via a staged-paste handshake: the agent snapshots the pasteboard, stages the text with stealth markers (transient/autogenerated/concealed types), asks the launcher over `/input/paste` to press Cmd+V through QMP, holds briefly, then restores the snapshot if nobody copied meanwhile — no Accessibility grant needed (the legacy System Events keystroke remains only as a fallback). The agent also reports its frontmost app and, when a small compiled helper is present, the full on-screen window list to `/active-window`; the bridge stores the latest report and serves it at `GET /active-window`, and the launcher polls it (every 8 ticks while the VM runs) so the dashboard shows the guest's frontmost app and window count in its Network section — a frontmost-app change also lands in the launcher log. WebDAV uploads stream to a temporary file and are renamed into place, capped at 2 GiB. Where the kernel WebDAV mount cannot work headlessly (current macOS `webdavfs` rejects the token-carrying URL and its fallback needs an interactive `/dev/tty` password), the agent falls back to HTTP manifest sync: it pulls `/dav-manifest/<id>`, downloads and uploads changed files over `/dav/` against an mtime+size state file, counts conflicts in its network report instead of overwriting silently, and runs the pass in the background under a `flock` on `sync.lock` in the agent state directory (the mount tick uses `mount.lock` the same way): the lock dies with its holder process, so a crashed agent never strands it. The guest agent also reports its interface addresses and default gateway to the bridge (`/network`) on every mount-tick cycle; the dashboard shows the last report. Separately, the VM config may forward host ports into the guest (`forwards` in `vm.toml`, three wizard presets by default off): registration passes them to `reims-ctl create --forward`, which renders them as `hostfwd`s on the same user netdev — a guest service becomes reachable from the host's network (or, on loopback, from this host alone) with no second network card and no host-side tap, bridge or driver. A registration whose saved forwards differ from the config's is stale and is recreated, as is one whose MAC would change: re-registration preserves the MAC the previous registration gave the VM. The dashboard's Network section edits the forwards of the existing VM (saving the config, applying at the next start); forwards bound to every interface are the only ones that can make a firewall prompt for QEMU, loopback forwards never do. A VM may opt in (`auto_guest_setup`) to having the one-time guest bootstrap typed into the guest over QMP once per boot, after a grace, until the agent answers — typing drives the guest's keyboard, so it is never done unasked.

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

## Diagnostics and safety

- **Doctor** is the first setup step and also runs in the background on every launch once setup is done. It runs `reims_platform::preflight` plus real host probes from the `host_facts` module (one PowerShell/WMI call on Windows in `host_facts/windows.rs`, `/proc` and `/dev` probes on Linux in `host_facts/linux.rs`, Vulkan capability in `host_facts/vulkan.rs`) and offers inline fixes from `host_setup.rs`. Findings are re-run on demand; a stale result is not reused. The run never blocks navigation: Settings shows the last run, its verdict and a **Run host checks** button.
- **Toasts** are animated, locally themed notifications owned by `ui/toast.rs`. They are non-blocking; the log buffer remains the durable record.
- **Recovery checklist** is shown once, on the Configure step, right after the VM is created: erase the largest `QEMU HARDDISK Media` as APFS before reinstalling macOS. The wizard stays on Configure until the user presses **Continue to macOS installer**, so the steps are visible before the installer download starts.
- **Headless checks** validate a portable folder without a display: `--check` verifies engine selection, manifest, OVMF pair and the rendered QEMU command; `--e2e` additionally re-hashes the engine archive. They are used by the e2e tests and release automation.
- **Diagnostics export** writes a redacted zip (`reports/` in the portable folder, or `--cli diagnostics export [path]`) with the summary, Doctor findings, known log-signature findings, the VM config when readable, and tailed logs. Redaction (paths, tokens, MAC/UUID/serial-like values) lives in `diagnostics.rs` and applies to the About copyable text as well.
- **Architecture boundaries** are enforced by ratchet tests in `crates/app/tests/architecture.rs`: Win32 bindings stay in `reims-platform` (three named app glue files excepted), process spawning stays in known modules, console printing stays on the CLI surface, crate dependencies point downwards, and source files stay reviewable in size. Crossing a boundary means adding the file to the allowlist deliberately. The ratchets scan Rust sources only — including the guest agent crate (`crates/guest-agent`), whose macOS spawns (mount probe/`mount_webdav`, bounded probes, helper supervision) are allowlisted there. The guest agent is a compiled Rust binary (the `reims-clip-tool` precedent: a typed core that builds on every host platform with the platform backend behind `cfg`): the release pipeline builds it plus the `wingeom`/`overlayd` Swift helpers for x86_64-apple-darwin first and embeds all three into the launcher executable via `include_bytes!` (staged from `crates/app/assets-prebuilt/` by `build.rs`; a dev build without the staged artifacts embeds empty placeholders and `prepare_guest_agent` refuses with a clear "not bundled" error). `prepare_guest_agent` writes the embedded binaries, the LaunchAgent plist and the generated install script into `share/`; the guest install fetches them over `/files/`, smoke-checks `guest-agent --version` before reloading the LaunchAgent, and removes the stale shell-era script and lock files. The former POSIX sh agent is deleted: rollback after an update is reinstalling the previous launcher release (the on-disk state formats under `~/.local/share/reims/` are unchanged, so state survives the switch either way).

The debug panel works over TCP QMP and unbuffered `stderr` and provides shutdown, reset, kill, screendump, USB hotplug, Safe Mode, GPU isolation and verbose boot. The log reader shows 72 deduplicated lines in a text block with pause and copy buttons; logs live in memory only and nothing is written to disk. The QMP client shared by the screen preview and suspend/resume — connection (Unix socket first, TCP fallback), greeting and reply framing — lives in `qmp.rs`; `screen.rs` and `suspend.rs` only send their own commands over it.

After setup the shell has four labelled pages — **Virtual machine**, **Engine**, **Settings** and **About** — with Exit at the bottom of the rail. Rerunning the wizard is a Settings action, not a navigation entry. Icon-only controls use shadcn-iced tooltips (`bg-foreground`/`text-background`) so captions follow the active theme; theme switching uses sun/moon icon buttons.

The dashboard puts the live VM preview and resource meters on the left, and the machine, guest tools, inspector and collapsed launcher log on the right. Guest tools expose the shared folder, the guest bridge URL and a one-line bootstrap command for clipboard sync; the log opens only when asked for.

The dashboard samples host RAM, CPU load and the portable folder's volume every two seconds in `platform::metrics` and draws them as multi-state bars (guest reservation, rest of system, free). Its VM preview is a read-only QMP `screendump` polled every three seconds while QEMU runs; the last frame stays visible when the VM stops. GPU VRAM and shader counts are planned, not delivered.

Snapshots call `qemu-img snapshot -c`/`-a`/`-d` on `disk.qcow2` and are listed with `qemu-img info --force-share --output=json`; they are internal disk snapshots, not copies of OpenCore, OVMF variables or the configuration. Suspend saves the whole running guest over QMP file migration (`mapped-ram`, multifd) into `suspend.vmstate` plus a sealed `suspend.json` fingerprint of hardware shape, configuration hash and attached media; resume validates that fingerprint, starts QEMU with `-incoming defer`, restores the original extra arguments, migrates back in and continues. Before dispatching the migration the launcher journals a pending marker; if the QMP connection drops, the outcome is reconciled from `query-migrate` (completed → seal and quit, failed → resume the guest, unknown → leave the VM paused and keep the marker for the next attempt), and a lost `cont` reply on resume is verified against the guest's actual state instead of failing a working resume. It is offered only when the engine manifest advertises the `vm-suspend` capability. Master and development builds (the device-snapshot forks with QEMU VMState/WHPX suspend support and gated capture-replay) advertise `vm-suspend` together with `host-drop` on both Windows and Linux; patched builds keep the steelbrain pins, whose graphics device blocks migration, so they advertise only `host-drop`. Advertising the capability declares that support — whether capture-replay copies exactly is decided by the engine's own empirical probe at VM start (the Doctor `vm-suspend` finding reports only the probe's preconditions: capability, probed GPU, and no `METAL2VULKAN_CAPTURE_REPLAY` override) — and the dashboard disables suspend instead of failing it when the capability is absent. While a suspend snapshot exists, fresh starts, snapshot changes, compaction and installer eject are blocked until it is resumed or discarded. The dashboard lists them newest first in a table with chain position, formatted creation time, age, saved VM-state size and disk usage context, offers named snapshots, and confirms restore and delete in a dialog while the VM is stopped. qcow2 internal snapshots share clusters with the live disk in creation order; there is no per-snapshot parent pointer in the format or in `qemu-img info`. Disk compaction rewrites `disk.qcow2` with `qemu-img convert`, preserving its creation options, verifying the result with `qemu-img check`, and swapping it in with a backup rename; it refuses linked overlays, images with snapshots, and volumes without room for a second copy plus a 2 GiB margin.

Crash signatures: `SignatureCatalog` in `reims_core::contracts` describes a signature catalog, but the launcher does not ship a release catalog and has no decoder for it. `signatures.json` in `crates/core/tests/fixtures` is a three-entry test fixture and is not published with engine releases. The diagnostics export instead carries a small built-in log-signature analysis (GPU device-lost, Vulkan floor, WHPX unavailable, closed QMP, out-of-memory) in `diagnostics.rs`.

## UI layer

The GUI uses iced HEAD (`0.15.0-dev`, git pin `82c1e9e`) with `vello-cpu` as the only renderer — `wgpu` and `tiny-skia` are no longer built, no GPU adapter is required, and an explicitly set `ICED_BACKEND` is respected (`vello-cpu`/`vello_cpu`). Smooth scrolling is off for full-page scroll areas only (bounded areas stay smooth). It uses the `shadcn-iced` 0.15-dev fork port components. Builds depend on git pins until iced 0.15 ships.

Stateful `Component` is deprecated in iced, so the launcher does not build its own widgets. Instead:

- Every screen is a pure function `fn(&Studio, &Theme) -> Element<'_, Message, Theme>`; there is no per-screen state and no `update` inside the UI.
- All mutable state lives in `Studio` (defined with `Message` in `state.rs`; startup and boot sequence in `boot.rs`). `update` (`actions/update.rs`) only routes a `Message` to its domain handler (`actions/update/<domain>.rs`, one scenario per function), mapping it to a new state plus a `Task<Message>`, which keeps the reducer testable without a window. `Studio` keeps only shell-level fields at the top level (portable root, stage, catalog selection, pending action, status/toasts/logs, cached `vm_config`); each domain's fields live in a named sub-state struct in `state.rs` (`form`, `vm`, `snapshots`, `suspend`, `preview`, `installer`, `engine_install`, `bridge`, `gpu`, `doctor`, `metrics`, `theme`, `update`, `engine_update`, `tray`), so the macOS installer flow (`installer`) and engine-bundle installs (`engine_install`) stay visibly separate. The autoupdate candidate likewise has a single source of truth: it rides inside `UpdateState` — including `Failed`, which keeps it for Retry — instead of a mirrored field on `Studio`. The engine update offer (`engine_update`) similarly carries its candidate inside `EngineUpdateState` (`Available`/`ReadyToApply`), plus the channel subscription and the extra fetched catalogs used only for evaluation.
- Reuse comes from plain functions in `ui/widgets.rs` (for example `field`), `ui/theme.rs` (`card`, `badge`, `muted`, `primary`, icon actions) and `ui/telemetry.rs` (resource meters), not from custom widget types. `ui/toast.rs` is the one local widget wrapper, needed because the stock toast fades text forever under damage tracking.
- Colors and typography come from the shadcn tokens via `ui/theme.rs`, and spacing/size numbers from `ui/tokens.rs`, so light and dark modes share one layout. The shared element alias `Ui` lives in the leaf module `ui/element.rs`, so screens do not depend on the `ui` parent module to name the renderer type.

Reducer and flow tests that need the full launcher state live in the test-only `flow_tests.rs` module, with shared fixtures (booted `Studio`, suspend record, cancelling reader) in `test_support.rs`; on-disk contract fixtures (`EngineManifest`, `EngineRelease`, `Settings`, `VmConfig`) come from the `reims-testkit` dev-dependency instead of hand-built literals. Downloads (engine archives and launcher updates alike) stream through the shared `http::copy_body` loop, which owns the progress counter and cancellation.

The complete UI contract — stack, tokens, typography, layout rules, component
inventory and verification expectations — is [UI_STYLE.md](UI_STYLE.md). A UI
change that contradicts it must update the document in the same pull request.

## Host requirements

| Windows | Linux |
|---|---|
| Virtualization enabled | `/dev/kvm` and `/dev/udmabuf` accessible |
| `WHvGetCapability` = `Active` | `DISPLAY` or `WAYLAND_DISPLAY` available (Wayland-native sessions: the launcher works; guest-window discovery/borderless/aspect need X11 or XWayland) |
| UsbDk or WinUSB | `kvm.ignore_msrs=Y` (Doctor warns when the module parameter reads off or unreadable on a KVM-capable host) |
| Defender exclusions for the VM folder | AMD GPUs need `/dev/udmabuf` writable by the `kvm` group |
| — (the UI is software-rendered; no GPU needed for the launcher) | Software Vulkan only for GPU-isolation diagnostics: Linux forces `VK_LOADER_DRIVERS_SELECT=lavapipe` |
| — | `libxkbcommon-x11-0` (`libxkbcommon-x11.so.0`, the X11 keyboard extension winit dlopens; the Doctor blocker names the package when it is missing) |

Doctor probes the kernel release on Linux and blocks kernels older than 7.2: before that a udmabuf over large pages is malformed and an AMD GPU binds to the wrong guest pages. It also checks the devices above, so a newer kernel alone is neither required nor sufficient. Vulkan 1.3 with `VK_EXT_external_memory_host` is required. With one GPU nothing is overridden. With several GPUs the host loader variables select the target. A standalone selection layer is used only for identical VID:DID pairs or old loaders, and it is ignored under UAC elevation.

## Product guarantees

- Users never compile. Engine bundles are verified before use.
- The UI is always software-rendered (`vello-cpu`): it consumes no GPU
  time and measured ~16 MB private bytes idle (Windows, release build),
  against 243–250 MB for the previous `wgpu` path.
- A portable folder survives moves between hosts and filesystems except `FAT32`.
- A snapshot rolls the disk back only; OVMF variables and VM configuration are not part of it.