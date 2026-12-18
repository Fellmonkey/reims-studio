use std::path::{Path, PathBuf};

use reims_core::contracts::MGMT_GATEWAY;
use reims_core::prelude::{NetworkMode, VmConfig, effective_network_config};

use super::ctl_vm_dir;

/// The AF_UNIX socket paths of one VM's packetbridge endpoints: the
/// main bridge chardev and the management relay's listener pair. One
/// definition shared by registration (which stamps the paths into
/// `extra_args`) and the start/resume lifecycle (which binds the
/// listeners), so the two can never disagree about where QEMU should
/// connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NetworkSockets {
    /// Main bridge chardev socket (bridge mode only).
    pub bridge: PathBuf,
    /// Management relay's output chardev endpoint
    /// (`reimstools-out-chardev`): the relay binds this listener before
    /// start, QEMU connects as a client, and no QEMU object consumes the
    /// chardev, so it carries no frames in the current shape.
    pub mgmt_out: PathBuf,
    /// Management relay's input chardev endpoint
    /// (`reimstools-in-chardev`): the second listener, inert for the
    /// same reason as [`Self::mgmt_out`].
    pub mgmt_in: PathBuf,
    /// The guest-bridge server port on the host loopback (the
    /// management netdev's guestfwd target).
    pub bridge_port: u16,
}

/// The [`NetworkSockets`] of `name` under `root`: inside the VM's ctl
/// directory where the path fits the `sun_path` limit, else in the
/// temp runtime directory under an FNV-1a hash of the directory (the
/// same fallback shape the QMP socket uses). Deterministic, so a
/// registration written at create time names the sockets the next
/// start binds.
pub(crate) fn network_socket_paths(root: &Path, name: &str) -> NetworkSockets {
    // The shared AF_UNIX path bound (QMP sockets use the same one):
    // a path the app layer produces must fit what the bridge accepts.
    const SOCKET_PATH_MAX: usize = reims_core::units::MAX_UNIX_SOCKET_PATH;

    fn socket_in(dir: &Path, file: &str, tag: &str, max: usize) -> PathBuf {
        let candidate = dir.join(file);
        if candidate.as_os_str().len() <= max {
            return candidate;
        }
        let seed = format!("{}:{tag}", dir.to_string_lossy());
        std::env::temp_dir()
            .join("reims-packetbridge")
            .join(format!(
                "{:016x}.sock",
                reims_core::units::fnv1a(seed.as_bytes())
            ))
    }

    let dir = ctl_vm_dir(root, name);
    NetworkSockets {
        bridge: socket_in(&dir, "bridge.sock", "bridge", SOCKET_PATH_MAX),
        mgmt_out: socket_in(&dir, "mgmt-out.sock", "mgmt-out", SOCKET_PATH_MAX),
        mgmt_in: socket_in(&dir, "mgmt-in.sock", "mgmt-in", SOCKET_PATH_MAX),
        bridge_port: crate::bridge_port_in(root),
    }
}

/// The QEMU fragments this launcher *owns* for `config`'s network mode,
/// as one `extra_args` string: bridge mode's main netdev (a `stream`
/// netdev on the packetbridge chardev, or a kernel `tap` netdev on
/// Linux), plus (bridge and off) the management pair — a plain `user`
/// netdev on the 10.222.0.0/24 management subnet (`ipv6=off`,
/// `guestfwd` to the guest-bridge server, the management link) and two
/// relay chardevs. No `filter-redirector` attaches those chardevs to
/// the netdev, so the relay carries no frames in the current shape; the
/// chardevs stay because the relay binds their listeners before start
/// and QEMU's socket chardevs connect as clients. NAT owns nothing
/// (empty string): its `user` netdev and forwards are the tool's own
/// registration.
///
/// The ids are the ownership markers [`strip_owned_fragments`] and the
/// stale check recognize (`reimsbridge0*`, `reimstools-*`); QEMU
/// chardevs connect as clients because the packetbridge binds the
/// listeners before the VM starts.
pub(crate) fn owned_network_fragments(config: &VmConfig, sockets: &NetworkSockets) -> String {
    // On Linux the main NIC is a kernel TAP device on the host bridge
    // (no packetbridge chardev exists on that path). On Windows a
    // TAP-Windows uplink renders the same direct tap netdev shape —
    // QEMU opens the TAP adapter itself and the Windows OS bridge
    // carries frames to the physical adapter, so no capture hub is
    // involved; every other uplink keeps the packetbridge `stream`
    // netdev. Pure dispatch here so both shapes are testable on
    // every host.
    #[cfg(target_os = "linux")]
    let tap_ifname = Some(reims_packetbridge::tap_ifname_for(&config.name));
    #[cfg(not(target_os = "linux"))]
    let tap_ifname = bridge_tap_ifname(config);
    owned_network_fragments_with_tap(config, sockets, tap_ifname.as_deref())
}

