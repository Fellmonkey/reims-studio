# Bridge networking (packetbridge)

The guest's main NIC has three modes, stored per VM in `vm.toml` under
`[network]` (`mode = "nat" | "bridge" | "off"`, plus `uplink_guid` /
`uplink_name` for bridge mode and the generated `mgmt_mac`). A config
without a `[network]` table is NAT. The packet data path differs per
operating system; the management link does not.

| Mode | Windows | Linux |
|---|---|---|
| `nat` (default) | QEMU user networking (SLIRP `10.0.2.15`); host port `forwards` terminate on the tool's own user netdev | same |
| `bridge` | TAP uplink: QEMU `tap` netdev directly on the TAP-Windows adapter (bridged to the physical adapter in Windows; no hub). Physical uplink: user-space Ethernet bridge in the launcher (`reims-packetbridge`) — QEMU's main NIC is a `stream` netdev on an AF_UNIX chardev, frames are captured through Npcap and translated to/from the guest MAC | Kernel TAP: the main NIC is a `tap` netdev on a per-VM TAP device enslaved to a host bridge (`reimsbr0` by default, or the bridge the user picked as uplink); no capture stack runs |
| `off` | No main NIC at all; only the management NIC (below) connects the guest to the launcher | same |

In **bridge** and **off** modes a second, management NIC is always
present, so the guest bridge (clipboard, file portal, shared folder —
see [ARCHITECTURE.md](ARCHITECTURE.md)) stays reachable even with the
main NIC bridged to the LAN or absent entirely. In NAT mode there is no
management NIC; the SLIRP gateway `10.0.2.2` carries the bridge traffic.

## Management NIC

Bridge/off VMs get a second `virtio-net-pci` device on its own QEMU
`user` netdev (`reimstools-net`) on a dedicated SLIRP subnet
(`net=10.222.0.0/24`, `host=10.222.0.2`, `dhcpstart=10.222.0.15`),
with a stable management MAC (`52:54:00:xx:xx:xx`) minted and
persisted into `vm.toml` at the first bridge/off start (never in
NAT mode, never minted by `VmConfig::new`). A `guestfwd` rule maps
guest connections to `10.222.0.2:<bridge_port>` onto the launcher's
guest-bridge server at `127.0.0.1:<bridge_port>` over a socket
chardev (with reconnect, because the server starts around the same
pipe-driven VM start), so the portal is reachable on-link via the
management NIC in every mode. That `guestfwd` rule is the management
link the guest tools use.

No `filter-redirector` sits on this netdev: every redirector wiring
tried on the engine QEMU fork starved SLIRP DHCP, so the plain `user`
netdev is what runs.

## Guest bridge HTTP portal

The guest bridge is the launcher's HTTP portal on loopback; the
management link above is how the guest reaches it. Its request rules are
strict:

- Bodies must be framed by `Content-Length`. Every request carrying a
  `Transfer-Encoding` header is refused with `400 Bad Request`, whatever
  its method or path, even when a `Content-Length` is also present:
  transfer codings are not implemented, and a chunked PUT would otherwise
  overwrite its target with an empty file.
- WebDAV segments ending in a dot or a space are refused with
  `400 Bad Request` on every host, under `/dav/...` and `/davf/<id>/...`
  alike. The check runs on the decoded segment, so `%20` counts. Windows
  strips both characters when opening a name, so `foo.` and `foo ` would
  silently alias `foo` and bypass a lock keyed on the spelled form.
- `GET /bootstrap` serves `install.sh`, which embeds the bridge bearer
  token. When an install secret is configured it requires
  `?secret=<secret>` and answers `401 Unauthorized` otherwise. The GUI
  bridge and the persistent headless daemon always configure one, derived
  from that VM's bridge token and included in the bootstrap command the GUI
  or `guest status` shows. The ephemeral autoinstall bridge configures a
  random unprinted one, so the route stays closed during Recovery. Only a
  standalone bridge built without an install secret serves it publicly.
