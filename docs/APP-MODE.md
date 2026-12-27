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
| Windows x64 host | Preview. Native Win32 surfaces, input, drag-in/out, pause/resume and live view switching are implemented; controlled from the CLI and the Apps page. |
| Linux x86-64 host | Preview implementation. Native presentation backends are implemented and selected from the session environment: Wayland when `WAYLAND_DISPLAY` names a session (`xdg_toplevel` surfaces, `FocusLive` geometry policy) or X11 when only `DISPLAY` is set (MIT-SHM surfaces with a `PutImage` fallback, `Mirror` geometry policy). Live verification on real Linux desktops is still pending. |
| UI controls | Shipped. The Apps page shows the Stream session status, the Window / App windows / Mac mode view control, gate cards and the app library shell; Settings has **App windows** and **Power** cards; profile changes that need a restart are confirmed in a dialog. |
| Guest app management | **Partly implemented; host wiring pending.** The guest bridge and guest agent implement allowlisted app jobs (`/apps/*`, `/apps/root/*`) and the root package helper, but the launcher does not attach the job service or an app registry yet. The Apps page library therefore stays in its loading skeleton, Refresh and Install report that the service is not connected, tile actions are disabled, and `--launch-app` ends with a "not wired" notice without opening the app. |
| MCP tools | **Planned.** No MCP tools for the Stream profile or the guest window feed exist yet. |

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
- **A signed-in macOS Aqua session.** There is no auto-login yet. A cold boot
  shows the macOS login screen in Mac mode; the guest window helper and agent
  report windows only after a user signs in. Without an Aqua session the Stream
  session reports `degraded:no_aqua_session` / `waiting_for_login` after about
  15 seconds and App windows stays empty until sign-in. Sign in through a
  streamed window (Mac mode is the easiest) and the session moves to `live` by
  itself.
- **A running Reims Studio instance.** `stream start`, `stream view`,
  `stream pause`, `stream resume` and `--launch-app` are answered by the running
  launcher over the single-instance pipe, because that process owns the Stream
  session. `stream status` also works without the launcher and reads the
  on-disk state. With no running instance, `--launch-app` starts one hidden in
  the tray with the launch pending.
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
the global `--portable <dir>` option where needed.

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

## Launching an app (`--launch-app`) and tray attention

`--launch-app <target>` asks a running Reims Studio to open an app in a VM's
App windows. `<target>` is either a bundle identifier (`com.apple.Safari`, up
to 128 bytes) or an absolute `.app` path (`/Applications/Safari.app`, up to
1024 bytes, no control characters). `--vm <name>` picks the VM folder; without
it the active VM is used.

```bash
reims-studio --launch-app com.apple.Safari
reims-studio --launch-app /Applications/Notes.app --vm macos-tahoe
reims-studio --tray --portable "D:\ReimsStudio"
```

- `--tray` is the hidden tray start, the same as `--background`; a second
  `--background`/`--tray` launch against a running instance exits silently
  without focusing it. `--launch-app` implies a hidden tray start (if the tray
  is unavailable the window stays visible on the Apps page).
- `--portable <dir>` on these GUI launches selects the portable folder before
  the portable root or pipe endpoint is resolved, so the request reaches the
  instance for that folder.
- `--launch-app` cannot be combined with `--start-vm`; `--vm` requires
  `--launch-app`; repeated `--launch-app`, `--vm` or `--portable` and the GUI
  flags mixed with `--cli`/`--mcp`/`--check`/`--e2e`/`--help` are usage errors.
- With a running instance, the launcher sends a protocol-v4 `launch_app`
  request over the single-instance pipe and exits without starting the UI: it
  prints `Opening <target> in VM <vm>` and exits 0 when accepted, or prints the
  refusal and exits 1 (code 2 for a missing or invalid target, code 1 for an
  unknown VM). Older v1–v3 pipe requests still decode unchanged.
- With no running instance, the launcher starts hidden in the tray with the
  launch pending.

The pending flow is one active request with a small queue behind it:

