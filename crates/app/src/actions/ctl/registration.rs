//! Registration facts: the disk-controller follow-up `set` and the
//! staleness check that decides when a `reims-ctl` registration must be
//! recreated before a start.
//!
//! Split out of `ctl.rs` (the 2,800-line source ratchet): everything
//! here is a pure reading of a `vm.toml` text or of the configured
//! [`VmConfig`] — no process spawning, which stays in `ctl.rs`.

use std::path::Path;

use reims_core::contracts::UsbDevice;
use reims_core::prelude::{
    DiskBus, DiskCache, ForwardBind, GraphicsMode, GuestForward, NetworkMode, VmConfig,
};

use super::ctl_vm_dir;

/// The disk controller a registration gets when nothing asks otherwise:
/// NVMe, the launcher's own default ([`DiskBus::Nvme`]) and the tool's.
/// `create --help` names no controller flag and no default, so a
/// configured NVMe needs no follow-up `set` on any tool, while any other
/// controller is applied explicitly after registration (and refused
/// beforehand on a tool whose `set` cannot take it).
pub(crate) const TOOL_DEFAULT_DISK_CONTROLLER: DiskBus = DiskBus::Nvme;

/// The disk cache a registration gets when nothing asks otherwise: the
/// launcher's [`DiskCache::Default`], which the tool spells `writeback`
/// itself. A configured default passes no `--disk-cache` flag anywhere;
/// any other cache rides `create` when the tool advertises the flag,
/// else a post-register `set` (and is refused beforehand on a tool
/// offering neither).
pub(crate) const TOOL_DEFAULT_DISK_CACHE: DiskCache = DiskCache::Default;

/// The post-register `reims-ctl set` argv that moves a freshly registered
/// VM to its configured disk controller, or `None` when the configured
/// controller is the tool default and no `set` is needed. Pure: pinned by
/// unit tests, executed by [`CtlClient::register`] after `create`.
pub(crate) fn controller_set_args(config: &VmConfig) -> Option<Vec<String>> {
    (config.disk_bus != TOOL_DEFAULT_DISK_CONTROLLER).then(|| {
        vec![
            String::from("set"),
            config.name.clone(),
            String::from("--disk-controller"),
            config.disk_bus.ctl_value().to_owned(),
        ]
    })
}

/// The post-register `reims-ctl set` argv that moves a freshly registered
/// VM to its configured disk cache, or `None` when the cache is the
/// default (the tool's own spelling applies) or `create` already carried
/// the flag (`create_supported`). Pure: pinned by unit tests, executed
/// by [`CtlClient::register`] after `create`.
pub(crate) fn disk_cache_set_args(
    config: &VmConfig,
    create_supported: bool,
) -> Option<Vec<String>> {
    (config.disk_cache != TOOL_DEFAULT_DISK_CACHE && !create_supported).then(|| {
        vec![
            String::from("set"),
            config.name.clone(),
            String::from("--disk-cache"),
            config.disk_cache.ctl_value().to_owned(),
        ]
    })
}

/// The post-register `reims-ctl usb` argv that hands the configured USB
/// devices to a freshly registered VM, or `None` when the VM asks for no
/// passthrough devices. USB has no `create` flag: devices are applied
/// with `reims-ctl usb <name> --add vid:pid` right after registration
/// (one `--add` per device), so a VM saved with devices actually boots
/// with them instead of only carrying them in its own `vm.toml`. Pure:
/// pinned by unit tests, executed by [`CtlClient::register`] after
/// `create`, with any tool failure propagated to the caller.
pub(crate) fn usb_set_args(config: &VmConfig) -> Option<Vec<String>> {
    if config.usb_devices.is_empty() {
        return None;
    }
    let mut args = vec![String::from("usb"), config.name.clone()];
    for device in &config.usb_devices {
        args.push(String::from("--add"));
        args.push(device.canonical_id());
    }
    Some(args)
}

