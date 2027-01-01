# App windows and Stream mode

**App windows** is the Stream display profile. Instead of one engine window that
holds the whole macOS desktop, the VM runs headless and its display is read over
QEMU VNC; the launcher presents each macOS application window as its own native
host window. The second Stream view, **Mac mode**, presents the whole macOS
desktop as one native window. The classic **Window** profile (the engine's own
window) remains the default and is unchanged: a VM still starts in it unless its
preference or the command says otherwise.

Every view uses one runtime, one QEMU process and one `disk.qcow2`. Switching
between App windows and Mac mode is live; switching between the Window and
Stream profiles needs a stop and start.

## Current status

| Area | Status |
|---|---|
| Windows x64 host | Preview. Native Win32 surfaces, input, drag-in/out, pause/resume and live view switching are implemented; controlled from the CLI and the Apps page. App windows are borderless 1:1 surfaces with native Windows caption moving, 1:1 anchored live edge/corner resizing with synthetic guest pointer drags, per-window offsets, traffic-light handling and native keyboard/clipboard ergonomics; the macOS menu bar strip is presented as a synthetic non-activating topmost surface cropped from the master frame with pointer input forwarded to the guest, while the guest AX menu bar feed remains available in the bridge for the upcoming native menu bar, and focus and clipboard reliability changes are covered by tests. Host shortcuts and file associations are implemented but not yet verified live in Windows Explorer; clipboard changes still need live verification. |
| Linux x86-64 host | Preview implementation. Native presentation backends are implemented and selected from the session environment: Wayland when `WAYLAND_DISPLAY` names a session (`xdg_toplevel` surfaces, `FocusLive` geometry policy) or X11 when only `DISPLAY` is set (MIT-SHM surfaces with a `PutImage` fallback, `Mirror` geometry policy). Live verification on real Linux desktops is still pending. |
| UI controls | Shipped. The Apps page shows the Stream session status, the Window / App windows / Mac mode view control, gate cards, and the live app library with icons, install/uninstall dialogs and progress banners; Settings has **App windows** (including the package helper toggle), **Power** and **Shortcuts and file types** cards; profile changes that need a restart are confirmed in a dialog. |
| Guest app management | **Wired end to end.** The launcher attaches a fresh app-job service to every bridge session, owns the per-VM app registry (`runtime/apps.json`) and icon cache, and drives the Apps page, `--launch-app`, `--install-app` and the `app` CLI commands through guest `list_apps`, `launch`, `install`, `uninstall`, `raise_window` and root `install_pkg` jobs. Apps under `/System/Applications` and related system roots are listed read-only; `.pkg` installs need the opt-in package helper. Live checks on Windows covered `app sync`/`app list`, `.app` install, open (including a system app) and uninstall; real `.dmg`/`.pkg` installs, the package helper flow, host shortcuts/file associations and Linux shortcuts still need live verification. |
| MCP tools | **Shipped.** `stream_status`, `stream_start`, `stream_view`, `stream_pause`, `stream_resume`, `app_list`, `app_install`, `app_open`, `app_sync`, `app_remove` (requires `confirm: true`) and `windows_list` expose the same surface as the CLI; see [MCP.md](MCP.md). The read-only CLI `windows list [--json]` returns the guest `/windows` v2 snapshot. |

## Requirements

- **Installed engine with the `window-stream` capability.** Master and
  development x64 bundles (`win64` and `linux64`) advertise it; `patched` and
  the ARM beta bundles do not. The launcher also probes `reims-ctl start --help`
  for `--headless`, `--extra-args` and `--env`. If either half is missing,
  starting in Stream refuses with `stream-error-no-capability`; there is no
  silent fallback to the Window profile. See [ENGINE.md](ENGINE.md) for the
  per-channel capability sets.
- **Keymap data in the engine bundle.** `-vnc` loads `keymaps/en-us` from
  QEMU's data directory at startup. Current bundles ship the QEMU keymaps under
  `share/qemu/keymaps/`; older bundles without them fail to start VNC and need
  an engine update.
- **A signed-in macOS Aqua session.** A cold boot can sign in without leaving
  App windows: while macOS is at the login screen, App windows presents the
  full login desktop as a **Sign in** window (the selected App windows view is
  kept) and switches to the application windows once the user types the
  password and the Aqua session appears. The guest window helper and agent
  report windows only after a user signs in; without an Aqua session the Stream
  session reports `degraded:no_aqua_session` / `waiting_for_login` after about
  15 seconds. Provisioned VMs can enable automatic login; otherwise sign in
  through the streamed login window (Mac mode is the same desktop in a framed
  window), and the session moves to `live` by itself.
- **A running Reims Studio instance.** `stream start`, `stream view`,
  `stream pause`, `stream resume`, `--launch-app`, `--install-app` and the
  GUI-backed `app` CLI commands (`install`, `open`, `remove`, `sync`) are
  answered by the running launcher over the single-instance pipe, because that
  process owns the Stream session and the app pipeline. `stream status` and
  `app list` also work without the launcher (reading the on-disk state). With
  no running instance, `--launch-app` and `--install-app` start one hidden in
  the tray with the request pending.
- **Package helper for `.pkg` installs (opt-in).** Installing a `.pkg` runs
  Apple's installer as root through the guest package helper inside the
  guest-tools root daemon. It is off by default and enabled with the
  **Package helper** toggle in **Settings → App windows**; `.dmg` and `.app`
  installs do not need it.
- **A host presentation backend.** Windows always uses the Win32 backend.
  Linux chooses from the session environment: a non-empty `WAYLAND_DISPLAY`
  selects the Wayland backend (even when `DISPLAY` is also set for XWayland);
  otherwise a non-empty `DISPLAY` selects the X11 backend. A Linux session with
  neither variable gets an unsupported-backend refusal and Stream cannot start.
  Bundled QEMU supports VNC over an AF_UNIX socket on both hosts; VNC is
  protected by a per-launch password and only listens on that socket (or a
  loopback port in the reserved fallback form).
- **Linux desktop session and dependencies.** Stream on Linux expects a
  graphical session: a Wayland compositor implementing `wl_compositor`,
  `wl_shm`, `xdg_wm_base` and `wl_seat`, or an X11 server (Xorg or XWayland)
  reachable through `DISPLAY`. The Wayland backend uses optional protocols when
  the compositor offers them (`xdg_activation` for focus/raise, `wp_viewporter`,
  `wp_fractional_scale_v1`, `xdg_decoration`, `wp_cursor_shape_v1`, and
  `wl_data_device_manager` for drag and drop) and degrades gracefully without
  them. The Wayland and X11 client libraries are linked into the launcher
  binary; the existing Linux runtime dependencies still apply (`libxkbcommon-x11`
  for the tar.gz bundle; the AppImage bundles it, and the Nix package supplies
  the X11/Wayland stack through its FHS environment). No additional system
  packages are required for Stream presentation beyond a working desktop
  session.

## Command line

