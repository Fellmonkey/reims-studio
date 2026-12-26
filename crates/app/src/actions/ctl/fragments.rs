//! Typed QEMU fragment rendering for `reims-ctl`'s `extra_args`.
//!
//! One typed per-VM spec ([`VmRegistration`]) owns every fragment the
//! launcher hands the tool: the network/disk/USB/cache/forward decisions
//! are inputs of the spec, one renderer ([`VmRegistration::render`])
//! produces the follow-up argv and the `extra_args` string, and one
//! quoting function ([`quote_token`], used by [`join_tokens`]) is the only
//! place an owned token becomes text. Foreign `extra_args` are still read
//! and merged elsewhere (`vm::create::read_extra_args`, the `args`
//! incoming/provision helpers and `vm::lifecycle`'s provision sync); none
//! of those render owned fragments.
//!
//! The token grammar is `reims-ctl`'s: whitespace separates tokens,
//! double quotes group (and are dropped), and backslashes are literal -
//! the launcher writes owned paths with forward slashes before they reach
//! here, and a foreign token's backslashes must survive a merge unchanged
//! (the tool's own parser is the authority, not a POSIX shell).

use std::path::Path;

use reims_core::contracts::{MGMT_GATEWAY, UsbDevice};
use reims_core::prelude::{
    DiskBus, DiskCache, GuestForward, NetworkMode, VmConfig, effective_network_config,
};

use super::argv;
use super::network::NetworkSockets;
#[cfg(not(target_os = "linux"))]
use super::network::bridge_tap_ifname;

/// The launcher-owned QEMU networking for one VM, as typed inputs.
///
/// Rendered by [`VmRegistration`]; the ids are the ownership markers the
/// stale check recognizes (`reimsbridge0*`, `reimstools-*`).
#[derive(Debug, Clone)]
pub(crate) struct NetworkFragments<'a> {
    mode: NetworkMode,
    mac: &'a str,
    mgmt_mac: Option<String>,
    tap_ifname: Option<String>,
    bridge_socket: &'a Path,
    bridge_port: u16,
    /// The previous agent ports kept mapped for the multi-listen grace.
    legacy_bridge_ports: Vec<u16>,
}

impl<'a> NetworkFragments<'a> {
    /// The fragments for `config`'s network mode. Bridge mode's main NIC
    /// is a kernel TAP on Linux (named by the packetbridge), a TAP-Windows
    /// adapter named by its connection alias when the uplink is one, and
    /// the packetbridge `stream` chardev everywhere else.
    pub(crate) fn for_config(config: &'a VmConfig, sockets: &'a NetworkSockets) -> Self {
        #[cfg(target_os = "linux")]
        let tap_ifname = Some(reims_packetbridge::tap_ifname_for(&config.name));
        #[cfg(not(target_os = "linux"))]
        let tap_ifname = bridge_tap_ifname(config);
        Self::with_tap(config, sockets, tap_ifname.as_deref())
    }

    /// [`Self::for_config`] with the bridge main-NIC shape chosen by the
    /// caller: `Some(tap)` renders a direct tap netdev, `None` the
    /// packetbridge `stream` chardev. Pure, so both shapes are testable
    /// on every host.
    pub(crate) fn with_tap(
        config: &'a VmConfig,
        sockets: &'a NetworkSockets,
        tap_ifname: Option<&str>,
    ) -> Self {
        let network = effective_network_config(config);
        Self {
            mode: network.mode,
            mac: &config.mac,
            mgmt_mac: network.mgmt_mac.clone(),
            tap_ifname: tap_ifname.map(str::to_owned),
            bridge_socket: &sockets.bridge,
            bridge_port: sockets.bridge_port,
            legacy_bridge_ports: sockets.legacy_bridge_ports.clone(),
        }
    }

