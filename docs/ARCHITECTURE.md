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

Engines are immutable bundles published on GitHub Releases. Each bundle has a `manifest.json` with checksums, source revisions, ROM filename, an optional video-disable property, VA-API driver, supported macOS range and an ABI version. The launcher reads this manifest instead of hardcoding names.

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

There is no `portable.flag`: portability comes from every path being relative to the launcher, plus UTF-8 names and the `longPathAware` manifest. `ui_booting.flag` is written before the first frame and removed after three seconds, so a leftover file marks an unclean exit. `setup_done.flag` records a finished wizard and hides the setup rail on the next start. `settings.toml` holds launcher-wide settings, `ui_settings.toml` the theme.

Host probe results are described by the `host_profiles/<fingerprint>.toml` contract. The file is not written by the launcher yet; profiles are marked as a planned cache.

## Runtime model

The VM uses `q35`, `max-ram-below-4g=1G`, UTC RTC with host clock, `threads=1`, non-empty OVMF code and variable-store files, `ide.0` for OpenCore, `ide.1` for the installer and NVMe at `addr=0xa` for the system disk.

Safe Mode (`vmware-svga`, 1080p maximum) isolates boot-chain faults. `lavapipe` isolates GPU-driver faults. The guest frame buffer is released with the engine process; the launcher does not capture or grab keyboard input. Key chords the launcher itself sends go through one parser (`qmp.rs`): spellings from both platforms (`cmd`/`meta`/`super`/`win`, `option`, `control`, any case, padded with spaces) normalize to the QEMU qcodes this build accepts (`meta_l`/`meta_r` — QEMU has no bare `meta`). For the CLI `key` command, an exact per-VM binding (`[[keymap.bindings]]` in `vm.toml`, matched by canonical spelling) runs first and its guest chord is taken literally; unmatched chords use the per-VM modifier mapping (`keymap` in `vm.toml`: what Ctrl, Alt/Option, Windows/Super and Shift each become in the guest — every row offers every target — with Raw and macOS-shortcuts presets; the CLI `--keymap raw|mac` flag overrides the modifier rows for one invocation, bindings preserved). The guest-setup typer bypasses bindings and uses the modifier mapping alone. Interactive typing in the QEMU display window is untouched by all of this — it is the engine's display layer, and the launcher does not grab keyboard input.

VM processes are owned by `reims-ctl` from the engine bundle. The launcher starts, stops and inspects a VM through that CLI and does not keep a QMP client or a process supervisor of its own.

The guest bridge is an authenticated HTTP portal on loopback, reachable from the guest through the SLIRP gateway `10.0.2.2`. It runs inside the launcher process and serves file transfer and bidirectional clipboard sync: the host clipboard is polled and pushed to the bridge, and bridge updates are written back to the host clipboard. The dashboard badge reports a loopback health probe, not merely VM state. The same portal serves the shared folder over WebDAV (`/dav`, PROPFIND/GET/PUT/MKCOL/DELETE with the bridge token as Bearer or Basic credential) which the guest agent mounts at `~/ReimsShare`; files dropped onto the launcher window are copied into `share/incoming` and appear there. WebDAV uploads stream to a temporary file and are renamed into place, capped at 2 GiB. The guest agent also reports its interface addresses and default gateway to the bridge (`/network`) about once a minute; the dashboard shows the last report. Separately, the VM config may forward host ports into the guest (`forwards` in `vm.toml`, three wizard presets by default off): registration passes them to `reims-ctl create --forward`, which renders them as `hostfwd`s on the same user netdev — a guest service becomes reachable from the host's network (or, on loopback, from this host alone) with no second network card and no host-side tap, bridge or driver. A registration whose saved forwards differ from the config's is stale and is recreated, as is one whose MAC would change: re-registration preserves the MAC the previous registration gave the VM. The dashboard's Network section edits the forwards of the existing VM (saving the config, applying at the next start); forwards bound to every interface are the only ones that can make a firewall prompt for QEMU, loopback forwards never do. A VM may opt in (`auto_guest_setup`) to having the one-time guest bootstrap typed into the guest over QMP once per boot, after a grace, until the agent answers — typing drives the guest's keyboard, so it is never done unasked.

### GPU selection

`gpu_select` in `settings.toml` accepts `VID:DID` (for example `10de:2204`). When set, the launcher enables `VkLayer_reims_gpu_select` for QEMU, points `VK_ADD_LAYER_PATH` at the engine's `bin/` and passes `REIMS_GPU_SELECT`. Empty means the host default. The layer is skipped in Safe Mode.

## Diagnostics and safety

- **Doctor** is the first setup step and also runs in the background on every launch once setup is done. It runs `reims_platform::preflight` plus real host probes from the `host_facts` module (one PowerShell/WMI call on Windows in `host_facts/windows.rs`, `/proc` and `/dev` probes on Linux in `host_facts/linux.rs`, Vulkan capability in `host_facts/vulkan.rs`) and offers inline fixes from `host_setup.rs`. Findings are re-run on demand; a stale result is not reused. The run never blocks navigation: Settings shows the last run, its verdict and a **Run host checks** button.
- **Toasts** are animated, locally themed notifications owned by `ui/toast.rs`. They are non-blocking; the log buffer remains the durable record.
- **Recovery checklist** is shown once, on the Configure step, right after the VM is created: erase the largest `QEMU HARDDISK Media` as APFS before reinstalling macOS. The wizard stays on Configure until the user presses **Continue to macOS installer**, so the steps are visible before the installer download starts.
- **Headless checks** validate a portable folder without a display: `--check` verifies engine selection, manifest, OVMF pair and the rendered QEMU command; `--e2e` additionally re-hashes the engine archive. They are used by the e2e tests and release automation.

