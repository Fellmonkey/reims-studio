//! Pure `reims-ctl` argv builders shared by the launcher and the
//! end-to-end contract test.
//!
//! Only `std` is used here, so the file compiles standalone when the
//! integration test includes it through `#[path = ...]` - the test then
//! drives the exact argument lists the launcher runs instead of keeping
//! a second copy of every command line.

use std::ffi::{OsStr, OsString};
use std::path::Path;

/// The primitive inputs of one `reims-ctl create` registration.
///
/// Keeping the spec free of core config types lets the standalone test
/// include this module and assemble the same argv the production planner
/// builds after its refusal checks.
#[derive(Debug, Clone)]
pub(crate) struct CreateSpec<'a> {
    /// VM name.
    pub(crate) name: &'a str,
    /// `reims-ctl`'s own VM directory (`--dir`).
    pub(crate) ctl_dir: &'a Path,
    /// Registered disk path or raw host device (`--disk`).
    pub(crate) disk_path: &'a OsStr,
    /// OpenCore image (`--opencore`).
    pub(crate) opencore_path: &'a Path,
    /// Guest CPU count (`--cpus`).
    pub(crate) vcpus: u32,
    /// Guest memory in MiB (`--memory`, emitted as `<N>M`).
    pub(crate) ram_mib: u64,
    /// Resolution setting (`--resolution`).
    pub(crate) resolution: &'a str,
    /// Whether audio devices are registered (`--audio`).
    pub(crate) audio: bool,
    /// Whether the tool's own NAT NIC is registered (`--network`).
    pub(crate) network: bool,
    /// Registered MAC address (`--mac`).
    pub(crate) mac: &'a str,
    /// Safe-Mode graphics value (`--graphics`), when supported/configured.
    pub(crate) graphics: Option<&'a str>,
    /// Static display count (`--displays`), emitted only above one.
    pub(crate) displays: u32,
    /// Host-forward specs (`--forward`), one pair per forward.
    pub(crate) forwards: &'a [String],
    /// Selected GPU (`--gpu`), when non-empty.
    pub(crate) gpu_select: Option<&'a str>,
    /// Non-default disk cache (`--disk-cache`), when it rides `create`.
    pub(crate) disk_cache: Option<&'a str>,
    /// Attached installer image (`--installer`), when present.
    pub(crate) installer_path: Option<&'a Path>,
}

/// The full `reims-ctl create` argv for `spec`, in the launcher's
/// pinned argument order.
pub(crate) fn create_args(spec: &CreateSpec<'_>) -> Vec<OsString> {
    let mut argv: Vec<OsString> = vec![
        OsString::from("create"),
        OsString::from(spec.name),
        OsString::from("--dir"),
        spec.ctl_dir.as_os_str().to_owned(),
        OsString::from("--disk"),
        spec.disk_path.to_owned(),
        OsString::from("--disk-mode"),
        OsString::from("in-place"),
        OsString::from("--opencore"),
        spec.opencore_path.as_os_str().to_owned(),
        OsString::from("--cpus"),
        OsString::from(spec.vcpus.to_string()),
        OsString::from("--memory"),
        OsString::from(format!("{}M", spec.ram_mib)),
        OsString::from("--resolution"),
        OsString::from(spec.resolution),
        OsString::from("--audio"),
        OsString::from(if spec.audio { "true" } else { "false" }),
        OsString::from("--network"),
        OsString::from(if spec.network { "true" } else { "false" }),
        OsString::from("--mac"),
        OsString::from(spec.mac),
    ];
    if let Some(graphics) = spec.graphics {
        argv.push(OsString::from("--graphics"));
        argv.push(OsString::from(graphics));
    }
    if spec.displays > 1 {
        argv.push(OsString::from("--displays"));
        argv.push(OsString::from(spec.displays.to_string()));
    }
    for forward in spec.forwards {
        argv.push(OsString::from("--forward"));
        argv.push(OsString::from(forward));
    }
    if let Some(gpu_select) = spec.gpu_select {
        argv.push(OsString::from("--gpu"));
        argv.push(OsString::from(gpu_select));
    }
    if let Some(disk_cache) = spec.disk_cache {
        argv.push(OsString::from("--disk-cache"));
        argv.push(OsString::from(disk_cache));
    }
    if let Some(installer_path) = spec.installer_path {
        argv.push(OsString::from("--installer"));
        argv.push(installer_path.as_os_str().to_owned());
    }
    argv
}

/// `reims-ctl delete <name> [--keep-files] -y`.
pub(crate) fn delete_args(name: &str, keep_files: bool) -> Vec<String> {
    let mut args = vec![String::from("delete"), name.to_owned()];
    if keep_files {
        args.push(String::from("--keep-files"));
    }
    args.push(String::from("-y"));
    args
}

/// Best-effort registry cleanup before re-registering a VM:
/// `reims-ctl delete <name> --yes`.
pub(crate) fn delete_cleanup_args(name: &str) -> Vec<String> {
    vec![
        String::from("delete"),
        name.to_owned(),
        String::from("--yes"),
    ]
}

/// `reims-ctl set <name> --extra-args <args>`.
pub(crate) fn set_extra_args(name: &str, args: &str) -> Vec<String> {
    vec![
        String::from("set"),
        name.to_owned(),
        String::from("--extra-args"),
        args.to_owned(),
    ]
}