    /// The owned fragments in their pinned order: main netdev + device in
    /// bridge mode, then guestfwd chardev, SLIRP netdev and management
    /// device. NAT owns none (the tool registers its own `user` netdev and
    /// forwards).
    fn fragments(&self) -> Vec<(&'static str, String)> {
        if matches!(self.mode, NetworkMode::Nat) {
            return Vec::new();
        }
        let slash = |path: &Path| path.to_string_lossy().replace('\\', "/");
        let mut fragments: Vec<(&'static str, String)> = Vec::new();
        if matches!(self.mode, NetworkMode::Bridge) {
            match self.tap_ifname.as_deref() {
                Some(tap) => fragments.push((
                    "-netdev",
                    format!("tap,ifname={tap},script=no,downscript=no,id=reimsbridge0"),
                )),
                None => {
                    // The engine QEMU's stream netdev takes a SocketAddress
                    // (`addr`), not a chardev: `chardev=` is rejected as an
                    // unexpected parameter. The launcher binds the unix
                    // listener before start, so QEMU connects as a client.
                    fragments.push((
                        "-netdev",
                        format!(
                            "stream,id=reimsbridge0,addr.type=unix,addr.path={}",
                            slash(self.bridge_socket)
                        ),
                    ));
                }
            }
            // No PCI `addr=`: reims-ctl's own devices (graphics) claim
            // slots first, so a pinned slot collides at device init.
            fragments.push((
                "-device",
                format!(
                    "virtio-net-pci,netdev=reimsbridge0,ctrl_vq=off,mac={},romfile=",
                    self.mac
                ),
            ));
        }
        // The management MAC is generated and persisted at the first
        // bridge/off start, before registration; a config reaching here
        // without one renders the device mac-less (QEMU picks a random
        // locally administered address) rather than failing registration.
        let mgmt_device = match self.mgmt_mac.as_deref() {
            Some(mac) => format!("virtio-net-pci,netdev=reimstools-net,mac={mac},romfile="),
            None => String::from("virtio-net-pci,netdev=reimstools-net,romfile="),
        };
        // Management SLIRP network on its own subnet: guestfwd reaches the
        // guest-bridge server at 10.222.0.2:{bridge_port}; no
        // filter-redirector sits on this netdev (every wiring starved
        // SLIRP DHCP on the engine fork). reconnect-ms: the guest-bridge
        // server starts around the same pipe start, so QEMU must not die
        // when its first connect attempt lands before the listener exists.
        fragments.push((
            "-chardev",
            format!(
                "socket,id=reimstools-guestfwd,host=127.0.0.1,port={},reconnect-ms=2000",
                self.bridge_port
            ),
        ));
        let mut guestfwd = format!(
            "guestfwd=tcp:{MGMT_GATEWAY}:{}-chardev:reimstools-guestfwd",
            self.bridge_port
        );
        // Consecutive bridge-port changes keep every previous port mapped,
        // so an installed agent or root daemon still dialing the first port
        // reaches the bridge and migrates itself to the served conf's port.
        for (index, legacy) in self.legacy_bridge_ports.iter().enumerate() {
            let chardev = if index == 0 {
                String::from("reimstools-guestfwd-legacy")
            } else {
                format!("reimstools-guestfwd-legacy-{index}")
            };
            fragments.push((
                "-chardev",
                format!("socket,id={chardev},host=127.0.0.1,port={legacy},reconnect-ms=2000"),
            ));
            guestfwd.push_str(&format!(
                ",guestfwd=tcp:{MGMT_GATEWAY}:{legacy}-chardev:{chardev}"
            ));
        }
        fragments.push((
            "-netdev",
            format!(
                "user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host={MGMT_GATEWAY},\
                 dhcpstart=10.222.0.15,{guestfwd}"
            ),
        ));
        fragments.push(("-device", mgmt_device));
        fragments
    }

    /// The owned fragments as flat argv tokens.
    fn owned_tokens(&self) -> Vec<String> {
        self.fragments()
            .into_iter()
            .flat_map(|(flag, value)| [flag.to_owned(), value])
            .collect()
    }

    /// The owned fragments as one `extra_args` string.
    pub(crate) fn render(&self) -> String {
        join_tokens(&self.owned_tokens())
    }
}

/// The follow-up work one registration implies beyond `create`: the
/// `extra_args` string and the post-register `set`/`usb` argv.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RegistrationExtras {
    /// `set --extra-args` value (firmware share + owned network).
    pub(crate) extra_args: String,
    /// `set --disk-controller`, when the configured bus is not the tool
    /// default.
    pub(crate) controller_set: Option<Vec<String>>,
    /// `set --disk-cache`, when the cache rides a `set` instead of
    /// `create`.
    pub(crate) disk_cache_set: Option<Vec<String>>,
    /// `usb --add` for every configured device.
    pub(crate) usb_set: Option<Vec<String>>,
}

