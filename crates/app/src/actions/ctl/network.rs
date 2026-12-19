//! AF_UNIX endpoints and the main-NIC shape decision for one VM's
//! packetbridge networking. Fragment rendering lives in
//! [`super::fragments`]; this module owns only the paths and the
//! platform-split TAP decision they feed.

use std::path::{Path, PathBuf};

#[cfg(any(not(target_os = "linux"), test))]
use reims_core::prelude::NetworkMode;
#[cfg(not(target_os = "linux"))]
use reims_core::prelude::{VmConfig, effective_network_config};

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
/// name - a GUID there never matches (verified against the fork and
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