- `GET /tools/<name>` serves the guest-tools payload (agent, helpers,
  version manifest, static LaunchAgent, conf, install and DNS scripts)
  behind the same bearer token as the rest of the guest routes. The
  payload lives in `<portable>/guest-tools/<vm>/`, a host-only directory
  **outside** every shared folder: the guest can write the share
  (`POST /files`, DAV `PUT`) but never the tools it is asked to run. A
  mount or share root overlapping `<portable>/guest-tools` (including a
  sibling VM's payload) is refused, so no payload is reachable through a
  DAV alias either.
- With the VM's guest-tools switch off, `/bootstrap` and `/tools/...`
  answer `403 Forbidden` (`guest tools disabled`) and no payload is
  served; nothing already installed in the guest is uninstalled. The
  switch is `guest_tools` in `vm.toml`, on by default, and is shared with
  the running bridge through a live handle so toggling it takes effect
  without restarting the VM.
- `/tools/guest-agent.version`, `/tools/guest-tools.conf` and
  `/tools/guest-tools-daemon.conf` also accept the bounded list of
  previously valid tokens recorded in `vms/<name>/bridge.previous-tokens`
  after a `bridge.token` rotation. That lets the root daemon and user agent
  verify and fetch the conf carrying the current token and migrate
  automatically; no other route accepts an old token.
- `POST /host-drag` authorizes with the per-VM host-drag token
  (`host-drag.token`) only, never the guest bridge token: it accepts the live
  enter/over/leave/drop events from the engine's live drop target (OLE on
  Windows, XDND on Linux X11, `wl_data_device` on Linux Wayland) and answers a
  drop with the guest's effect. Without a configured drag token or drag-in
  relay it answers `503 Service Unavailable`. The guest's `GET /drag-in/poll`
  (the agent's longpoll for drag-in commands) and `POST /drag-in/event` (the
  agent's ready/started/ended/failed reports) stay behind the bridge bearer
  token and answer `503` when the relay is disabled.
- `POST /windows` and `GET /windows` carry the guest window feed and take the
  bridge bearer token; see [Guest window feed](#guest-window-feed-windows).
  The legacy `POST`/`GET /active-window` routes remain for the dashboard's
  frontmost-app report.
- `GET /apps/poll`, `POST /apps/result`, `GET /apps/root/poll` and
  `POST /apps/root/result` are the allowlisted guest app-job channels, behind
  the bridge bearer token; see [Guest app jobs](#guest-app-jobs-apps-and-appsroot).
  When no app-jobs service is attached to the bridge session they answer
  `503 Service Unavailable` (`apps jobs disabled`).
- `GET /health` and `GET /reims-install` stay public. The first is a
  liveness probe; the second is the Recovery-phase script and carries no
  secrets.

The bridge also listens on every port recorded in the bounded
`legacy_port=` history of `guest-tools.conf` (and `guest-tools-daemon.conf`),
and the management NIC maps them too, so consecutive bridge-port changes
cannot strand an installed agent or root daemon: it reaches the bridge on
any port it still dials, reconciles its conf to the new one and restarts.
Every running VM owns a stable per-VM port persisted in
`vms/<name>/bridge.port`: the first (legacy) VM keeps `settings.bridge_port`
so installed guests are not stranded, and additional VMs get collision-free
ports avoiding the QMP port, user `forwards` and every other VM's current or
legacy agent ports. GUI sessions run one bridge per live VM; CLI-started VMs
(`vm create --start`, `vm start`, `vm restart`, `vm resume`) spawn a detached
`--serve-bridge` daemon holding an OS file lock on `vms/<name>/`, which exits
on the VM's stop marker, QEMU exit or when a GUI takes over the port. An
ephemeral headless bridge is still used only for the duration of the
autoinstall worker.

## Guest window feed (`/windows`)

The guest agent's window helper (`wingeom` v2) prints newline-delimited JSON
from the user's Aqua session and the agent posts each message to the bridge.
Both routes require the bridge bearer token, like the rest of the guest portal.

- `POST /windows` takes one v2 JSON message per request with a
  `Content-Length` body of at most **256 KiB**:
  - `hello` announces a helper instance (`inst`, `arch`, `seq`); it updates
    liveness and the expected sequence for a new instance without changing the
    window list.
  - `snap` is a full snapshot (`inst`, `seq`, `t`, `disp`, `scale`,
    `front_pid`, `sr`, optional `menubar`, `windows`); a snapshot from a new
    `inst` becomes the new base, and for the current instance a snapshot is
    accepted when `seq > last_seq`.
  - `delta` carries `del`, `put`, optional `order` and header updates; it is
    accepted only when `seq == last_seq + 1` and a base snapshot exists, must
    list every live window id in `order` exactly once, and assigns `z` from the
    order.
  - `hb` is a heartbeat (`inst`, `seq`): it refreshes liveness and the feed
    revision without changing the window snapshot.
  - `activate`, `launch`, `terminate` and `space` are NSWorkspace events; they
    advance `seq`/liveness and bump the feed revision without mutating the
    snapshot (the next snapshot or delta carries the updated windows).
  A message with `seq <= last_seq` for the current instance is an idempotent
  duplicate (`204`, no state change). A delta with a sequence gap answers
  `409 Conflict` with `{"error":"seq_gap"}`, and any non-snapshot message from
  a new instance answers `409 Conflict` with `{"error":"need_snap"}`; both
  leave the snapshot unchanged, and the helper recovers with its periodic
  snapshot (at least every 30 s). Other responses: `204 No Content` on
  acceptance, `400 Bad Request` (`bad json` or `invalid`), `401 Unauthorized`,
  `413 Payload Too Large`, and `503 Service Unavailable` when the bridge has no
  configured feed.
- `GET /windows` serves the latest merged snapshot as JSON:
  `{v, inst, seq, t, disp, scale, front_pid, sr, menubar, windows, stale,
  age_ms, revision}`, normalised so each window's `z` equals its index in
  `windows`. `t` is the guest time of the last snapshot or delta; `age_ms` is
  measured from the last accepted message of any kind (including heartbeats);
  `stale` is true when `age_ms > 3000`, with at most 3 seconds considered
  fresh. Before any snapshot has been accepted the route answers `404 Not
  Found` (`not reported`); without a feed it answers `503`.
- `reims_guest_bridge::WindowsFeed` owns the merged state and a
  `tokio::sync::watch` view (`WindowsFeedView`: `revision`, latest snapshot,
  `last_rx_unix_ms`, last event) for in-process consumers. Every guest bridge
  (GUI, the detached headless daemon and `--serve-bridge`) attaches one, so
  the Stream engine watches it and `GET /windows` works from the CLI too.
- The legacy `/active-window` pair remains: `POST /active-window` stores the
  agent's compact frontmost-app/window summary (or an older v1 helper line)
  and `GET /active-window` serves it to the dashboard's Network section. A v2
  helper posts to both routes: full snapshots, deltas, heartbeats and events
  to `/windows`, and the compact summary to `/active-window` only when it
  changes.

## Guest app jobs (`/apps/*` and `/apps/root/*`)

The guest bridge carries two independent in-memory app-job channels: the
**user** channel, executed by the signed-in Aqua-session guest agent, and the
narrow **root** channel, executed only by the opt-in package helper inside the
root guest-tools daemon. The host enqueues validated jobs, the guest long-polls
for one job at a time, and the guest posts exactly one result per job id with
lease-based redelivery and idempotent result acceptance.

Queues, leases and history live in an `AppsJobService` attached to one bridge
session (`BridgeConfig::with_apps_jobs`); they are memory-only and disappear
when the bridge session ends, so the host creates a fresh service per session.
The launcher attaches a fresh service to every bridge session it serves (GUI
sessions, headless CLI-started bridges and the `--serve-bridge` daemon) and
resets/forgets it when the VM stops. A bridge constructed without a service
still answers every `/apps/*` and `/apps/root/*` route `503 Service Unavailable`
with body `apps jobs disabled`; the guest agent worker and root helper back
off on `503`/`404`. All four routes require the bridge bearer token
(`401 Unauthorized` otherwise).

| Route | Behavior |
|---|---|
| `GET /apps/poll?agent=<id>&wait=<secs>` | User-channel long poll. `agent` is mandatory: 1–32 characters of `[A-Za-z0-9_-]`, else `400 Bad Request` (`missing agent` / `bad agent`). `wait` defaults to 25 s and is clamped to 1–30 s (a non-numeric value falls back to 25). Returns `200 OK` (`application/json`) with one job envelope, or `204 No Content` when the wait expires. |
| `POST /apps/result` | User-channel result. Accepts one result envelope up to **4 MiB** (`413 Payload Too Large` beyond that). Answers `204 No Content` on first acceptance and on an identical replay, `409 Conflict` with `{"error":"already_finished"}` when a different result arrives for a finished job, `410 Gone` with `{"error":"unknown_job"}` for an unknown, expired or other-channel id, and `400 Bad Request` for malformed or out-of-limit envelopes. |
| `GET /apps/root/poll?agent=<id>&wait=<secs>` | Root-channel long poll; same query rules and responses as `/apps/poll`. The root daemon uses `agent=guest-tools-daemon`. |
| `POST /apps/root/result` | Root-channel result; same body limit and responses as `/apps/result`. A successful root result must include `"elevation":"root_helper"` in its result object, otherwise it is rejected as invalid (`400`). |

**Job envelope** delivered by a poll (`v` is `1`, `id` is a lowercase UUID v4
generated by the host, `ttl_ms` is the job lifetime from creation and
`lease_ms = min(ttl_ms, 30000)`):

```json
{"v":1,"id":"6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70","op":"launch",
 "args":{"bundle":"com.apple.Safari"},"ttl_ms":15000,"lease_ms":15000,
 "created_ms":1798358400000}
```

A job is redelivered with the same id after its lease expires until its TTL
expires; when the TTL expires the job becomes a timed-out history entry
(waiting hosts observe a timeout and later results answer `410`). A channel
holds at most 16 unfinished jobs and keeps 64 completed or expired history
entries for 10 minutes. `ttl_ms` may be supplied by the host in `1..=600000`;
otherwise the operation default applies. The serialized job body is capped at
64 KiB. Argument schemas are strict (`deny_unknown_fields`).

**Result envelope** (`v` is `1`; exactly one of `result` or `error` matches
`ok`):

```json
{"v":1,"id":"6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70","ok":true,
 "result":{"pid":1234}}
```

```json
{"v":1,"id":"6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70","ok":false,
 "error":{"code":"NotFound","message":"app bundle not found"}}
```

Limits: the result object for every operation except `list_apps` is at most
64 KiB (`list_apps` may use up to 4 MiB); `error.message` is 1–1024 bytes with
no control characters; `error.detail` is an optional JSON object of at most
8 KiB compact JSON. Identical replays are compared by canonical JSON of the
envelope, so retrying the exact result is accepted once; a different result for
the same id answers `409 already_finished`.

Allowed operations and their argument fields:

| Operation | Channel | Arguments | Default TTL |
|---|---|---|---|
| `list_apps` | user | `with_icons` (bool), optional `icon_size` (must be `256`), `max_icons` (at most 48), `bundles` (at most 64 bundle ids) | 15 s |
| `launch` | user | exactly one of `bundle` (bundle id) or `path` (absolute `.app` path without `..`) | 15 s |
| `install` | user | `path` (`.apps-inbox/<uuid-v4>/<name>.dmg` or `.app`), `kind` (`dmg` or `app`), `sha256` (64 lowercase hex), `replace` (bool) | 300 s |
| `install_pkg` | root | `path` (`.apps-inbox/<uuid-v4>/<name>.pkg`), `sha256` (64 lowercase hex), `replace` (bool) | 600 s |
| `uninstall` | user | `bundle` | 60 s |
| `raise_window` | user | `pid` (positive), optional positive `window_id` | 10 s |
| `resize_window` | user | `pid`, positive `window_id`, `x`, `y`, and `w`/`h` in `64..=8192` | 5 s |
| `shrink_preflight` | user | `{}` | 15 s |
| `shrink` | user | `{}` | 120 s |

The user channel rejects `install_pkg` and the root channel accepts **only**
`install_pkg`; any other operation is refused before the job enters a queue.
Staged install paths must have exactly three components
`.apps-inbox/<uuid-v4-lowercase>/<name>` with the extension required by the
kind (`.dmg`, `.app` or `.pkg`), a safe single-segment file name and no NUL,
backslash, uppercase UUID or extra components.

**Guest error codes** (`error.code`): `UnsupportedArch`, `InvalidPath`,
`HashMismatch`, `InvalidBundle`, `NotFound`, `AlreadyExists`, `NotManaged`,
`NeedsElevation`, `NeedsAccessibility`, `NoAquaSession`, `Timeout`, `Busy`,
`TooLarge`, `Unsupported`, `Failed`. Typical cases: a `.dmg`/`.app` whose
Mach-O slices are arm64-only returns `UnsupportedArch`; a staged hash mismatch
returns `HashMismatch`; installing a `.pkg` on the user channel or an install
without write permission returns `NeedsElevation` (with a `detail` object);
window resize without Accessibility trust returns `NeedsAccessibility`.

**Guest side.** The Aqua-session `guest-agent` runs a background worker that
long-polls `GET /apps/poll?agent=guest-agent&wait=25` (backoff 2→30 s on
errors, including `503`/`404`), executes one job at a time on a blocking
thread, and posts the result to `/apps/result`. It caches recent results in
`apps-results.json` under its state directory and replays the cached body when
a lease redelivers the same job id, so a repeated id never executes twice. Its
operations are the allowlisted user ops above: `list_apps` enumerates
`/Applications`, `~/Applications` and the read-only system roots
`/System/Applications`, `/System/Applications/Utilities` and
`/System/Cryptexes/App/System/Applications` (one nested directory level below
each root, never inside a `.app`), deduplicating bundles by bundle id and path
with priority `/Applications` → `~/Applications` → system roots. Each entry
comes from `Info.plist` plus Mach-O architecture parsing in the agent
(optional `lipo` fallback from the Command Line Tools), with icons created
through `NSWorkspace`; `launch` opens bundle ids or guest-side absolute `.app`
paths through `/usr/bin/open -a` (system apps included); `install` accepts
`.dmg`/`.app` (user channel) and installs with `hdiutil`/`ditto`/ad-hoc
`codesign`; `uninstall` moves user-root bundles (`/Applications`,
`~/Applications`) to the Trash and refuses a system bundle with `InvalidPath`
and `detail.path`; `raise_window`/`resize_window` use AppKit and Accessibility
(`_AXUIElementGetWindow` resolved dynamically via `dlsym`); the reserved
`shrink_preflight`/`shrink` operations remain allowlisted but are not wired by
the launcher. Installs and uninstalls are limited to
`/Applications` and `~/Applications`; system apps are listed read-only on the
host side (`managed: false`) and can be launched, opened and used for host
shortcuts. The agent validates every staged path with `lstat` and canonical
containment checks beneath the share root; the launcher stages `.dmg`, `.pkg`
and `.app` inputs into `<share>/.apps-inbox/<uuid-v4>/<name>` and cleans them
after each install, when a bridge session starts (entries older than 24 hours)
and when the VM stops.

**Root package helper (opt-in).** The root tools daemon polls
`/apps/root/poll?agent=guest-tools-daemon` and executes `install_pkg` only when
its root-only `guest-tools-daemon.conf` contains `pkg_helper=1` (`true`/`yes`
also enable it; `0`/`false`/`no` or an absent key leave it off). With the
helper off the daemon never opens the root poll route and just sleeps between
reconcile passes. An optional `share_root=` line overrides the share root
(otherwise `/Users/<console user>/ReimsShare`); the daemon verifies the staged
`.pkg` path and SHA-256, runs `installer -pkg <path> -target /` without a shell
(300 s), waits briefly for a new/changed app bundle under `/Applications`,
returns `"elevation":"root_helper"` in its success result, and replays cached
results from `pkg-results.json`. The helper is opt-in and off by default; the
launcher's `vm.toml` carries `pkg_helper = true|false` (default `false`), and
every guest-tools payload generator writes `pkg_helper=1` or `pkg_helper=0`
into the root `guest-tools-daemon.conf` (VM creation/settings, provisioning,
clones, migration and the live bridge payload re-staged when the Settings
toggle changes). The root daemon reconciles the key from the manifest-covered
conf and restarts its transport on change.

## Windows: direct TAP, or capture hub (Npcap)

Bridge mode needs a capture driver: **TAP-Windows** (the bundled
driver the Doctor `tap-windows` fix installs silently — `pnputil`
staging plus SetupAPI adapter creation behind one administrator
prompt, no installer wizard and no reboot) or an already-installed
**Npcap 1.83+**. Doctor warns (`capture-driver` finding) when none
is usable but never blocks: only bridge VMs need one, and NAT/off
modes never touch a capture driver.

Selecting the **TAP-Windows adapter** as the uplink renders the
main NIC exactly like Linux: a QEMU `tap` netdev on the TAP device
(`tap,ifname=<connection alias>,script=no,downscript=no` — QEMU's
tap-win32 backend looks the adapter up by its connection name, not
its GUID). QEMU opens the TAP itself and raises its media status;
for LAN access the TAP adapter needs membership in the Windows
network bridge with the physical adapter — created automatically
by the TAP install fix and by the bridge-mode start's prepare step
(`netsh bridge`, one administrator prompt at most), never by hand. The
driver install, adapter and bridge membership are recorded in the
host-mutation manifest; cleanup removes the adapter and bridge membership
but leaves the driver package in the Windows DriverStore.
The TAP driver admits one opener, so one
TAP adapter serves one running VM (a second VM naming it is refused
by name); guest frames then ride the kernel bridge at wire speed
with the guest's own MAC learned natively — no userspace hub, no
frame translation.

Selecting a **physical adapter** keeps the capture hub: one capture
pair is opened per uplink and shared by a hub (one capture, many VM
sockets) through Npcap, which needs ≥ 1.83 for the per-handle send
modes the hub relies on — an older install refuses with "npcap does
not support per-handle send modes (needs Npcap 1.83+)". With neither
driver present the start is refused before QEMU exists. The hub
learns guest MACs, delivers guest-to-guest frames locally,
translates host-destined frames to the physical adapter's MAC/upstream
shape, and rewrites inbound replies back to the guest MAC. Guest
chardevs speak QEMU stream framing (4-byte big-endian length-prefixed
Ethernet frames, 14–65536 bytes) over AF_UNIX sockets. Peer
authorization is the closed-directory model plus a same-user check on
Unix: the socket lives in the VM's ctl directory, and on Linux/Android
the listener reads `SO_PEERCRED` on accept and serves only peers whose
effective uid equals the launcher's (same user; a peer running as
another user, root included, is refused and closed). Windows keeps the
ctl directory's ACL as the restriction. The full PID/image/pidfile
authorization of the reference design is a follow-up. Bridge traffic
counters on the hub path are the
hub's own frame counts (sent / received / dropped), shown in the
dashboard network card; the direct-TAP path has no hub counters.

## Linux: kernel TAP on `reimsbr0`

Linux bridge mode needs `iproute2` (the `ip` command) and
`/dev/net/tun`. The guest NIC attaches to a deterministic per-VM TAP
device (`reims-<vm>-<hash4>`, at most 15 bytes) enslaved to the shared
kernel bridge **`reimsbr0`**, created and brought up by the Doctor
**bridge-prepare** fix — creating host bridges is a Doctor action, not
a silent start side effect — and recorded in the host-mutation manifest
when the launcher creates it. If `reimsbr0` is missing, the start refuses
and names the fix (or the manual commands):

```bash
sudo ip link add name reimsbr0 type bridge
sudo ip link set reimsbr0 up
```

At the first bridge start the launcher additionally enslaves the
chosen physical uplink to `reimsbr0` **once** (later starts find it
already attached) and creates the TAP owned by the invoking user. The
uplink attachment and bridge are recorded in the host-mutation manifest.
If the picked uplink is itself a bridge, the TAP joins that bridge
instead and `reimsbr0` is never touched; an uplink that is already a
port of a *different* bridge is refused rather than silently moved.

Preparing those steps needs elevation, so a cold bridge start can
raise a **`pkexec`** prompt (`sudo` fallback when `pkexec` is absent)
— expect an administrator password prompt the first time a bridge VM
starts, and again whenever the TAP/bridge plan is not already in its
desired state. A warm start (TAP exists, uplink attached, everything
up) runs no elevated command. Refusals name the manual equivalent,
e.g. `pkexec sh -c 'ip tuntap add dev <tap> mode tap user <you> && ip
link set <uplink> master reimsbr0 && ip link set reimsbr0 up && ip link
set <tap> master reimsbr0 && ip link set <tap> up'`.

Linux bridge counters have no hub: the dashboard reads the TAP
device's kernel counters under `/sys/class/net/<tap>/statistics` -
`tx_bytes`/`rx_bytes` for traffic and `rx_dropped`/`tx_dropped`
(summed) for drops - and shows both on the TAP stats line.

### Enslavement survives a VM stop

Stopping the VM deletes only the TAP device this session created. The
shared bridge and the enslaved uplink **stay attached** after the VM
stops — other VMs may share `reimsbr0`, and re-enslaving on every start
would need elevation every time. The bridge and any uplink attached by a
VM start are recorded in the host-mutation manifest (`host-mutations.json`
in the portable folder), so they can be removed in one step:
**Settings → Host integration → Clean up all host integration** or
`reims-studio --cli host integration cleanup --yes` detaches the recorded
uplink and deletes the manifest-owned `reimsbr0` together with the other
recorded host changes. The manual equivalent remains:

```bash
sudo ip link set <uplink> nomaster
sudo ip link del reimsbr0
```

(delete `reimsbr0` only when no VM needs it any longer).

## Wired only

Bridge mode bridges to a **wired** uplink only, on both operating
systems. A wireless (WLAN) uplink is refused at selection and at start
with the pinned sentence "wireless (WLAN) uplink translation is not
implemented in packetbridge MVP; use a wired uplink". The reason is
802.11 itself: in client mode an access point only accepts frames
sourced from the associated station's own MAC, so a guest MAC cannot
be carried onto the LAN without WDS bridging — refusing honestly beats
silently degrading to a non-working bridge. Loopback and down
adapters are refused too.

## Sockets and `sun_path` fallback

Bridge sessions bind the main `bridge.sock` listener **before** QEMU
starts on the Windows capture-hub path (Linux TAP and direct TAP render
no main chardev). QEMU's stream netdev connects as a client (a missing
listener aborts the launch) and the listener closes on stop/start
failure. The `bridge.sock` path normally lives in the VM's ctl
directory (`reims-ctl/vms/<name>/`). AF_UNIX paths are length-capped
(`sun_path`: 107 usable bytes on Windows, 103 off Windows — the app
and the packetbridge crate share the same bound). When the ctl-dir
path would exceed the cap (deep portable folder), the socket falls
back deterministically to `<temp>/reims-packetbridge/<fnv1a>.sock`
(FNV-1a of the directory and endpoint tag), the same fallback shape the
QMP socket uses — a registration written at create time names the
socket the next start binds, wherever it landed.

A launcher crash while a bridged VM runs leaves QEMU's chardev
pointing at a dead socket; the guest's bridged NIC simply has no
carrier until the next launcher session reopens the session at the
next start. That is the documented MVP limitation.

## Engine prerequisite

Bridge/off registration refuses a bundle whose QEMU does not advertise
the `stream` netdev (`qemu-system-x86_64 -netdev help`) for either
mode, uniformly, even though only the Windows capture-hub main NIC
renders a `stream` netdev (Linux TAP, direct TAP and off render none).
Doctor carries the same fact as the `qemu-stream` finding.