All commands take `--vm <name>` to pick the VM (the default VM otherwise) and
the global `--portable <dir>` option where needed. `--vm` is also accepted by
every `--cli` command and by `--mcp`; it is not treated as a GUI-only flag.

```bash
reims-studio --cli stream start app_windows --vm macos-tahoe
reims-studio --cli stream status --json --vm macos-tahoe
reims-studio --cli stream view mac_mode --vm macos-tahoe
reims-studio --cli stream pause --vm macos-tahoe
reims-studio --cli stream resume --vm macos-tahoe
reims-studio --cli vm stop --vm macos-tahoe
```

| Command | Behavior |
|---|---|
| `stream start [app_windows\|mac_mode]` | Starts a stopped VM in the Stream profile. The optional view overrides `default_view_mode` for this start only; `vm.toml` is not rewritten. If this VM already has an active Stream session, a named view switches to it and no view prints its status. Refuses a suspended VM, a VM already running without a Stream session, or another VM while a Stream session is active. |
| `stream status [--json]` | Reports the Stream session: `vm`, `active`, `running`, `phase`, `status`, `view`, `width`, `height`, `fps`, `windows`, `windows_stale`, `error`, `notice`. With the launcher running this is the live session state; without it, it reads `runtime/session.view` and the VM pidfile (`active: false`, `phase: stopped`, `running` from disk). |
| `stream view <app_windows\|mac_mode>` | Switches the active session's view in place: no VM restart, no RFB reconnect. Writes `runtime/session.view`. |
| `stream pause` | Pauses a `live` session with QMP `stop`: the guest stops running, RFB update requests are disabled and input is buffered. |
| `stream resume` | Sends QMP `cont` to a paused session, then enters `waking` until a full frame and a fresh guest window feed signal arrive, and returns to `live`. |
| `vm stop` / `vm force-stop` / `vm restart` / `vm delete` | Stops the Stream engine and its QMP multiplexer first, cleans the runtime files, then performs the VM lifecycle action. `restart` starts a Stream-configured VM in Stream again. |

Phases reported by `stream status` are `stopped`, `starting`, `connecting`,
`syncing`, `live`, `degraded:<reason>` (`no_aqua_session`, `windows_stale`,
`rfb_disconnected`), `paused:<user|idle>`, `waking`, `stopping` and
`failed:<code>` (`rfb_auth`, `rfb_protocol`, `vnc_connect`, `qmp`,
`engine_start`, `resume_profile_mismatch`, `timeout`, `no_aqua_session`,
`stopped`). The plain status line is `<vm>: phase <phase>, status <status>,
view <view>` followed by framebuffer size, fps, window count, a stale-windows
note and the last error when present.

The start sequence is: check the engine capability before touching the
registration, prepare `runtime/`, publish the VNC endpoint, run
`reims-ctl start --headless --extra-args "-vnc <endpoint>,password=on,display=gfx -set drive.disk.detect-zeroes=on"`,
install the VNC password with QMP `set_password` (the password never appears in
a command line), connect RFB, and attach the window feed. A failed start
cleans the runtime files again; a presentation backend that cannot start (for
example Linux without `WAYLAND_DISPLAY`/`DISPLAY`) fails attach, stops the VM
and cleans the runtime files.

### App commands

`app list` reads the host registry from disk and works without a running
launcher. The other four commands are answered by the running launcher over
the single-instance pipe and start asynchronous work; without a launcher they
fail with `needs the running launcher instance: open Reims Studio first`.
Without `--vm` the `app` commands use the `default` VM (unlike `--install-app`
and the pipe `install_app` request, which default to the active VM).

| Command | Behavior |
|---|---|
| `app list [--json] [--vm <name>]` | Lists the app registry recorded in `vms/<name>/runtime/apps.json` without contacting the guest. JSON reports `vm`, `guest_arch`, `updated_at_ms`, `count` and each app's `bundle`, `name`, `version`, `path`, `arch`, `managed` and `icon`. `managed: false` covers apps mirrored from the guest, including read-only system apps. |
| `app install <path> [--vm <name>]` | Installs a `.dmg`/`.pkg` file or `.app` bundle into the guest through the same flow as `--install-app` and `--install-app`'s pipe request `install_app`. A relative path is resolved against the current directory and must exist; an invalid path is a usage error (exit 2). |
| `app open <bundle\|path> [--vm <name>]` | Opens an app in App windows through the same launch flow as `--launch-app` (bundle identifier or guest-side absolute `.app` path). An invalid target is a usage error (exit 2). |
| `app remove <bundle> --yes [--vm <name>]` | Uninstalls a managed app. Without `--yes` it refuses with exit code 2 and JSON `error`/`dry_run: true`; with `--yes` the app must be `managed` in the registry and no mutation job may be running. System apps are never removable. |
| `app sync [--vm <name>]` | Refreshes the app list from the guest through the running launcher (requires a live Stream session and the app job service). Takes no arguments. |

The top-level `--install-app <path> [--vm <name>]` GUI form is described
below.

## Launching and installing apps (`--launch-app`, `--install-app`) and tray attention

`--launch-app <target>` asks a running Reims Studio to open an app in a VM's
App windows. `<target>` is either a bundle identifier (`com.apple.Safari`, up
to 128 bytes) or an absolute `.app` path (`/Applications/Safari.app`, up to
1024 bytes, no control characters); the guest accepts bundle ids and guest-side
POSIX paths. `--install-app <path>` asks it to install a host `.dmg`/`.pkg`
file or `.app` folder; the path may be relative (resolved against the current
directory) or absolute, must exist and be a regular `.dmg`/`.pkg` file or a
`.app` directory (symlinks, control characters and paths over 4096 bytes are
refused with exit code 2). `--vm <name>` picks the VM folder; without it the
active VM is used.

```bash
reims-studio --launch-app com.apple.Safari
reims-studio --launch-app /Applications/Notes.app --vm macos-tahoe
reims-studio --install-app "D:\Downloads\Tools.dmg" --vm macos-tahoe
reims-studio --install-app ./TestApp.app
reims-studio --tray --portable "D:\ReimsStudio"
```

- `--tray` is the hidden tray start, the same as `--background`; a second
  `--background`/`--tray` launch against a running instance exits silently
  without focusing it. `--launch-app` and `--install-app` imply a hidden tray
  start (if the tray is unavailable the window stays visible on the Apps
  page).
- `--portable <dir>` on these GUI launches selects the portable folder before
  the portable root or pipe endpoint is resolved, so the request reaches the
  instance for that folder.
- `--launch-app` and `--install-app` cannot be combined with each other or
  with `--start-vm`; `--vm` requires one of them; repeated `--launch-app`,
  `--install-app`, `--vm` or `--portable` and the GUI flags mixed with
  `--cli`/`--mcp`/`--check`/`--e2e`/`--help` are usage errors.
