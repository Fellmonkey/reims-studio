//! Linux adapter enumeration from sysfs (`/sys/class/net`).
//!
//! The sysfs root is injectable ([`list_from_sysfs_root`]) following the
//! project's `*_from_<root>` fixture pattern, so the parsing is tested
//! against a tempdir tree on every host. Per interface `<root>/<name>`:
//! `ifindex` and `operstate` and `address` (MAC) and `mtu` and `speed`
//! are plain files; wireless is the presence of a `wireless/` directory
//! (the sysfs choice — no `/proc/net/wireless` parsing); a bridge is a
//! `bridge/` directory whose `brif/` entries name its member ports.
//!
//! Decisions pinned here:
//!
//! * Loopback interfaces stay in the listing with [`LinuxAdapter::loopback`]
//!   set (from the `IFF_LOOPBACK` bit of `flags`, falling back to the
//!   conventional `lo` name when `flags` is unreadable). Filtering them
//!   out of the picker is a UI decision; resolution refuses them.
//! * `operstate` `unknown` (bridges and bonds commonly report it) maps
//!   to [`OperState::Unknown`]: the public status reads
//!   `"Disconnected"` so the picker will not offer it as carrying, but
//!   resolution refuses only an explicit `down`.
//! * An entry without a parseable `ifindex` is not a netdev we can
//!   name stably and is skipped, never guessed.
//! * `bridge_of` is derived by scanning every bridge's `brif/` member
//!   names, which works identically against a fixture tree and real
//!   sysfs (where `brif` entries are symlinks to the member devices).

use std::collections::HashMap;
use std::path::Path;

use crate::Error;

/// The real sysfs network root.
pub const SYSFS_NET_ROOT: &str = "/sys/class/net";

/// `IFF_LOOPBACK` in `/sys/class/net/<iface>/flags`.
const IFF_LOOPBACK: u32 = 0x8;

/// Kernel operational state parsed from `operstate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OperState {
    Up,
    Down,
    Unknown,
}

impl OperState {
    fn parse(text: &str) -> Self {
        match text.trim() {
            "up" => Self::Up,
            "down" => Self::Down,
            _ => Self::Unknown,
        }
    }

    /// The public picker status spelling.
    fn status(self) -> &'static str {
        match self {
            Self::Up => "Up",
            Self::Down | Self::Unknown => "Disconnected",
        }
    }
}

/// One Linux interface as sysfs reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinuxAdapter {
    pub name: String,
    pub ifindex: u32,
    pub operstate: OperState,
    pub mac: [u8; 6],
    pub mtu: u32,
    /// Link speed in Mbit/s as sysfs spells it (`-1` = unknown -> `None`).
    pub speed_mbps: Option<i64>,
    pub wireless: bool,
    pub loopback: bool,
    pub is_bridge: bool,
    /// Bridge member names when [`Self::is_bridge`].
    pub members: Vec<String>,
    /// The bridge this interface is a port of, when any.
    pub bridge_of: Option<String>,
}

fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// Loopback from the `flags` file's `IFF_LOOPBACK` bit; the name `lo`
/// is only the fallback when `flags` cannot be read or parsed.
fn is_loopback(dir: &Path, name: &str) -> bool {
    if let Some(flags) = read_trim(&dir.join("flags")) {
        let digits = flags.trim_start_matches("0x").trim_start_matches("0X");
        if let Ok(value) = u32::from_str_radix(digits, 16) {
            return value & IFF_LOOPBACK != 0;
        }
    }
    name == "lo"
}

fn bridge_members(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir.join("bridge/brif")) else {
        return Vec::new();
    };
    let mut members: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .collect();
    members.sort();
    members
}

/// Human-readable link speed from sysfs Mbit/s, through the same shared
/// spelling as the Windows backend (`""` unknown, Gbps only for exact
/// multiples of 1000).
fn format_speed(speed_mbps: Option<i64>) -> String {
    crate::link_speed::format_link_speed_mbps(speed_mbps.and_then(|mbps| u64::try_from(mbps).ok()))
}

impl LinuxAdapter {
    /// Maps this sysfs interface onto the crate's public [`crate::Adapter`]:
    /// the interface name is both the key and the display name, `guid`
    /// stays empty (Linux interfaces have none) and `description` stays
    /// empty (sysfs carries none).
    pub(crate) fn to_adapter(&self) -> crate::Adapter {
        crate::Adapter {
            key: self.name.clone(),
            index: self.ifindex,
            guid: String::new(),
            name: self.name.clone(),
            description: String::new(),
            status: self.operstate.status().to_string(),
            speed: format_speed(self.speed_mbps),
            wireless: self.wireless,
            loopback: self.loopback,
            is_bridge: self.is_bridge,
            bridge_of: self.bridge_of.clone(),
            members: self.members.clone(),
        }
    }
}

