//! Linux uplink resolution for the kernel TAP bridge path.
//!
//! There is no capture GUID on Linux: the selected interface *name*
//! (ethernet NIC or kernel bridge) is the key, and the app lifecycle
//! attaches the VM's TAP device to that interface (or to the shared
//! `reimsbr0` bridge) with `ip link`. Resolution here therefore only
//! proves the named interface exists and can carry a bridge — wireless
//! is refused with the same honest sentence Windows uses (a Wi-Fi
//! bridge without WDS cannot carry the guest MAC), loopback is refused,
//! and an explicitly `down` interface is refused. An `unknown`
//! operstate (typical for bridges) is allowed through.
//!
//! [`available_linux`] probes the two host prerequisites the TAP path
//! cannot work without: iproute2's `ip` on `PATH` and `/dev/net/tun`.

use std::path::{Path, PathBuf};

use crate::adapters_linux::{LinuxAdapter, OperState, list_from_sysfs_root};
use crate::{Error, LinuxBridgePrerequisites, ResolvedUplink};

/// The TUN/TAP device node the kernel bridge path opens through QEMU.
pub const TUN_DEVICE: &str = "/dev/net/tun";

/// Whether `path` is an executable file (any execute bit on Unix,
/// mere file existence elsewhere — the fixture-friendly reading).
fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Whether an executable named `ip` sits in any of `dirs`. Pure over
/// the directory list so the PATH probe is tested against a stub dir.
fn iproute2_on_path_in(dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|dir| is_executable_file(&dir.join("ip")))
}

/// Probes both TAP prerequisites against the live host.
pub fn prerequisites() -> LinuxBridgePrerequisites {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    prerequisites_from(iproute2_on_path_in(&dirs), Path::new(TUN_DEVICE).exists())
}

/// Builds the prerequisites from already-probed facts (the app layer
/// probes once and shares the answer with Doctor and lifecycle).
pub fn prerequisites_from(iproute2: bool, tun_device: bool) -> LinuxBridgePrerequisites {
    LinuxBridgePrerequisites {
        iproute2,
        tun_device,
    }
}

/// Whether the Linux TAP bridge path can run here; the first missing
/// prerequisite is named in the error.
pub fn available_linux() -> Result<(), Error> {
    match prerequisites().missing().first() {
        Some(missing) => Err(Error::LinuxBridgePrerequisite(missing)),
        None => Ok(()),
    }
}

fn resolve_from_adapters(
    adapters: &[LinuxAdapter],
    key: &str,
    index: u32,
    wireless_override: Option<bool>,
) -> Result<ResolvedUplink, Error> {
    let wanted = key.trim();
    let Some(adapter) = adapters.iter().find(|adapter| adapter.name == wanted) else {
        return Err(Error::AdapterMissing);
    };
    if index != 0 && adapter.ifindex != index {
        return Err(Error::AdapterMissing);
    }
    if adapter.loopback {
        return Err(Error::Unsupported(
            "loopback interface cannot serve as a bridge uplink",
        ));
    }
    let wireless = wireless_override.unwrap_or(adapter.wireless);
    if wireless {
        return Err(Error::Unsupported(crate::WIRELESS_UPLINK_UNSUPPORTED));
    }
    if adapter.operstate == OperState::Down {
        return Err(Error::UplinkDown);
    }
    Ok(ResolvedUplink {
        key: adapter.name.clone(),
        name: adapter.name.clone(),
        physical_index: adapter.ifindex,
        carrier_index: adapter.ifindex,
        // No capture GUID exists on Linux: the interface name occupies
        // the field (documented on ResolvedUplink), never opened.
        capture_guid: adapter.name.clone(),
        mac: adapter.mac,
        mtu: adapter.mtu,
        wireless: false,
        is_bridge: adapter.is_bridge,
        bridge_of: adapter.bridge_of.clone(),
    })
}

/// Resolves an uplink by interface name (and optionally ifindex).
/// The `guid` parameter keeps the cross-platform signature; on Linux
/// it is the interface name.
pub fn resolve_uplink(
    guid: &str,
    index: u32,
    wireless_override: Option<bool>,
) -> Result<ResolvedUplink, Error> {
    let adapters = list_from_sysfs_root(Path::new(crate::adapters_linux::SYSFS_NET_ROOT))?;
    resolve_from_adapters(&adapters, guid, index, wireless_override)
}

/// Resolves a stored selection key (the interface name on Linux).
pub fn resolve_by_key(key: &str) -> Result<ResolvedUplink, Error> {
    resolve_uplink(key, 0, None)
}

#[cfg(test)]
mod tests {
    use super::{available_linux, iproute2_on_path_in, prerequisites_from, resolve_from_adapters};
    use crate::Error;
    use crate::adapters_linux::{LinuxAdapter, OperState};

    fn adapter(name: &str, operstate: OperState) -> LinuxAdapter {
        LinuxAdapter {
            name: name.to_owned(),
            ifindex: 2,
            operstate,
            mac: [0x52, 0x54, 0, 0xaa, 0xbb, 0xcc],
            mtu: 1500,
            speed_mbps: Some(1000),
            wireless: false,
            loopback: false,
            is_bridge: false,
            members: Vec::new(),
            bridge_of: None,
        }
    }