- With a running instance, the launcher sends a protocol-v4 pipe request and
  exits without starting the UI: `launch_app` (target) prints
  `Opening <target> in VM <vm>` and `install_app` (installer path in `args`)
  prints `Installing <name> in VM <vm>`; both exit 0 when accepted, or print
  the refusal and exit 1 (code 2 for a missing or invalid target/path, code 1
  for an unknown VM). Older v1–v3 pipe requests still decode unchanged.
- With no running instance, the launcher starts hidden in the tray with the
  launch or install pending; the Apps page is selected for an install.

The pending flow is one active request with a small queue behind it:

| Situation when the request is handled | Result |
|---|---|
| Unknown VM folder, invalid target | Failure notice, log line, tray attention badge. |
| Engine without `window-stream` | Failure notice, log line, tray attention badge. |
| VM hibernated (sealed suspend state, not running) | Failure notice; Stream cannot wake a Window-profile suspend snapshot. |
| VM running in the Window profile (no Stream session in this launcher) | `stream-launch-needs-stream-profile` notice and log line, tray attention badge, window opened on the Apps page for the active VM; the VM is never restarted silently. |
| VM stopped | Starts the VM in the Stream profile in App windows for this request only (`vm.toml` is unchanged), attaches the session and waits for `live`. |
| Stream session running in Mac mode | Switches the live view to App windows, then waits for `live`. |
| Stream session live in App windows | Hands the request to the app service: queues a `launch` job for open, or stages the installer in the guest share inbox and queues `install`/`install_pkg` for install. |
| Stream session paused | Wakes the session once, then waits for `live`. |
| Stream session still starting, connecting, syncing, waking or waiting for a fresh window feed | Waits until `live`, bounded by a 240 s budget for the whole flow. |
| Guest sits at the macOS login screen (`waiting_for_login` / no Aqua session) | Failure notice and log line, tray attention badge; the window is not opened (a cold start with no tray stays visible on the Apps page). |
| Other Stream failure, start failure, timeout, or more than four queued requests | Failure notice (`stream-launch-*`/`stream-install-*` key) and log line, tray attention badge. |
| Same VM and open/install target already active or queued, or submitted within 3 s | Duplicate is ignored; no second job is started. Open and install requests are deduplicated separately. |
| Install request while the VM already runs an install/uninstall/refresh job, or `.pkg` with the package helper off | Refused before staging (`apps-install-busy` or `apps-install-pkg-helper-off` notice, log line, tray badge); no guest job starts. |

Once the VM is `live` in App windows, `--launch-app` submits a `launch` job to
the VM's guest app job service (bundle identifier or guest-side absolute `.app`
path); a missing app or a failed launch is reported asynchronously with
`stream-launch-app-not-found` or `stream-launch-app-failed`, a log line and the
tray badge. `--install-app` validates the VM, busy state, package helper and
live session, stages the installer on the next app tick and runs the same
`install`/`install_pkg` job pipeline as the Apps page: the Apps page shows the
progress banner and placeholder tile, success shows a toast and refreshes the
registry, and failures show a localized notice (`stream-install-invalid`,
`stream-install-failed`, `apps-install-busy`,
`apps-install-pkg-helper-off` or the mapped `apps-error-*` key), a log line and
the tray badge. Packaging validation is separate: a host Windows-style `.app`
path passed to `--launch-app`/`app open` is accepted by the request parser but
rejected by the guest launch job; use a bundle identifier or a guest path such
as `/Applications/Notes.app`.

There are no native tray notification popups in the current tray stack, so
outcomes that need the user set a red dot badge on the tray icon and append
`Action needed` to the tooltip, in addition to the localized status notice and
log line. Opening the launcher window clears the badge. Successful hand-offs
do not raise the badge.

## Apps page and Settings

The **Apps** page sits between Machines and Engine in the navigation rail and
operates on the active VM:

- **Header**: page title, VM name, a Refresh icon button and an **Install…**
  button, both enabled only while a Stream session is attached and connected or
  paused and no app job is running. On a narrow window the buttons wrap below
  the title.
- **Status card**: Stream session badge and tone, spinner and phase step for
  transitional phases, framebuffer size, fps, window count, idle-pause hint,
  localized error and notice lines, and lifecycle actions appropriate to the
  state (**Pause now**, **Resume**, **Retry**, **Stop VM**, **Restart VM**).
  Opening the Apps page on a live session, or the session becoming live,
  starts one automatic `list_apps` refresh for the active VM; **Refresh**
  runs the same job on demand.
- **View control**: the three-way **Window / App windows / Mac mode** selector
  with a tooltip for each view, a restart hint with **Restart now…** when the
  saved preference differs from the running profile, a paused note and a Mac
  mode note. Picking a view on a stopped VM saves `default_view_mode`; picking
  App windows or Mac mode on an attached Stream session saves the preference
  and switches the view live; picking the other profile on a running VM saves
  the preference and asks for confirmation in a **Restart to switch display
  profile?** dialog before restarting or starting the VM. A restart hint opens
  the same confirmation; a Stream target is refused without `window-stream`.
- **Gate cards** replace the library when the guest app service cannot be used,
  in this priority order: no `window-stream` capability (Open Engine), stopped
  Window-profile VM (Start in Stream — saves App windows as the preference and
  starts the VM), running Window-profile VM (Switch to Stream… — confirmation
  dialog), stopped Stream-profile VM (Start VM or Resume VM when a suspend
  snapshot exists), running VM without an attached Stream session (Restart
  VM), waiting for macOS login (Switch to Mac mode and sign-in note), failed
  display stream (Retry / Stop VM), and guest agent or window feed not
  reporting (Refresh).
- **App library**: client-side search over app name and bundle identifier with
  a visible count, a six-tile loading skeleton in a 1–4 column grid (column
  breakpoints at 640/802/994 px), empty-library and empty-search states,
  load-failure state, and app tiles from the host registry
  (`vms/<vm>/runtime/apps.json`) with the cached 256×256 PNG icon or a
  placeholder, name, version, Running / Installing / Failed badges,
  open-window count, inline error with **Dismiss**, and **Open** / **Show** /
  **Uninstall…** buttons. **Show** appears for a running app with a reported
  window; **Uninstall…** appears only for apps installed through Reims Studio
  (`managed: true`). Apps mirrored from the guest — including read-only system
  apps under `/System/Applications` — have no **Uninstall** button. Running
  state and open-window counts come from the `/windows` feed. A refresh reads
  the guest list with 256×256 icons in chunks of up to 48 (`list_apps` with
  icon follow-ups when truncated), merges it into the registry, updates the
  tiles and prunes unused icons. Success shows a refreshed toast on a manual
  refresh; failure sets the error banner and, when no data was loaded yet, a
  failed list state.