/// Lists the interfaces under `root` (a `/sys/class/net`-shaped tree),
/// sorted by ifindex like the Windows enumeration.
pub(crate) fn list_from_sysfs_root(root: &Path) -> Result<Vec<LinuxAdapter>, Error> {
    let entries = std::fs::read_dir(root)?;
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .collect();
    names.sort();

    let mut adapters: Vec<LinuxAdapter> = Vec::new();
    for name in names {
        let dir = root.join(&name);
        if !dir.is_dir() {
            continue;
        }
        let Some(ifindex) = read_trim(&dir.join("ifindex"))
            .and_then(|text| text.parse::<u32>().ok())
            .filter(|index| *index != 0)
        else {
            continue;
        };
        let operstate = read_trim(&dir.join("operstate"))
            .as_deref()
            .map_or(OperState::Unknown, OperState::parse);
        let mac = read_trim(&dir.join("address"))
            .and_then(|text| crate::parse_mac(&text).ok())
            .unwrap_or([0u8; 6]);
        let mtu = read_trim(&dir.join("mtu"))
            .and_then(|text| text.parse::<u32>().ok())
            .unwrap_or(0);
        let speed_mbps = read_trim(&dir.join("speed"))
            .and_then(|text| text.parse::<i64>().ok())
            .filter(|mbps| *mbps >= 0);
        let is_bridge = dir.join("bridge").is_dir();
        adapters.push(LinuxAdapter {
            members: if is_bridge {
                bridge_members(&dir)
            } else {
                Vec::new()
            },
            name: name.clone(),
            ifindex,
            operstate,
            mac,
            mtu,
            speed_mbps,
            wireless: dir.join("wireless").is_dir(),
            loopback: is_loopback(&dir, &name),
            is_bridge,
            bridge_of: None,
        });
    }

    // Port -> bridge mapping from each bridge's member list.
    let mut bridge_of: HashMap<String, String> = HashMap::new();
    for adapter in &adapters {
        if adapter.is_bridge {
            for member in &adapter.members {
                bridge_of.insert(member.clone(), adapter.name.clone());
            }
        }
    }
    for adapter in &mut adapters {
        if let Some(bridge) = bridge_of.get(&adapter.name) {
            adapter.bridge_of = Some(bridge.clone());
        }
    }

    adapters.sort_by_key(|adapter| adapter.ifindex);
    Ok(adapters)
}