| Situation when the request is handled | Result |
|---|---|
| Unknown VM folder, invalid target | Failure notice, log line, tray attention badge. |
| Engine without `window-stream` | Failure notice, log line, tray attention badge. |
| VM hibernated (sealed suspend state, not running) | Failure notice; Stream cannot wake a Window-profile suspend snapshot. |
| VM running in the Window profile (no Stream session in this launcher) | `stream-launch-needs-stream-profile` notice and log line, tray attention badge, window opened on the Apps page for the active VM; the VM is never restarted silently. |
| VM stopped | Starts the VM in the Stream profile in App windows for this request only (`vm.toml` is unchanged), attaches the session and waits for `live`. |
| Stream session running in Mac mode | Switches the live view to App windows, then waits for `live`. |
| Stream session live in App windows | Hands the launch to the app service. |
| Stream session paused | Wakes the session once, then waits for `live`. |
| Stream session still starting, connecting, syncing, waking or waiting for a fresh window feed | Waits until `live`, bounded by a 240 s budget for the whole flow. |
| Guest sits at the macOS login screen (`waiting_for_login` / no Aqua session) | Failure notice and log line, tray attention badge; the window is not opened (a cold start with no tray stays visible on the Apps page). |
| Other Stream failure, start failure, timeout, or more than four queued launches | Failure notice (`stream-launch-*` key) and log line, tray attention badge. |
| Same VM and target already active or queued, or submitted within 3 s | Duplicate is ignored; no second job is started. |

The actual guest launch is behind a narrow hand-off that is not connected in
this build: once the VM is `live` in App windows, the launcher reports
`stream-launch-app-not-wired` in the status line and log and does not send
anything to the guest. Wiring the app service replaces that hand-off without
changing the flow.

There are no native tray notification popups in the current tray stack, so
outcomes that need the user set a red dot badge on the tray icon and append
`Action needed` to the tooltip, in addition to the localized status notice and
log line. Opening the launcher window clears the badge. Successful hand-offs
and the temporary "not wired" result do not raise the badge.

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
  load-failure state, and app tiles with icon or placeholder, name, version,
  Running / Installing / Failed badges, open-window count, inline error with
  **Dismiss**, and **Open** / **Show** / **Uninstall…** buttons. The app
  registry is not connected yet: the list stays in its loading skeleton, tile
  actions are disabled with a "service not connected" tooltip, **Refresh**
  reports `apps-refresh-not-connected`, and **Install…** opens a native file
  picker filtered to `.dmg` and `.pkg` and then reports
  `apps-install-not-connected` without sending the file to the VM. The empty,
  search, error and tile states are ready for the registry wiring.
- **Settings → App windows** card: preferred view at start (three-way tabs),
  maximum headless resolution (`1280×720`, `1600×900`, `1920×1080`,
  `2560×1440`, `3840×2160`, or a saved non-standard value), a running-profile
  restart hint, and the engine's `window-stream` capability row. Changes save
  immediately into `vm.toml` (`default_view_mode`, `headless_max_res`) and are
  validated before writing.
- **Settings → Power** card: the idle pause toggle, idle delay (`1`, `5`, `10`,
  `30` or `60` minutes, or a saved value), a disabled always-on wake-on-input
  row with its explanation, and a scope note. Changes save immediately into
  the `[power]` table of `vm.toml`.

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
| `apps.json`, `app-icons/` | Reserved for the guest app library and icon cache; the launcher does not write them yet. | Preserved across stops and runtime cleanup. |

`cleanup_stream_runtime` removes `stream.endpoint`, `stream.password`,
`session.view` and the VNC socket (including a published socket path) on
`vm stop`, force-stop, restart, delete, launcher exit and failed starts; it
leaves `apps.json` and `app-icons/` alone.

## Behavior

### Views and presentation

- **App windows** creates one native host window per visible guest application
  window, with a separate surface for the menu bar strip and owned surfaces
  for sheets and popups. Window titles appear when macOS grants Screen
  Recording permission; otherwise windows are identified by application name.
- **Mac mode** presents the full guest display in one native window, including
  the login screen before a user signs in.
- A view switch reconfigures the presented surfaces in place without
  restarting QEMU, resetting the QMP multiplexer or reconnecting RFB.
- On Windows and Linux X11 (`Mirror` geometry policy), host geometry comes from
  the primary monitor's work area; the desktop is mirrored to host logical
  pixels (fit scaling), and surfaces follow the guest's window stacking order.