The debug panel works over TCP QMP and unbuffered `stderr` and provides shutdown, reset, kill, screendump, USB hotplug, Safe Mode, GPU isolation and verbose boot. The log reader shows 72 deduplicated lines in a text block with pause and copy buttons; logs live in memory only and nothing is written to disk. The QMP client shared by the screen preview and suspend/resume — connection (Unix socket first, TCP fallback), greeting and reply framing — lives in `qmp.rs`; `screen.rs` and `suspend.rs` only send their own commands over it.

After setup the shell has four labelled pages — **Virtual machine**, **Engine**, **Settings** and **About** — with Exit at the bottom of the rail. Rerunning the wizard is a Settings action, not a navigation entry. Icon-only controls use shadcn-iced tooltips (`bg-foreground`/`text-background`) so captions follow the active theme; theme switching uses sun/moon icon buttons.

The dashboard puts the live VM preview and resource meters on the left, and the machine, guest tools, inspector and collapsed launcher log on the right. Guest tools expose the shared folder, the guest bridge URL and a one-line bootstrap command for clipboard sync; the log opens only when asked for.

The dashboard samples host RAM, CPU load and the portable folder's volume every two seconds in `platform::metrics` and draws them as multi-state bars (guest reservation, rest of system, free). Its VM preview is a read-only QMP `screendump` polled every three seconds while QEMU runs; the last frame stays visible when the VM stops. GPU VRAM and shader counts are planned, not delivered.

Snapshots call `qemu-img snapshot -c`/`-a`/`-d` on `disk.qcow2` and are listed with `qemu-img info --force-share --output=json`; they are internal disk snapshots, not copies of OpenCore, OVMF variables or the configuration. Suspend saves the whole running guest over QMP file migration (`mapped-ram`, multifd) into `suspend.vmstate` plus a sealed `suspend.json` fingerprint of hardware shape, configuration hash and attached media; resume validates that fingerprint, starts QEMU with `-incoming defer`, restores the original extra arguments, migrates back in and continues. It is offered only when the engine manifest advertises the `vm-suspend` capability: current engine builds block migration in the graphics device, and the dashboard disables suspend instead of failing it. While a suspend snapshot exists, fresh starts, snapshot changes, compaction and installer eject are blocked until it is resumed or discarded. The dashboard lists them newest first in a table with chain position, formatted creation time, age, saved VM-state size and disk usage context, offers named snapshots, and confirms restore and delete in a dialog while the VM is stopped. qcow2 internal snapshots share clusters with the live disk in creation order; there is no per-snapshot parent pointer in the format or in `qemu-img info`. Disk compaction rewrites `disk.qcow2` with `qemu-img convert`, preserving its creation options, verifying the result with `qemu-img check`, and swapping it in with a backup rename; it refuses linked overlays, images with snapshots, and volumes without room for a second copy plus a 2 GiB margin.

Crash signatures: `SignatureCatalog` in `reims_core::contracts` describes a signature catalog, but the launcher does not ship a release catalog and has no decoder or report export yet. `signatures.json` in `crates/core/tests/fixtures` is a three-entry test fixture and is not published with engine releases.

## UI layer

The GUI uses iced 0.14 with the `wgpu` renderer (selected at boot via `ICED_BACKEND`; the `tiny-skia` software backend stays compiled in as the automatic fallback) and `shadcn-iced` 0.3.1 components.

Stateful `Component` is deprecated in iced 0.14, so the launcher does not build its own widgets. Instead:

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
| `WHvGetCapability` = `Active` | `DISPLAY` or `WAYLAND_DISPLAY` available |
| UsbDk or WinUSB | `kvm.ignore_msrs=Y` |
| Defender exclusions for the VM folder | AMD GPUs need `/dev/udmabuf` writable by the `kvm` group |
| 24-bit depth for `wgpu` | `llvmpipe` excluded except for diagnostics |

Kernel versions are not probed: Doctor checks the devices above, so a newer kernel alone is neither required nor sufficient. Vulkan 1.3 with `VK_EXT_external_memory_host` is required. With one GPU nothing is overridden. With several GPUs the host loader variables select the target. A standalone selection layer is used only for identical VID:DID pairs or old loaders, and it is ignored under UAC elevation.

## Product guarantees

- Users never compile. Engine bundles are verified before use.
- The UI renders with `wgpu` when a GPU adapter is available (software
  `tiny-skia` fallback otherwise) and consumes no GPU time while idle.
- A portable folder survives moves between hosts and filesystems except `FAT32`.
- A snapshot rolls the disk back only; OVMF variables and VM configuration are not part of it.