/// Host-side registration context resolved by the caller: the bundle's
/// firmware share and this VM's packetbridge endpoints. Passing it in keeps
/// the registration planner pure (resolving the bridge port reads
/// `settings.toml`).
#[derive(Debug, Clone)]
pub(crate) struct RegistrationContext<'a> {
    /// `-L` firmware share, when the bundle has one.
    pub(crate) firmware_share: Option<&'a Path>,
    /// This VM's packetbridge endpoints.
    pub(crate) sockets: NetworkSockets,
}

/// The typed per-VM registration spec: every fragment-bearing decision
/// (network, disk controller/cache, USB, forwards) as inputs, rendered
/// once by [`Self::render`] and read field by field by the `create` argv
/// planner.
#[derive(Debug, Clone)]
pub(crate) struct VmRegistration<'a> {
    /// VM name (the `set`/`usb` commands' target).
    pub(crate) name: &'a str,
    /// `-L` firmware share, when the bundle has one.
    pub(crate) firmware_share: Option<&'a Path>,
    /// Owned network fragments.
    pub(crate) network: NetworkFragments<'a>,
    /// Configured disk controller.
    pub(crate) disk_controller: DiskBus,
    /// Configured disk cache.
    pub(crate) disk_cache: DiskCache,
    /// Configured USB devices as `vid:pid` ids, in config order.
    pub(crate) usb_ids: &'a [String],
    /// Configured forwards.
    pub(crate) forwards: &'a [GuestForward],
    /// Whether the tool's `create` advertises `--forward`.
    pub(crate) forwards_supported: bool,
    /// Whether this registration is for an offline installer (no network).
    pub(crate) offline: bool,
    /// Whether the tool's `create` advertises `--disk-cache`.
    pub(crate) disk_cache_create_supported: bool,
}

impl VmRegistration<'_> {
    /// The `create --network` value: the tool's NAT NIC only when online and
    /// in NAT mode (bridge/off register their NIC through owned fragments).
    pub(crate) fn network_flag(&self) -> bool {
        !self.offline && matches!(self.network.mode, NetworkMode::Nat)
    }

    /// The `create --forward` values: configured forwards, in order, only
    /// when the tool advertises the flag and NAT owns the NIC.
    pub(crate) fn create_forwards(&self) -> Vec<String> {
        if self.forwards_supported && matches!(self.network.mode, NetworkMode::Nat) {
            self.forwards.iter().map(GuestForward::hostfwd).collect()
        } else {
            Vec::new()
        }
    }

    /// The `create --disk-cache` value: a non-default cache only when the
    /// tool advertises the flag (else the post-register `set` applies it).
    pub(crate) fn disk_cache_create(&self) -> Option<&'static str> {
        (self.disk_cache != DiskCache::Default && self.disk_cache_create_supported)
            .then(|| self.disk_cache.ctl_value())
    }

    /// Renders every follow-up argv and the `extra_args` string, once.
    pub(crate) fn render(&self) -> RegistrationExtras {
        RegistrationExtras {
            extra_args: self.extra_args(),
            controller_set: self.controller_set(),
            disk_cache_set: self.disk_cache_set(),
            usb_set: self.usb_set(),
        }
    }

    /// The full `set --extra-args` value: the firmware share (if any) then
    /// the owned network fragments, quoted once by [`join_tokens`].
    pub(crate) fn extra_args(&self) -> String {
        let mut tokens = Vec::new();
        if let Some(share) = self.firmware_share {
            tokens.push(String::from("-L"));
            tokens.push(share.to_string_lossy().replace('\\', "/"));
        }
        tokens.extend(self.network.owned_tokens());
        join_tokens(&tokens)
    }

    /// `set --disk-controller`, when the configured bus is not the tool
    /// default (NVMe needs no follow-up).
    fn controller_set(&self) -> Option<Vec<String>> {
        controller_set_args(self.name, self.disk_controller)
    }

    /// `set --disk-cache`, when the cache is non-default and `create` could
    /// not carry it.
    fn disk_cache_set(&self) -> Option<Vec<String>> {
        disk_cache_set_args(self.name, self.disk_cache, self.disk_cache_create_supported)
    }

    /// `usb --add` for every configured device, `None` without devices.
    fn usb_set(&self) -> Option<Vec<String>> {
        usb_set_args(self.name, self.usb_ids)
    }
}