- On Linux Wayland (`FocusLive` geometry policy) the compositor owns window
  placement and stacking: there are no global coordinates, and Host windows are
  `xdg_toplevel` surfaces with no host-drawn frame. Dragging an app window is
  done on the client-side title strip after its top-left 80 px (traffic-light
  zone); the outer 6 px edges and corners resize; sheets move by their title
  strip. Mac mode, popups and the menu bar strip have no host drag/resize zone
  (compositor shortcuts such as Super+drag may move them). Focus and raise use
  the compositor's activation protocol when it is available.
- Closing a streamed app window with the window close button sends a
  best-effort Cmd+W to the guest for application windows; the surface stays
  until the guest's window list no longer contains it. Hiding or minimizing
  the launcher window does not stop the Stream engine or its surfaces; exiting
  the launcher does (see *Session lifecycle*).

### Input and keymap

- Keyboard, pointer, wheel and focus events from streamed surfaces are sent to
  the guest QMP input queue at the highest priority, ahead of control and
  preview commands (see [ARCHITECTURE.md](ARCHITECTURE.md#stream-display-profile-and-host-application-windows)).
- The base modifier mapping follows the four `[keymap]` rows of `vm.toml`
  (`ctrl`, `alt`, `super_key`, `shift` mapped to Ctrl, Alt, Meta, Shift or
  None). The smart modifier policy is currently fixed to the default: host Ctrl
  acts as guest Cmd outside terminal applications, while known terminal
  bundles keep Ctrl. Custom smart settings and terminal lists are not exposed
  in Settings yet, and per-VM `[[keymap.bindings]]` plus the CLI `--keymap`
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

### Guest app service

The guest bridge and guest agent carry the guest side of app management: two
in-memory job channels (`/apps/poll|result` for the signed-in Aqua-session
agent and `/apps/root/poll|result` for the root tools daemon), an allowlisted
operation set (`list_apps`, `launch`, `install`, `uninstall`, `raise_window`,
`resize_window`, `shrink_preflight`, `shrink`; root-only `install_pkg`), a
Mach-O/FAT architecture parser, `.apps-inbox` staging validation and an opt-in
root package helper (`pkg_helper=1` in the root tools conf). The launcher
does not attach this service to its bridge sessions or own an app registry yet:
in the shipped launcher the routes answer `503` until the app wiring lands, the
Apps page library stays on its skeleton, and the `--launch-app` hand-off
reports `stream-launch-app-not-wired`. The wire contract is in
[BRIDGE.md](BRIDGE.md#guest-app-jobs-apps-and-appsroot).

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
- **Guest app management is not wired to the launcher yet.** The guest-side
  job service and agent worker exist, but the launcher does not attach the
  bridge job service or maintain an app registry: the Apps page library shows
  its loading skeleton, **Install…**, **Refresh** and tile actions are
  placeholders, `--launch-app` reports `stream-launch-app-not-wired`, and
  `apps.json` / `app-icons/` stay reserved. `VmConfig.pkg_helper` exists and
  defaults off; the root conf `pkg_helper=1` opt-in is not written by the
  launcher yet.
- **No MCP tools** for Stream or guest apps yet.
- **UI limits.** The Apps page is bound to the active VM; the app-grid states
  for a populated library are ready but unfed; the display-profile conflict
  dialog for a suspend snapshot captured under the other profile is not
  implemented (the mismatch is reported only when resuming).
- **One Stream session per launcher**; no adoption of a running Stream VM after
  a launcher restart.
- **No auto-login**: sign in through Mac mode or a streamed window after a cold
  boot.
- **Suspend and hibernation are unavailable** in the Stream profile; only the
  live App windows ↔ Mac mode switch is supported.
- **Resizing or moving a streamed window is not mirrored back to the guest**:
  host surfaces follow guest-reported bounds and a host-side user move/resize
  is logged; bidirectional window resize is planned. On Windows, closing a
  streamed app window is best-effort Cmd+W.
- **No native tray notifications**: `--launch-app` outcomes that need attention
  use the tray red-dot badge, tooltip suffix, status notice and log line
  instead of an OS notification.
- `headless_max_res` is accepted, validated and editable in Settings
  (640..=5120 by 360..=2160, default 1920x1080), but the launcher does not pass
  a per-start headless size override yet.
- Custom smart-modifier settings, terminal bundles, per-VM key bindings and the
  CLI `--keymap` override are not applied to streamed windows yet.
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