    fn matrix() -> Vec<LinuxAdapter> {
        let mut wire = adapter("eth0", OperState::Up);
        wire.bridge_of = Some(String::from("br0"));
        let mut wifi = adapter("wlan0", OperState::Up);
        wifi.wireless = true;
        wifi.ifindex = 3;
        let mut lo = adapter("lo", OperState::Unknown);
        lo.loopback = true;
        lo.ifindex = 1;
        let mut down0 = adapter("down0", OperState::Down);
        down0.ifindex = 5;
        let mut bridge = adapter("br0", OperState::Unknown);
        bridge.is_bridge = true;
        bridge.members = vec![String::from("eth0")];
        bridge.ifindex = 4;
        vec![wire, wifi, lo, down0, bridge]
    }

    #[test]
    fn resolve_matches_by_name_and_reports_the_bridge_shape() {
        let adapters = matrix();
        let resolved = resolve_from_adapters(&adapters, "eth0", 0, None).expect("eth0 resolves");
        assert_eq!(resolved.key, "eth0");
        assert_eq!(resolved.name, "eth0");
        assert_eq!(
            resolved.capture_guid, "eth0",
            "the name occupies the GUID field on Linux"
        );
        assert_eq!(resolved.physical_index, 2);
        assert_eq!(resolved.mac, [0x52, 0x54, 0, 0xaa, 0xbb, 0xcc]);
        assert_eq!(resolved.mtu, 1500);
        assert!(!resolved.is_bridge);
        assert_eq!(resolved.bridge_of.as_deref(), Some("br0"));

        // ifindex, when given, must agree with the name.
        assert!(resolve_from_adapters(&adapters, "eth0", 2, None).is_ok());
        assert!(matches!(
            resolve_from_adapters(&adapters, "eth0", 99, None),
            Err(Error::AdapterMissing)
        ));

        // A bridge resolves as itself, unknown operstate included.
        let bridge = resolve_from_adapters(&adapters, "br0", 0, None).expect("bridge resolves");
        assert!(bridge.is_bridge);

        // Surrounding whitespace in a stored key is harmless.
        assert!(resolve_from_adapters(&adapters, "  eth0 ", 0, None).is_ok());
    }

    #[test]
    fn resolve_refuses_wireless_loopback_down_and_missing() {
        let adapters = matrix();

        match resolve_from_adapters(&adapters, "wlan0", 0, None) {
            Err(Error::Unsupported(message)) => {
                assert_eq!(message, crate::WIRELESS_UPLINK_UNSUPPORTED);
            }
            other => panic!("wireless must be Unsupported with the pinned text, got {other:?}"),
        }
        // An explicit wired assertion overrides detection, like Windows.
        assert!(resolve_from_adapters(&adapters, "wlan0", 0, Some(false)).is_ok());

        assert!(matches!(
            resolve_from_adapters(&adapters, "lo", 0, None),
            Err(Error::Unsupported(message)) if message.contains("loopback")
        ));
        assert!(matches!(
            resolve_from_adapters(&adapters, "down0", 0, None),
            Err(Error::UplinkDown)
        ));
        assert!(matches!(
            resolve_from_adapters(&adapters, "no-such0", 0, None),
            Err(Error::AdapterMissing)
        ));
        assert!(matches!(
            resolve_from_adapters(&adapters, "", 0, None),
            Err(Error::AdapterMissing)
        ));
    }

    #[test]
    fn prerequisites_name_every_missing_piece() {
        let ready = prerequisites_from(true, true);
        assert!(ready.is_ready());
        assert!(ready.missing().is_empty());

        let no_tools = prerequisites_from(false, false);
        assert!(!no_tools.is_ready());
        assert_eq!(
            no_tools.missing(),
            ["iproute2 (ip command)", "/dev/net/tun device"]
        );
        assert_eq!(
            prerequisites_from(true, false).missing(),
            ["/dev/net/tun device"]
        );
        assert_eq!(
            prerequisites_from(false, true).missing(),
            ["iproute2 (ip command)"]
        );
    }

    #[test]
    fn available_linux_names_the_first_missing_prerequisite() {
        // The live host here (Windows CI / a Linux box without the
        // prerequisites) cannot be assumed ready: only pin the shape —
        // when it errors, it names a prerequisite; when it passes, the
        // probe genuinely found both.
        match available_linux() {
            Ok(()) => {}
            Err(Error::LinuxBridgePrerequisite(missing)) => {
                assert!(
                    ["iproute2 (ip command)", "/dev/net/tun device"].contains(&missing),
                    "unexpected missing prerequisite {missing:?}"
                );
            }
            other => panic!("available_linux must be ready or name a prerequisite, got {other:?}"),
        }
    }

    #[test]
    fn iproute2_probe_finds_an_executable_ip_stub() {
        let dir = tempfile::tempdir().expect("stub dir");
        assert!(!iproute2_on_path_in(&[dir.path().to_path_buf()]));
        let ip = dir.path().join("ip");
        std::fs::write(&ip, b"stub").expect("ip stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ip, std::fs::Permissions::from_mode(0o755))
                .expect("exec bit");
        }
        assert!(iproute2_on_path_in(&[dir.path().to_path_buf()]));
        // A later dir still counts when the first is empty.
        let empty = tempfile::tempdir().expect("empty dir");
        assert!(iproute2_on_path_in(&[
            empty.path().to_path_buf(),
            dir.path().to_path_buf(),
        ]));
        assert!(!iproute2_on_path_in(&[]));
    }
}