/// The direct-TAP decision core: bridge mode on a TAP-Windows uplink
/// renders the tap netdev; everything else (NAT/off, a physical
/// uplink, an unresolvable alias) keeps the packetbridge stream.
/// Pure, so the decision is pinned by tests on every host.
#[cfg(any(not(target_os = "linux"), test))]
pub(super) fn tap_ifname_decision(
    mode: NetworkMode,
    is_tap_uplink: bool,
    alias: Option<String>,
) -> Option<String> {
    if mode == NetworkMode::Bridge && is_tap_uplink {
        alias.filter(|alias| !alias.trim().is_empty())
    } else {
        None
    }
}

/// The TAP connection alias to name in QEMU's `tap,ifname=` for this
/// config, when its bridge uplink is a TAP-Windows adapter. The
/// alias is the adapter's connection name (`Connection\Name`): the
/// engine QEMU's tap-win32 backend compares `ifname` against that
/// name — a GUID there never matches (verified against the fork and
/// upstream `tap-win32.c`).
#[cfg(not(target_os = "linux"))]
pub(crate) fn bridge_tap_ifname(config: &VmConfig) -> Option<String> {
    let network = effective_network_config(config);
    let guid = network.uplink_guid.as_deref()?;
    let is_tap = reims_packetbridge::is_tap_adapter_guid(guid);
    let alias = if is_tap {
        reims_packetbridge::adapter_alias_for_guid(guid)
    } else {
        None
    };
    tap_ifname_decision(network.mode, is_tap, alias)
}

/// [`owned_network_fragments`] with the bridge main-NIC shape chosen
/// by the caller: `Some(tap)` renders a direct tap netdev (the Linux
/// kernel TAP, or a Windows TAP-Windows adapter named by alias),
/// `None` the packetbridge `stream` chardev. The netdev id is
/// `reimsbridge0` either way, so [`strip_owned_fragments`] and the
/// stale check recognize both shapes as owned.
pub(super) fn owned_network_fragments_with_tap(
    config: &VmConfig,
    sockets: &NetworkSockets,
    tap_ifname: Option<&str>,
) -> String {
    let network = effective_network_config(config);
    if matches!(network.mode, NetworkMode::Nat) {
        return String::new();
    }
    let slash = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let mut tokens: Vec<String> = Vec::new();
    if matches!(network.mode, NetworkMode::Bridge) {
        match tap_ifname {
            Some(tap) => {
                tokens.push(String::from("-netdev"));
                tokens.push(format!(
                    "tap,ifname={tap},script=no,downscript=no,id=reimsbridge0"
                ));
            }
            None => {
                // The engine QEMU's stream netdev takes a
                // SocketAddress (`addr`), not a chardev — `chardev=`
                // is rejected as an unexpected parameter. The
                // launcher binds the unix listener before start, so
                // QEMU connects as a client.
                tokens.push(String::from("-netdev"));
                tokens.push(format!(
                    "stream,id=reimsbridge0,addr.type=unix,addr.path={}",
                    slash(&sockets.bridge)
                ));
            }
        }
        // No PCI `addr=`: reims-ctl's own devices (graphics) claim
        // slots first, so a pinned slot collides at device init.
        tokens.push(String::from("-device"));
        tokens.push(format!(
            "virtio-net-pci,netdev=reimsbridge0,ctrl_vq=off,mac={},romfile=",
            config.mac
        ));
    }
    // The management MAC is generated and persisted at the first
    // bridge/off start, before registration; a config reaching here
    // without one renders the device mac-less (QEMU picks a random
    // locally administered address) rather than failing registration.
    let mgmt_device = match &network.mgmt_mac {
        Some(mac) => format!("virtio-net-pci,netdev=reimstools-net,mac={mac},romfile="),
        None => String::from("virtio-net-pci,netdev=reimstools-net,romfile="),
    };
    tokens.push(String::from("-chardev"));
    tokens.push(format!(
        "socket,id=reimstools-out-chardev,path={}",
        slash(&sockets.mgmt_out)
    ));
    tokens.push(String::from("-chardev"));
    tokens.push(format!(
        "socket,id=reimstools-in-chardev,path={}",
        slash(&sockets.mgmt_in)
    ));
    // Management SLIRP network on its own subnet (see the platform
    // adapter for the full rationale): guestfwd reaches the
    // guest-bridge server at 10.222.0.2:{bridge_port}; no
    // filter-redirector sits on this netdev (every wiring starved
    // SLIRP DHCP on the engine fork). The two relay chardevs above
    // are inert endpoints: the relay's listeners must be bound so
    // QEMU's connecting chardevs do not abort the launch, but no
    // QEMU object routes frames through them.
    tokens.push(String::from("-chardev"));
    // reconnect-ms: the guest-bridge server starts around the same
    // pipe start; QEMU must not die when its first connect attempt
    // lands before the listener exists.
    tokens.push(format!(
        "socket,id=reimstools-guestfwd,host=127.0.0.1,port={},reconnect-ms=2000",
        sockets.bridge_port
    ));
    tokens.push(String::from("-netdev"));
    tokens.push(format!(
        "user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host={MGMT_GATEWAY},\
         dhcpstart=10.222.0.15,\
         guestfwd=tcp:{MGMT_GATEWAY}:{0}-chardev:reimstools-guestfwd",
        sockets.bridge_port
    ));
    tokens.push(String::from("-device"));
    tokens.push(mgmt_device);
    join_shell_tokens(&tokens)
}

