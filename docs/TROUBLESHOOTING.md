# Troubleshooting (User Guide)

## Doctor shows a blocker

The first setup step is **Doctor**. It reports every host finding with a level (`ok`, `warning`, `blocker`) and, where one exists, an inline fix. Press **Re-run checks** after changing the host; results are never cached between runs.

| Finding | Fix |
|---|---|
| Virtualization off or `Pending Reboot` | Enable VT-x/AMD-V (or Windows Hypervisor Platform), reboot, re-run Doctor |
| Virtualization "could not be confirmed" | The firmware flag could not be read; check VT-x/AMD-V in BIOS, then re-run Doctor. If hypervisor features already work, this warning is safe to acknowledge |
| Less than 4 GiB available memory | Advisory only: close other apps before starting the VM; the guest can still run with less RAM |
| Catalog refresh `http status: 404` | Only `engines-master` is published; set `channel = "master"` in `settings.toml`. The launcher also retries master when an unpublished channel returns 404 |
| `/dev/kvm` or `/dev/udmabuf` not accessible | Add your user to the `kvm` group, reload the session |
| No `vulkaninfo` | Optional: install the Vulkan SDK so Doctor can list GPUs |
| `libxkbcommon-x11.so.0` missing (Linux) | Install it — Debian/Ubuntu: `sudo apt install libxkbcommon-x11-0`. The AppImage bundles the library and the Nix flake's FHS package supplies it, so this finding concerns the portable tarball or an unwrapped local build. The base `libxkbcommon.so.0` does not satisfy winit's loader; Doctor names the package as a blocker instead of the GUI panicking. The probe also accepts the library from a dir on `LD_LIBRARY_PATH` |
| In-app update says the build is managed by nix | The Nix package sets `REIMS_PACKAGE_MANAGER=nix` and refuses to overwrite `/nix/store`. Update the flake input (`nix flake update reims-studio`) and rebuild the system profile |
| NixOS or source build with "guest binaries not bundled" | Restore the committed helpers under `crates/app/assets-prebuilt/` (`guest-agent`, `wingeom`, `overlayd`) or override `reims-studio` with `guestAssets = ./guest-assets`; official AppImage/tarball bundles and default Nix builds already embed them. `prepare_guest_agent` refuses to serve an empty payload |
| No capture driver (Windows, warning) | Bridge mode only: apply the Doctor TAP-Windows fix (silent install, no reboot) or install Npcap ≥ 1.83, then re-run Doctor. NAT and off modes are unaffected — see [Bridge networking](#bridge-mode-windows-capture-driver-missing-or-npcap-too-old) |
| Linux TAP bridge prerequisites missing (warning) | Apply the **bridge-prepare** fix (creates `reimsbr0`) and/or install `iproute2` / load `tun`. NAT and off still work — see [Linux bridge prerequisites](#linux-bridge-prerequisites) |
| Engine QEMU lacks the `stream` netdev (warning) | The installed engine cannot render bridge/off networking; update the engine. NAT still works |
| Raw disks not accessible (Linux) | Apply the **raw-disks** fix (adds your account to the `disk` group + udev rule), then log in again — see [Raw disk list is empty](#raw-disk-list-is-empty-on-linux) |
| Guest DNS proxy pending/stale (warning) | Run `apply-dns.sh` in the guest from `~/ReimsShare` (see [Guest DNS](#guest-dns-applying-and-disabling)) |
| `reims-clip-tool` not found (Linux, warning) | Reinstall the bundle so the clipboard helper sits beside the launcher (or set a usable `REIMS_CLIP_TOOL`) |
| NixOS Doctor still reports missing Vulkan loader, udev rules or `kvm.ignore_msrs` | Check the matching `programs.reims-studio.hostTuning` sub-option (`vulkan`, `udevRules`, `kvmIgnoreMsrs`, `maxMapCount`, …) is enabled, run `nixos-rebuild boot` and reboot so the `kvm` module parameter applies; the Nix package also installs `reims-clip-tool` beside the launcher and supplies `vulkan-loader`, and the Vulkan probe accepts a loader on `LD_LIBRARY_PATH`. Add your user to `kvm` (and `disk` for raw disks) via `extraGroups` for session-independent device access |
| NixOS: Apply fix button fails with an elevation error | The FHS wrapper runs inside an unprivileged bubblewrap user namespace, where setuid helpers (`pkexec`, `sudo`) cannot change the host. Enable the matching `programs.reims-studio.hostTuning` option, add your user to `kvm`/`disk` via `extraGroups`, or run the manual command Doctor prints; automatic bridge-mode TAP creation also needs its host command run outside the wrapper (NAT and off networking work without elevation) |
| WinUSB/UsbDk could not be verified (Windows, warning) | A VM configures USB passthrough; if a device does not attach, install/update UsbDk (or the WinUSB driver) and retry |
| Native Wayland session (warning) | Monitor enumeration is a sysfs approximation: window placement and target-display picks may be inexact. XWayland (`DISPLAY` set) enumerates exactly |
| No tray icon (Linux, e.g. stock GNOME) | The desktop has no StatusNotifierWatcher/AppIndicator host, so no tray icon is spawned and closing the window minimizes to the taskbar instead of hiding to the tray. Install or enable a tray host (e.g. the GNOME AppIndicator extension or a panel tray plugin), then restart the launcher |
| Fullscreen hotkey / IME bridge does nothing (Linux) | Both are Windows-only today — the settings toggles stay disabled on Linux and a saved `fullscreen_hotkey_enabled` from a Windows folder has no effect there. On a native Wayland session the guest window also cannot be fullscreened or made borderless (its tray/dashboard controls stay disabled); use X11/XWayland for those |
| Registration paths still point at the old folder (warning) | Restart the app (boot auto-repair rewrites them) or run `reims-studio --cli data migrate --repair-only` — see [Data folder moved](#data-folder-moved-or-migration-marker-left-behind) |
| Incomplete-migration marker in this folder (warning) | A `data migrate` copy into this folder never finished: resume the migration here, or remove the folder if it is not your live data |
| Host integration entry failed or was changed on the host | Inspect with `reims-studio --cli host integration status`; retry a failed apply from Doctor or run cleanup. A `stale` entry was modified on the host and cleanup never deletes it — see [Host integration and cleanup](#host-integration-and-cleanup) |

On Windows the firmware flag, the CPU's virtualization extensions and a running hypervisor are three separate readings. Some firmware reports the flag as off even when VT-x/SVM works, and a disabled Windows Hypervisor Platform does not mean virtualization is off in BIOS. Doctor only blocks when the host proves virtualization is unavailable; otherwise it warns and lets you acknowledge the finding.

Toasts in the corner summarize the last action; they are not a log. The full record is the debug panel's log block.

## Black screen or crash right after starting the VM

Use **layer isolation**, from the outside in.

1. Enable **Safe Mode** (`vmware-svga`, 1080p maximum).
   - If macOS still does not boot, the problem is not graphics. Check the Doctor findings, try removing `,enforce` or changing the CPU model, and boot verbose to see where startup stops. Also verify that OVMF code and variables form a matching pair and that `ScanPolicy` is `983811` during installation.
   - If Safe Mode boots but the normal mode fails, the problem is in the GPU/Vulkan/driver layer.
2. Check that the VM uses a fixed `q35` topology with `max-ram-below-4g=1G`, a paired OVMF firmware and the engine ROM from the active bundle. On Linux with AMD GPUs, `/dev/udmabuf` must be writable by the `kvm` group.
3. Run once in **GPU isolation mode** (`lavapipe`).
   - If it works there but fails on the physical card, the fault is in the GPU driver or shader translation.
   - If two GPUs are present and the wrong one is selected, set `gpu_select = "VID:DID"` in the settings screen (this enables `VkLayer_reims_gpu_select`), or clear it and check the Vulkan loader selection in a diagnostic log. The layer is ignored under UAC elevation.

Crash signatures are decoded in the launcher from the embedded catalog (`SignatureCatalog` in `reims-core`, consumed by the diagnostics analyzer), so a recognized failure is named in the findings. For anything the catalog does not cover, attach the relevant log lines.

## App windows and Stream mode

App windows and Mac mode (the Stream display profile) are the Windows-host preview described in [APP-MODE.md](APP-MODE.md). Common failures and refusals:

| Symptom | Cause | Fix |
|---|---|---|
| `stream start` fails with `stream-error-no-capability: the installed engine cannot run the Stream display profile ...` | The installed engine's `manifest.json` lacks `window-stream` (the `patched` channel and ARM beta bundles do not advertise it), or its `reims-ctl start` lacks `--headless`, `--extra-args` or `--env`. | Install a master or development x64 engine built with the `window-stream` capability (see [ENGINE.md](ENGINE.md)). The launcher never falls back silently to the Window profile. |
| `stream start` refuses with `VM <vm> is already running without an active Stream session ...` | The VM is running in the Window profile or was already running before this launcher session; a launcher restart does not adopt a running Stream VM. | Run `vm stop`, then `stream start`. A VM whose `default_view_mode` selects Stream also starts in Stream through `vm start` or `vm restart`. |
| `stream start` refuses with `another Stream session is active (VM <name>)` | One Stream session is allowed per launcher process. | Stop the active VM with `vm stop --vm <name>`, then start the other VM in Stream. |
| `stream start`, `stream view`, `stream pause` or `stream resume` says the running launcher instance is needed | These commands are answered by the running GUI process over the single-instance pipe; only `stream status` works without it. | Start Reims Studio for that portable folder first, then run the CLI command. |
| Phase stays `degraded:no_aqua_session` / status `waiting_for_login` and App windows is empty | No user is signed in to the guest's Aqua session; there is no auto-login yet, and the guest window helper reports windows only after login. | Run `stream view mac_mode`, sign in at the macOS login screen in the streamed window, and wait for the session to become `live`; App windows then lists the guest windows. |
| The VM starts but no surfaces appear, or `stream status` shows an error / `windows_stale` | An older engine bundle without `share/qemu/keymaps/en-us` (QEMU `-vnc` fails at startup), outdated guest tools (an old v1 window helper posts only `/active-window`, so `/windows` stays empty), unreadable runtime password/endpoint, or no window report yet. | Update the engine to a bundle that ships the QEMU keymaps; update the guest tools; inspect `stream status --json` (`phase`, `status`, `error`, `windows_stale`) and the launcher log (`stream: ...`); `vm stop` then `stream start` regenerates `runtime/stream.password` and `stream.endpoint`. Do not edit the runtime files by hand. |
| `stream status` fails with `failed:rfb_auth` / `stream-error-vnc-auth` or `failed:rfb_protocol` / `stream-error-vnc-protocol` | The VNC password or endpoint did not match the running QEMU (stale files from an older start, or a second VNC client). | Stop the VM and start it in Stream again; the launcher writes a fresh password and endpoint and removes a stale `vnc.sock`. |
| `stream pause` is refused, or `stream resume` does not return to `live` | Pause needs a `live` session and resume needs a `paused` session; waking finishes only after a full frame and a fresh guest window feed signal, so a stopped guest or feed keeps it in `waking` until it times out. | Check `stream status --json`; make sure the guest is responsive (input in a streamed window wakes a paused guest) and a user is signed in. If the session stays `failed`, stop the VM and `stream start` again. |
| `vm suspend` is refused with `cannot suspend VM <vm> while its Stream session is active; stop the VM first` (or the GUI notice `act-stream-suspend-refused`) | The Stream engine's QMP multiplexer owns the VM's QMP socket, and Stream sessions do not create suspend snapshots; hibernation is not supported. | Stop the VM first. A suspend snapshot sealed in the Window profile cannot be resumed while `default_view_mode` selects Stream (`suspend snapshot was captured in window profile; the VM is configured for stream`); switch the preference back to `window` or discard the snapshot. |
| QMP busy errors from CLI input, screenshot, drag-in or paste while Stream is active | Legacy QMP callers are routed through the active multiplexer (input > control > preview). `QmpBusy` means the 32-slot control queue is full, or no active multiplexer is registered and another direct QMP client owns the socket. | Retry after a moment; do not run a second QMP client or start a suspend while the Stream session is active. Preview `screendump` frames wait behind input and control traffic. |
| The streamed display stalls on busy screens or after pause/resume | Old builds rejected VNC framebuffer updates with too many dirty rectangles, and resume could wait for a newer window snapshot or miss the forced full refresh behind an in-flight request. | Update the launcher and engine. Current builds accept up to 16384 dirty rectangles per VNC update, send the forced full refresh immediately on resume, and accept a fresh window-feed heartbeat with a full frame. |
| Apps page shows "This engine has no app-window support" (gate card) | The active VM's engine bundle lacks the `window-stream` capability (the `patched` channel and ARM beta bundles do not advertise it), so the page offers **Open Engine** instead of the library. | Install a master or development x64 engine on the Engine page, then return to Apps. The page never offers Start in Stream with an incapable engine. |
| Apps page shows "App windows need the Stream display profile" (or `--launch-app` reports `stream-launch-needs-stream-profile`) | The VM is running in the classic Window profile without an attached Stream session. Switching profiles restarts the VM, so the launcher asks first and `--launch-app` never restarts it silently: it sets a warning notice, log line and tray attention badge. | Click **Switch to Stream…** / **Restart now…** in the confirmation dialog (or stop the VM and run `stream start`). To try later, save App windows as the preferred view and restart when convenient. |
| Apps page shows "Waiting for macOS login" (or Stream status is `waiting_for_login` / `degraded:no_aqua_session`) | The guest is at the macOS login screen and has no signed-in Aqua session; there is no auto-login yet, so the guest window helper and app jobs cannot report. `--launch-app` stops with a "Sign in to macOS" log line and tray badge instead of waiting forever. | Click **Switch to Mac mode**, sign in in the streamed window, then return to App windows; the session returns to `live` by itself. With `--launch-app`, sign in and run the command again. |
| Apps page shows "Guest agent is not reporting", or the app library stays on its loading skeleton | Guest tools are outdated or inactive, no Aqua session is signed in, or the `/windows` feed is stale (the `AgentNotReporting` gate also appears for a stale window feed). The app job service exists on every launcher bridge session, but the guest agent only executes jobs once it is running and polling. | Update guest tools, sign in to macOS, check `stream status --json` and the launcher log; **Refresh** retries `list_apps`. Do not edit `apps.json` by hand. |
| **Refresh** / **Install…** or `app sync` says the guest app service for this VM is not connected | The bridge session has no attached app-job service (for example an older build or a bridge not attached to the VM), or `app sync` was run without a live Stream session and the running GUI. | Update the launcher, start/kill and restart the VM so a fresh bridge session attaches the service, and run `app sync` only while the VM is live in Stream with the launcher open. |
| Apps install fails, or the install dialog/button is disabled | Causes by key: `apps-install-pkg-helper-off` — a `.pkg` selected while the package helper is off (enable the **Package helper** toggle in **Settings → App windows**; `.dmg` and `.app` need no helper); `apps-install-busy` — another install/uninstall/refresh job is active or the session is not live; `apps-error-unsupported-arch` — the app has no slice for the guest architecture (`x86_64`); `apps-error-invalid-bundle`, `apps-error-invalid-path`, `apps-error-hash-mismatch`, `apps-error-already-exists`, `apps-error-too-large`, `apps-error-needs-elevation`, `apps-error-busy`, `apps-error-timeout`, `apps-error-unsupported`, `apps-error-failed` — the matching guest refusal. Staging also refuses files over 32 GiB, `.app` trees over 100,000 entries or depth 64, escaping symlinks and insufficient free space (twice the size plus 1 GiB). | Fix the cause and retry: enable the helper for `.pkg` and make sure guest tools are current; wait for the active job; install an app with an `x86_64` slice (or an `x86_64`/`arm64` universal bundle); make sure the `.app` is a real bundle and the `.dmg`/`.pkg` is the same file chosen for staging; free space on the VM share volume. Staged copies under `<share>/.apps-inbox/` are cleaned on completion or failure, stale ones after 24 h, and all on VM stop; there is no cancel of an in-flight staging/job. |
| An app has no **Uninstall** button, or `app remove` refuses it | Only apps installed through Reims Studio (`managed: true` in `vms/<vm>/runtime/apps.json`) can be uninstalled here. Apps mirrored from the guest and read-only system apps (`/System/Applications`, `/System/Applications/Utilities`, `/System/Cryptexes/App/System/Applications`) cannot be removed; a direct guest `uninstall` of a system app returns `InvalidPath` with `detail.path`. **Open**, **Show** and host shortcuts still work for system apps. | Uninstall the app inside macOS if it was installed outside Reims Studio. Manage only apps under `/Applications` or `~/Applications` from the Apps page. |
| `--launch-app` does not open the app (tray badge, notice or log line) | Causes by notice key: `tray-notify-no-capability-title/body` — engine lacks `window-stream`; `stream-launch-hibernated` — the VM has a sealed suspend snapshot and Stream cannot resume a Window-profile snapshot; `stream-launch-timeout` — the 240 s flow budget expired while starting/waiting for `live`; `stream-launch-busy` — four launches were already queued; `stream-launch-vm-not-found` / `stream-launch-invalid-target` — wrong `--vm` folder or a target that is neither a bundle id nor an absolute `.app` path; `stream-launch-vm-start-failed` or `act-stream-failed` — the VM/Stream start failed; `stream-launch-app-not-found` / `stream-launch-app-failed` — the guest app job could not find or launch the app (a Windows-form host `.app` path such as `C:\...` is rejected by the guest; use a bundle id or a guest path such as `/Applications/Notes.app`). | Fix by key: update the engine; resume or discard the suspend snapshot and switch the preferred profile if needed before opening apps; make sure the guest is responsive and signed in, then re-run `--launch-app`; wait for the active launch or check `vm list` and `stream status`; inspect the launcher log (`launch-app: ...`). There are no native tray notification popups: outcomes needing attention show a red dot on the tray icon, an `Action needed` tooltip suffix, a status line notice and a log line — opening the launcher window clears the badge. |
| `--install-app` exits 2, or an install opened from a file association never appears | Exit code 2 means the path is missing, relative without an existing file, not a regular `.dmg`/`.pkg` file or `.app` directory, a symlink, over 4096 bytes, contains control characters, or conflicts with `--launch-app`/`--start-vm`. A valid request is sent over the pipe to a running instance or starts the launcher hidden in the tray with the install pending; failures appear as `stream-install-invalid`, `stream-install-failed`, `apps-install-busy`, `apps-install-pkg-helper-off` or an `apps-error-*` notice with a log line and tray badge. `.pkg` needs the package helper enabled and current guest tools. | Pass an existing `.dmg`/`.pkg` file or `.app` folder (absolute, or relative to the current directory), not a symlink; do not combine it with `--launch-app` or `--start-vm`. For a hidden start, open the launcher window to see the Apps page progress/error; enable the package helper for `.pkg`. Check the log (`install-app: ...`, `launch-app: ...`). |
| `app install`, `app open`, `app remove --yes` or `app sync` fails saying the running launcher instance is needed; `app remove` exits 2 | `app list` reads `vms/<vm>/runtime/apps.json` directly, but the other `app` commands are answered by the running launcher over the single-instance pipe. `app remove` without `--yes` is a dry-run refusal (exit 2 with `dry_run: true`). Without `--vm` these commands target the `default` VM (while `--install-app`/pipe `install_app` target the active VM). | Open Reims Studio for the same portable folder and VM, pass `--vm <name>` when needed, and add `--yes` only when you intend to uninstall a managed app. Use `app list` to inspect the registry without the GUI. |
| `--cli ... --vm <name>` or `--mcp --vm <name>` behaves like a GUI launch (or fails as a bad GUI flag) | Older builds treated `--vm` as a GUI-only word, so headless commands with `--vm` could be routed to the GUI parser. | Update the launcher. Current builds keep `--vm` and every headless command's own flags verbatim; `--vm` only selects the GUI parser when a GUI-only flag such as `--launch-app`/`--install-app`/`--tray` is also present. |
| Linux: `stream start` fails with "present backend failed to start" / an unsupported-backend error | The launcher's environment has neither a non-empty `WAYLAND_DISPLAY` nor a non-empty `DISPLAY` (or the selected compositor/X server connection failed during initialization). | Start the launcher from a graphical session; confirm `echo "$WAYLAND_DISPLAY"` or `echo "$DISPLAY"`. With `WAYLAND_DISPLAY` set the Wayland backend is selected (even when `DISPLAY` points at XWayland); otherwise `DISPLAY` selects the X11 backend. To force the X11 backend in a Wayland session, unset `WAYLAND_DISPLAY` for the launcher so only `DISPLAY` remains. Store the environment in how you launch the AppImage/Nix package if needed. |
| Linux Wayland: windows appear without a host frame, cannot be placed at a saved position, or dragging only works on parts of the window | Wayland has no global window coordinates (`FocusLive`): the compositor decides placement, stacking and decoration, and the client-side drag/resize zones are small (6 px edges/corners to resize; 28 px title strip to the right of the top-left 80 px traffic-light zone to move an app window; a sheet moves by its title strip). Mac mode and popups have no host move/resize zone. | Use the compositor's own window controls or shortcuts (for example Super+drag to move a window without a host zone). Fractional scaling is not applied in the MVP (renders at scale 1), and window icons come from the compositor's `.desktop`/`app_id` mapping rather than the launcher. Wayland live verification on real desktops is still pending. |
| Linux X11: slow updates, blocky cursor, or drag and drop not accepted | The X11 backend uses MIT-SHM 1.2+ (`CreateSegment`/`ShmPutImage`) and falls back to core `PutImage` when the server does not offer it (for example a remote/indirect X server), which is slower. Cursors are 1-bit core X11 cursors. Drag-in/out use XDND version 5; INCR transfers and `XdndProxy` are not supported. | Prefer a local X11/Xorg or XWayland server with SHM enabled; avoid huge drags that require INCR. X11 live verification on real desktops is still pending. |
| Windows: an App window has no Windows title bar, its green button does not enter macOS fullscreen, or it has trouble resizing from the host edge | App windows are borderless host windows whose only chrome is the guest's own title bar and traffic lights; host move and host edge/corner resize are supported, and the green button sends an Option-click to the guest zoom center (guest zoom/fill) instead of macOS fullscreen. Mac mode keeps a framed, fit-scaled window. | Drag the top title band right of the traffic lights; resize from the host edges/corners (if the guest application enforces a minimum/maximum size the window snaps to the final guest bounds after the drag); use the guest's zoom or fullscreen shortcut inside the guest; switch to Mac mode for a framed desktop window. A first click in the button cluster of an inactive inset-style window (Finder) activates and is swallowed until its colored buttons are detected; the next click zooms. |
| Windows: Windows logo key shortcuts open Start or do nothing in App windows, or Ctrl shortcuts act unexpectedly | The Windows/Super key and keys held with it are kept by the host in App windows so Windows hotkeys are not sent to the guest as Cmd shortcuts; host Ctrl maps to guest Cmd outside terminal applications, while terminals keep raw Ctrl. | Use Windows hotkeys normally; use Ctrl shortcuts for macOS copy/paste etc. in non-terminal apps, and the terminal's own Ctrl shortcuts in terminals. |
| Windows: a dragged App window snaps back, loses its place, or Mission Control and guest snaps show a different position | Caption drags run a non-modal mouse-capture move that also drives the guest window through a synthetic title-bar drag from the clicked uncovered caption point; the guest window stays fully inside its own display, the per-surface host offset absorbs extra travel toward another monitor, dragging back realigns guest and host, and a drag inside the guest stays 1:1. Every surface buffer is frozen during the drag and all surfaces repaint from a fresh full frame after the drop so stale frames never leak into them. New windows are clamped into the primary work area; a monitor with a different DPI can still show scale mismatches until per-monitor DPI handling lands. | Drag by the title band, not the traffic lights; close and reopen the window to reset the offset to the guest position. A second monitor at the same DPI keeps exact 1:1 pixels; on a mixed-DPI setup keep the window on the primary monitor. This is a current limitation, not a crash. |
| Windows: resizing from the top or bottom edge jumps the mouse/guest content or snaps back after release | Host edge resizing follows the cursor live on all four edges and corners, keeps the resize cursor pinned during the drag (guest cursor updates cannot replace it), and starts the guest drag at the location where the edge was clicked (not the edge midpoint); the guest geometry is applied immediately, and the host rectangle reconciles to it after release. The guest itself still constrains windows: a window at the menu bar or Dock boundary cannot grow past the visible desktop, character-grid applications such as Terminal can snap the final size to their own increment, and a minimum/maximum size snaps the host window back to the guest size after the drag. | Drag from the visible edge/corner; if a guest window is covered or clipped at the grabbed point the guest may not resize, so grab a visible part of the edge. |
| Windows: black or stale patches appear in an App window after covering, zooming or moving another window | Each host window only has the pixels the guest compositor draws into the full display frame; a part of a guest window that stays covered by another guest window is not in that frame. Covered windows now move with their covering window in the guest so uncovered areas repaint live, and confirmed pixels from previously visible parts are kept, but an area never visible in the guest frame cannot be recovered. | Cover and reveal the area once in the guest (move the covering window inside the guest) or resize the window so the guest repaints it; update the launcher so reveals and zoom transitions repaint from fresh frames. |
| After switching App windows, Ctrl+C or Ctrl+V goes to the wrong application, inserts raw control characters, or the pointer jumps when a window is focused | Older builds chose the smart modifier context from a stale guest frontmost app, activated the guest window with a synthetic title-bar click and did not update the context first. Current builds choose the smart modifier context from the focused window's application bundle (terminal bundles keep raw Ctrl) with the guest frontmost app as fallback and raise the guest window with a non-pointer `raise_window` job, so focusing does not move the guest pointer. | Update the launcher. If a guest application ignores the raise request, click its content once; custom smart-modifier settings and terminal lists are not exposed in Settings yet. |
| Windows: switching to another window of a multi-window app leaves it behind its sibling, or window order changes unexpectedly when guest apps activate | The host window is raised immediately and stays on top while guest stacking catches up; focusing a sibling window submits the guest raise job and, when the app has several windows and the target is not frontmost, cycles the app's windows with the standard `Cmd+`` shortcut until that window is frontmost. Own surface windows are restacked only inside their own z-order band below foreign windows. | Click the visible part of the target window (or switch to it from the taskbar); if the guest app overrides the window-cycling shortcut, click its title bar or use Mission Control in the guest. |
| Host clipboard copy is lost when another application briefly holds the clipboard, host text stops arriving after copying files or images, or 409 stale-post conflicts repeat | Older builds advanced the captured clipboard sequence on a busy read, kept stale text echo guards after a typed payload, or let a stuck guest files/image payload keep the bridge slot busy. Current builds retry a busy text read on the next tick, distinguish an absent format from a busy clipboard for files/images, clear text guards after typed payloads, cap guest files/image retries at three attempts with tick backoff and a staged-fallback notice, keep probe and capture slots separate and reset state when the active mirror changes. | Update the launcher and guest tools (the rebuilt guest agent is bundled). Wait a few ticks for retries to settle; a stuck payload ends with a staged fallback instead of blocking text. Clipboard sync follows the active mirror only, so a non-active VM's bridge clipboard contour is not synchronized. |
| Windows: Ctrl+V in another application fails intermittently or the clipboard feels locked after copying an image or files | Older builds converted DIB images and parsed file lists while holding the Windows clipboard lock. Current builds precheck formats before opening, copy only raw bytes under the lock, decode after closing, and retry opening briefly. | Update the launcher; retry the copy if another application is holding the clipboard at that moment. Large images are converted outside the lock, so the lock window is short but not zero. |

The guest window feed's HTTP answers (`409 seq_gap` / `need_snap`, `413`, `503`)
are described in [BRIDGE.md](BRIDGE.md#guest-window-feed-windows); the guest
agent handles them by falling back to the next periodic snapshot. Guest app-job
routes (`/apps/*`, `/apps/root/*`) and their `400`/`409`/`410`/`413`/`503`
answers are in [BRIDGE.md](BRIDGE.md#guest-app-jobs-apps-and-appsroot). Runtime
files and the CLI reference are in [APP-MODE.md](APP-MODE.md).

## macOS installed but behaves incorrectly

| Symptom | Check |
|---|---|
| Black screen or broken wallpaper after Tahoe | Apply `METAL_ERROR_MODE -int 5` again in Recovery |
| Intermittent network / DHCP on macOS 26/27 | The network device must keep `ctrl_vq=off` |
| No sound, or Safari / YouTube reports an error | Two sound devices must be present and audio must not be muted in the guest |
| Host CPU at 1000–1600% idle | CPU topology must use `threads=1` |
| Slow disk on Windows | Add the VM folder to Defender exclusions; avoid `FAT32`, compact `exFAT` images periodically |
| VM disk or portable folder uses too much space | Stop the VM, then **Compact disk** (tick **Compress clusters (zstd)** or run `--cli compact --compress`) to return freed clusters; after installation remove the installer image on Machines → Images → **Remove installer image…** or `--cli installer remove --yes`. macOS has no user-space command to force APFS TRIM, so the launcher offers only offline compaction/compression; compaction refuses linked overlays, snapshots and low host free space; `installer remove` refuses a running VM and a suspend whose media includes the installer. |
| Primary disk fills up during setup or after creating a VM | Choose a **Storage folder** on the Configure step (or `--storage-dir` on `vm create`/`vm import`) to put that VM's disk, installer image and installer downloads on another drive; move an existing stopped VM with **Machines → More actions → Move storage…**; use **Settings → Data folder location** to move the portable folder (engines, caches, settings and default-storage VMs) |
| Launcher UI freezes while reading logs | The UI is software-rendered (`vello-cpu`); use the single deduplicated text block |
| Files dropped into the host `share/` do not appear in the guest `~/ReimsShare` | The guest agent syncs over HTTP when the kernel WebDAV mount is unavailable headlessly; give it a few seconds, then check the `sync_downloaded`/`sync_uploaded` counters in the bridge network report. A file edited on both sides counts as a conflict and the host copy wins on download (the guest edit is overwritten; watch `sync_conflicts`) |
| Clipboard files/images do not sync (text is fine) | Typed clipboard needs files/images enabled in the clipboard policy (`[clipboard]` in vm.toml); host→guest files land in `~/ReimsClipboard-<id>/` in the guest (not `~/Downloads`, which TCC blocks for the launchd agent). The bridge network report's `typed_files_*`/`typed_image_*` counters show whether applies succeeded. In the guest, the Reims overlay panel (when present) shows the same counters plus the reject reason per clipboard event (`policy-files-off`, `too-large`, `bad-name`, …); guest file names keep their original spelling in the panel event. A busy clipboard is retried on the next tick, while an absent files/image format commits the new sequence |
| Guest overlay panel does not appear | The panel helper (`overlayd`) is an x86_64 binary embedded in the launcher, so arm64 guests run without it; it also stays hidden before login and on the lock screen while sync continues. Check `~/.local/share/reims/overlay.conf` (`show_on_start=1`) and that `~/.local/share/reims/overlayd` is executable — killing it (`pkill -x overlayd`) only hides it until the agent restarts it on its next check; `chmod -x` on the binary turns it off for good. Panel appearance, position (`position=`) and click-through are covered in ARCHITECTURE.md, "Guest overlay" |
| Guest agent stalls right after installing ("guest-agent" network prompts) | The compiled agent is a separate app identity to macOS TCC: on first run it asks for Local Network access ("find devices on local networks") and, when the share mount is first touched, for network-volume access. Before the release with stable signing, those prompts may reappear after every guest-agent update; from that release on they should appear only once, when you move to the stably-signed build (and again if the signing certificate is rotated, roughly every 10 years). Click **Allow** on both — until then the agent's bridge calls hang and sync counters freeze, while the overlay panel stays hidden |
| Guest clipboard sync is dead after an update | The guest agent is the compiled `guest-agent` binary (LaunchAgent `studio.reims.clip-agent`); its stderr lands in `/tmp/reims-clip-agent.err.log` in the guest and its state stays in `~/.local/share/reims/`. If the launcher reports the agent binary is "not bundled in this build", the launcher was built without the embedded guest binaries — use an official release build. Rollback after a bad update is reinstalling the previous launcher release |
| Queued unicode typing does nothing | Typing goes through a staged paste (the launcher presses Cmd+V over QMP), so no Accessibility grant is needed; if the staged paste is never confirmed the agent falls back to System Events keystrokes, which do need Accessibility — either way failures count up in `input_failed` in the network report instead of failing silently |
| `~/ReimsShare` in the guest is a symlink | By design: it points at the live WebDAV mount node, or at the HTTP-synced fallback directory when the mount is unreachable (the agent flips it back and drains the fallback first). `~/Desktop/ReimsShare` links to the same canonical path |

The VM disk can be rolled back with a snapshot. A snapshot covers `disk.qcow2` only; OVMF variables and `vm.toml` are not included. Compacting a QCOW2 image is a guarded launcher action (Snapshots card or `--cli compact`, stopped VM only); `--compress` / **Compress clusters (zstd)** rewrites it with zstd clusters after the same free-space preflight. macOS has no user-space command to force APFS TRIM (`diskutil apfs` has no such verb; APFS trims automatically when the volume or device supports it), so there is no guest trim action; stop the VM before compacting so the rewrite can drop unused clusters. The installer image is never deleted automatically: remove it explicitly with **Remove installer image…** on the active machine's Images section or `--cli installer remove --yes` (without `--yes` the command exits 2 and changes nothing; a suspend that references the installer blocks removal).

## Recovery checklist will not go away

After the VM is created the wizard shows the mandatory Recovery steps on the same Configure step (erase the largest `QEMU HARDDISK Media` as APFS, then reinstall macOS). The wizard stays there until you press **Continue to macOS installer**; this is intentional, not a stuck button.

## Missing DLL or GLIBC error

These errors mean the engine bundle does not match the host. Use an official release for your platform rather than a locally assembled bundle. On Linux, a `GLIBC_2.xx not found` message indicates a bundle built for a newer distribution. On NixOS, the flake package wraps the launcher in an FHS environment that supplies the runtime libraries the prebuilt engine bundles need, so use `nix run github:Fellmonkey/reims-studio` or the NixOS module rather than the portable tarball.

## Bridge mode: Windows capture driver missing or Npcap too old

Bridge mode on Windows captures frames through a capture driver — TAP-Windows (installed silently by the Doctor `tap-windows` fix, no reboot) or Npcap; NAT and off modes never touch it. Refusals, all raised before QEMU starts:

- No usable capture driver — apply the Doctor **Install TAP-Windows** fix (or install Npcap ≥ 1.83), then re-run Doctor and start again. The fix also joins the TAP adapter to your physical adapter automatically; selecting the TAP adapter as the uplink then gives the guest direct LAN access.
- `npcap does not support per-handle send modes (needs Npcap 1.83+)` — the installed Npcap is too old for the capture hub's per-handle send modes; upgrade Npcap, or use the TAP-Windows path instead.

Doctor's `capture-driver` finding is a warning in both cases (it also warns "unknown" when presence cannot be verified) and never blocks NAT/off VMs.

## Linux bridge prerequisites

Bridge mode on Linux attaches the guest NIC to a kernel TAP device on the host bridge `reimsbr0`. Without the prerequisites the VM refuses to start (NAT/off are unaffected), naming what is missing:

- **No `iproute2` or no `/dev/net/tun`:** install iproute2 (the `ip` command) and load the tun module (`sudo modprobe tun`), then re-run Doctor.
- **No `reimsbr0`:** apply the Doctor **bridge-prepare** fix — it creates the empty bridge and brings it up in one elevation prompt, and records the bridge as a host mutation so cleanup removes it if the launcher created it. Manually, the same two commands the refusal quotes:

```bash
sudo ip link add name reimsbr0 type bridge
sudo ip link set reimsbr0 up
```

At the first bridge start the launcher enslaves your chosen uplink to `reimsbr0` once and creates the per-VM TAP; that step runs through `pkexec` (falling back to `sudo`), so expect an administrator password prompt on a cold bridge start. The TAP and shared bridge state are recorded in `host-mutations.json`; cleanup also detaches an uplink attached by a VM start. If the prompt is dismissed or elevation is unavailable, the refusal carries the manual equivalent, e.g.:

```bash
pkexec sh -c 'ip tuntap add dev <tap> mode tap user <you> && ip link set <uplink> master reimsbr0 && ip link set reimsbr0 up && ip link set <tap> master reimsbr0 && ip link set <tap> up'
```

If the chosen uplink is already a port of a *different* bridge, the start refuses instead of moving it — pick that bridge itself as the uplink adapter.

## Wi-Fi uplink refused

Bridge mode is wired-only on both operating systems. Selecting a WLAN adapter (or starting a VM whose stored uplink has become wireless) refuses with "wireless (WLAN) uplink translation is not implemented in packetbridge MVP; use a wired uplink". This is an 802.11 limit, not a missing toggle: in client mode the access point only accepts frames from the associated station's own MAC, so the guest's MAC cannot be carried onto the LAN without WDS. Plug in Ethernet (or a USB-Ethernet adapter) and pick that uplink; NAT mode over Wi-Fi is unaffected.

## Guest bridge HTTP refusals

The guest bridge answers these itself; they are request-shape errors, not VM failures.

| Response | Cause | Fix |
|---|---|---|
| `400 Bad Request`, body `transfer-encoding not supported` | The request carried a `Transfer-Encoding` header (a chunked client, or a proxy that re-framed the body) | Send the body with `Content-Length`. Every transfer coding is refused, even next to a `Content-Length` |
| `400 Bad Request`, body `unsafe path` | A WebDAV path segment ends in a dot or a space after percent-decoding (`/dav/name.`, `/dav/name%20`, `/davf/<id>/dir./file`) | Rename the file or folder without the trailing dot or space. Windows would open the plain name, so the bridge refuses the alias on every host |
| `401 Unauthorized` on `/bootstrap` | The request has no `?secret=` or a wrong one | Use the bootstrap command the launcher shows (guest tools or setup); it carries the install secret. the ephemeral autoinstall bridge sets an unprinted secret, so this route is closed there; the persistent headless daemon uses the derived secret shown by `guest status` |
| `401 Unauthorized` on `POST /host-drag` | The request presented the guest bridge token, a stale token, or none | The route takes the VM's host-drag token only (`vms/<name>/host-drag.token`); the engine gets the same value at start, so restart the VM if the file changed |
| `503 Service Unavailable` on `POST /host-drag` | The bridge has no host-drag token or no drag-in relay configured | Start the VM from the GUI launcher, which configures both on its in-process bridge |
| `503 Service Unavailable` on `/drag-in/poll` or `/drag-in/event` | The bridge has no drag-in relay configured | Start the VM from the GUI launcher; the headless/standalone bridge leaves drag-in disabled |

`GET /health` and `GET /reims-install` stay public: the first is a liveness probe, the second is the Recovery-phase script and carries no secrets.

## Host integration and cleanup

Persistent changes the launcher makes outside the portable folder are recorded in `<portable>/host-mutations.json` (manifest plus capped journal; mode `0600` on Unix and the portable folder's ACL on Windows). The recorded operations are the launch-at-login entry, app shortcuts and file associations, Doctor host fixes and Linux bridge-mode TAP/bridge preparation; the full list by platform is in [ARCHITECTURE.md](ARCHITECTURE.md#host-mutations-host-integration).

Inspect from the CLI:

```bash
reims-studio --cli host integration list
reims-studio --cli host integration list --json
reims-studio --cli host integration status --json
```

Clean up from the GUI (**Settings → Host integration → Clean up all host integration**, which shows what will be removed and asks for confirmation) or from the CLI:

```bash
reims-studio --cli host integration cleanup
reims-studio --cli host integration cleanup --yes
```

Without `--yes`, cleanup prints the removal plan and exits without changing the host. With `--yes` it removes owned entries in reverse order and reports `removed`, `already_absent`, `skipped`, `failed` and `remaining` counts (the JSON report carries the same fields). `--portable <dir>` selects the portable folder as with every other command. **Stop running VMs before cleanup**: cleanup does not inspect live VM sessions, so a running bridged VM's TAP device, bridge membership or TAP-Windows adapter can be removed underneath it.

| Status | Meaning | Cleanup behavior |
|---|---|---|
| `applied` | Recorded and owned by the launcher, present as created | Removed |
| `present` | Present on the host but not owned or recorded (returned by probes for a concrete mutation; `list`, `status` and Settings list recorded manifest entries only) | Never adopted or deleted |
| `missing` | Recorded but no longer present on the host | Residual owned state is reverted, then the entry is dropped |
| `stale` | Recorded but changed on the host since creation | Refused and left in place |
| `failed` | Last operation failed | Kept for retry; apply the fix again or re-run cleanup |

The launch-at-login toggle is the exception to ownership-only display: it manages the fixed app-named entry (`ReimsStudio.lnk` or `reims-studio.desktop`, including legacy entries).

What cleanup cannot remove:

- **Stale modified files.** A recorded file whose content changed on the host is left in place. Compare it with what the launcher wrote, restore or delete it yourself, then re-run cleanup; do not edit `host-mutations.json` by hand.
- **Corrupt or hand-edited manifest.** A malformed `host-mutations.json` is reported as an error and never overwritten. Restore it from a backup or remove the file only after reviewing its recorded host changes; host-side state is not removed automatically in that case.
- **Entries recorded on the other platform.** The manifest travels with the portable folder; entries from the other OS are reported as unsupported and left untouched. Run cleanup on that OS to remove them.
- **The Windows TAP driver package.** Cleanup removes the recorded TAP adapter, its bridge membership and PnP device but leaves the driver package in the Windows DriverStore because other software may share it.
- **NixOS-managed host configuration.** The Nix module configures `hostTuning` and group membership declaratively and is not recorded; change `programs.reims-studio.hostTuning` or `extraGroups` instead.
- **The launcher executable.** A self-update replaced it in place (and extracted shipped extras beside it on Linux); it is not a host mutation. Replace the binary or bundle normally.
- **Unowned host state.** Pre-existing features, drivers, rules and files are reported as `present` by probes and never adopted, listed as manifest records, or deleted.
- **Foreign file associations and Windows UserChoice.** A Linux MIME default already set to another application is never overwritten and no previous handler is restored when associations are removed; a Windows `UserChoice`/Default Apps selection can keep priority over the per-user `HKCU\Software\Classes` registration. Change the default in the desktop's own settings or Explorer's **Open with**; re-run **Settings → Shortcuts and file types** to see the current state.

### App shortcuts and file associations

**Settings → Shortcuts and file types** manages host integration for apps in the active VM; the same manifest entries appear in **Settings → Host integration** and the `host integration` CLI. Only entries recorded by the launcher are modified or removed — a foreign shortcut/desktop entry, a foreign `.dmg`/`.pkg` default or a host-modified record is reported as a conflict/stale state and left alone. **Repair** re-applies recorded entries; **Remove all** (after confirmation) removes only owned shortcuts, desktop entries and file associations; removing an app uninstalls and retires its owned shortcut.

| Platform | Behavior and limits |
|---|---|
| Windows shortcuts | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Reims Studio Apps\<name> (<bundle>).lnk` runs the launcher with `--launch-app <bundle>` and the `.ico` icon from `vms/<vm>/app-icons/<bundle>.ico`. A missing icon still creates a working shortcut with the default `.lnk` icon; a later **Repair** picks up an icon that appeared. |
| Windows file types | `HKCU\Software\Classes` maps `.dmg` to `ReimsStudio.MacDiskImage` and `.pkg` to `ReimsStudio.MacPackage` with open commands running `--install-app "%1"`, and adds the `Install in Reims Studio` verb for `.app` folders. `.app` is a folder, not an extension: the verb matches only folder names ending in `.app` and appears in the classic Explorer context menu (on Windows 11 under **Show more options**). The `.dmg`/`.pkg` and `.app` toggles reflect the same association record and change together. Existing foreign defaults are refused; `UserChoice`/Default Apps is not touched, so an explicit Explorer choice can win. |
| Linux shortcuts | `$XDG_DATA_HOME/applications/<app_id>.desktop` (or `~/.local/share/applications`) runs the launcher with `--launch-app <bundle>` and uses `StartupWMClass=<app_id>`. A cached PNG icon is copied into `$XDG_DATA_HOME/icons/hicolor/256x256/apps/<app_id>.png`; without a PNG icon the entry falls back to the `.ico` path or the desktop's generic icon. Switching an installed icon off requires removing the shortcut first, and the icon cache is not rebuilt by the launcher. |
| Linux file types | Creates `$XDG_DATA_HOME/mime/packages/reims-studio-macos.xml`, the `reims-studio-install-dmg.desktop`/`reims-studio-install-pkg.desktop` handlers, runs `update-mime-database` and `xdg-mime default`, and cleans only its own handler tokens from `mimeapps.list` on removal. Both `xdg-mime` and `update-mime-database` must be in `PATH`; an existing default handler is refused instead of overwritten (and is not restored because it was never replaced). |
| Launcher path | Shortcuts and handlers point at the launcher executable: `current_exe` on Windows; on Linux `REIMS_LAUNCH_TARGET` (Nix wrapper) first, then `APPIMAGE`, then `current_exe`. AppImage and Nix-wrapper runs therefore target the wrapper/AppImage file. |

Records created on the other operating system travel with the portable folder as unsupported entries and are left for that platform; portable moves rewrite the launcher path when the entry is repaired or re-applied.

## Uplink stays enslaved after the VM stops (Linux)

Stopping a bridge VM tears down the per-VM kernel TAP device created for it. The shared `reimsbr0` bridge and the uplink's port membership remain as recorded host mutations. **Settings → Host integration** or `reims-studio --cli host integration cleanup --yes` removes the bridge if the launcher created it and also detaches an uplink attached by a VM start (see [Host integration and cleanup](#host-integration-and-cleanup)); this replaces the manual `sudo ip link del reimsbr0` workaround.

If your host network still misbehaves afterwards, or you attached the uplink yourself, detach it manually:

```bash
sudo ip link set <uplink> nomaster
```

## Non-default disk cache refused on Windows

A VM saved with a non-Default `disk_cache` refuses registration on Windows with "this engine has no win32-native-aio capability for a non-default disk cache on Windows; update the engine or switch the disk cache back to Default". No current engine bundle advertises `win32-native-aio` (see [ENGINE.md](ENGINE.md)), so on Windows only Default works today — switch the cache back to Default, or update to an engine that advertises the capability when one ships. Linux is unaffected.

## Guest DNS: applying and disabling

The guest proxy is a small daemon (`guest-agent --dns-proxy`, 127.0.0.1:53) that forwards lookups to the launcher bridge (`POST /dns-query`) so the host's mode (system or DoH upstreams) applies inside the guest. The dashboard network card shows a badge derived from the agent's report:

| Badge | Meaning | Remedy |
|---|---|---|
| pending | Proxy not running yet (mode set, agent has not applied it) | Run `sudo sh ~/ReimsShare/apply-dns.sh` in the guest |
| active | Proxy answering | — |
| stale | Proxy running with an older config/token | Re-run `apply-dns.sh`; it refreshes both host and token |
| still active (mode off) | You turned DNS off but the guest daemon still runs | Run `sudo sh ~/ReimsShare/disable-dns.sh` in the guest |
| off | Mode off, nothing running | — |

Never edit the guest resolver by hand instead: the apply script also installs the LaunchDaemon plist under `/Library/LaunchDaemons` and rewrites the proxy config atomically.

## Autoinstall pauses and preflight refusals

`vm autoinstall` (recovery-only) checkpoints every transition to `vms/<name>/autoinstall.json`; `vm autoinstall status` reads it back even without the GUI. Two caveats first: `start`/`resume` need the **running GUI** (the worker thread lives in the GUI process — a direct headless `--cli` refuses; status/stop/pause/preflight work without one), and a user-paused run is not an error state.

Pause reasons worth knowing:

| `pause_reason` | Meaning |
|---|---|
| `sla_not_accepted` | Preflight refused: the Apple SLA was not accepted in the VM's `[autoinstall]` config. Accept it in the wizard/dashboard toggle, then resume |
| `needs_user_setup` | The install finished and the run paused at the Setup Assistant for you — by design (phase 1 stops there) |
| `install_timeout` / `install_stalled` | `startosinstall` stopped progressing; resume retries from Recovery |
| `unknown_boot_screen` | The screen probe could not classify the boot screen; check the guest display, then resume |

`vm autoinstall preflight` runs the same gates without starting anything (VM stopped, installer attached, SLA accepted, disk present). A checkpointed run resumes where it left off — a running one restarts at Recovery, a paused-for-user one retries at Recovery — and `stop` records the cancellation instead of deleting the checkpoint.

## Provision image wipe pending

If a wipe cannot finish — typically QEMU still holds `.reims-studio-provision.img` open on Windows — the image is **not** deleted unwiped: a `.reims-studio-provision-wipe` marker is recorded and the image is never re-attached. Retry with `vm provision <name> --clear` once the VM is stopped; a successful clear removes the image, the markers, and records the stored `[provision]` state as `wiped`. The same rewrite happens automatically when a later cold start's strip-and-wipe succeeds, so `--status` will not report a long-gone image as "staged (image missing)". Note the stored state never advances to `applied` automatically yet: observing the `REIMS_PROVISION_BOOT_OK` serial marker at boot is a future increment, so a consumed image reads `wiped`, not `applied`.

## Clone backing-parent refusals

While a clone exists, its source disk is a **backing parent**: starting/resuming, deleting, compacting, resizing or snapshot-restoring the source refuses with "`<disk>` is the backing disk for cloned VM(s) …; stop, delete or re-clone those VMs before modifying or deleting the source disk". Creating a snapshot on the source stays allowed. Deleting (or `vm delete`-ing) the clone releases the source; cloning itself refuses a running, suspended, installer-attached or non-qcow2 source. A clone follows the source's storage folder (`<storage_dir>/<clone>/` when configured), so clone + source survive moving the portable folder together.

## Data folder moved, or migration marker left behind

Moving the portable folder by hand leaves generated absolute paths (reims-ctl registrations, suspend metadata) pointing at the old location. Two repairs exist:

- **Boot auto-repair:** the next launch rewrites exactly the stale stored paths in place (`data-paths-stale` Doctor finding names the count while they are stale).
- **`data migrate`:** `reims-studio --cli data migrate <DST> [--check] [--skip-cache] [--delete-old] [--repair-only]` copies the whole folder behind preflight gates (space, filesystem, running/suspended VMs), verifies, and repairs paths at the destination. `--repair-only` runs just the repair against the current folder. Progress goes to stderr; Ctrl+C leaves DST carrying `.reims-migration-incomplete`, and re-running into the same DST resumes (matching files are skipped). A folder still carrying the marker never finished migrating (`data-migrate-incomplete` finding) — resume into it or remove it if it is not your live data.

`vm.toml` settings are location-invariant and copy verbatim, except two absolute values: a raw-passthrough VM's device path (names a host device and must be re-picked after a move) and a per-VM `storage_dir` (rewritten when it points inside the moved data folder; a storage folder outside the data folder is not copied and keeps its absolute path, so its files stay where they are). A suspended VM whose external storage medium stays on another drive keeps that media path unchanged in `suspend.json`.

## Raw disk list is empty on Linux

An empty `host raw-disks` listing (and a `raw-disks` Doctor finding in `no-access` state) usually means your account cannot open disk devices yet: there is no disk-group udev rule. Apply the **raw-disks** Doctor fix (adds your account to the `disk` group and installs the rule), then **log in again** — group changes only take effect in a new session. Without a validated invoking user the fix cannot run automatically; its detail text spells out the manual `usermod`/`udevadm` steps. On Windows the same probe lists `\\.\PhysicalDrive<N>` devices and needs no group membership.

## Reporting a problem

Export a diagnostics bundle: **About → Export diagnostics bundle** in the GUI, or `reims-studio --cli diagnostics export [path.zip]` headlessly (default: `reports/` in the portable folder). The zip contains the summary, Doctor findings, known log-signature findings, and the VM config when readable, plus tailed logs — the GUI export adds the in-memory launcher log alongside the on-disk launch/QEMU/serial logs, while the CLI export packs only those on-disk logs. Redaction before packing covers recognized secret keys/values and known roots (portable-folder and home paths, bridge and authorization tokens, MAC/UUID/serial-like values); still glance through the bundle before posting it publicly. The shorter `Copy diagnostics` text on the same screen is redacted the same way. Still attach the exact commands you ran, and never attach `settings.toml` tokens or the guest bridge token.

CI runs the same launcher headlessly: `reims-studio --check` prints the selected engine, ABI, channel, QEMU command length and VM directory, and `--e2e` also re-hashes the engine archive. Both are useful evidence in a report.