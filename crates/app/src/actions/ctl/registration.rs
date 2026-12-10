//! Registration facts: the disk-controller follow-up `set` and the
//! staleness check that decides when a `reims-ctl` registration must be
//! recreated before a start.
//!
//! Split out of `ctl.rs` (the 2,800-line source ratchet): everything
//! here is a pure reading of a `vm.toml` text or of the configured
//! [`VmConfig`] — no process spawning, which stays in `ctl.rs`.

use std::path::Path;

use reims_core::prelude::{DiskBus, ForwardBind, GraphicsMode, GuestForward, VmConfig};

use super::ctl_vm_dir;

/// The disk controller a registration gets when nothing asks otherwise:
/// NVMe, the launcher's own default ([`DiskBus::Nvme`]) and the tool's.
/// `create --help` names no controller flag and no default, so a
/// configured NVMe needs no follow-up `set` on any tool, while any other
/// controller is applied explicitly after registration (and refused
/// beforehand on a tool whose `set` cannot take it).
pub(crate) const TOOL_DEFAULT_DISK_CONTROLLER: DiskBus = DiskBus::Nvme;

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
/// with the expectation is stale.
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
    let disk = root
        .join("vms")
        .join(name)
        .join("disk.qcow2")
        .to_string_lossy()
        .into_owned();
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
    !paths_match(&text, &disk, case_insensitive)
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

/// Whether the registered disk controller disagrees with the configured
/// one; an absent `disk_controller` line never counts as stale (it may
/// spell the tool default, which needs no `set`).
pub(crate) fn ctl_disk_controller_stale(text: &str, bus: DiskBus) -> bool {
    ctl_registered_scalar(text, "disk_controller")
        .is_some_and(|registered| !registered.eq_ignore_ascii_case(bus.ctl_value()))
}