/// Whether the forwards a `reims-ctl` settings file holds are the ones this
/// VM is configured with, in order. An unreadable file matches only a VM that
/// asks for no forwards; the path checks beside it judge the rest.
fn ctl_forwards_match(text: &str, forwards: &[GuestForward]) -> bool {
    let Ok(value) = toml::from_str::<toml::Value>(text) else {
        return forwards.is_empty();
    };
    let bind_name = |bind: ForwardBind| match bind {
        ForwardBind::Loopback => "loopback",
        ForwardBind::All => "all",
    };
    let expected: Vec<(String, String, i64, Option<String>, i64)> = forwards
        .iter()
        .map(|forward| {
            (
                forward.protocol.as_str().to_owned(),
                bind_name(forward.bind).to_owned(),
                i64::from(forward.host_port),
                forward.guest_addr.clone(),
                i64::from(forward.guest_port),
            )
        })
        .collect();
    let actual: Vec<(String, String, i64, Option<String>, i64)> = value
        .get("network")
        .and_then(|network| network.get("forwards"))
        .and_then(toml::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some((
                        row.get("protocol")?.as_str()?.to_owned(),
                        row.get("bind")?.as_str()?.to_owned(),
                        row.get("host_port")?.as_integer()?,
                        row.get("guest_addr")
                            .and_then(toml::Value::as_str)
                            .map(str::to_owned),
                        row.get("guest_port")?.as_integer()?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    actual == expected
}

/// Whether the USB devices a `reims-ctl` settings file holds (`[[usb]]`
/// rows) are the ones this VM is configured with, as sets of
/// `vid:pid` ids. A missing `[[usb]]` section while devices are expected,
/// or any extra registered device, counts as stale — the registration
/// must be recreated and the devices re-applied with `usb_set_args`, so
/// a device added or removed in the launcher's own `vm.toml` takes
/// effect at the next start instead of silently not applying. An
/// unreadable file matches only a VM that asks for no devices, as in
/// [`ctl_forwards_match`].
pub(crate) fn ctl_usb_stale(text: &str, expected: &[UsbDevice]) -> bool {
    let Ok(value) = toml::from_str::<toml::Value>(text) else {
        return !expected.is_empty();
    };
    let expected_ids: std::collections::BTreeSet<String> =
        expected.iter().map(UsbDevice::canonical_id).collect();
    let usb = value.get("usb");
    let actual_ids: std::collections::BTreeSet<String> = match usb {
        Some(toml::Value::Array(rows)) => rows.iter().filter_map(ctl_usb_row_id).collect(),
        Some(row @ toml::Value::Table(_)) => ctl_usb_row_id(row).into_iter().collect(),
        _ => std::collections::BTreeSet::new(),
    };
    actual_ids != expected_ids
}

/// The `vid:pid` id one `[[usb]]` row of a `reims-ctl` settings file
/// names, when the row spells it recognizably: a ready-made `id`, a
/// `vid`/`pid` pair (or their long spellings), or a plain string row.
/// Canonicalized to lowercase so a case-only spelling difference in the
/// hex ids never counts as stale.
fn ctl_usb_row_id(row: &toml::Value) -> Option<String> {
    if let Some(id) = row.as_str() {
        return Some(id.trim().to_lowercase());
    }
    if let Some(id) = row.get("id").and_then(toml::Value::as_str) {
        return Some(id.trim().to_lowercase());
    }
    let vid = usb_id_part(row, &["vid", "vendor_id", "vendor"]);
    let pid = usb_id_part(row, &["pid", "product_id", "product"]);
    match (vid, pid) {
        (Some(vid), Some(pid)) => Some(UsbDevice { vid, pid }.canonical_id()),
        _ => None,
    }
}

/// One half of a `vid:pid` id in a `[[usb]]` row: the first of `keys`
/// present, as its string spelling or as a four-hex-digit integer.
fn usb_id_part(row: &toml::Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match row.get(*key) {
        Some(toml::Value::String(value)) => Some(value.trim().to_owned()),
        Some(toml::Value::Integer(value)) => Some(format!("{value:04x}")),
        _ => None,
    })
}

/// Whether the `reims-ctl` registration no longer matches this portable
/// folder or engine and must be recreated before starting.
///
/// `reims-ctl` records absolute paths (disk, installer, engine share) in its
/// `vm.toml`. Moving the portable folder or switching engine builds leaves
/// those paths pointing at the old location/engine, and the tool then fails
/// to find its own configuration. The registration is stale when the file is
/// missing, mentions neither the current disk path nor the current engine's
/// paths, or disagrees about the installer attachment (the launcher's eject
/// only rewrites its own `vm.toml`; `reims-ctl` attaches whatever its copy
/// says, so a mismatch must re-register or the installer stays attached and
/// the VM keeps booting into its Recovery instead of the installed system),
/// or disagrees about the forwarded host ports it holds, or about the
/// resolution string it holds: toggling the aspect lock or resolving a
/// new auto size changes the shape/size the next start must register
/// (`expected_resolution`, the [`resolution_setting`] output for the
/// resolved config including the installed tool's shape support), and a
/// registration still holding the old spelling would boot the wrong
/// window shape — a shape is baked in at registration, unlike the
/// start-time env it replaced. The static display count is baked in the
/// same way: a registration whose `[display] count` (`expected_displays`)
/// disagrees — a missing line reads as one, as pre-multi-display
/// registrations saved — is stale. The sizing and device facts
/// (`vcpus`, `ram_mib`, `audio`, `gpu_select`, `disk_controller`) are
/// baked in at registration too, but their absent-key spelling in a
/// `vm.toml` written by an older tool is not pinned by any fixture: a
/// missing line there never counts as stale (a false negative keeps the
/// old registration one start longer; a guessed absent default would
/// re-register on every start), and only a present value that disagrees
/// with the expectation is stale. USB passthrough devices are the
/// exception to that absent-key rule: they are baked in by the
/// post-register `reims-ctl usb` step, so a registration holding a
/// different set of `[[usb]]` devices than configured (none recorded at
/// all while devices are expected, or extra devices since removed from
/// the launcher's config) is stale and re-registers, re-applying the
/// configured set.
pub(crate) fn ctl_registration_stale(
    root: &Path,
    name: &str,
    engine_id: &str,
    expected: &RegistrationExpectation<'_>,
) -> bool {
    let toml = ctl_vm_dir(root, name).join("vm.toml");
    let Ok(text) = std::fs::read_to_string(&toml) else {
        return true;
    };
    // Windows paths are case-insensitive, Linux paths are not: a
    // registration spelling a path with the wrong case matches only on
    // Windows. Separators are normalized on both hosts because reims-ctl
    // may write either.
    let case_insensitive = cfg!(windows);
    let normalized = text.replace('\\', "/").to_lowercase();
    // The disk the next start would register: `disk.qcow2` for an
    // image-backed VM, the raw device path for a passthrough one.
    let disk = expected.expected_disk;
    let engine = root
        .join("engines")
        .join(engine_id)
        .to_string_lossy()
        .into_owned();
    let ctl_attaches_installer =
        normalized.contains("installer =") || normalized.contains("installer.img");
    // A resume round-trip that only set `-incoming defer` once wiped the
    // `-L` firmware path from the registration; QEMU then exits failing to
    // find its ROM files. A bundle with a share dir needs it registered.
    let share = root
        .join("engines")
        .join(engine_id)
        .join("share")
        .join("qemu");
    let missing_share = share.is_dir() && !paths_match(&text, "share/qemu", case_insensitive);
    !paths_match(&text, disk, case_insensitive)
        || !paths_match(&text, &engine, case_insensitive)
        || ctl_attaches_installer != expected.installer_attached
        || missing_share
        || !ctl_forwards_match(&text, expected.forwards)
        || ctl_graphics_stale(&text, expected.graphics)
        || ctl_resolution_stale(&text, expected.expected_resolution)
        || ctl_displays_stale(&text, expected.expected_displays)
        || ctl_sizing_stale(&text, expected.vcpus, expected.ram_mib)
        || ctl_audio_stale(&text, expected.audio)
        || ctl_gpu_stale(&text, expected.gpu_select)
        || ctl_disk_controller_stale(&text, expected.disk_controller)
        || ctl_disk_cache_stale(&text, expected.disk_cache)
        || ctl_usb_stale(&text, expected.usb_devices)
        || ctl_network_stale(
            &text,
            expected.network_mode,
            expected.network_mgmt_mac,
            expected.network_fragments,
        )
}

/// Every expected registration fact the staleness check judges, named
/// field by field so no caller can swap two facts silently (the check
/// grew past the eight positional facts it started with).
pub(crate) struct RegistrationExpectation<'a> {
    /// Whether the installer is attached.
    pub(crate) installer_attached: bool,
    /// The forwarded host ports, in order.
    pub(crate) forwards: &'a [GuestForward],
    /// The configured graphics mode.
    pub(crate) graphics: GraphicsMode,
    /// The resolution spelling the next start would register.
    pub(crate) expected_resolution: &'a str,
    /// The configured static display count.
    pub(crate) expected_displays: u32,
    /// The configured vCPU count.
    pub(crate) vcpus: u32,
    /// The configured RAM in MiB.
    pub(crate) ram_mib: u64,
    /// Whether the configured VM has sound devices.
    pub(crate) audio: bool,
    /// The configured GPU selection (`""` for the tool's automatic pick).
    pub(crate) gpu_select: &'a str,
    /// The configured disk controller.
    pub(crate) disk_controller: DiskBus,
    /// The configured disk cache.
    pub(crate) disk_cache: DiskCache,
    /// The system-disk path the next start would register (`disk.qcow2`
    /// for an image-backed VM, the raw device path for a passthrough
    /// one), as one owned-or-borrowed spelling the caller computed.
    pub(crate) expected_disk: &'a str,
    /// The configured USB passthrough devices, in config order.
    pub(crate) usb_devices: &'a [UsbDevice],
    /// The configured guest-networking mode. Bridge/off registrations
    /// carry owned QEMU fragments in `extra_args` (see
    /// [`ctl_network_stale`]); NAT registrations must carry none.
    pub(crate) network_mode: NetworkMode,
    /// The configured management NIC MAC, when one was generated. The
    /// owned fragments spell it, so a registration holding a different
    /// (or no) management MAC is stale.
    pub(crate) network_mgmt_mac: Option<&'a str>,
    /// The owned QEMU fragments the next registration would write for
    /// this config (`owned_network_fragments` output; empty for NAT).
    /// Staleness judges the fragment *shape*, not just owned ids:
    /// a registration written by an older launcher build (old stream
    /// chardev spelling, pre-guestfwd management netdev, tx filter)
    /// is stale even though its ids still match, so the current
    /// shape is re-registered instead of booting the old one forever.
    pub(crate) network_fragments: &'a str,
}

/// Whether a registration text mentions `path`: separators are normalized
/// (reims-ctl may write either), and case is folded only on a
/// case-insensitive host (Windows). On Linux a case-only difference is a
/// different path and must count as stale.
pub(crate) fn paths_match(registered: &str, actual: &str, case_insensitive: bool) -> bool {
    let registered = registered.replace('\\', "/");
    let actual = actual.replace('\\', "/");
    if case_insensitive {
        registered.to_lowercase().contains(&actual.to_lowercase())
    } else {
        registered.contains(&actual)
    }
}

/// Whether the registered graphics mode disagrees with the configured one.
///
/// A registration written before graphics were recorded has no `graphics`
/// key: that reads as the accelerated default, so only a configured Safe
/// Mode (which such a registration cannot honor) counts as stale there.
pub(crate) fn ctl_graphics_stale(text: &str, graphics: GraphicsMode) -> bool {
    let expected = graphics.ctl_value();
    match ctl_registered_graphics(text) {
        Some(registered) => Some(registered.as_str()) != expected,
        None => graphics == GraphicsMode::SvgaSafe,
    }
}

/// The resolution a resume must set before its incoming start, when the
/// registered one differs from the expected one and the display count is
/// unchanged. A missing registered line changes nothing here (unlike
/// staleness, which treats it as stale for a fresh registration): what the
/// registration holds is unknown, so the resume leaves it alone.
pub(crate) fn resume_resolution_update(
    registered: Option<&str>,
    expected: &str,
    displays_match: bool,
) -> Option<String> {
    if !displays_match {
        return None;
    }
    match registered {
        Some(registered) if !registered.eq_ignore_ascii_case(expected) => {
            Some(expected.to_string())
        }
        _ => None,
    }
}

/// Whether the registered resolution disagrees with the one the next
/// start would register. A registration with no `resolution` line
/// cannot prove it holds the expected spelling, so it counts as stale
/// (unlike graphics, whose absent key reads as the accelerated default
/// a registration was necessarily created with).
pub(crate) fn ctl_resolution_stale(text: &str, expected: &str) -> bool {
    match ctl_registered_resolution(text) {
        Some(registered) => !registered.eq_ignore_ascii_case(expected),
        None => true,
    }
}

/// Whether the registered display count disagrees with the configured
/// one. A registration with no `[display] count` line predates static
/// multi-display (or holds the one default display, which upstream
/// does not save), so it reads as one.
pub(crate) fn ctl_displays_stale(text: &str, expected: u32) -> bool {
    ctl_registered_displays(text) != expected
}

/// The `[display] count = N` value of a `reims-ctl` settings file:
/// upstream saves the count under that key only above one, so a missing
/// line (or an unparseable one) reads as one display. Section-aware like
/// [`ctl_network_mac`], so a `count` elsewhere in the file never counts.
pub(crate) fn ctl_registered_displays(text: &str) -> u32 {
    let mut in_display = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_display = line == "[display]";
            continue;
        }
        if in_display
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("count")
        {
            return value.trim().parse::<u32>().unwrap_or(1);
        }
    }
    1
}