- **Install and uninstall**: **Install…** opens the install dialog with a
  native `.dmg`/`.pkg` file picker and a `.app` folder picker. The dialog
  explains `.dmg`/`.app` installs and, for `.pkg`, shows the package-helper
  notice with a shortcut to **Settings → App windows**; **Install** is disabled
  without a selection or when the helper is off for a `.pkg`. Staging copies
  the file or folder into the VM share's `.apps-inbox/<uuid>/<name>` (see
  *Runtime files*), submits `install` (user channel) or `install_pkg` (root
  channel), shows a progress banner and placeholder tile (with the
  administrator-rights note for `.pkg`), and cleans the staged copy on every
  outcome. Errors map the guest error codes to `apps-error-*` messages (with
  the package-helper callout for the helper-off refusal). **Uninstall…** asks
  for confirmation and submits `uninstall` only for a `managed` registry entry
  whose path is under `/Applications` or `~/Applications`; on success or a
  guest `NotFound` the entry and its icons are removed. Owned host shortcuts
  for the uninstalled app are retired as well.
- **Settings → App windows** card: preferred view at start (three-way tabs),
  maximum headless resolution (`1280×720`, `1600×900`, `1920×1080`,
  `2560×1440`, `3840×2160`, or a saved non-standard value), a running-profile
  restart hint, the engine's `window-stream` capability row, and the
  **Package helper** toggle (**Allow .pkg installs as administrator in the
  guest**) with its explanation and on/off status. The helper is off by
  default; enabling it writes `pkg_helper=1` into the guest-tools root
  configuration (and re-stages the guest-tools payload on a running bridge so
  the root daemon reconciles it), disabling writes `pkg_helper=0`. Changes
  save immediately into `vm.toml` (`default_view_mode`, `headless_max_res`,
  `pkg_helper`) and are validated before writing.
- **Settings → Power** card: the idle pause toggle, idle delay (`1`, `5`, `10`,
  `30` or `60` minutes, or a saved value), a disabled always-on wake-on-input
  row with its explanation, and a scope note. Changes save immediately into
  the `[power]` table of `vm.toml`.
- **Settings → Shortcuts and file types** card (Windows and Linux): status
  badge and summary, **Refresh**, per-app shortcut rows from the registry with
  state badge, conflict/error reason and **Create shortcut** / **Remove**
  (manifest-only records are marked as not installed in this VM), and
  **Repair** / **Remove all** actions with a confirmation dialog. Windows
  exposes **Start menu shortcuts for installed apps**, **Associate .dmg and
  .pkg with Reims Studio**, and **Add "Install in Reims Studio" for .app
  folders** (the file-types and `.app`-verb toggles reflect the same
  association record and switch together; the note explains that `.app` is a
  folder matched by name in the classic Explorer menu and registered together
  with `.dmg`/`.pkg`). Linux exposes **Desktop entries for installed apps**
  and **Open .dmg and .pkg files with Reims Studio** plus a note that AppImage
  and Nix-wrapper runs target that wrapper. Unsupported hosts show an
  unavailable note instead of controls. Shortcut and association records are
  owned by `host-mutations.json`: foreign or stale records are refused and
  never removed, and **Host integration** cleanup removes the owned ones.

All new UI strings are localized in all seven locales and follow the existing
RTL rules. The cards show an explanatory line instead of controls when no VM
configuration is loaded.

## Default view preference

`default_view_mode` at the top of `vm.toml` selects the profile and view of
the next normal start:

```toml
default_view_mode = "app_windows"  # "window" (default) | "app_windows" | "mac_mode"
```

- Absent or `"window"` keeps the classic engine-window profile; the default
  `"window"` is not written back to disk.
- `"app_windows"` or `"mac_mode"` makes `vm start` and `vm restart` start the
  VM in the Stream profile with that view.
- `stream start <view>` overrides the stored preference for that start only.
- `default_view_mode` is a preference and is not validated against the engine
  at save time; the start gate checks `window-stream` and refuses honestly, so
  an engine without the capability never falls back silently.
- Switching between the Window and Stream profiles requires stopping the VM;
  inside Stream, App windows and Mac mode switch without a restart.

## Runtime files

Stream runtime state lives under `<portable>/vms/<name>/runtime/` (always in
the portable folder, not in a custom storage folder) and is created on a
Stream start. On Unix the directory is `0700` and the files are `0600`; on
Windows the portable folder's ACL protects them.

| Path | Content | Lifetime |
|---|---|---|
| `stream.endpoint` | Published VNC endpoint, one line: `unix:<absolute path>` (the loopback `tcp:127.0.0.1:<port>` form is parsed but not selected). Written atomically only after the VNC password is installed. | Created on start; removed on stop and on failed starts. |
| `stream.password` | Per-launch 8-character ASCII alphanumeric VNC password, no newline. | Rewritten on every Stream start; removed on stop. |
| `session.view` | Current view, `app_windows` or `mac_mode`. | Rewritten on view switch; removed on stop. |
| `vnc.sock` | QEMU VNC AF_UNIX socket inside the runtime folder, or `<temp>/reims-stream/<hash>.sock` when the path would exceed the `sun_path` limit. | Removed on prepare/start, stop and cleanup. |
| `apps.json` | Host app registry v1 written atomically owner-only: `schema_version`, `updated_at_ms`, `guest_arch`, and `apps[]` with `bundle`, `name`, `path`, `version`, `arch`, `icon`, `source` (`listed` or `installed`), `managed` and `installed_at_ms`. A corrupt or foreign-schema file loads as empty; invalid records are dropped. | Preserved across stops and runtime cleanup; merged on every refresh, install and uninstall. |
| `runtime/app-icons/<sha>.png` | Cached 256×256 PNG app icons (validated signature/IHDR, 8-bit RGB or RGBA, at most 64 KiB) referenced by `icon` as `app-icons/<sha>.png`. Unreferenced files are pruned after every registry save. | Preserved across stops; pruned with the registry. |
| `vms/<name>/app-icons/<bundle>.ico` (beside `runtime/`) | Pure-Rust PNG-in-ICO wrapper around the cached PNG for each app, in the engine's default `icon_dir`; used by Windows Start menu shortcuts and available to the engine. | Preserved across stops; pruned when the app or icon is dropped. |

Installer staging lives under the VM's guest-facing share root in
`<share>/.apps-inbox/<uuid-v4>/<name>` (per-VM `share/<vm>/` for additional
VMs): the file or `.app` tree is copied through a `.part` sibling with atomic
rename, streamed SHA-256, a 32 GiB size cap, 100,000-entry and depth-64 limits
for `.app`, symlink/escape checks, and a free-space check of twice the size plus
1 GiB. The stage directory is removed after success or failure, stale
`<uuid>` directories older than 24 hours are cleared when a bridge session
starts, and the whole inbox is cleared when the VM stops.

`cleanup_stream_runtime` removes `stream.endpoint`, `stream.password`,
`session.view` and the VNC socket (including a published socket path) on
`vm stop`, force-stop, restart, delete, launcher exit and failed starts; it
leaves `apps.json` and both icon caches alone.

## Behavior

### Views and presentation