/// Lists Linux network adapters from the live sysfs tree.
pub fn list_adapters() -> Result<Vec<crate::Adapter>, Error> {
    Ok(list_from_sysfs_root(Path::new(SYSFS_NET_ROOT))?
        .iter()
        .map(LinuxAdapter::to_adapter)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{LinuxAdapter, OperState, format_speed, list_from_sysfs_root};

    fn iface(root: &std::path::Path, name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("iface dir");
        for (file, value) in files {
            std::fs::write(dir.join(file), value).expect("iface file");
        }
        dir
    }

    /// A `/sys/class/net`-shaped fixture: `lo` (loopback, unknown
    /// operstate), `eth0` (up, member of `br0`), `wlan0` (wireless),
    /// `br0` (bridge with members) and `down0` (down), plus a `broken0`
    /// entry with no ifindex that must be skipped.
    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("sysfs fixture");
        let root = dir.path();
        iface(
            root,
            "lo",
            &[
                ("ifindex", "1\n"),
                ("operstate", "unknown\n"),
                ("address", "00:00:00:00:00:00\n"),
                ("mtu", "65536\n"),
                ("flags", "0x49\n"),
            ],
        );
        iface(
            root,
            "eth0",
            &[
                ("ifindex", "2\n"),
                ("operstate", "up\n"),
                ("address", "52:54:00:aa:bb:cc\n"),
                ("mtu", "1500\n"),
                ("speed", "1000\n"),
                ("flags", "0x1003\n"),
            ],
        );
        let wlan = iface(
            root,
            "wlan0",
            &[
                ("ifindex", "3\n"),
                ("operstate", "up\n"),
                ("address", "52:54:00:dd:ee:ff\n"),
                ("mtu", "1500\n"),
                ("speed", "-1\n"),
                ("flags", "0x1003\n"),
            ],
        );
        std::fs::create_dir(wlan.join("wireless")).expect("wireless dir");
        let bridge = iface(
            root,
            "br0",
            &[
                ("ifindex", "4\n"),
                ("operstate", "up\n"),
                ("address", "52:54:00:11:22:33\n"),
                ("mtu", "1500\n"),
                ("flags", "0x1003\n"),
            ],
        );
        let brif = bridge.join("bridge/brif");
        std::fs::create_dir_all(brif.join("eth0")).expect("brif eth0");
        std::fs::create_dir_all(brif.join("reims-tap0")).expect("brif tap");
        iface(
            root,
            "down0",
            &[
                ("ifindex", "5\n"),
                ("operstate", "down\n"),
                ("address", "52:54:00:00:00:05\n"),
                ("mtu", "1500\n"),
                ("flags", "0x1002\n"),
            ],
        );
        iface(root, "broken0", &[("operstate", "up\n")]);
        dir
    }

    fn by_name<'a>(adapters: &'a [LinuxAdapter], name: &str) -> &'a LinuxAdapter {
        adapters
            .iter()
            .find(|adapter| adapter.name == name)
            .unwrap_or_else(|| panic!("{name} listed"))
    }

    #[test]
    fn sysfs_fixture_parses_the_whole_matrix() {
        let dir = fixture();
        let adapters = list_from_sysfs_root(dir.path()).expect("sysfs listing");

        // Sorted by ifindex; the ifindex-less entry is skipped.
        let names: Vec<&str> = adapters.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["lo", "eth0", "wlan0", "br0", "down0"]);

        let lo = by_name(&adapters, "lo");
        assert!(lo.loopback, "IFF_LOOPBACK in flags marks loopback");
        assert_eq!(lo.operstate, OperState::Unknown);
        assert_eq!(lo.ifindex, 1);
        assert_eq!(lo.mtu, 65536);

        let eth = by_name(&adapters, "eth0");
        assert_eq!(eth.operstate, OperState::Up);
        assert_eq!(eth.mac, [0x52, 0x54, 0, 0xaa, 0xbb, 0xcc]);
        assert_eq!(eth.mtu, 1500);
        assert_eq!(eth.speed_mbps, Some(1000));
        assert!(!eth.wireless && !eth.loopback && !eth.is_bridge);
        assert_eq!(
            eth.bridge_of.as_deref(),
            Some("br0"),
            "brif scan finds the port's bridge"
        );

        let wlan = by_name(&adapters, "wlan0");
        assert!(wlan.wireless, "wireless/ directory marks a WLAN device");
        assert_eq!(wlan.speed_mbps, None, "-1 speed is unknown, not 0");

        let bridge = by_name(&adapters, "br0");
        assert!(bridge.is_bridge, "bridge/ directory marks a kernel bridge");
        assert_eq!(bridge.members, ["eth0", "reims-tap0"]);
        assert_eq!(bridge.bridge_of, None);

        let down = by_name(&adapters, "down0");
        assert_eq!(down.operstate, OperState::Down);
    }

    #[test]
    fn public_adapter_mapping_uses_the_name_as_key() {
        let dir = fixture();
        let adapters = list_from_sysfs_root(dir.path()).expect("sysfs listing");
        let eth = by_name(&adapters, "eth0").to_adapter();
        assert_eq!(eth.key, "eth0");
        assert_eq!(eth.index, 2);
        assert!(eth.guid.is_empty(), "Linux interfaces have no GUID");
        assert_eq!(eth.name, "eth0");
        assert_eq!(eth.status, "Up");
        assert_eq!(eth.speed, "1 Gbps");
        assert!(!eth.is_bridge && eth.bridge_of.as_deref() == Some("br0"));

        let lo = by_name(&adapters, "lo").to_adapter();
        assert!(lo.loopback);
        assert_eq!(
            lo.status, "Disconnected",
            "operstate unknown reads Disconnected"
        );

        let wlan = by_name(&adapters, "wlan0").to_adapter();
        assert!(wlan.wireless);
        assert_eq!(wlan.speed, "", "unknown speed stays empty for the picker");

        let bridge = by_name(&adapters, "br0").to_adapter();
        assert!(bridge.is_bridge);
        assert_eq!(bridge.members, ["eth0", "reims-tap0"]);
    }

    #[test]
    fn loopback_falls_back_to_the_name_without_flags() {
        let dir = tempfile::tempdir().expect("sysfs fixture");
        iface(
            dir.path(),
            "lo",
            &[("ifindex", "1\n"), ("operstate", "unknown\n")],
        );
        iface(
            dir.path(),
            "eth9",
            &[
                ("ifindex", "9\n"),
                ("operstate", "up\n"),
                ("flags", "garbage\n"),
            ],
        );
        let adapters = list_from_sysfs_root(dir.path()).expect("sysfs listing");
        assert!(
            by_name(&adapters, "lo").loopback,
            "name fallback when flags is absent"
        );
        assert!(
            !by_name(&adapters, "eth9").loopback,
            "unparseable flags fall back to the name, not loopback"
        );
    }

    #[test]
    fn speed_formatting_shares_the_windows_policy() {
        assert_eq!(format_speed(None), "");
        assert_eq!(format_speed(Some(-1)), "");
        assert_eq!(format_speed(Some(0)), "");
        assert_eq!(format_speed(Some(100)), "100 Mbps");
        assert_eq!(format_speed(Some(1000)), "1 Gbps");
        assert_eq!(format_speed(Some(1500)), "1500 Mbps");
        assert_eq!(format_speed(Some(2500)), "2500 Mbps");
        assert_eq!(format_speed(Some(10_000)), "10 Gbps");
    }

    #[test]
    fn missing_sysfs_root_is_an_error_not_an_empty_list() {
        let dir = tempfile::tempdir().expect("sysfs fixture");
        let missing = dir.path().join("no-such-root");
        assert!(list_from_sysfs_root(&missing).is_err());
    }
}