/// The `resolution = "…"` value of a `reims-ctl` settings file, if
/// present, read the way [`ctl_registered_graphics`] reads its line.
pub(crate) fn ctl_registered_resolution(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("resolution") {
            return Some(value.trim().trim_matches('"').trim_matches('\'').to_owned());
        }
    }
    None
}

/// The `graphics = "…"` value of a `reims-ctl` settings file, if present.
pub(crate) fn ctl_registered_graphics(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("graphics") {
            return Some(
                value
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .to_ascii_lowercase(),
            );
        }
    }
    None
}

/// The first `key = "…"` scalar value of a `reims-ctl` settings file, if
/// present, read the way [`ctl_registered_graphics`] reads its line (any
/// table, quotes trimmed). The sizing/device parsers below share it; a
/// key they do not recognize simply yields `None`.
fn ctl_registered_scalar(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case(key) {
            return Some(
                value
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim()
                    .to_owned(),
            );
        }
    }
    None
}

/// The `key = N` integer of a settings file, if present and parseable.
fn ctl_registered_int(text: &str, key: &str) -> Option<i64> {
    ctl_registered_scalar(text, key)?.parse().ok()
}

/// The `key = true|false` boolean of a settings file, if present.
fn ctl_registered_bool(text: &str, key: &str) -> Option<bool> {
    match ctl_registered_scalar(text, key)?
        .to_ascii_lowercase()
        .as_str()
    {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// The registered RAM in MiB, if present: `memory` spelled with a `G`/`M`
/// suffix (`8G`, `8192M`, as `create --memory` takes them) or as a plain
/// MiB count. Any other spelling reads as unknown, never as a mismatch.
fn ctl_registered_memory_mib(text: &str) -> Option<u64> {
    let raw = ctl_registered_scalar(text, "memory")?;
    let (digits, multiplier) = if let Some(number) = raw.strip_suffix(['G', 'g']) {
        (number, 1024)
    } else if let Some(number) = raw.strip_suffix(['M', 'm']) {
        (number, 1)
    } else {
        (raw.as_str(), 1)
    };
    digits
        .trim()
        .parse::<u64>()
        .ok()
        .map(|mib| mib.saturating_mul(multiplier))
}

/// Whether the registered sizing disagrees with the configured one. Only
/// a present `cpus`/`memory` value can disagree: an absent line (a
/// registration written before sizing was recorded, whose absent
/// spelling no fixture pins) never counts as stale — see
/// [`ctl_registration_stale`].
pub(crate) fn ctl_sizing_stale(text: &str, vcpus: u32, ram_mib: u64) -> bool {
    let cpus_stale = ctl_registered_int(text, "cpus").is_some_and(|n| n != i64::from(vcpus));
    let memory_stale = ctl_registered_memory_mib(text).is_some_and(|n| n != ram_mib);
    cpus_stale || memory_stale
}

/// Whether the registered audio choice disagrees with the configured
/// one; an absent `audio` line never counts as stale.
pub(crate) fn ctl_audio_stale(text: &str, audio: bool) -> bool {
    ctl_registered_bool(text, "audio").is_some_and(|registered| registered != audio)
}

/// Whether the registered GPU selection disagrees with the configured
/// one. An empty expectation (the tool's automatic pick) never counts
/// as stale — what an absent or automatic registered line spells is not
/// pinned — and only a present `gpu` value differing from a named
/// selection does.
pub(crate) fn ctl_gpu_stale(text: &str, gpu_select: &str) -> bool {
    let expected = gpu_select.trim();
    !expected.is_empty()
        && ctl_registered_scalar(text, "gpu")
            .is_some_and(|registered| !registered.eq_ignore_ascii_case(expected))
}

/// Whether the owned network fragments in a registration's `extra_args`
/// match the configured network mode *and the current fragment shape*.
///
/// Bridge/off modes register their QEMU networking as owned fragments
/// (`reimsbridge0*` for the main netdev, `reimstools-*` for the
/// management pair) through `set --extra-args`; NAT registers none. So:
/// NAT is stale when any owned id survived a mode switch back, bridge
/// is stale when either owned set is absent (or the recorded management
/// MAC is not the configured one), and off is stale when the main bridge
/// id appears or the management set vanishes. Beyond ids, the expected
/// fragment tokens themselves (`expected_fragments`, the caller-computed
/// `owned_network_fragments` output) must all be present and no obsolete
/// spelling may remain — otherwise a registration written by an older
/// launcher build stays "fresh" forever and boots its stale shape.
/// The uplink choice itself is encoded by the caller in the expected
/// fragments, so changing it re-registers only when the shape changes.
pub(crate) fn ctl_network_stale(
    text: &str,
    mode: NetworkMode,
    mgmt_mac: Option<&str>,
    expected_fragments: &str,
) -> bool {
    /// Spellings no current registration may carry: the tx redirector
    /// (removed — it looped guest TX through the relay), the single
    /// `chardev=` filter spelling, and the stream chardev bridge.
    const OBSOLETE: &[&str] = &[
        "filter-redirector",
        "chardev=reimsbridge0",
        "id=reimsbridge0,chardev",
        "chardev=reimstools-",
    ];
    // Quotes are stripped on both sides so a token quoted in the TOML
    // (`"socket,id=..."`) or in the expected fragments (paths with
    // spaces) compares by content; separators fold as elsewhere.
    let normalize = |s: &str| s.replace('\\', "/").replace('"', "").to_lowercase();
    let lower = normalize(text);
    let has_bridge = lower.contains("reimsbridge0");
    let has_mgmt = lower.contains("reimstools-");
    let mac_stale = mgmt_mac.is_some_and(|mac| !lower.contains(&mac.to_lowercase()));
    let obsolete = OBSOLETE.iter().any(|marker| lower.contains(marker));
    match mode {
        NetworkMode::Nat => has_bridge || has_mgmt,
        NetworkMode::Bridge | NetworkMode::Off => {
            if obsolete || mac_stale || !has_mgmt {
                return true;
            }
            if mode == NetworkMode::Bridge && !has_bridge {
                return true;
            }
            if mode == NetworkMode::Off && has_bridge {
                return true;
            }
            let expected = normalize(expected_fragments);
            expected
                .split_whitespace()
                .any(|token| !lower.contains(token))
        }
    }
}

/// Whether the registered disk controller disagrees with the configured
/// one; an absent `disk_controller` line never counts as stale (it may
/// spell the tool default, which needs no `set`).
pub(crate) fn ctl_disk_controller_stale(text: &str, bus: DiskBus) -> bool {
    ctl_registered_scalar(text, "disk_controller")
        .is_some_and(|registered| !registered.eq_ignore_ascii_case(bus.ctl_value()))
}

/// Whether the registered disk cache disagrees with the configured one;
/// an absent `disk_cache` line never counts as stale (it may spell the
/// tool default, which needs no flag at all). `default` and `writeback`
/// are one class: the default configuration registers no flag, so a tool
/// that records its own spelling writes `writeback` for it — and an
/// explicit writeback expectation matches that recording too.
pub(crate) fn ctl_disk_cache_stale(text: &str, cache: DiskCache) -> bool {
    fn class(value: &str) -> String {
        let lower = value.trim().to_ascii_lowercase();
        if lower == "default" {
            String::from("writeback")
        } else {
            lower
        }
    }
    ctl_registered_scalar(text, "disk_cache")
        .is_some_and(|registered| class(&registered) != class(cache.ctl_value()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::ctl::ctl_vm_dir;
    use std::path::Path;

    /// [`super::ctl_registration_stale`] over the fixed `vm1` fixtures
    /// with the planner defaults for the sizing/device facts (their keys
    /// are absent from the historical fixtures, which never stale).
    fn stale(
        root: &Path,
        engine: &str,
        installer_attached: bool,
        forwards: &[GuestForward],
        graphics: GraphicsMode,
        expected_resolution: &str,
        expected_displays: u32,
    ) -> bool {
        let disk = root
            .join("vms")
            .join("vm1")
            .join("disk.qcow2")
            .to_string_lossy()
            .into_owned();
        ctl_registration_stale(
            root,
            "vm1",
            engine,
            &super::RegistrationExpectation {
                installer_attached,
                forwards,
                graphics,
                expected_resolution,
                expected_displays,
                vcpus: 4,
                ram_mib: 8192,
                audio: true,
                gpu_select: "",
                disk_controller: DiskBus::Nvme,
                disk_cache: DiskCache::Default,
                expected_disk: &disk,
                usb_devices: &[],
                network_mode: NetworkMode::Nat,
                network_mgmt_mac: None,
                network_fragments: "",
            },
        )
    }

    #[test]
    fn a_disk_cache_change_makes_the_registration_stale_only_when_recorded() {
        use super::ctl_disk_cache_stale;

        // Absent line: never stale (it may spell the tool default).
        assert!(!ctl_disk_cache_stale("disk = 'x'\n", DiskCache::None));
        assert!(!ctl_disk_cache_stale("disk = 'x'\n", DiskCache::Default));
        // Present and matching: fresh, in either default spelling.
        assert!(!ctl_disk_cache_stale(
            "disk_cache = \"none\"\n",
            DiskCache::None
        ));
        assert!(!ctl_disk_cache_stale(
            "disk_cache = \"writeback\"\n",
            DiskCache::Default
        ));
        assert!(!ctl_disk_cache_stale(
            "disk_cache = \"default\"\n",
            DiskCache::Writeback
        ));
        // Present and disagreeing: stale, both directions.
        assert!(ctl_disk_cache_stale(
            "disk_cache = \"writeback\"\n",
            DiskCache::None
        ));
        assert!(ctl_disk_cache_stale(
            "disk_cache = \"unsafe\"\n",
            DiskCache::Default
        ));
        assert!(ctl_disk_cache_stale(
            "disk_cache = \"none\"\n",
            DiskCache::Unsafe
        ));
    }

    /// Owned-fragment staleness by mode AND shape: NAT must hold none
    /// of the owned ids, bridge needs both sets (and the configured
    /// management MAC), off needs the management set without the main
    /// bridge id — and every expected current-shape token must be
    /// present with no obsolete spelling left behind.
    #[test]
    fn network_owned_fragments_gate_staleness_by_mode() {
        use super::ctl_network_stale;
        use reims_core::contracts::NetworkMode;

        let nat_text = "extra_args = [\"-L\", \"C:/engines/e/share/qemu\"]\n";
        // Current shapes (direct tap/stream main netdev, management
        // subnet with guestfwd, no filter-redirector).
        let bridge_text = "extra_args = [\"-L\", \"C:/x\", \"-netdev\", \
            \"stream,id=reimsbridge0,addr.type=unix,addr.path=C:/x/bridge.sock\", \
            \"-chardev\", \"socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080\", \
            \"-netdev\", \"user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd\", \
            \"-device\", \"virtio-net-pci,netdev=reimstools-net,mac=52:54:00:AA:BB:CC,romfile=\",\"]\n";
        let off_text = "extra_args = [\"-netdev\", \"user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd\"]\n";
        // The pre-rework shape: plain user netdev + tx filter +
        // single-chardev spelling. Ids all present, shape obsolete.
        let legacy_bridge_text = "extra_args = [\"-netdev\", \
            \"stream,id=reimsbridge0,chardev=reimsbridge0-chardev\", \
            \"-netdev\", \"user,id=reimstools-net,ipv6=off\", \
            \"-device\", \"virtio-net-pci,netdev=reimstools-net,mac=52:54:00:AA:BB:CC,romfile=\", \
            \"-object\", \"filter-redirector,id=reimstools-filter-tx,netdev=reimstools-net,chardev=reimstools-out-chardev,queue=tx\"]\n";
        let bridge_fragments = "-netdev stream,id=reimsbridge0,addr.type=unix,addr.path=C:/x/bridge.sock \
            -netdev user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd";
        let off_fragments = "-netdev user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd";

        // NAT: clean text is fresh; any owned id left by a mode switch
        // back to NAT is stale.
        assert!(!ctl_network_stale(nat_text, NetworkMode::Nat, None, ""));
        assert!(ctl_network_stale(bridge_text, NetworkMode::Nat, None, ""));
        assert!(ctl_network_stale(off_text, NetworkMode::Nat, None, ""));

        // Bridge: both owned sets, configured management MAC
        // (case-insensitive) and every expected token present: fresh.
        assert!(!ctl_network_stale(
            bridge_text,
            NetworkMode::Bridge,
            Some("52:54:00:aa:bb:cc"),
            bridge_fragments,
        ));
        assert!(ctl_network_stale(
            nat_text,
            NetworkMode::Bridge,
            None,
            bridge_fragments
        ));
        assert!(ctl_network_stale(
            off_text,
            NetworkMode::Bridge,
            None,
            bridge_fragments
        ));
        assert!(ctl_network_stale(
            bridge_text,
            NetworkMode::Bridge,
            Some("52:54:00:11:22:33"),
            bridge_fragments,
        ));
        // Shape: a legacy registration (ids present, tokens/obsolete
        // markers wrong) is stale even with the right MAC.
        assert!(ctl_network_stale(
            legacy_bridge_text,
            NetworkMode::Bridge,
            Some("52:54:00:aa:bb:cc"),
            bridge_fragments,
        ));

        // Off: management set present, no main bridge id, current
        // shape: fresh; a surviving main bridge id is stale.
        assert!(!ctl_network_stale(
            off_text,
            NetworkMode::Off,
            None,
            off_fragments
        ));
        assert!(ctl_network_stale(
            bridge_text,
            NetworkMode::Off,
            None,
            off_fragments
        ));
        assert!(ctl_network_stale(
            nat_text,
            NetworkMode::Off,
            None,
            off_fragments
        ));
    }

    #[test]
    fn registration_is_stale_after_a_portable_move_or_engine_switch() {
        let root = std::env::temp_dir().join(format!("reims-ctl-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let engine = "win64-master-test";
        assert!(
            stale(
                &root,
                engine,
                false,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "missing registration is stale"
        );

        let dir = ctl_vm_dir(&root, "vm1");
        std::fs::create_dir_all(&dir).expect("ctl vm dir");
        let disk = root.join("vms").join("vm1").join("disk.qcow2");
        std::fs::write(
            dir.join("vm.toml"),
            format!(
                "disk = '{}'\nextra_args = [\"-L\", \"{}\"]\nresolution = \"1920x1080\"\n",
                disk.display().to_string().replace('\\', "/"),
                root.join("engines")
                    .join(engine)
                    .join("share/qemu")
                    .display()
                    .to_string()
                    .replace('\\', "/")
            ),
        )
        .expect("vm.toml");
        assert!(
            !stale(
                &root,
                engine,
                false,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "matching registration is fresh"
        );
        assert!(
            stale(
                &root,
                engine,
                true,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "an attached installer missing from the registration is stale"
        );
        assert!(
            stale(
                &root,
                "win64-other-engine",
                false,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "an engine switch makes the registration stale"
        );

        let share = root.join("engines").join(engine).join("share").join("qemu");
        std::fs::create_dir_all(&share).expect("share dir");
        std::fs::write(
            dir.join("vm.toml"),
            format!(
                "disk = '{}'\nresolution = \"1920x1080\"\n",
                disk.display().to_string().replace('\\', "/")
            ),
        )
        .expect("vm.toml without share");
        assert!(
            stale(
                &root,
                engine,
                false,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "a registration that lost its -L share path is stale"
        );

        // A registration holding the configured forwards is fresh for them and
        // stale for any other set, including none.
        std::fs::write(
            dir.join("vm.toml"),
            format!(
                "disk = '{}'\nextra_args = [\"-L\", \"{}\"]\nresolution = \"1920x1080\"\n[network]\n\
                 mac = \"52:54:00:aa:bb:cc\"\n[[network.forwards]]\n\
                 protocol = \"tcp\"\nbind = \"all\"\nhost_port = 1445\nguest_port = 445\n",
                disk.display().to_string().replace('\\', "/"),
                root.join("engines")
                    .join(engine)
                    .join("share/qemu")
                    .display()
                    .to_string()
                    .replace('\\', "/")
            ),
        )
        .expect("vm.toml with a forward");
        let _ = std::fs::remove_dir_all(&share);
        assert!(
            !stale(
                &root,
                engine,
                false,
                &[GuestForward::smb_lan()],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "a registration holding the configured forward is fresh"
        );
        assert!(
            stale(
                &root,
                engine,
                false,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "a registration holding a forward the VM no longer asks for is stale"
        );
        assert!(
            stale(
                &root,
                engine,
                false,
                &[GuestForward::ssh_loopback()],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "a registration holding a different forward is stale"
        );

        // The same registration judged against a new expected resolution
        // (aspect lock toggled on): the registered plain size no longer
        // matches the shape the next start must register.
        assert!(
            stale(
                &root,
                engine,
                false,
                &[GuestForward::smb_lan()],
                GraphicsMode::Reims,
                "16:9",
                1
            ),
            "a shape expected against a registered size is stale"
        );

        // The display count baked into the registration: judged against
        // the configured count, a `[display] count = 1` registration is
        // stale for three displays and fresh for one, and a registration
        // with no count line at all (pre-multi-display) reads as one.
        std::fs::write(
            dir.join("vm.toml"),
            format!(
                "disk = '{}'\nextra_args = [\"-L\", \"{}\"]\nresolution = \"1920x1080\"\n\
                 [display]\ncount = 1\n",
                disk.display().to_string().replace('\\', "/"),
                root.join("engines")
                    .join(engine)
                    .join("share/qemu")
                    .display()
                    .to_string()
                    .replace('\\', "/")
            ),
        )
        .expect("vm.toml with one display");
        assert!(
            !stale(
                &root,
                engine,
                false,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                1
            ),
            "a one-display registration is fresh for one display"
        );
        assert!(
            stale(
                &root,
                engine,
                false,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                3
            ),
            "a one-display registration is stale for three displays"
        );
        std::fs::write(
            dir.join("vm.toml"),
            format!(
                "disk = '{}'\nextra_args = [\"-L\", \"{}\"]\nresolution = \"1920x1080\"\n\
                 [display]\n",
                disk.display().to_string().replace('\\', "/"),
                root.join("engines")
                    .join(engine)
                    .join("share/qemu")
                    .display()
                    .to_string()
                    .replace('\\', "/")
            ),
        )
        .expect("vm.toml without a count line");
        assert!(
            stale(
                &root,
                engine,
                false,
                &[],
                GraphicsMode::Reims,
                "1920x1080",
                2
            ),
            "a registration with no count line reads as one display"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