- **App windows** creates one native host window per visible guest application
  window, with owned surfaces for sheets and popups; ownerless app panels (an
  app's sole sign-in or HUD panel such as FaceTime or the guest clipboard panel)
  are promoted to application windows instead of being left unbounded. When the
  guest snapshot carries a valid `menubar` slot, App windows also presents the
  macOS menu bar strip as a synthetic non-activating topmost surface cropped
  from the master framebuffer; it is not focusable and not in the host taskbar,
  and pointer clicks/drags forward guest coordinates to the menu bar. The guest
  AX menu bar feed exists in the bridge for the upcoming native menu bar.
  Window titles appear when macOS grants Screen Recording permission; otherwise
  windows are identified by application name.
- **Mac mode** presents the full guest display in one native window, including
  the login screen before a user signs in and the real macOS menu bar strip (no
  separate synthetic strip is added).
- A view switch reconfigures the presented surfaces in place without
  restarting QEMU, resetting the QMP multiplexer or reconnecting RFB.
- On Windows (`Native` geometry policy), App windows map guest points
  one-to-one to host logical pixels relative to the primary work area with no
  fit shrink. Each App window is a borderless top-level window with a rounded
  corner region and the guest's own title bar and traffic lights as its only
  chrome; title, icon, taskbar, Alt-Tab and relaunch identity are unchanged,
  and sheets/popups are borderless owned windows. Mac mode keeps the fit
  transform, and surfaces follow the guest's window stacking order.
- On Linux X11 (`Mirror` geometry policy), host geometry comes from the
  primary monitor's work area; the desktop is mirrored to host logical pixels
  (fit scaling), and surfaces follow the guest's window stacking order.
- On Linux Wayland (`FocusLive` geometry policy) the compositor owns window
  placement and stacking: there are no global coordinates, and Host windows are
  `xdg_toplevel` surfaces with no host-drawn frame. Dragging an app window is
  done on the client-side title strip after its top-left 80 px (traffic-light
  zone); the outer 6 px edges and corners resize; sheets move by their title
  strip. Mac mode and popups have no host drag/resize zone (compositor
  shortcuts such as Super+drag may move them). Focus and raise use the
  compositor's activation protocol when it is available.
- On Windows App windows, hit testing is done in guest window points using the
  per-window traffic-light centers detected from the guest title strip
  (standard close (15.5, 15.5), minimize (38.5, 15.5), zoom (61.5, 15.5), with
  inset styles such as Finder detected a little further in; cached per surface
  with the last known or standard centers as fallback). The red close button
  stays client input forwarded to the guest; the yellow minimize button
  minimizes the host window to the taskbar; the green zoom button sends a
  synthetic Option-click at the detected zoom center, which zooms or fills the
  guest window instead of entering macOS fullscreen. The rest of the button
  cluster is swallowed by the host so a stray click cannot reach the guest as a
  raw click. The top title band (guest y < 28 pt, right of the cluster) is a
  caption: a drag there runs Windows' native modal move loop (`DefWindowProcW`
  on `HTCAPTION` after `DragDetect`) when the system's "Show window contents
  while dragging" setting is enabled; when that setting is off (the native
  loop only draws an outline) a capture-driven loop moves the host window live
  with the same offset behavior. A click without drag, a double-click and
  right/middle clicks are forwarded to the guest. The move only moves the host
  window: the guest window stays in place and the per-surface host offset is
  updated from `WM_MOVE`, so owned sheets and popups follow their owner across
  monitors (including negative multi-monitor coordinates) without a synthetic
  guest title-bar drag. Title-bar and border interactions activate the host
  window first so it stays above foreign windows on the second monitor. The
  initial position is clamped into the primary work area.
- On Windows, App windows also resize from their host edges and corners: edge
  bands and corner zones show the system resize cursors and a press starts
  Windows' native modal size loop (`WM_SYSCOMMAND`/`SC_SIZE`) for that edge or
  corner when full-window dragging is enabled, or a capture-driven live loop
  when it is off. Each `WM_SIZING` proposal (or its equivalent per-move proposal
  in the capture loop) is streamed to a synthetic guest pointer drag in absolute
  guest display points that starts at the clicked edge/corner position and
  follows the moved edges, so the guest window resizes live with the host
  rectangle. A window timer and `WM_SIZING` drain queued Present commands during
  the native modal loop. The previous surface buffer is drawn 1:1 anchored to
  the fixed edges and uncovered strips are filled with the window's dominant
  background colour (never stretched); once the guest bounds hold for about
  50 ms and a fresh RFB frame has arrived, the resized surface rebuilds its
  buffer from the new crop and streams live frames, while other surfaces stay
  frozen so stale master frames cannot leave ghost strips. When the drag ends
  the engine requests a full RFB refresh, the resized window keeps streaming
  while the background resync completes, and the host rectangle reconciles to
  the final guest bounds (preserving the per-surface offset), so an application
  minimum or maximum size or a guest display edge snaps the host window back.
- On Windows, the guest pointer keeps tracking the host cursor over the
  caption, border and corner hit zones too (`WM_NCMOUSEMOVE` is forwarded the
  same as client moves), so crossing window boundaries or corners does not
  freeze the pointer and then teleport it when a client area is re-entered.
- Zooming an App window (green button Option-click or title-bar double-click)
  anchors the zoomed host window at the work-area origin of the monitor it
  currently occupies instead of offsetting it by the guest window's old
  position; unzooming restores the previous offset when it is still known or
  keeps the window inside the current monitor. Guest-driven geometry changes
  (including zoom animations) are held until the bounds settle and a fresh full
  frame arrives, then all surfaces repaint from that frame so background
  windows never receive ghost copies of animation frames.
- On Windows, own surface windows are restacked only inside their z-order band
  below any foreign window above them (never above an active foreign app), and
  a just-focused window stays on top while guest stacking catches up.
- Closing a streamed app window through the host (taskbar Close, Alt+F4) sends
  a best-effort Cmd+W to the guest for application windows; the guest's red
  traffic-light close button is forwarded to the guest itself. The surface
  stays until the guest's window list no longer contains it. Hiding or
  minimizing the launcher window does not stop the Stream engine or its
  surfaces; exiting the launcher does (see *Session lifecycle*).

### Input and keymap