/// The post-register `set --disk-controller` argv, `None` for the tool
/// default.
pub(crate) fn controller_set_args(name: &str, bus: DiskBus) -> Option<Vec<String>> {
    (bus != super::registration::TOOL_DEFAULT_DISK_CONTROLLER)
        .then(|| argv::disk_controller_set_args(name, bus.ctl_value()))
}

/// The post-register `set --disk-cache` argv, `None` for the tool default
/// or when `create` already carried the flag.
pub(crate) fn disk_cache_set_args(
    name: &str,
    cache: DiskCache,
    create_supported: bool,
) -> Option<Vec<String>> {
    (cache != super::registration::TOOL_DEFAULT_DISK_CACHE && !create_supported)
        .then(|| argv::disk_cache_set_args(name, cache.ctl_value()))
}

/// The post-register `usb --add` argv, `None` with no devices.
pub(crate) fn usb_set_args(name: &str, ids: &[String]) -> Option<Vec<String>> {
    (!ids.is_empty()).then(|| argv::usb_set_args(name, ids))
}

/// Splits an `extra_args` string the way `reims-ctl` does for the
/// spellings this launcher writes: whitespace separates, double quotes
/// group (and are dropped), backslashes are literal. Test-only: the
/// launcher renders through [`join_tokens`], and the legacy string reader
/// uses the shell grammar (`args::split_args`).
#[cfg(test)]
pub(crate) fn split_tokens(text: &str) -> Vec<String> {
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

/// Joins tokens into one `extra_args` string, quoting through the single
/// [`quote_token`].
pub(crate) fn join_tokens(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| quote_token(token))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The one quoting function: a token carrying whitespace is wrapped in
/// double quotes (an embedded double quote escaped). Everything else is
/// literal - the tool's parser treats backslashes literally.
fn quote_token(token: &str) -> String {
    if token.contains(char::is_whitespace) {
        format!("\"{}\"", token.replace('"', "\\\""))
    } else {
        token.to_owned()
    }
}

/// The owned network fragments for `config` as one `extra_args` string.
pub(crate) fn owned_network_fragments(config: &VmConfig, sockets: &NetworkSockets) -> String {
    NetworkFragments::for_config(config, sockets).render()
}

/// [`owned_network_fragments`] with the bridge main-NIC shape supplied by
/// the caller (test seam for the Linux TAP / TAP-Windows alias shape).
#[cfg(test)]
pub(crate) fn owned_network_fragments_with_tap(
    config: &VmConfig,
    sockets: &NetworkSockets,
    tap_ifname: Option<&str>,
) -> String {
    NetworkFragments::with_tap(config, sockets, tap_ifname).render()
}

/// Every `vid:pid` id of `devices`, in order (the `usb --add` inputs).
pub(crate) fn usb_ids(devices: &[UsbDevice]) -> Vec<String> {
    devices.iter().map(UsbDevice::canonical_id).collect()
}

#[cfg(test)]
mod tests {
    use super::{
        NetworkFragments, VmRegistration, join_tokens, owned_network_fragments_with_tap,
        split_tokens,
    };
    use crate::actions::ctl::network::NetworkSockets;
    use crate::actions::ctl::vm_config::CtlVmConfig;
    use reims_core::contracts::{NetworkConfig, NetworkMode};
    use reims_core::prelude::{DiskBus, DiskCache, VmConfig};

    fn sockets(root: &str) -> NetworkSockets {
        let dir = std::path::Path::new(root)
            .join("reims-ctl")
            .join("vms")
            .join("vm1");
        NetworkSockets {
            bridge: dir.join("bridge.sock"),
            bridge_port: 8080,
            legacy_bridge_ports: Vec::new(),
        }
    }

    fn config(mode: NetworkMode, mgmt_mac: Option<&str>) -> VmConfig {
        let mut config = VmConfig::new("vm1");
        config.mac = String::from("52:54:00:11:22:33");
        config.set_network_config(NetworkConfig {
            mode,
            uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
            uplink_name: None,
            mgmt_mac: mgmt_mac.map(str::to_owned),
        });
        config
    }

    /// The typed registration for `config` at `sockets`, with `share` as
    /// the firmware path; fields no golden reads keep their defaults.
    fn registration<'a>(
        share: Option<&'a str>,
        config: &'a VmConfig,
        sockets: &'a NetworkSockets,
    ) -> VmRegistration<'a> {
        VmRegistration {
            name: "vm1",
            firmware_share: share.map(std::path::Path::new),
            network: NetworkFragments::for_config(config, sockets),
            disk_controller: DiskBus::Nvme,
            disk_cache: DiskCache::Default,
            usb_ids: &[],
            forwards: &[],
            forwards_supported: true,
            offline: false,
            disk_cache_create_supported: true,
        }
    }

    fn extra_args(share: Option<&str>, config: &VmConfig, sockets: &NetworkSockets) -> String {
        registration(share, config, sockets).extra_args()
    }

    /// [`extra_args`] with the bridge main-NIC shape supplied explicitly, so
    /// the long goldens do not depend on the host's `for_config` branch.
    fn extra_args_with_tap(
        share: Option<&str>,
        config: &VmConfig,
        sockets: &NetworkSockets,
        tap: Option<&str>,
    ) -> String {
        let mut registration = registration(share, config, sockets);
        registration.network = NetworkFragments::with_tap(config, sockets, tap);
        registration.extra_args()
    }

    const SHARE_SPACED: &str = "C:/Reims Studio/engines/win64/share/qemu";
    const SHARE_PLAIN: &str = "C:/engines/win64/share/qemu";

    /// Golden strings captured from the pre-refactor renderer: the typed
    /// spec must reproduce them byte for byte.
    #[test]
    fn rendered_fragments_stay_byte_identical_for_existing_configurations() {
        let spaced = sockets("C:/Reims Studio");
        let plain = sockets("C:/x");
        let bridge = config(NetworkMode::Bridge, Some("52:54:00:aa:bb:cc"));
        let off = config(NetworkMode::Off, Some("52:54:00:aa:bb:cc"));
        let nat = config(NetworkMode::Nat, None);

        assert_eq!(
            extra_args_with_tap(Some(SHARE_SPACED), &bridge, &spaced, None),
            "-L \"C:/Reims Studio/engines/win64/share/qemu\" -netdev \"stream,id=reimsbridge0,addr.type=unix,addr.path=C:/Reims Studio/reims-ctl/vms/vm1/bridge.sock\" -device virtio-net-pci,netdev=reimsbridge0,ctrl_vq=off,mac=52:54:00:11:22:33,romfile= -chardev socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080,reconnect-ms=2000 -netdev user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,dhcpstart=10.222.0.15,guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd -device virtio-net-pci,netdev=reimstools-net,mac=52:54:00:aa:bb:cc,romfile="
        );
        assert_eq!(
            extra_args_with_tap(Some(SHARE_PLAIN), &bridge, &plain, None),
            "-L C:/engines/win64/share/qemu -netdev stream,id=reimsbridge0,addr.type=unix,addr.path=C:/x/reims-ctl/vms/vm1/bridge.sock -device virtio-net-pci,netdev=reimsbridge0,ctrl_vq=off,mac=52:54:00:11:22:33,romfile= -chardev socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080,reconnect-ms=2000 -netdev user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,dhcpstart=10.222.0.15,guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd -device virtio-net-pci,netdev=reimstools-net,mac=52:54:00:aa:bb:cc,romfile="
        );
        // `for_config` picks the bridge shape by platform: the kernel TAP
        // name on Linux, the TAP-Windows alias or the packetbridge stream
        // elsewhere. The long goldens pin the renderer with an explicit
        // shape, so this only proves the branch itself.
        let selected = extra_args(None, &bridge, &plain);
        if cfg!(target_os = "linux") {
            assert!(
                selected.contains("-netdev tap,ifname=reims-vm1-"),
                "{selected}"
            );
        } else {
            assert!(
                selected.contains("-netdev stream,id=reimsbridge0"),
                "{selected}"
            );
        }
        assert_eq!(
            owned_network_fragments_with_tap(&bridge, &plain, Some("reims-maco-4c16")),
            "-netdev tap,ifname=reims-maco-4c16,script=no,downscript=no,id=reimsbridge0 -device virtio-net-pci,netdev=reimsbridge0,ctrl_vq=off,mac=52:54:00:11:22:33,romfile= -chardev socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080,reconnect-ms=2000 -netdev user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,dhcpstart=10.222.0.15,guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd -device virtio-net-pci,netdev=reimstools-net,mac=52:54:00:aa:bb:cc,romfile="
        );
        assert_eq!(
            extra_args(Some(SHARE_PLAIN), &off, &plain),
            "-L C:/engines/win64/share/qemu -chardev socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080,reconnect-ms=2000 -netdev user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,dhcpstart=10.222.0.15,guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd -device virtio-net-pci,netdev=reimstools-net,mac=52:54:00:aa:bb:cc,romfile="
        );
        assert_eq!(
            extra_args(Some(SHARE_PLAIN), &nat, &plain),
            "-L C:/engines/win64/share/qemu"
        );
        assert_eq!(
            extra_args(Some(SHARE_SPACED), &nat, &spaced),
            "-L \"C:/Reims Studio/engines/win64/share/qemu\""
        );

        // The spec and its `render` agree, and the rendered string
        // survives the tool's own token grammar byte for byte.
        let registration = registration(Some(SHARE_SPACED), &bridge, &spaced);
        let rendered = registration.extra_args();
        assert_eq!(registration.render().extra_args, rendered);
        assert_eq!(join_tokens(&split_tokens(&rendered)), rendered);
    }

    /// The tool's grammar treats a foreign token's backslashes literally:
    /// splitting and re-joining keeps them unchanged (a POSIX shell would
    /// eat them as escapes).
    #[test]
    fn foreign_tokens_keep_their_backslashes_through_the_tool_grammar() {
        let existing = r"-L C:\engines\e\share\qemu -incoming defer";
        let tokens = split_tokens(existing);
        assert_eq!(
            tokens,
            ["-L", r"C:\engines\e\share\qemu", "-incoming", "defer"]
        );
        assert_eq!(join_tokens(&tokens), existing);
    }

    /// The assembled `extra_args` round-trips through the typed config
    /// shape `reims-ctl` parses: split to tokens, stored as the array form,
    /// re-parsed, and re-joined - not a substring assertion.
    #[test]
    fn assembled_extra_args_round_trips_through_the_ctl_config_shape() {
        let bridge = config(NetworkMode::Bridge, Some("52:54:00:aa:bb:cc"));
        let rendered = extra_args(Some(SHARE_SPACED), &bridge, &sockets("C:/Reims Studio"));
        let tokens = split_tokens(&rendered);
        let encoded = tokens
            .iter()
            .map(|token| toml::Value::String(token.clone()).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let fixture = format!(
            "name = \"vm1\"\ndisk = 'C:/x/disk.qcow2'\nextra_args = [{encoded}]\n\
             future_key = \"kept\"\n[network]\nmac = \"52:54:00:aa:bb:cc\"\n\
             [[network.forwards]]\nprotocol = \"tcp\"\nbind = \"all\"\n\
             host_port = 1445\nguest_port = 445\n[display]\ncount = 2\n\
             [[usb]]\nid = \"1234:5678\"\n"
        );
        let parsed = CtlVmConfig::parse(&fixture).expect("reims-ctl shape parses");
        assert_eq!(parsed.extra_arg_tokens(), tokens);
        // Re-joining the parsed tokens through the one quoting function
        // reproduces the assembled string exactly.
        assert_eq!(super::join_tokens(&parsed.extra_arg_tokens()), rendered);
        assert_eq!(parsed.network_mac().as_deref(), Some("52:54:00:aa:bb:cc"));
        assert_eq!(parsed.displays(), 2);
        assert_eq!(
            parsed.usb_ids(),
            [String::from("1234:5678")].into_iter().collect()
        );
        // Unknown fields survive a write round trip of the same shape.
        let written = parsed.to_toml_string().expect("shape serializes");
        let reparsed = CtlVmConfig::parse(&written).expect("written shape parses");
        assert_eq!(reparsed, parsed);
        assert_eq!(
            reparsed.extra.get("future_key"),
            Some(&toml::Value::String(String::from("kept")))
        );
    }

    /// The per-VM spec renders every follow-up channel once, from the same
    /// inputs the create planner reads.
    #[test]
    fn the_registration_spec_renders_all_follow_up_argv() {
        let sockets = sockets("C:/x");
        let mut config = config(NetworkMode::Off, Some("52:54:00:aa:bb:cc"));
        config.disk_bus = DiskBus::SataLegacy;
        config.disk_cache = DiskCache::None;
        let usb = [String::from("1234:5678")];
        let registration = VmRegistration {
            name: "vm1",
            firmware_share: Some(std::path::Path::new("C:/engines/e/share/qemu")),
            network: NetworkFragments::for_config(&config, &sockets),
            disk_controller: config.disk_bus,
            disk_cache: config.disk_cache,
            usb_ids: &usb,
            forwards: &[],
            forwards_supported: true,
            offline: false,
            disk_cache_create_supported: false,
        };
        let extras = registration.render();
        assert!(extras.extra_args.starts_with("-L C:/engines/e/share/qemu "));
        assert_eq!(
            extras.controller_set,
            Some(vec![
                String::from("set"),
                String::from("vm1"),
                String::from("--disk-controller"),
                String::from("ahci"),
            ])
        );
        assert_eq!(
            extras.disk_cache_set,
            Some(vec![
                String::from("set"),
                String::from("vm1"),
                String::from("--disk-cache"),
                String::from("none"),
            ])
        );
        assert_eq!(
            extras.usb_set,
            Some(vec![
                String::from("usb"),
                String::from("vm1"),
                String::from("--add"),
                String::from("1234:5678"),
            ])
        );
        // The spec is stable over its own output, which the tool's token
        // grammar reads back unchanged.
        assert_eq!(registration.extra_args(), extras.extra_args);
        assert_eq!(
            join_tokens(&split_tokens(&extras.extra_args)),
            extras.extra_args
        );
    }

    /// A recorded previous agent port renders a second chardev and a second
    /// guestfwd on the same management netdev, so the old agent can still
    /// reach the bridge after a port change.
    #[test]
    fn a_legacy_bridge_port_renders_a_second_guestfwd() {
        let mut endpoints = sockets("/tmp/root");
        endpoints.legacy_bridge_ports = vec![9090, 7070];
        let config = config(NetworkMode::Off, Some("52:54:00:aa:bb:cc"));
        let rendered = NetworkFragments::with_tap(&config, &endpoints, None).render();
        assert!(
            rendered.contains("socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080"),
            "{rendered}"
        );
        assert!(
            rendered.contains("socket,id=reimstools-guestfwd-legacy,host=127.0.0.1,port=9090"),
            "{rendered}"
        );
        assert!(
            rendered.contains("guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd"),
            "{rendered}"
        );
        assert!(
            rendered.contains("guestfwd=tcp:10.222.0.2:9090-chardev:reimstools-guestfwd-legacy"),
            "{rendered}"
        );
        assert!(
            rendered.contains("socket,id=reimstools-guestfwd-legacy-1,host=127.0.0.1,port=7070"),
            "{rendered}"
        );
        assert!(
            rendered.contains("guestfwd=tcp:10.222.0.2:7070-chardev:reimstools-guestfwd-legacy-1"),
            "{rendered}"
        );
        // One netdev carries every mapping, and no legacy pair renders when
        // no port change was recorded.
        assert_eq!(rendered.matches("user,id=reimstools-net").count(), 1);
        assert!(
            !NetworkFragments::with_tap(&config, &sockets("/tmp/root"), None)
                .render()
                .contains("guestfwd-legacy")
        );
    }
}
