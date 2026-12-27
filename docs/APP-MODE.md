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
| Windows x64 host | Available as a preview through the CLI; native Win32 surfaces, input, drag-in/out, pause/resume and view switching are implemented. |
| Linux x86-64 host | **Planned / in progress.** Linux Wayland and X11 presentation backends are being added; the launcher currently has no Linux presentation backend, so starting a Stream session on Linux is refused. Use the Window profile there for now. |
| UI controls | **Planned.** An Apps page, a view/profile picker, a Stream status panel and power settings cards are not shipped yet; the CLI below is the supported surface. |
| Guest app management | **Planned.** Starting, installing, uninstalling or resizing guest apps from the host is not available yet. |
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
  `stream pause` and `stream resume` are answered by the running launcher over
  the single-instance pipe, because that process owns the Stream session.
  `stream status` also works without the launcher and reads the on-disk state.
- **A host presentation backend.** Only Windows (Win32) has one today. Bundled
  QEMU supports VNC over an AF_UNIX socket on both hosts; VNC is protected by a
  per-launch password and only listens on that socket (or a loopback port in
  the reserved fallback form).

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
cleans the runtime files again.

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
| `apps.json`, `app-icons/` | Reserved for the planned guest app library. | Preserved across stops and runtime cleanup. |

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
- The host geometry comes from the primary monitor's work area; the desktop is
  mirrored to host logical pixels (fit scaling), and surfaces follow the
  guest's window stacking order.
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
  bundles keep Ctrl. Custom smart settings and terminal lists are planned with
  the UI, and per-VM `[[keymap.bindings]]` plus the CLI `--keymap` override are
  not applied to streamed windows yet.
- Unicode text that the QMP key path cannot express is posted to the guest
  bridge's `POST /input/type` route (64 KiB limit) for the existing staged
  paste path.

### Pause, resume and idle power

- **Manual pause** (`stream pause`) requires a `live` session and sends QMP
  `stop`. RFB update requests are disabled while paused and input is buffered
  (up to 32 events). Input received while paused wakes the guest and is
  delivered after the session is live again.
- **Manual resume** (`stream resume`) requires a paused session and sends QMP
  `cont`. The session enters `waking`, requests a full framebuffer update
  immediately (superseding an unanswered in-flight incremental request), and
  returns to `live` only after a full frame and a fresh signal from the guest
  window feed. A heartbeat is enough for the freshness check; a newer window
  snapshot sequence number is not required.
- **Guest-aware idle pause** is configured per VM by `[power]` in `vm.toml`:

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

Streamed surfaces are real host drop targets. On Windows each surface is an OLE
drop target: drag enter/over/leave/drop from Explorer is converted into the
same host drag event the Window profile uses and handed to the existing guest
drag-in relay, which stages the files under `share/.drag-in/` and drives the
guest panel. The drop target answers copy only when the relay accepts and
offers copy only; a disabled `drop_to_guest` toggle disables the drop target.

Drag-out from the guest reuses the existing exchange under
`<portable>/drag-out/<vm>` and the native host drag path: the engine starts the
host drag for the staged items and reports `dropped` or `cancelled` back. The
drag-in relay, clipboard staging and drop rules are the same as in
[ARCHITECTURE.md](ARCHITECTURE.md#drag-and-drop).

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

- Host presentation is Windows-only. Linux Wayland and X11 backends are
  planned/in progress and not usable yet; Stream starts on Linux are refused.
- UI controls (Apps page, view/profile picker, Stream status and power cards)
  and MCP tools are not shipped yet; the CLI is the supported surface.
- Guest app management (launch, install, uninstall, resize) is planned; no
  `/apps/*` routes or app library exist yet.
- One Stream session per launcher; no adoption of a running Stream VM after a
  launcher restart.
- No auto-login: sign in through Mac mode or a streamed window after a cold
  boot.
- Suspend and hibernation are unavailable in the Stream profile; only the live
  App windows ↔ Mac mode switch is supported.
- Resizing or moving a streamed window is not emulated to the guest: the
  surface returns to the guest-reported bounds and the change is logged.
  Bidirectional window resize is planned.
- `headless_max_res` is accepted and validated in `vm.toml` (640..=5120 by
  360..=2160, default 1920x1080), but the launcher does not pass a per-start
  headless size override yet.
- Custom smart-modifier settings, terminal bundles, per-VM key bindings and the
  CLI `--keymap` override are not applied to streamed windows yet.
- Window titles require Screen Recording permission in the guest; without it
  windows are labeled by application name.

See [TROUBLESHOOTING.md](TROUBLESHOOTING.md#app-windows-and-stream-mode) for
common failures, [ARCHITECTURE.md](ARCHITECTURE.md#stream-display-profile-and-host-application-windows)
for the runtime design and [BRIDGE.md](BRIDGE.md#guest-window-feed-windows) for
the `/windows` feed.