- Keyboard, pointer, wheel and focus events from streamed surfaces are sent to
  the guest QMP input queue at the highest priority, ahead of control and
  preview commands (see [ARCHITECTURE.md](ARCHITECTURE.md#stream-display-profile-and-host-application-windows)).
- The base modifier mapping follows the four `[keymap]` rows of `vm.toml`
  (`ctrl`, `alt`, `super_key`, `shift` mapped to Ctrl, Alt, Meta, Shift or
  None). The smart modifier policy maps host Ctrl to guest Cmd outside terminal
  applications, while known terminal bundles keep raw Ctrl, and is chosen from
  the focused host surface's application bundle (falling back to the guest
  frontmost app when the surface has no bundle). In App windows that Windows
  shortcut layout is always used (even if a Raw/Mac preset is configured for
  Mac mode), so Ctrl+C/V/X/A/Z and other Windows shortcuts act as Cmd shortcuts
  in macOS applications and the clipboard works normally. The host
  Windows/Super key and any keys held with it are not forwarded to the guest,
  so Windows key combinations stay with the host hotkeys instead of reaching
  the guest as Cmd shortcuts. Focusing an App window raises the guest window
  through a
  non-pointer `raise_window` job and a `RaiseWindow` engine effect (without
  moving the guest pointer) so keys typed right after switching reach that
  window; when the focused window is not the frontmost window of a multi-window
  app, the engine cycles the app's windows with `Cmd+`` (bounded) until that
  window is frontmost. The smart modifier context updates immediately from the
  focused surface. Custom smart settings and terminal lists are not exposed in
  Settings yet, and per-VM `[[keymap.bindings]]` plus the CLI `--keymap`
  override are not applied to streamed windows yet.
- Unicode text that the QMP key path cannot express is posted to the guest
  bridge's `POST /input/type` route (64 KiB limit) for the existing staged
  paste path.

### Pause, resume and idle power

- **Manual pause** (`stream pause`, **Pause now**) requires a `live` session
  and sends QMP `stop`. RFB update requests are disabled while paused and input
  is buffered (up to 32 events). Input received while paused wakes the guest
  and is delivered after the session is live again.
- **Manual resume** (`stream resume`, **Resume**) requires a paused session and
  sends QMP `cont`. The session enters `waking`, requests a full framebuffer
  update immediately (superseding an unanswered in-flight incremental request),
  and returns to `live` only after a full frame and a fresh signal from the
  guest window feed. A heartbeat is enough for the freshness check; a newer
  window snapshot sequence number is not required.
- **Guest-aware idle pause** is configured per VM by `[power]` in `vm.toml`
  (also editable in Settings → Power):

  ```toml
  [power]
  idle_pause = true              # pause the idle guest with QMP stop (default true)
  idle_pause_delay_secs = 300    # 60..=86400 seconds (default 300)
  hibernate_after_secs = 1800    # accepted by validation; ignored today (hibernation is unsupported)
  wake_on_input = true           # v0 always wakes on input (default true)
  ```

  The idle timer only counts while the guest is quiet by guest-aware signals:
  no visible app windows, no recent guest input, no running guest app jobs, no
  active installer/provision/migration and no active audio. Mac mode always
  counts as active. `[power]` applies to Stream sessions; the Window profile is
  unchanged. The hibernate tier is disabled in this release (`hibernate_after_ms`
  is not set), so `hibernate_after_secs` has no effect.
- **Suspend** (`vm suspend`) is refused while a Stream session is active: the
  GUI reports the `act-stream-suspend-refused` notice and the CLI/pipe refuses
  with `cannot suspend VM <vm> while its Stream session is active; stop the VM
  first`. Stream sessions do not create suspend snapshots.

### Suspend profile compatibility

Suspend records carry `display_profile` (`window` or `stream`); records written
before the field existed read as `window`. Resuming a snapshot under the other
profile is refused with `suspend snapshot was captured in <stored> profile; the
VM is configured for <current>`. App windows and Mac mode both belong to the
Stream profile, so switching between them needs no snapshot decision.

### Drag and drop

Streamed surfaces are real host drop targets on Windows, Linux X11 and Linux
Wayland: OLE drop targets on Windows, XDND version 5 on X11, and
`wl_data_device` offers on Wayland. Drag enter/over/leave/drop is converted into
the same host drag event the Window profile uses and handed to the existing
guest drag-in relay, which stages the files under `share/.drag-in/` and drives
the guest panel. The drop target answers copy only when the relay accepts and
offers copy only; a disabled `drop_to_guest` toggle disables the drop target.

Drag-out from the guest reuses the existing exchange under
`<portable>/drag-out/<vm>` and the native host drag path (OLE on Windows, XDND
version 5 on X11, `wl_data_source` on Wayland): the engine starts the host drag
for the staged items and reports `dropped` or `cancelled` back. The drag-in
relay, clipboard staging and drop rules are the same as in
[ARCHITECTURE.md](ARCHITECTURE.md#drag-and-drop).

### Clipboard sync

- The per-VM `[clipboard]` policy controls sync direction and kinds; text is
  on by default, files and images are opt-in.
- Clipboard sync is owned solely by the guest agent and guest bridge in both
  Window and Stream (`app_windows` / `mac_mode`). The launcher never passes
  QEMU clipboard plumbing in Window or Stream start arguments
  (`-object win32-clipboard`, `qemu-vdagent`, `virtserialport`, `spicevmc`, or
  clipboard-related `-device`/`-chardev` pairs). The Stream RFB client
  advertises only Raw, DesktopSize, ExtendedDesktopSize, AlphaCursor and
  RichCursor, never announces the extended-clipboard (`0xC0A1E5CE`) or
  ClipboardAvailability (`-318`) pseudo-encodings, and never sends
  `ClientCutText`; an incoming `ServerCutText` is surfaced only as a
  non-secret notice/log line and is never written to the host clipboard. Keep
  exactly one owner if an engine-side clipboard is adopted later; regression
  tests lock these invariants.
- Host capture retries a transiently busy or unreadable clipboard on the next
  tick without advancing the captured clipboard sequence; a settled absent
  format or empty read advances it. Typed file/image capture distinguishes an
  absent format (new sequence committed) from a busy clipboard (old sequence
  kept for retry), and stale text guards are cleared after a typed payload so
  text equal to an older copy is posted again.
- Guest files/image retries are bounded (three attempts with tick backoff) and
  end with a staged-fallback notice, so a stuck payload no longer blocks
  host-to-guest text with 409 conflicts. Repeated guest long-poll errors and
  post conflicts back off with a cap. Host text echoed back before its post
  reply is not written to the host clipboard again; sequence probes and capture
  rounds occupy separate slots with their own generations, so stale answers
  are ignored. Clipboard state resets when the active mirror changes, and a
  guest payload skipped by policy is offered again once the policy allows its
  kind.
- On Windows the clipboard lock is held only to copy raw bytes: formats are
  prechecked before opening, and DIB/PNG and file-list decoding runs after
  closing, reducing contention with other applications.
- In the guest the agent compares incoming host text with the actual
  pasteboard, writes its applied-id marker only after a confirmed apply or
  match, keeps a fresh guest copy whose upload failed and skips the host apply
  for that tick, detects file payloads (paths or file-url/native file-list
  types) even when files and images uploads are disabled so paths never upload
  as text, and re-evaluates text size eligibility every tick.
- Limits: clipboard sync follows the active mirror only (a non-active VM's
  bridge clipboard contour is not synchronized), files and images are read in
  separate platform calls, and an exotic file source that advertises neither
  paths nor the standard file types cannot be distinguished from text. Host
  clipboard capture and apply run in the launcher tick, so a VM started through
  the CLI headless path without the GUI only gets the guest-side bridge routes,
  not host clipboard sync.

### Guest app service and host app pipeline

App management runs end to end between the launcher, the guest bridge and the
guest agent:

- **Bridge job service.** Every launcher bridge session (GUI, CLI headless
  bridge and the `--serve-bridge` daemon) attaches a fresh in-memory
  `AppsJobService` with two independent channels: `/apps/poll|result` for the
  signed-in Aqua-session agent and `/apps/root/poll|result` for the root tools
  daemon. Jobs are allowlisted (`list_apps`, `launch`, `install`, `uninstall`,
  `raise_window`, `resize_window`, `shrink_preflight`, `shrink`; root-only
  `install_pkg`), strictly validated, lease-redelivered and idempotent, with
  the caps and error codes in
  [BRIDGE.md](BRIDGE.md#guest-app-jobs-apps-and-appsroot). Stopping a VM resets
  the service, clears the VM's `.apps-inbox` and forgets pending UI jobs.
- **Host registry and icons.** `vms/<vm>/runtime/apps.json` mirrors the guest
  list, records launcher-installed apps (`managed: true`, `source: installed`),
  and is the single source for the Apps page and the shortcuts card. PNG icons
  are cached under `runtime/app-icons/` and wrapped PNG-in-ICO under
  `vms/<vm>/app-icons/`. Installs staged by the launcher live in the guest
  share `.apps-inbox/<uuid>/<name>` and are cleaned on completion, at bridge
  start (older than 24 hours) and at VM stop.
- **Guest operations.** `list_apps` scans `/Applications`, `~/Applications`
  and the read-only system roots `/System/Applications`,
  `/System/Applications/Utilities` and
  `/System/Cryptexes/App/System/Applications` (one nested directory level,
  never inside a `.app`), deduplicating by bundle id and path in the order
  `/Applications` → `~/Applications` → system roots. System apps are mirrored
  with `managed: false`; they can be launched, opened and given host
  shortcuts, but installs and uninstalls are limited to `/Applications` and
  `~/Applications`. Uninstalling a system bundle returns `InvalidPath` with
  `detail.path`, the host path validators accept system roots read-only, and
  a forged `managed` system record is dropped when the registry loads.
  `.dmg`/`.app` installs run as the signed-in user (with `hdiutil`, `ditto`
  and ad-hoc signing); `.pkg` installs go through the root channel only when
  the package helper is enabled (`pkg_helper=1` in the root guest-tools
  configuration, written by the launcher from `VmConfig.pkg_helper` and the
  **Settings → App windows** toggle).
- **Actions.** Refresh/list, install (`.dmg`/`.pkg`/`.app`), open
  (`launch` by bundle id), show (`raise_window` by pid/window id), uninstall
  (only for managed entries) and shortcut management are driven from the Apps
  page and the CLI. One install/uninstall/refresh job is active per VM at a
  time; `launch` and `raise_window` are queued in order through the service.
  Running state and window ids come from the `/windows` feed. `--launch-app`
  and `--install-app` (and the `app` CLI commands) use the same pipeline.

### Disk hygiene and installer image cleanup

- **Compression on compaction.** The Snapshots card checkbox **Compress
  clusters (zstd)** (per run, not saved in `vm.toml`) or CLI
  `compact --compress` / `disk compact --compress` rewrites `disk.qcow2` with
  `qemu-img convert -c` and `compression_type=zstd` after the same host
  free-space preflight; the rewritten image still passes `qemu-img check` and
  the journaled swap, and the CLI JSON adds `"compressed"`.
- **Drive discard.** The engine drive keeps `discard=unmap` with
  `discard-no-unref=on` on NVMe/virtio qcow2 v3, and the Stream profile adds
  `detect-zeroes=on`.
- **Installer image removal** is opt-in only. Once macOS is installed the
  installer image is never deleted automatically: **Machines → Images →
  Remove installer image…** (destructive confirmation showing the freed size
  and the reinstall warning) or `installer remove --yes [--vm <name>]`
  deletes `installer.img`, detaches `installer_attached` and reports the freed
  bytes. It refuses a running VM and a suspend whose saved media includes the
  installer; a missing file counts as already removed. `--cli installer
  remove` without `--yes` exits 2 without touching anything.

### Session lifecycle

- **One Stream session per launcher process.** One VM owns the session; a
  second `stream start` for another VM is refused with `another Stream session
  is active (VM <name>); stop it before starting one for <vm>`. Each running
  VM still has its own guest bridge.
- **No adoption after a launcher restart.** Exiting the launcher shuts down the
  Stream engine, QMP multiplexer and guest bridge but leaves the VM process
  running. A later launcher session does not reattach a Stream
  engine to an already running VM: if the VM is still running, its bridge comes
  back but the Stream surfaces do not. `stream start` on a running VM without
  an active Stream session refuses with `VM <vm> is already running without an
  active Stream session (Window profile or adopted VM); stop it and run stream
  start again`. Stop the VM and start it in Stream again to resume the session;
  the guest state on disk is kept.
- **Stop paths clean up first.** `vm stop`, `vm force-stop`, `vm restart`,
  `vm delete`, a crashed VM (liveness watchdog) and the launcher exit path tear
  down the Stream engine and its QMP multiplexer before touching the VM, and
  remove the runtime files.
- **Status without a launcher** reads the runtime view and pidfile; a stopped VM
  reports `active: false, phase: stopped` with the view from `session.view`
  (or `default_view_mode` when absent).

## Current limitations

- **Preview status.** Windows Stream presentation has live verification; the
  Linux Wayland and X11 backends are implemented and selected from the session
  environment but their live verification on real Linux desktops is still
  pending.
- **Linux presentation limits.** Wayland has no global window positioning or
  stacking (`FocusLive`): the compositor decides placement, z-order and
  decorations, drag/resize is limited to the client-side zones described above,
  fractional scaling is not applied yet (MVP renders at scale 1), and window
  icons come from the compositor's `.desktop` mapping rather than `SetIcon`.
  X11 uses MIT-SHM 1.2+ with a core `PutImage` fallback, a 1-bit core cursor,
  a fixed `WM_CLASS`, no window icon, and no INCR/`XdndProxy` drag support.
- **App management live coverage.** Windows live checks covered `app sync`/
  `app list`, installing a `.app` bundle (CLI and the `--install-app` pipe
  path), opening an app (including a system app) and uninstalling a managed
  app against a signed-in guest, plus creating/removing a per-app Start menu
  shortcut and registering/removing the `.dmg`/`.pkg` and `.app` verb
  associations from Settings (registry and manifest checked). Real `.dmg` and
  `.pkg` installations, the package-helper `.pkg` flow, opening a shortcut and
  double-clicking an associated file end to end in Explorer, and Linux
  GNOME/`xdg-mime` shortcuts and associations are exercised by unit and
  platform tests only and still need live verification. One calculator launch
  by bundle id did not create a host window during the smoke run; whether that
  is app behavior was not confirmed.
- **App management limits.** Installs and uninstalls only manage bundles under
  `/Applications` and `~/Applications`; system apps are read-only (launch/open
  and shortcuts are allowed, uninstall returns `InvalidPath` with
  `detail.path`). `.pkg` installs need the opt-in package helper (off by
  default; the outdated-guest-tools warning key is not shown yet). Staging is
  capped at 32 GiB, 100,000 entries and depth 64 with a free-space margin of
  twice the size plus 1 GiB; there is no cancel of an in-flight staging or job
  (the staged copy is cleaned on completion or VM stop). On Windows internal
  `.app` symlinks are expanded while Unix keeps them. A host-path `.app`
  target in Windows form (`C:\...`) is rejected asynchronously by the guest
  launch job; use a bundle id or a guest path. For a non-active `--vm` only the
  registry, notice, log and tray badge update; the active Apps page shows no
  progress.
- **Shortcut and file-association limits.** Host shortcuts and `.dmg`/`.pkg`
  associations are owned manifest entries: foreign defaults and modified
  records are refused and never removed, and **Remove all** removes only owned
  entries. Windows registers per-user `HKCU\Software\Classes` only (the `.app`
  verb appears in the classic Explorer context menu, on Windows 11 under
  **Show more options**; `UserChoice` can keep a user's explicit default).
  Linux refuses to replace an existing default handler, requires
  `xdg-mime` and `update-mime-database`, does not restore a previous handler,
  and a PNG icon switch from installed to external requires removing the
  shortcut first. When an icon is missing the shortcut still works with the
  platform fallback icon (Windows `.lnk` default, Linux generic icon); a later
  **Repair** picks up an icon that appeared. AppImage and Nix-wrapper launches
  target the wrapper/AppImage path; cross-OS manifest records are
  shown as unavailable and left for their platform.
- **MCP tools follow the same GUI requirement as the CLI**: `stream_status`, `app_list` and `windows_list` work whenever the runtime files or guest bridge are reachable, while `stream_start`/`stream_view`/`stream_pause`/`stream_resume` and app install/open/remove/sync need a running launcher instance.
- **Disk hygiene limits.** Compressed compaction uses the conservative
  free-space preflight of the uncompressed path and needs room for a full
  second image plus the safety margin; the compression choice is per run and
  not saved. macOS has no user-space command to force APFS TRIM (`diskutil
  apfs` has no such verb; APFS trims automatically when a volume or device
  supports it), so the launcher offers only offline compaction/compression;
  the guest protocol retains reserved `shrink_preflight`/`shrink` operations
  that are not wired. `installer.img` removal is refused while a suspend
  snapshot references the installer, and removing it means a reinstall needs
  the installer again.
- **UI limits.** The Apps page is bound to the active VM; the display-profile
  conflict dialog for a suspend snapshot captured under the other profile is
  not implemented (the mismatch is reported only when resuming).
- **One Stream session per launcher**; no adoption of a running Stream VM after
  a launcher restart.
- **No passwordless auto-login**: after a cold boot sign in through the App
  windows **Sign in** desktop window (or switch to Mac mode), unless the VM was
  provisioned with automatic login.
- **Suspend and hibernation are unavailable** in the Stream profile; only the
  live App windows ↔ Mac mode switch is supported.
- **Windows App window limits.** Native dragging moves only the host window
  (a per-surface offset not reported to the guest): the guest window stays at
  its position, Mission Control and guest snaps still show the guest position,
  and a later guest geometry change moves the host window by the guest delta
  from where it was dragged; closing the window resets the offset. Guest pixels
  are only available where the guest compositor draws them in the full display
  frame: a part of a guest window that is covered by another guest window while
  the host moves the covering window away can remain black or stale until the
  guest repaints it, and a window area never exposed in the guest frame cannot
  be recovered (confirmed pixels of previously visible areas are retained and
  filled into covered parts). Host edge resizing follows the guest window
  through synthetic pointer drags; during the drag the frame stays 1:1 anchored
  to the fixed edges with the uncovered area filled from the window's dominant
  background colour, and live frames rebuild after the bounds hold briefly. If
  the grabbed edge is clipped or covered by another guest window, the guest
  window is at the screen's menu bar or dock boundary, or the guest application
  enforces its own minimum/maximum size, the host rectangle snaps back to the
  final guest bounds after the drag. Traffic-light centers are
  detected from saturated title-strip pixels: gray buttons on an inactive window
  of an inset style (such as Finder) fall back to the standard centers, so a
  first click in such a window's button cluster activates the window and is
  swallowed until the colored title strip is detected (the next click zooms);
  zoom clicks are deferred about 160 ms so activation reaches the guest first.
  Rounded corners use a window region without anti-aliasing or pixel alpha.
  Pixels are 1:1 in host logical pixels at 100% DPI; on HiDPI the host scales
  the window, a guest framebuffer density other than 1 differs in density, and
  host geometry is still taken once for the primary monitor, so dragging to a
  monitor with a different DPI can produce scale or offset mismatches until
  per-monitor DPI handling lands. Closing a streamed app window through the host
  is best-effort Cmd+W.
- **Clipboard limits.** Clipboard sync follows the active mirror only (a
  non-active VM's bridge clipboard contour is not synchronized); files and
  images are read in separate platform calls; a copied file under a text-only
  policy shows one rejection notice; an exotic file source without paths or
  standard file types cannot be told apart from text.
- **No native tray notifications**: `--launch-app` outcomes that need attention
  use the tray red-dot badge, tooltip suffix, status notice and log line
  instead of an OS notification.
- `headless_max_res` is accepted, validated and editable in Settings
  (640..=5120 by 360..=2160, default 1920x1080), and every Stream start passes
  it as the per-launch `REIMS_VGPU_HEADLESS_MODE=<W>x<H>` environment pair: the
  configured guest resolution is capped without enlarging a smaller one, and
  larger resolutions are clamped while preserving their shape. The override is
  read by the `master`/`development` fork engines and the `patched` queue's
  headless-mode patch; engines that ignore the variable keep their configured
  guest resolution as before. Window-profile starts are unchanged.
- Custom smart-modifier settings and terminal lists, per-VM key bindings and
  the CLI `--keymap` override are not applied to streamed windows yet.
- Window titles require Screen Recording permission in the guest; without it
  windows are labeled by application name.
- **Best-effort launch hand-off on other VMs.** `--vm <name>` can start and
  attach a non-active VM's Stream session, but the Apps page and window focus
  still show the active VM; a Window-profile request for a non-active VM opens
  the window without switching the page.

See [TROUBLESHOOTING.md](TROUBLESHOOTING.md#app-windows-and-stream-mode) for
common failures, [ARCHITECTURE.md](ARCHITECTURE.md#stream-display-profile-and-host-application-windows)
for the runtime design and [BRIDGE.md](BRIDGE.md#guest-window-feed-windows) for
the `/windows` feed and the [guest app jobs](BRIDGE.md#guest-app-jobs-apps-and-appsroot)
protocol.