/// Splits an `extra_args` string the way `reims-ctl`'s shell-split does
/// for the spellings this launcher writes: whitespace separates, double
/// quotes group (and are dropped). Backslashes are literal — owned
/// paths are written with forward slashes before they reach here.
fn shell_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut token_open = false;
    for ch in text.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                token_open = true;
            }
            ch if ch.is_whitespace() && !in_quotes => {
                if token_open {
                    tokens.push(std::mem::take(&mut current));
                    token_open = false;
                }
            }
            other => {
                current.push(other);
                token_open = true;
            }
        }
    }
    if token_open {
        tokens.push(current);
    }
    tokens
}

/// Joins shell tokens back into one `extra_args` string, quoting any
/// token that carries whitespace (a portable-root path with spaces).
fn join_shell_tokens(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| {
            if token.contains(char::is_whitespace) {
                format!("\"{}\"", token.replace('"', "\\\""))
            } else {
                token.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the `(flag, value)` token pair is one of this launcher's
/// owned network fragments.
fn owned_pair(flag: &str, value: &str) -> bool {
    match flag {
        "-chardev" | "-netdev" => {
            value.contains("id=reimsbridge0") || value.contains("id=reimstools-")
        }
        "-device" => value.contains("netdev=reimsbridge0") || value.contains("netdev=reimstools-"),
        "-object" => value.contains("id=reimstools-"),
        _ => value.contains("reimsbridge0") || value.contains("reimstools-"),
    }
}

/// `existing` with every owned fragment removed: the idempotence half
/// of [`merge_owned_fragments`], so re-registering (or re-applying)
/// never stacks a second copy or keeps a stale socket path.
pub(crate) fn strip_owned_fragments(existing: &str) -> String {
    let tokens = shell_tokens(existing);
    let mut kept: Vec<String> = Vec::with_capacity(tokens.len());
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        let next = tokens.get(index + 1);
        if let Some(value) = next
            && owned_pair(token, value)
        {
            index += 2;
            continue;
        }
        if (token.contains("reimsbridge0") || token.contains("reimstools-"))
            && !matches!(
                token.as_str(),
                "-chardev" | "-netdev" | "-device" | "-object"
            )
        {
            index += 1;
            continue;
        }
        kept.push(token.clone());
        index += 1;
    }
    join_shell_tokens(&kept)
}

/// `existing` (usually the `-L` firmware arg) with the owned fragments
/// for `config` merged in: owned fragments are stripped first, then
/// the current ones appended, so merging twice yields the same string
/// as merging once. Pure; `register` is the caller.
pub(crate) fn merge_owned_fragments(
    existing: &str,
    config: &VmConfig,
    sockets: &NetworkSockets,
) -> String {
    let stripped = strip_owned_fragments(existing);
    let owned = owned_network_fragments(config, sockets);
    match (stripped.is_empty(), owned.is_empty()) {
        (true, _) => owned,
        (_, true) => stripped,
        (false, false) => format!("{stripped} {owned}"),
    }
}
