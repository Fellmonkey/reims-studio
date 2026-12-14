# Bridge networking (packetbridge)

The guest's main NIC has three modes, stored per VM in `vm.toml` under
`[network]` (`mode = "nat" | "bridge" | "off"`, plus `uplink_guid` /
`uplink_name` for bridge mode and the generated `mgmt_mac`). A config
without a `[network]` table is NAT. The packet data path differs per
operating system; the management link does not.

| Mode | Windows | Linux |
|---|---|---|
| `nat` (default) | QEMU user networking (SLIRP `10.0.2.15`); host port `forwards` terminate on the tool's own user netdev | same |
| `bridge` | User-space Ethernet bridge in the launcher (`reims-packetbridge`): QEMU's main NIC is a `stream` netdev on an AF_UNIX chardev, frames are captured from the physical uplink with Npcap and translated to/from the guest MAC | Kernel TAP: the main NIC is a `tap` netdev on a per-VM TAP device enslaved to a host bridge (`reimsbr0` by default, or the bridge the user picked as uplink); no capture stack runs |
| `off` | No main NIC at all; only the management NIC (below) connects the guest to the launcher | same |

In **bridge** and **off** modes a second, management NIC is always
present, so the guest bridge (clipboard, file portal, shared folder —
see [ARCHITECTURE.md](ARCHITECTURE.md)) stays reachable even with the
main NIC bridged to the LAN or absent entirely. In NAT mode there is no
management NIC; the SLIRP gateway `10.0.2.2` carries the bridge traffic.

## Management NIC and relay

Bridge/off VMs get a second `virtio-net-pci` device on its own QEMU
`user` netdev (`reimstools-net`, `ipv6=off`), with a stable management
MAC (`52:54:00:xx:xx:xx`) minted and persisted into `vm.toml` at the
first bridge/off start (never in NAT mode, never minted by
`VmConfig::new`).

The launcher's `ManagementRelay` sits between the two chardevs of that
netdev (`mgmt-out.sock`, `mgmt-in.sock`). Frames the guest sends toward
the launcher pass through; frames injected back arrive through the
second chardev. The relay strips DHCP options that would publish a
default route, DNS servers, search domains or a WPAD proxy on the
management link, so the guest can never mistake the management network
for a real uplink. Frames that arrive before the input side connects
are buffered (32 max) to absorb the QEMU startup race.

## Windows: Npcap capture hub

Bridge mode needs **Npcap 1.83 or newer**. One capture pair is opened
per physical uplink and shared by a hub (one capture, many VM
sockets); Npcap ≥ 1.83 is required for the per-handle send modes the
hub relies on — an older install refuses with "npcap does not support
per-handle send modes (needs Npcap 1.83+)". A missing Npcap refuses the
start before QEMU exists ("npcap is not installed"); NAT and off modes
never touch Npcap. Doctor warns when Npcap is absent but never blocks:
only bridge VMs need it.

The hub learns guest MACs, delivers guest-to-guest frames locally,
translates host-destined frames to the physical adapter's MAC/upstream
shape, and rewrites inbound replies back to the guest MAC. Guest
chardevs speak QEMU stream framing (4-byte big-endian length-prefixed
Ethernet frames, 14–65536 bytes) over AF_UNIX sockets. Peer
authorization is the closed-directory model: the socket lives in the
VM's ctl directory, so any AF_UNIX peer that can connect is that VM's
QEMU (the full PID/image/pidfile authorization of the reference design
is a follow-up).

Bridge traffic counters on Windows are the hub's own frame counts
(sent / received / dropped), shown in the dashboard network card.

## Linux: kernel TAP on `reimsbr0`

Linux bridge mode needs `iproute2` (the `ip` command) and
`/dev/net/tun`. The guest NIC attaches to a deterministic per-VM TAP
device (`reims-<vm>-<hash4>`, at most 15 bytes) enslaved to the shared
kernel bridge **`reimsbr0`**, created and brought up by the Doctor
**bridge-prepare** fix — creating host bridges is a Doctor action, not
a silent start side effect. If `reimsbr0` is missing, the start refuses
and names the fix (or the manual commands):

```bash
sudo ip link add name reimsbr0 type bridge
sudo ip link set reimsbr0 up
```

At the first bridge start the launcher additionally enslaves the
chosen physical uplink to `reimsbr0` **once** (later starts find it
already attached) and creates the TAP owned by the invoking user. If
the picked uplink is itself a bridge, the TAP joins that bridge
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
device's kernel byte counters (`tx_bytes`/`rx_bytes` under
`/sys/class/net/<tap>/statistics`) and reports dropped as 0 (sysfs has
no frame-drop number for the pair).

### Enslavement survives a VM stop

Stopping the VM deletes only the TAP device this session created. The
shared bridge and the enslaved uplink **stay attached** after the VM
stops — that is host state the launcher deliberately does not tear
down (other VMs may share `reimsbr0`, and re-enslaving on every start
would need elevation every time). To detach the uplink manually:

```bash
sudo ip link set <uplink> nomaster
```

(and, when no VM needs it any longer, `sudo ip link del reimsbr0`).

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

Bridge/off sessions bind listeners **before** QEMU starts (its chardevs
connect as clients) and close them on stop/start failure. The socket
paths (`bridge.sock`, `mgmt-out.sock`, `mgmt-in.sock`) normally live in
the VM's ctl directory (`reims-ctl/vms/<name>/`). AF_UNIX paths are
length-capped (`sun_path`: 107 usable bytes on Windows, 103 off
Windows — the app and the packetbridge crate share the same bound).
When the ctl-dir path would exceed the cap (deep portable folder), the
socket falls back deterministically to
`<temp>/reims-packetbridge/<fnv1a>.sock` (FNV-1a of the directory and
endpoint tag), the same fallback shape the QMP socket uses — a
registration written at create time names the sockets the next start
binds, wherever they landed.

A launcher crash while a bridge/off VM runs leaves QEMU's chardevs
pointing at dead sockets; the guest's bridged/off NIC simply has no
carrier until the next launcher session reopens the session at the
next start. That is the documented MVP limitation.

## Engine prerequisite

Bridge/off modes render the `stream` netdev on the main NIC, so the
engine's QEMU must advertise it (`qemu-system-x86_64 -netdev help`); a
bundle without it is refused at registration, and Doctor carries the
same fact as the `qemu-stream` finding.