/// `reims-ctl set <name> --resolution <resolution>`.
pub(crate) fn set_resolution_args(name: &str, resolution: &str) -> Vec<String> {
    vec![
        String::from("set"),
        name.to_owned(),
        String::from("--resolution"),
        resolution.to_owned(),
    ]
}

/// `reims-ctl set <name> --network true|false`.
pub(crate) fn set_network_args(name: &str, enabled: bool) -> Vec<String> {
    vec![
        String::from("set"),
        name.to_owned(),
        String::from("--network"),
        String::from(if enabled { "true" } else { "false" }),
    ]
}

/// `reims-ctl set <name> --disk-controller <value>`.
pub(crate) fn disk_controller_set_args(name: &str, value: &str) -> Vec<String> {
    vec![
        String::from("set"),
        name.to_owned(),
        String::from("--disk-controller"),
        value.to_owned(),
    ]
}

/// `reims-ctl set <name> --disk-cache <value>`.
pub(crate) fn disk_cache_set_args(name: &str, value: &str) -> Vec<String> {
    vec![
        String::from("set"),
        name.to_owned(),
        String::from("--disk-cache"),
        value.to_owned(),
    ]
}

/// `reims-ctl usb <name> --add <id>` for every configured USB device.
pub(crate) fn usb_set_args(name: &str, ids: &[String]) -> Vec<String> {
    let mut args = vec![String::from("usb"), name.to_owned()];
    for id in ids {
        args.push(String::from("--add"));
        args.push(id.clone());
    }
    args
}

/// `reims-ctl start <name>`.
pub(crate) fn start_args(name: &str) -> Vec<String> {
    vec![String::from("start"), name.to_owned()]
}

/// `reims-ctl start <name> --headless --extra-args <extra> [--env KEY=VALUE]...`:
/// the Stream profile's per-start invocation. Nothing here
/// is persisted into `vm.toml` or the registration's `extra_args`.
pub(crate) fn start_stream_args(name: &str, extra_args: &str, env: &[String]) -> Vec<String> {
    let mut args = vec![
        String::from("start"),
        name.to_owned(),
        String::from("--headless"),
    ];
    if !extra_args.is_empty() {
        args.push(String::from("--extra-args"));
        args.push(extra_args.to_owned());
    }
    for pair in env {
        args.push(String::from("--env"));
        args.push(pair.clone());
    }
    args
}

/// `reims-ctl stop <name>`: the legacy plain stop for engines whose
/// `stop --help` does not advertise `--timeout`.
pub(crate) fn stop_args(name: &str) -> Vec<String> {
    vec![String::from("stop"), name.to_owned()]
}

/// `reims-ctl stop <name> --timeout <timeout_secs>`: the bounded graceful
/// stop. `timeout_secs` must be positive because the tool treats zero as no
/// limit and then sends no stop request at all.
pub(crate) fn stop_timeout_args(name: &str, timeout_secs: u64) -> Vec<String> {
    assert!(
        timeout_secs > 0,
        "reims-ctl stop --timeout must be positive"
    );
    vec![
        String::from("stop"),
        name.to_owned(),
        String::from("--timeout"),
        timeout_secs.to_string(),
    ]
}

/// `reims-ctl stop <name> --force`.
pub(crate) fn stop_force_args(name: &str) -> Vec<String> {
    vec![
        String::from("stop"),
        name.to_owned(),
        String::from("--force"),
    ]
}

/// `reims-ctl show <name>`.
pub(crate) fn show_args(name: &str) -> Vec<String> {
    vec![String::from("show"), name.to_owned()]
}

/// `reims-ctl command <name>`.
pub(crate) fn command_args(name: &str) -> Vec<String> {
    vec![String::from("command"), name.to_owned()]
}

/// `reims-ctl create --help`.
pub(crate) fn create_help_args() -> [&'static str; 2] {
    ["create", "--help"]
}

/// `reims-ctl set --help`.
pub(crate) fn set_help_args() -> [&'static str; 2] {
    ["set", "--help"]
}

/// `reims-ctl start --help`.
pub(crate) fn start_help_args() -> [&'static str; 2] {
    ["start", "--help"]
}

/// `reims-ctl stop --help`.
pub(crate) fn stop_help_args() -> [&'static str; 2] {
    ["stop", "--help"]
}

/// `reims-ctl usb --help`.
pub(crate) fn usb_help_args() -> [&'static str; 2] {
    ["usb", "--help"]
}

/// `reims-ctl delete --help`.
pub(crate) fn delete_help_args() -> [&'static str; 2] {
    ["delete", "--help"]
}

/// `qemu <option> help`, shared by `qcow2`/netdev capability probes.
pub(crate) fn qemu_help_args(option: &str) -> [&str; 2] {
    [option, "help"]
}

/// The arm64 `reims-ctl create` flow: `create <name> --ipsw latest --start`.
pub(crate) fn arm_create_args(name: &str) -> [&str; 5] {
    ["create", name, "--ipsw", "latest", "--start"]
}

/// The hidden Vulkan probe command: `reims-ctl __vulkan-probe`.
pub(crate) fn vulkan_probe_args() -> [&'static str; 1] {
    ["__vulkan-probe"]
}
