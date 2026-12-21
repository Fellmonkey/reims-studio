//! End-to-end contract against a real bundled `reims-ctl`.
//!
//! One ignored test drives the actual tool the launcher shells out to, using
//! the launcher's own argv builders (`actions/ctl/argv.rs`, included by path
//! so no command line is duplicated here):
//!
//! * every subcommand the launcher runs documents the flags it passes, and
//!   optional flags it does not document are refused by the tool rather than
//!   emitted;
//! * a full `create -> show -> command -> set -> delete` cycle runs against a
//!   tiny, never-booted SVGA VM in isolated temp directories;
//! * the launcher's headless `vm create` entry point (the same `create_vm`
//!   the setup wizard uses) creates and registers a VM with no installer,
//!   accepts the advertised macOS range and refuses versions below it before
//!   creating anything;
//! * the bundled QEMU advertises the SVGA and stream-netdev building blocks,
//!   and the bundled `qemu-img` round-trips a small qcow2 image;
//! * the adapter's rendered start argv initializes in the bundled QEMU with
//!   the accelerator swapped for TCG and `-S` appended (no guest runs), and
//!   the machine answers QMP before quitting cleanly.
//!
//! No guest is booted, no installer is downloaded and no network is touched:
//! the staged catalog points at an `example.invalid` URL so any fetch would
//! fail loudly.
//!
//! The test skips itself when no `reims-ctl` bundle is installed, looking at
//! `REIMS_TEST_CTL`, then `REIMS_PORTABLE_DIR/engines`, then the checkout's
//! `engines/*/bin`.

// Fixture setup failures are test failures; expect names the broken step.
#![allow(clippy::expect_used, reason = "end-to-end fixture setup fails loudly")]

#[path = "../src/actions/ctl/argv.rs"]
#[allow(
    dead_code,
    reason = "the test drives the shared builders a single bundle's help reaches"
)]
mod argv;

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use reims_core::contracts::{
    Channel, EngineIndex, EngineManifest, EngineRelease, GraphicsMode, HostArch, HostOs,
    INDEX_SCHEMA_VERSION, SETTINGS_SCHEMA_VERSION, Settings, Validate, VmConfig,
};
use reims_platform::adapter::{EngineAdapter, VmSpec};

// ---------------------------------------------------------------------
// Bundle discovery
// ---------------------------------------------------------------------

/// The real tool and the bundle pieces this test drives.
struct Bundle {
    engine_id: String,
    engine_dir: PathBuf,
    ctl: PathBuf,
    qemu: PathBuf,
    qemu_img: PathBuf,
    util: Option<PathBuf>,
    firmware: PathBuf,
    share_qemu: PathBuf,
    supported_macos_range: String,
    ovmf_code_size: u64,
}

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

fn ctl_candidates() -> Vec<PathBuf> {
    if let Some(explicit) = std::env::var_os("REIMS_TEST_CTL") {
        let path = PathBuf::from(explicit);
        assert!(
            path.is_file(),
            "REIMS_TEST_CTL points to {}, which is not a file",
            path.display()
        );
        return vec![path];
    }
    let mut roots = Vec::new();
    if let Some(portable) = std::env::var_os("REIMS_PORTABLE_DIR") {
        roots.push(PathBuf::from(portable));
    }
    roots.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let mut found = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root.join("engines")) else {
            continue;
        };
        for entry in entries.flatten() {
            let candidate = entry.path().join("bin").join(exe_name("reims-ctl"));
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }
    found.sort();
    found
}

fn advertised_macos_range(engine_dir: &Path) -> String {
    let raw =
        std::fs::read(engine_dir.join("manifest.json")).expect("read the bundle manifest.json");
    let value: serde_json::Value =
        serde_json::from_slice(&raw).expect("parse the bundle manifest.json");
    value
        .get("supported_macos_range")
        .and_then(serde_json::Value::as_str)
        .filter(|range| !range.trim().is_empty())
        .unwrap_or("26.4+")
        .to_owned()
}

/// The OVMF code size the bundle manifest advertises, used to synthesize a
/// placeholder firmware image when a freshly unpacked bundle ships none.
fn advertised_ovmf_code_size(engine_dir: &Path) -> u64 {
    let raw =
        std::fs::read(engine_dir.join("manifest.json")).expect("read the bundle manifest.json");
    let value: serde_json::Value =
        serde_json::from_slice(&raw).expect("parse the bundle manifest.json");
    value
        .get("ovmf_code_size")
        .and_then(serde_json::Value::as_u64)
        .expect("the bundle manifest publishes ovmf_code_size")
}

fn discover_bundle() -> Option<Bundle> {
    let Some(ctl) = ctl_candidates().pop() else {
        eprintln!(
            "e2e_reims_ctl: skipped: no reims-ctl found \
             (set REIMS_TEST_CTL or install an engine bundle under engines/)"
        );
        return None;
    };
    let bin = ctl
        .parent()
        .expect("reims-ctl has a bin directory")
        .to_path_buf();
    let engine_dir = bin
        .parent()
        .expect("bin has an engine directory")
        .to_path_buf();
    let engine_id = engine_dir
        .file_name()
        .expect("engine directory has a name")
        .to_string_lossy()
        .into_owned();
    let qemu = bin.join(exe_name("qemu-system-x86_64"));
    let qemu_img = bin.join(exe_name("qemu-img"));
    let firmware = engine_dir.join("firmware");
    if !qemu.is_file() || !qemu_img.is_file() || !firmware.is_dir() {
        eprintln!(
            "e2e_reims_ctl: skipped: {} is not inside an engine bundle \
             (no qemu-system-x86_64, qemu-img or firmware beside it)",
            ctl.display()
        );
        return None;
    }
    let util = [bin.join(exe_name("reims-util"))]
        .into_iter()
        .find(|path| path.is_file());
    let share_qemu = engine_dir.join("share").join("qemu");
    let supported_macos_range = advertised_macos_range(&engine_dir);
    let ovmf_code_size = advertised_ovmf_code_size(&engine_dir);
    Some(Bundle {
        engine_id,
        engine_dir,
        ctl,
        qemu,
        qemu_img,
        util,
        firmware,
        share_qemu,
        supported_macos_range,
        ovmf_code_size,
    })
}

// ---------------------------------------------------------------------
// Process helpers
// ---------------------------------------------------------------------

fn combined(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// One `reims-ctl` invocation with an isolated home/registry environment.
struct Ctl<'a> {
    ctl: &'a Path,
    env: Vec<(String, OsString)>,
}

impl Ctl<'_> {
    fn output<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(self.ctl);
        command.envs(self.env.iter().map(|(key, value)| (key, value)));
        command.args(args);
        command.output().expect("spawn reims-ctl")
    }

    fn ok<I, S>(&self, args: I) -> String
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let output = self.output(args);
        assert!(
            output.status.success(),
            "reims-ctl failed: {}",
            combined(&output)
        );
        combined(&output)
    }
}

fn ctl_env(base: &Path, bundle: &Bundle) -> Vec<(String, OsString)> {
    for name in ["home", "data", "config", "cache", "localappdata", "appdata"] {
        std::fs::create_dir_all(base.join(name)).expect("create an isolated ctl directory");
    }
    let mut env: Vec<(String, OsString)> = [
        ("NO_COLOR", OsString::from("1")),
        ("HOME", base.join("home").into_os_string()),
        ("USERPROFILE", base.join("home").into_os_string()),
        ("XDG_DATA_HOME", base.join("data").into_os_string()),
        ("XDG_CONFIG_HOME", base.join("config").into_os_string()),
        ("XDG_CACHE_HOME", base.join("cache").into_os_string()),
        ("LOCALAPPDATA", base.join("localappdata").into_os_string()),
        ("APPDATA", base.join("appdata").into_os_string()),
        ("REIMS_CTL_QEMU", bundle.qemu.clone().into_os_string()),
        ("REIMS_CTL__QEMU", bundle.qemu.clone().into_os_string()),
    ]
    .into_iter()
    .map(|(key, value)| (String::from(key), value))
    .collect();
    if let Some(util) = &bundle.util {
        env.push((
            String::from("REIMS_CTL_UTIL"),
            util.clone().into_os_string(),
        ));
    }
    env
}

// ---------------------------------------------------------------------
// Help contract
// ---------------------------------------------------------------------

struct Help {
    root: String,
    create: String,
    set: String,
    usb: String,
    delete: String,
    stop: String,
    start: String,
    show: String,
    command: String,
}

fn help_text(ctl: &Ctl<'_>, command: &str) -> String {
    let output = ctl.output([command, "--help"]);
    assert!(
        output.status.success(),
        "reims-ctl {command} --help failed: {}",
        combined(&output)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn probe_help(ctl: &Ctl<'_>) -> Help {
    let root = ctl.ok(["--help"]);
    let heading = |command: &str| -> String {
        let text = help_text(ctl, command);
        assert!(
            text.contains("<NAME>") || text.contains("[NAME]"),
            "reims-ctl {command} --help no longer takes a positional NAME:\n{text}"
        );
        text
    };
    let create = heading("create");
    let set = heading("set");
    let usb = heading("usb");
    let delete = heading("delete");
    let stop = heading("stop");
    let start = heading("start");
    let show = heading("show");
    let command = heading("command");
    Help {
        root,
        create,
        set,
        usb,
        delete,
        stop,
        start,
        show,
        command,
    }
}

fn assert_flags(help: &str, flags: &[&str], context: &str) {
    for flag in flags {
        assert!(
            help.contains(flag),
            "{context} does not document `{flag}`, which the launcher passes:\n{help}"
        );
    }
}

fn assert_root_lists(help: &Help) {
    for command in [
        "create", "delete", "set", "usb", "start", "stop", "show", "command", "list",
    ] {
        let listed = help
            .root
            .lines()
            .any(|line| line.trim_start().starts_with(&format!("{command} ")));
        assert!(
            listed,
            "reims-ctl --help does not list `{command}`:\n{}",
            help.root
        );
    }
}

fn assert_required_help_flags(help: &Help) {
    // Always passed by `plan_registration` / `set` / `delete` / `stop`.
    assert_flags(
        &help.create,
        &[
            "--dir",
            "--disk",
            "--disk-mode",
            "--opencore",
            "--cpus",
            "--memory",
            "--resolution",
            "--audio",
            "--network",
            "--mac",
        ],
        "reims-ctl create --help",
    );
    // The installer/version surface the launcher advertises (macOS range).
    assert_flags(
        &help.create,
        &["--macos", "--offline", "--ipsw", "--installer"],
        "reims-ctl create --help",
    );
    assert_flags(
        &help.set,
        &["--extra-args", "--resolution", "--network"],
        "reims-ctl set --help",
    );
    assert_flags(
        &help.delete,
        &["-y", "--yes", "--keep-files"],
        "reims-ctl delete --help",
    );
    assert_flags(&help.stop, &["--force"], "reims-ctl stop --help");
    // `start`, `show` and `command` pass only the positional name, already
    // checked by `probe_help`; make sure their help is a real usage text.
    assert!(
        help.start.contains("Usage:"),
        "start --help:\n{}",
        help.start
    );
    assert!(help.show.contains("Usage:"), "show --help:\n{}", help.show);
    assert!(
        help.command.contains("Usage:"),
        "command --help:\n{}",
        help.command
    );
}

/// The help-gated optional flags: the production planner probes `--help`
/// before emitting one of these and refuses the feature when the flag is
/// absent. Prove the gate is real: when the flag is missing, the tool itself
/// rejects it as an unknown argument.
fn assert_unsupported_flags_are_refused(ctl: &Ctl<'_>, help: &Help) {
    let reject = |args: &[&str], flag: &str, context: &str| {
        let output = ctl.output(args);
        let text = combined(&output);
        assert!(
            !output.status.success(),
            "reims-ctl accepted `{flag}` although {context} omits it: {text}"
        );
        assert!(
            text.contains("unexpected argument") && text.contains(flag),
            "reims-ctl did not reject `{flag}` as unknown (help changed without a launcher gate?): {text}"
        );
    };
    let probe = "e2e-unknown-flag";
    for flag in [
        "--graphics",
        "--displays",
        "--forward",
        "--gpu",
        "--disk-cache",
    ] {
        if !help.create.contains(flag) {
            reject(
                &["create", probe, flag, "1"],
                flag,
                "reims-ctl create --help",
            );
        }
    }
    for flag in ["--disk-controller", "--disk-cache"] {
        if !help.set.contains(flag) {
            reject(&["set", probe, flag, "1"], flag, "reims-ctl set --help");
        }
    }
    if !help.usb.contains("--add") {
        reject(
            &["usb", probe, "--add", "1:2"],
            "--add",
            "reims-ctl usb --help",
        );
    }
}

// ---------------------------------------------------------------------
// Bundled QEMU and qemu-img
// ---------------------------------------------------------------------

fn plain_output<I, S>(exe: &Path, args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new(exe)
        .args(args)
        .output()
        .expect("spawn a bundled tool")
}

fn assert_qemu_capabilities(bundle: &Bundle) {
    let devices = plain_output(&bundle.qemu, argv::qemu_help_args("-device"));
    assert!(
        devices.status.success(),
        "qemu-system-x86_64 -device help failed: {}",
        combined(&devices)
    );
    let devices = String::from_utf8_lossy(&devices.stdout);
    for device in ["vmware-svga", "virtio-net-pci"] {
        let listed = devices.lines().any(|line| {
            line.trim_start()
                .starts_with(&format!("name \"{device}\","))
        });
        assert!(
            listed,
            "bundled QEMU does not advertise `{device}`:\n{devices}"
        );
    }
    let netdevs = plain_output(&bundle.qemu, argv::qemu_help_args("-netdev"));
    assert!(
        netdevs.status.success(),
        "qemu-system-x86_64 -netdev help failed: {}",
        combined(&netdevs)
    );
    let netdevs = String::from_utf8_lossy(&netdevs.stdout);
    for netdev in ["stream", "user"] {
        let listed = netdevs.lines().any(|line| line.trim() == netdev);
        assert!(
            listed,
            "bundled QEMU does not advertise the `{netdev}` netdev:\n{netdevs}"
        );
    }
}

fn qemu_img_round_trip(bundle: &Bundle, dir: &Path) {
    std::fs::create_dir_all(dir).expect("create the qemu-img scratch directory");
    let disk = dir.join("tiny.qcow2");
    make_blank_qcow2(&bundle.qemu_img, &disk);
    assert!(disk.is_file(), "qemu-img create wrote no image");
    let info = plain_output(
        &bundle.qemu_img,
        [
            OsStr::new("info"),
            OsStr::new("--output=json"),
            disk.as_os_str(),
        ],
    );
    assert!(
        info.status.success(),
        "qemu-img info failed: {}",
        combined(&info)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&info.stdout).expect("qemu-img info --output=json is JSON");
    assert_eq!(parsed["format"], "qcow2", "unexpected qemu-img format");
    assert_eq!(
        parsed["virtual-size"],
        64 * 1024 * 1024,
        "unexpected qemu-img virtual size"
    );
    let check = plain_output(&bundle.qemu_img, [OsStr::new("check"), disk.as_os_str()]);
    assert!(
        check.status.success(),
        "qemu-img check failed: {}",
        combined(&check)
    );
}

// ---------------------------------------------------------------------
// Standalone reims-ctl lifecycle
// ---------------------------------------------------------------------

fn dummy(bytes: usize) -> Vec<u8> {
    vec![0u8; bytes]
}

/// A small but structurally valid qcow2 (a blank system or placeholder
/// OpenCore image), made by the bundled `qemu-img` itself.
fn make_blank_qcow2(qemu_img: &Path, path: &Path) {
    let output = plain_output(
        qemu_img,
        [OsStr::new("create"), OsStr::new("-f"), OsStr::new("qcow2")]
            .into_iter()
            .chain([path.as_os_str(), OsStr::new("64M")]),
    );
    assert!(
        output.status.success(),
        "qemu-img create failed for {}: {}",
        path.display(),
        combined(&output)
    );
}

/// Seeds a launcher-shaped VM directory: the OpenCore image and firmware
/// beside it, plus a tiny disk the bundled `qemu-img` creates.
fn seed_vm_dir(bundle: &Bundle, vm_dir: &Path) -> PathBuf {
    std::fs::create_dir_all(vm_dir).expect("create the VM directory");
    let opencore = vm_dir.join("OpenCore.qcow2");
    make_blank_qcow2(&bundle.qemu_img, &opencore);
    // A freshly unpacked engine bundle ships no OVMF_CODE.fd: `reims-util`
    // generates it at provisioning and the launcher then caches it beside the
    // engine. Nothing boots in this test, so when the bundle has none (both
    // layouts are probed) a right-sized placeholder beside OpenCore is enough
    // for `reims-ctl create`; assuming a developer machine's provisioned copy
    // made this fail on a clean download.
    let code = vm_dir.join("OVMF_CODE.fd");
    match reims_engine_mgr::bundle_ovmf_code(&bundle.engine_dir) {
        Some(source) => {
            std::fs::copy(source, &code).expect("copy OVMF_CODE.fd beside OpenCore");
        }
        None => {
            let size = usize::try_from(bundle.ovmf_code_size)
                .expect("the bundle's OVMF code size fits in memory");
            std::fs::write(&code, dummy(size)).expect("write a placeholder OVMF_CODE.fd");
        }
    }
    std::fs::write(vm_dir.join("OVMF_VARS.fd"), dummy(4096)).expect("write OVMF_VARS.fd");
    let disk = vm_dir.join("disk.qcow2");
    make_blank_qcow2(&bundle.qemu_img, &disk);
    disk
}

/// Asserts `show` has a line starting with `field` that contains `needle`.
fn assert_field(text: &str, field: &str, needle: &str) {
    let found = text
        .lines()
        .any(|line| line.trim_start().starts_with(field) && line.contains(needle));
    assert!(
        found,
        "expected a `{field}` line containing `{needle}`:\n{text}"
    );
}

/// Every flag in a built `create` argv must be documented by `create --help`:
/// an emitted flag the tool does not know is a hard failure, never a guess.
fn assert_emitted_flags_documented(argv: &[OsString], help: &str) {
    for arg in argv {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text.starts_with("--") {
            assert!(
                help.contains(text),
                "create argv emits `{text}` that create --help does not document:\n{help}"
            );
        }
    }
}

fn run_svga_lifecycle(bundle: &Bundle, ctl: &Ctl<'_>, help: &Help, base: &Path) {
    let name = "e2e-ctl";
    let vm_dir = base.join("vms").join(name);
    let disk = seed_vm_dir(bundle, &vm_dir);
    let opencore = vm_dir.join("OpenCore.qcow2");
    // `reims-ctl create --dir` creates its own new/empty directory.
    let ctl_dir = base.join("ctl-vms").join(name);
    let graphics = help.create.contains("--graphics").then_some("vmware-svga");
    let spec = argv::CreateSpec {
        name,
        ctl_dir: &ctl_dir,
        disk_path: disk.as_os_str(),
        opencore_path: &opencore,
        vcpus: 2,
        ram_mib: 2048,
        resolution: "1280x800",
        audio: false,
        network: false,
        mac: "52:54:00:12:34:56",
        graphics,
        displays: 1,
        forwards: &[],
        gpu_select: None,
        disk_cache: None,
        installer_path: None,
    };
    let argv = argv::create_args(&spec);
    assert_emitted_flags_documented(&argv, &help.create);
    let created = ctl.ok(argv);
    assert!(
        created.contains(&format!("created {name}")),
        "unexpected create output:\n{created}"
    );
    assert!(ctl_dir.join("vm.toml").is_file(), "create wrote no vm.toml");

    let show = ctl.ok(argv::show_args(name));
    assert_field(&show, "state", "stopped");
    assert_field(&show, "cpus", "2");
    assert_field(&show, "memory", "2G");
    assert_field(&show, "disk", "qcow2");
    assert_field(&show, "audio", "off");
    assert_field(&show, "network", "off");
    if graphics.is_some() {
        assert_field(&show, "graphics", "VMware SVGA");
    } else {
        assert_field(&show, "graphics", "reims-vgpu");
    }

    let command = ctl.ok(argv::command_args(name));
    assert!(
        command.trim_start().starts_with("#!/bin/sh"),
        "command is not a shell script:\n{command}"
    );
    assert!(
        command.contains("qemu-system-x86_64"),
        "command:\n{command}"
    );
    assert!(command.contains("disk.qcow2"), "command:\n{command}");
    assert!(command.contains("-display"), "command:\n{command}");
    if graphics.is_some() {
        assert!(command.contains("vmware-svga"), "command:\n{command}");
    } else {
        assert!(
            command.contains("reims-graphics-pci"),
            "command:\n{command}"
        );
    }

    // The launcher always applies its `-L <bundle>/share/qemu` tail with
    // `set --extra-args`; exercise the quoted spelling and read it back.
    let bios = bundle.share_qemu.to_string_lossy().replace('\\', "/");
    let extra = format!("-L \"{bios}\"");
    let saved = ctl.ok(argv::set_extra_args(name, &extra));
    assert!(saved.contains("saved"), "unexpected set output:\n{saved}");
    let show = ctl.ok(argv::show_args(name));
    assert_field(&show, "extra args", "-L");
    assert_field(&show, "extra args", "share/qemu");

    let saved = ctl.ok(argv::set_resolution_args(name, "1440x900"));
    assert!(saved.contains("saved"), "unexpected set output:\n{saved}");
    let saved = ctl.ok(argv::set_network_args(name, false));
    assert!(saved.contains("saved"), "unexpected set output:\n{saved}");
    if help.set.contains("--disk-controller") {
        let saved = ctl.ok(argv::disk_controller_set_args(name, "ahci"));
        assert!(saved.contains("saved"), "unexpected set output:\n{saved}");
    }
    if help.set.contains("--disk-cache") {
        let saved = ctl.ok(argv::disk_cache_set_args(name, "writeback"));
        assert!(saved.contains("saved"), "unexpected set output:\n{saved}");
    }

    let deleted = ctl.ok(argv::delete_args(name, false));
    assert!(
        deleted.contains("deleted"),
        "unexpected delete output:\n{deleted}"
    );
    assert!(
        !ctl_dir.exists(),
        "delete left the ctl directory behind: {}",
        ctl_dir.display()
    );
    let missing = ctl.output(argv::show_args(name));
    assert!(
        !missing.status.success(),
        "show still found a deleted VM: {}",
        combined(&missing)
    );
    assert!(
        combined(&missing).contains("no VM named"),
        "unexpected show error after delete: {}",
        combined(&missing)
    );
}

/// The accelerated device's display count as the engine renders it.
///
/// Older engines spell the count in `displays=`. Newer engines made
/// `displays` the device's maximum (4) and added `connected=<bitmask>`,
/// one bit per connected output (two displays are `connected=3`), so read
/// the count out of whichever property the engine emits instead of pinning
/// one engine's spelling.
fn rendered_displays(command: &str) -> Option<u32> {
    let device = command
        .lines()
        .find(|line| line.contains("reims-graphics-pci"))?;
    let property = |key: &str| -> Option<&str> {
        let prefix = format!("{key}=");
        device
            .split(',')
            .find_map(|token| token.trim().strip_prefix(prefix.as_str()))
    };
    if let Some(mask) = property("connected") {
        return mask.parse::<u32>().ok().map(|mask| mask.count_ones());
    }
    property("displays")?.parse().ok()
}

/// A second, tiny registration with the accelerated device and two displays
/// so the `--displays` argv shape is exercised when the tool documents it.
fn run_multi_display_lifecycle(bundle: &Bundle, ctl: &Ctl<'_>, help: &Help, base: &Path) {
    if !(help.create.contains("--displays") && help.create.contains("--graphics")) {
        return;
    }
    let name = "e2e-displays";
    let vm_dir = base.join("vms").join(name);
    let disk = seed_vm_dir(bundle, &vm_dir);
    let opencore = vm_dir.join("OpenCore.qcow2");
    let ctl_dir = base.join("ctl-vms").join(name);
    let spec = argv::CreateSpec {
        name,
        ctl_dir: &ctl_dir,
        disk_path: disk.as_os_str(),
        opencore_path: &opencore,
        vcpus: 2,
        ram_mib: 2048,
        resolution: "1280x800",
        audio: false,
        network: false,
        mac: "52:54:00:12:34:57",
        graphics: Some("reims-vgpu"),
        displays: 2,
        forwards: &[],
        gpu_select: None,
        disk_cache: None,
        installer_path: None,
    };
    let argv = argv::create_args(&spec);
    assert_emitted_flags_documented(&argv, &help.create);
    let created = ctl.ok(argv);
    assert!(
        created.contains(&format!("created {name}")),
        "unexpected create output:\n{created}"
    );
    let show = ctl.ok(argv::show_args(name));
    assert_field(&show, "state", "stopped");
    assert_field(&show, "displays", "2");
    let command = ctl.ok(argv::command_args(name));
    assert_eq!(
        rendered_displays(&command),
        Some(2),
        "two-display command did not register two displays:\n{command}"
    );
    let deleted = ctl.ok(argv::delete_args(name, false));
    assert!(
        deleted.contains("deleted"),
        "unexpected delete output:\n{deleted}"
    );
    assert!(!ctl_dir.exists(), "delete left {}", ctl_dir.display());
}

// ---------------------------------------------------------------------
// Launcher `--cli vm create` (the setup wizard's creation entry point)
// ---------------------------------------------------------------------

/// Hard-links `src` to `dst` when both share a volume, else copies.
fn link_or_copy(src: &Path, dst: &Path) {
    if dst.exists() {
        return;
    }
    if std::fs::hard_link(src, dst).is_err() {
        std::fs::copy(src, dst).expect("copy a bundle file into the staged root");
    }
}

fn mirror_files(src: &Path, dst: &Path, skip: Option<&str>) {
    if !src.is_dir() {
        return;
    }
    std::fs::create_dir_all(dst).expect("create a staged mirror directory");
    for entry in std::fs::read_dir(src)
        .expect("read a bundle directory")
        .flatten()
    {
        let name = entry.file_name();
        if skip.is_some_and(|skip| name.to_string_lossy() == skip) {
            continue;
        }
        let path = entry.path();
        let target = dst.join(&name);
        if path.is_dir() {
            mirror_files(&path, &target, skip);
        } else if path.is_file() {
            link_or_copy(&path, &target);
        }
    }
}

/// Stages the bundle pieces the headless create path needs in a temp
/// portable root: the real tools (minus `reims-util`, so provisioning takes
/// the plain firmware-copy branch with no util cache or network), the
/// firmware plus synthetic OpenCore/VARS placeholders, a catalog index with
/// the bundle's advertised macOS range, and settings pinned to `master`.
fn stage_portable_root(bundle: &Bundle, root: &Path, channel: Channel) -> String {
    let engine_id = bundle.engine_id.clone();
    let engine = root.join("engines").join(&engine_id);
    mirror_files(
        &bundle.engine_dir.join("bin"),
        &engine.join("bin"),
        Some(&exe_name("reims-util")),
    );
    let firmware = engine.join("firmware");
    std::fs::create_dir_all(&firmware).expect("create staged firmware directory");
    for entry in std::fs::read_dir(&bundle.firmware)
        .expect("read the bundle firmware directory")
        .flatten()
    {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_file() && name != "OpenCore.qcow2" && name != "OVMF_VARS.fd" {
            link_or_copy(&path, &firmware.join(name));
        }
    }
    // A fresh bundle ships no OVMF_CODE.fd (`reims-util` generates it at
    // provisioning) and this staged root deliberately has no reims-util:
    // synthesize the file so `reims-ctl create --opencore` finds the code and
    // variables pair beside OpenCore instead of refusing.
    if reims_engine_mgr::bundle_ovmf_code(&engine).is_none() {
        let size = usize::try_from(advertised_ovmf_code_size(&bundle.engine_dir))
            .expect("the bundle's OVMF code size fits in memory");
        std::fs::write(firmware.join("OVMF_CODE.fd"), dummy(size))
            .expect("write a synthetic OVMF_CODE.fd");
    }
    make_blank_qcow2(&bundle.qemu_img, &firmware.join("OpenCore.qcow2"));
    std::fs::write(firmware.join("OVMF_VARS.fd"), dummy(4096))
        .expect("write a synthetic OVMF_VARS.fd");
    if bundle.share_qemu.is_dir() {
        mirror_files(&bundle.share_qemu, &engine.join("share").join("qemu"), None);
    }

    let os = HostOs::current();
    let mut manifest = reims_testkit::manifest_for(os, channel, &engine_id);
    manifest.supported_macos_range = bundle.supported_macos_range.clone();
    manifest
        .validate()
        .expect("the staged manifest is a valid contract");
    std::fs::write(
        engine.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).expect("serialize the staged manifest"),
    )
    .expect("write the staged manifest");

    let release = EngineRelease {
        engine_id: engine_id.clone(),
        os,
        arch: None,
        channel,
        abi_version: 1,
        archive_sha256: reims_testkit::sha256(b"reims-e2e-staged-bundle"),
        archive_size: 1,
        url: String::from("https://example.invalid/reims-e2e-bundle.tar.zst"),
        supported_macos_range: bundle.supported_macos_range.clone(),
        changelog: None,
        built_at: None,
        source_revision: None,
        qemu_revision: None,
        min_launcher_version: None,
    };
    let index = EngineIndex {
        schema_version: INDEX_SCHEMA_VERSION,
        engines: vec![release],
    };
    index
        .validate()
        .expect("the staged index is a valid contract");
    let index_json = serde_json::to_string_pretty(&index).expect("serialize the staged index");
    for name in [
        "index-master.json",
        "index.json",
        "index-master-aarch64.json",
    ] {
        std::fs::write(root.join(name), &index_json).expect("write the staged index cache");
    }

    let settings = Settings {
        schema_version: SETTINGS_SCHEMA_VERSION,
        channel,
        bridge_port: 8080,
        qmp_port: 4444,
        gpu_select: String::new(),
    };
    settings
        .validate()
        .expect("the staged settings are a valid contract");
    std::fs::write(
        root.join("settings.toml"),
        toml::to_string(&settings).expect("serialize the staged settings"),
    )
    .expect("write the staged settings");
    engine_id
}

fn studio(root: &Path, args: &[&str]) -> Output {
    for name in ["home", "data", "config", "cache", "localappdata", "appdata"] {
        std::fs::create_dir_all(root.join(name)).expect("create an isolated launcher directory");
    }
    Command::new(env!("CARGO_BIN_EXE_reims-studio"))
        .args(args)
        .env("REIMS_PORTABLE_DIR", root)
        .env("NO_COLOR", "1")
        .env("HOME", root.join("home"))
        .env("USERPROFILE", root.join("home"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("LOCALAPPDATA", root.join("localappdata"))
        .env("APPDATA", root.join("appdata"))
        .output()
        .expect("spawn reims-studio --cli")
}

/// The ctl environment that sees the VMs the launcher registered inside
/// `root`: `register` runs `reims-ctl` with `set_portable_env` +
/// `prepare_ctl_command` (`HOME` and `XDG_DATA_HOME` under the portable root).
fn registered_ctl<'a>(bundle: &'a Bundle, root: &'a Path) -> Ctl<'a> {
    let mut env: Vec<(String, OsString)> = [
        ("NO_COLOR", OsString::from("1")),
        ("HOME", root.as_os_str().to_owned()),
        ("USERPROFILE", root.as_os_str().to_owned()),
        ("XDG_DATA_HOME", root.join("reims-ctl").into_os_string()),
        ("XDG_CONFIG_HOME", root.join("config").into_os_string()),
        ("XDG_CACHE_HOME", root.join("cache").into_os_string()),
        ("LOCALAPPDATA", root.join("localappdata").into_os_string()),
        ("APPDATA", root.join("appdata").into_os_string()),
        ("REIMS_CTL_QEMU", bundle.qemu.clone().into_os_string()),
        ("REIMS_CTL__QEMU", bundle.qemu.clone().into_os_string()),
    ]
    .into_iter()
    .map(|(key, value)| (String::from(key), value))
    .collect();
    if let Some(util) = &bundle.util {
        env.push((
            String::from("REIMS_CTL_UTIL"),
            util.clone().into_os_string(),
        ));
    }
    Ctl {
        ctl: &bundle.ctl,
        env,
    }
}

/// The minimum of an advertised `X.Y+` macOS range, or `None` when the
/// bundle advertises an exact version instead.
fn range_minimum(range: &str) -> Option<String> {
    let minimum = range.trim().strip_suffix('+')?;
    let (major, minor) = minimum.split_once('.')?;
    let major: u32 = major.parse().ok()?;
    let minor: u32 = minor.parse().ok()?;
    Some(format!("{major}.{minor}"))
}

fn run_launcher_cli_create(bundle: &Bundle, help: &Help, root: &Path) {
    stage_portable_root(bundle, root, Channel::Master);
    let Some(minimum) = range_minimum(&bundle.supported_macos_range) else {
        eprintln!(
            "e2e_reims_ctl: bundle advertises an exact macOS range `{}`; \
             skipping the version-window checks",
            bundle.supported_macos_range
        );
        return;
    };
    assert!(
        help.create.contains("--macos")
            && help.create.contains("--offline")
            && help.create.contains("--ipsw"),
        "create --help contradicts the advertised macOS range `{}` by not documenting the version/install paths",
        bundle.supported_macos_range
    );

    // The same entry point the wizard shares (`create_vm`): explicit SVGA
    // graphics, no installer, the advertised range's minimum version.
    let name = "e2e-cli";
    let args = [
        "--cli",
        "vm",
        "create",
        name,
        "--cpus",
        "2",
        "--memory",
        "2G",
        "--disk-size",
        "32G",
        "--resolution",
        "1280x800",
        "--graphics",
        "svga-safe",
        "--no-audio",
        "--macos-version",
        &minimum,
        "--skip-installer",
    ];
    let created = studio(root, &args);
    let text = combined(&created);
    assert!(
        created.status.success(),
        "reims-studio --cli vm create failed: {text}"
    );
    assert!(
        text.contains(&format!(
            "VM {name} created, registered and no installer attached."
        )),
        "unexpected create output:\n{text}"
    );
    let vm_dir = root.join("vms").join(name);
    assert!(vm_dir.join("vm.toml").is_file(), "no vm.toml was written");
    assert!(vm_dir.join("disk.qcow2").is_file(), "no disk was created");
    assert!(
        vm_dir.join("OpenCore.qcow2").is_file(),
        "the bundle firmware was not copied into the VM directory"
    );
    let ctl_dir = root.join("reims-ctl").join("vms").join(name);
    assert!(ctl_dir.is_dir(), "the VM was not registered with reims-ctl");
    assert!(
        !root.join("installers").exists(),
        "--skip-installer must not create an installer directory"
    );

    // Read the registration back with the launcher's own ctl environment.
    let ctl = registered_ctl(bundle, root);
    let show = ctl.ok(argv::show_args(name));
    assert_field(&show, "state", "stopped");
    assert_field(&show, "graphics", "VMware SVGA");
    assert_field(&show, "installer", "none");
    if bundle.share_qemu.is_dir() {
        // `register` passed `-L "<root>/engines/<id>/share/qemu"` through
        // `set --extra-args`; the root path contains spaces on purpose so a
        // lost quote would truncate the path here.
        assert_field(&show, "extra args", "-L");
        assert_field(&show, "extra args", "share/qemu");
        let root_text = root.to_string_lossy().replace('\\', "/");
        assert!(
            show.replace('\\', "/").contains(&root_text),
            "the `-L` share path lost the space-containing portable root:\n{show}"
        );
    }
    let command = ctl.ok(argv::command_args(name));
    assert!(
        command.contains("vmware-svga"),
        "the launcher did not register Safe Mode's vmware-svga device:\n{command}"
    );
    assert!(
        command.contains("qemu-system-x86_64"),
        "the registered command does not use the bundled QEMU:\n{command}"
    );
    // Impossible macOS versions are refused as usage errors before any VM
    // directory (launcher or ctl) exists. The engine's `supported_macos_range`
    // is advisory (a `26.4+` engine still installs 15.2), so these refusals
    // come from the bundled installer's family list, not from the engine range.
    for (version, expected) in [
        ("10.15", "cannot be installed by the bundled installer"),
        ("27.0", "runs only on Apple Silicon"),
    ] {
        let bad = "e2e-bad-version";
        let args = [
            "--cli",
            "vm",
            "create",
            bad,
            "--cpus",
            "2",
            "--memory",
            "2G",
            "--disk-size",
            "32G",
            "--no-audio",
            "--macos-version",
            version,
            "--skip-installer",
        ];
        let output = studio(root, &args);
        let text = combined(&output);
        assert_eq!(
            output.status.code(),
            Some(2),
            "macOS {version} should be a usage refusal (exit 2): {text}"
        );
        assert!(
            text.contains(&format!("macOS {version}")) && text.contains(expected),
            "unexpected refusal for macOS {version}:\n{text}"
        );
        assert!(
            !root.join("vms").join(bad).exists(),
            "refused macOS {version} still created a launcher VM directory"
        );
        assert!(
            !root.join("reims-ctl").join("vms").join(bad).exists(),
            "refused macOS {version} still created a ctl directory"
        );
    }
}

// The single ignored end-to-end test.
#[test]
#[ignore = "needs a real reims-ctl engine bundle (REIMS_TEST_CTL or engines/<id>/bin)"]
fn launcher_reims_ctl_end_to_end() {
    let Some(bundle) = discover_bundle() else {
        return;
    };
    let scratch = reims_testkit::temp_root();

    let solo_base = scratch.join("solo");
    let solo = Ctl {
        ctl: &bundle.ctl,
        env: ctl_env(&solo_base, &bundle),
    };
    let help = probe_help(&solo);
    assert_root_lists(&help);
    assert_required_help_flags(&help);
    assert_unsupported_flags_are_refused(&solo, &help);

    assert_qemu_capabilities(&bundle);
    qemu_img_round_trip(&bundle, &scratch.join("qemu-img"));

    run_svga_lifecycle(&bundle, &solo, &help, &solo_base);
    run_multi_display_lifecycle(&bundle, &solo, &help, &solo_base);

    // A space in the portable root is deliberate: `-L` quotes the path.
    run_launcher_cli_create(&bundle, &help, &scratch.join("reims studio e2e"));

    eprintln!(
        "e2e_reims_ctl: engine {} (macOS {}): help contract, QEMU capabilities, \
         qemu-img round-trip, reims-ctl lifecycle and launcher create passed",
        bundle.engine_id, bundle.supported_macos_range
    );
}

// ---------------------------------------------------------------------
// Rendered start argv under TCG
// ---------------------------------------------------------------------

/// One free loopback TCP port for QEMU's QMP listener: bind `:0`, read the
/// assigned port, drop the listener. QEMU binds it moments later; losing the
/// race surfaces as QEMU's own bind error, never a silent skip.
fn free_tcp_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
    listener.local_addr().expect("loopback address").port()
}

fn read_log(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| format!("<cannot read {}: {error}>", path.display()))
}

/// Reads one QMP line as JSON.
fn qmp_line(reader: &mut BufReader<TcpStream>) -> serde_json::Value {
    let mut line = String::new();
    let read = reader.read_line(&mut line).expect("read a QMP line");
    assert!(read > 0, "QEMU closed the QMP connection");
    serde_json::from_str(line.trim()).expect("QMP emits one JSON object per line")
}

/// Sends one QMP command and returns its reply (`return` or `error`),
/// skipping asynchronous events.
fn qmp_command(
    writer: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    command: &str,
) -> serde_json::Value {
    writeln!(writer, "{}", serde_json::json!({ "execute": command })).expect("send a QMP command");
    writer.flush().expect("flush the QMP command");
    loop {
        let reply = qmp_line(reader);
        if reply.get("return").is_some() || reply.get("error").is_some() {
            return reply;
        }
    }
}

/// Dials QEMU's QMP port until it answers, failing with QEMU's own stderr
/// when the process exits first or the deadline passes.
fn connect_qmp(port: u16, child: &mut Child, stderr_log: &Path) -> TcpStream {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match TcpStream::connect_timeout(&address, Duration::from_millis(500)) {
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .expect("set the QMP read timeout");
                return stream;
            }
            Err(error) => {
                if let Some(status) = child.try_wait().expect("poll QEMU") {
                    panic!(
                        "QEMU exited ({status}) before answering QMP on 127.0.0.1:{port}: \
                         {error}\nstderr:\n{}",
                        read_log(stderr_log)
                    );
                }
                assert!(
                    Instant::now() < deadline,
                    "QMP on 127.0.0.1:{port} did not answer within 60s: {error}\nstderr:\n{}",
                    read_log(stderr_log)
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Waits for the child up to `timeout`, killing it (and failing) on a hang.
fn wait_for_exit(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("poll QEMU") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("QEMU did not exit within {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Owns a QEMU child so a panicking smoke (QMP read timeout, failed
/// assertion) still kills and reaps it: [`Drop`] runs on the panic path too,
/// so no live QEMU keeps the temp root locked or survives the test.
struct QemuChild {
    pid: u32,
    child: Option<Child>,
}

impl QemuChild {
    /// Spawns QEMU with the rendered argv/env in the VM folder, stderr to
    /// `stderr_log` (a file, so a chatty failure never deadlocks on a full
    /// pipe and the log survives the panic).
    fn spawn(
        vm_dir: &Path,
        program: &Path,
        args: &[String],
        env: &BTreeMap<String, String>,
        stderr_log: &Path,
    ) -> Self {
        let stderr = std::fs::File::create(stderr_log).expect("create the QEMU stderr log");
        let child = Command::new(program)
            .args(args)
            .current_dir(vm_dir)
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr))
            .spawn()
            .unwrap_or_else(|error| panic!("spawn {}: {error}", program.display()));
        Self {
            pid: child.id(),
            child: Some(child),
        }
    }

    fn child(&mut self) -> &mut Child {
        self.child
            .as_mut()
            .expect("the QEMU child is owned until it exits")
    }

    /// Waits up to `timeout` for exit, reaps the child, and asserts its pid is
    /// no longer a live QEMU: nothing is left running after the smoke.
    fn wait(&mut self, timeout: Duration) -> std::process::ExitStatus {
        let status = wait_for_exit(self.child(), timeout);
        drop(self.child.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        while reims_platform::qemu_process_is_alive(self.pid) {
            assert!(
                Instant::now() < deadline,
                "QEMU pid {} is still alive after the smoke reaped it",
                self.pid
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        status
    }
}

impl Drop for QemuChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// The rendered argv with one device property corrupted: the `usb-tablet`
/// device is pointed at a bus that does not exist. QEMU must refuse it with a
/// nonzero exit, so the smoke cannot pass on an argv QEMU would reject
/// anyway somewhere the adapter's string assertions do not look.
fn corrupted_device_argv(args: &[String]) -> Vec<String> {
    let mut corrupted = args.to_vec();
    // Drop the QMP endpoint: the negative run expects QEMU to die at device
    // init, and a stale-port bind failure must never be the nonzero exit it
    // asserts.
    if let Some(qmp) = corrupted.iter().position(|arg| arg == "-qmp") {
        corrupted.drain(qmp..=qmp + 1);
    }
    let index = corrupted
        .iter()
        .position(|arg| arg.starts_with("usb-tablet,"))
        .expect("the adapter renders the usb-tablet device; update the negative control");
    let original = corrupted[index].clone();
    let bus = original
        .split(',')
        .find_map(|property| property.strip_prefix("bus="))
        .expect("usb-tablet names its bus");
    corrupted[index] = original.replace(&format!("bus={bus}"), "bus=missing-bus");
    assert_ne!(
        corrupted[index], original,
        "the negative control corrupted nothing"
    );
    corrupted
}

/// Starts QEMU, drives one QMP session through the greeting,
/// `qmp_capabilities` and `quit`, and returns the exit status. The child is
/// owned by [`QemuChild`], so any panic along the way still kills it.
fn run_qemu_to_qmp(
    vm_dir: &Path,
    program: &Path,
    args: &[String],
    env: &BTreeMap<String, String>,
    qmp_port: u16,
    stderr_log: &Path,
) -> std::process::ExitStatus {
    let mut child = QemuChild::spawn(vm_dir, program, args, env, stderr_log);
    let mut stream = connect_qmp(qmp_port, child.child(), stderr_log);
    let mut reader = BufReader::new(stream.try_clone().expect("clone the QMP stream"));
    let greeting = qmp_line(&mut reader);
    assert!(
        greeting.get("QMP").is_some(),
        "unexpected QMP greeting: {greeting}"
    );
    let reply = qmp_command(&mut stream, &mut reader, "qmp_capabilities");
    assert!(
        reply.get("return").is_some(),
        "QMP refused qmp_capabilities: {reply}"
    );
    // `quit` can emit its SHUTDOWN event before the command reply, so the
    // clean process exit is the acknowledgement; reading a reply could race
    // the exit and hit a closed connection.
    writeln!(stream, "{}", serde_json::json!({ "execute": "quit" })).expect("send quit");
    stream.flush().expect("flush quit");
    drop(reader);
    drop(stream);
    child.wait(Duration::from_secs(30))
}

/// The adapter's rendered start argv is accepted by the bundled QEMU on a
/// host without hardware virtualisation: the engine bundle's manifest drives
/// [`EngineAdapter::build`] for a temp VM (OVMF variables, blank OpenCore and
/// system disk), the `whpx`/`kvm` accelerator is swapped for `tcg`, and `-S`
/// keeps the guest CPU stopped so QEMU only initializes the machine. QMP must
/// then answer `qmp_capabilities` and `quit`, and QEMU must exit cleanly.
///
/// The argv comes from the adapter, not from `reims-ctl`, so this proves the
/// launcher's rendered start command is a QEMU command line this engine
/// accepts; the string assertions in the adapter unit tests cannot see a
/// device that parses but fails to realize.
#[test]
#[ignore = "needs a real engine bundle (REIMS_TEST_CTL or engines/<id>/bin); runs in nightly's engines-master job"]
fn rendered_start_argv_initializes_under_tcg() {
    let Some(bundle) = discover_bundle() else {
        // An ignored nightly test may skip on a machine with no engine, but
        // an explicit request that cannot be honored is a broken fixture,
        // not a skip: fail loudly instead of passing silently.
        assert!(
            std::env::var_os("REIMS_TEST_CTL").is_none()
                && std::env::var_os("REIMS_PORTABLE_DIR").is_none(),
            "an engine bundle was requested through REIMS_TEST_CTL or REIMS_PORTABLE_DIR \
             but none is usable (see the skip reason above)"
        );
        eprintln!("e2e_reims_ctl: skipped TCG smoke: no engine bundle installed");
        return;
    };
    let raw = std::fs::read(bundle.engine_dir.join("manifest.json"))
        .expect("read the bundle manifest.json");
    let manifest: EngineManifest =
        serde_json::from_slice(&raw).expect("parse the bundle manifest.json");
    if !manifest.runs_on(HostOs::current(), HostArch::current()) {
        eprintln!(
            "e2e_reims_ctl: skipped TCG smoke: bundle {} targets {} {:?}, not this host",
            manifest.engine_id, manifest.os, manifest.arch
        );
        return;
    }

    let scratch = reims_testkit::temp_root();
    let root = scratch.path();
    let name = "tcg-smoke";
    let vm_dir = root.join("vms").join(name);
    std::fs::create_dir_all(&vm_dir).expect("create the smoke VM directory");
    // The adapter renders engine paths relative to the VM folder
    // (`../../engines/<id>/...`), so the temp root mirrors the portable
    // layout. Only the binaries are linked from the real bundle: the
    // firmware folder is local because a freshly unpacked bundle ships no
    // OVMF_CODE.fd (`reims-util` generates it at provisioning).
    let engine_root = root.join("engines").join(&bundle.engine_id);
    std::fs::create_dir_all(&engine_root).expect("create the engines directory");
    assert!(
        reims_testkit::make_symlink(&bundle.engine_dir.join("bin"), &engine_root.join("bin")),
        "cannot link {} into the smoke root",
        bundle.engine_dir.join("bin").display()
    );
    let firmware = engine_root.join("firmware");
    std::fs::create_dir_all(&firmware).expect("create the smoke firmware directory");
    // The VM files the rendered argv references by relative path. OVMF
    // variables take their size from the bundle manifest (a pflash-aligned
    // size the engine publishes); contents do not matter because `-S` never
    // executes firmware.
    let vars_size =
        usize::try_from(manifest.ovmf_code_size).expect("the manifest's OVMF size fits in memory");
    std::fs::write(vm_dir.join("OVMF_VARS.fd"), dummy(vars_size)).expect("seed OVMF_VARS.fd");
    std::fs::write(firmware.join("OVMF_CODE.fd"), dummy(vars_size))
        .expect("seed OVMF_CODE.fd in the smoke root");
    make_blank_qcow2(&bundle.qemu_img, &vm_dir.join("OpenCore.qcow2"));
    make_blank_qcow2(&bundle.qemu_img, &vm_dir.join("disk.qcow2"));

    let qmp_port = free_tcp_port();
    let mut vm = VmConfig::new(name);
    // Safe Mode's VMware SVGA device needs no host GPU or Vulkan; the
    // accelerated device is a hardware-virtualisation concern this TCG
    // smoke does not prove.
    vm.graphics = GraphicsMode::SvgaSafe;
    vm.ram_mib = 2048;
    vm.vcpus = 2;
    vm.audio = false;
    vm.installer_attached = false;
    let spec = VmSpec {
        os: HostOs::current(),
        arch: HostArch::current(),
        engine_id: bundle.engine_id.clone(),
        manifest,
        vm,
        installer_image: None,
        qmp_port,
        bridge_port: 8080,
        shader_cache_dir: String::from("shaders"),
        disable_video_decode: false,
        gpu_select: String::new(),
        gpu_ids: None,
        gpu_driver_file: None,
        bridge_socket: None,
        tap_ifname: None,
        mgmt_out_socket: None,
        mgmt_in_socket: None,
        provision_image: None,
    };
    let adapter = EngineAdapter::for_manifest(&spec.manifest).expect("the bundle ABI is supported");
    let command = adapter
        .build(&spec)
        .expect("render the bundle's QEMU command");

    let mut args = command.args.clone();
    let accel = args
        .iter()
        .position(|arg| arg == "-accel")
        .expect("argv renders -accel");
    let backend = args.get(accel + 1).cloned().expect("-accel has a value");
    assert!(
        backend == "whpx" || backend == "kvm",
        "unexpected accelerated backend `{backend}`"
    );
    args[accel + 1] = String::from("tcg");
    // reims-ctl always passes `-L <bundle>/share/qemu` through extra args;
    // the bundled QEMU does not relocate its data directory on its own.
    if bundle.share_qemu.is_dir() {
        args.push(String::from("-L"));
        args.push(bundle.share_qemu.to_string_lossy().into_owned());
    }
    // Headless: Safe Mode leaves the display to QEMU, and CI has no desktop.
    if !args.iter().any(|arg| arg == "-display") {
        args.push(String::from("-display"));
        args.push(String::from("none"));
    }
    // Keep the guest CPU stopped: this smoke proves machine and device
    // initialization plus QMP, not a firmware boot.
    args.push(String::from("-S"));

    let program = vm_dir.join(&command.program);
    let stderr_log = vm_dir.join("qemu-stderr.log");
    let status = run_qemu_to_qmp(
        &vm_dir,
        &program,
        &args,
        &command.env,
        qmp_port,
        &stderr_log,
    );
    assert!(
        status.success(),
        "QEMU exited {status} after quit\nstderr:\n{}",
        read_log(&stderr_log)
    );

    // Negative control: the same argv with one device property corrupted
    // must be refused. Without it, an argv QEMU rejects for an unrelated
    // reason (or ignores) could still make the positive run pass by luck.
    let refused_args = corrupted_device_argv(&args);
    let refused_log = vm_dir.join("qemu-stderr-negative.log");
    let mut refused =
        QemuChild::spawn(&vm_dir, &program, &refused_args, &command.env, &refused_log);
    let status = refused.wait(Duration::from_secs(30));
    assert!(
        !status.success(),
        "QEMU accepted a corrupted device property ({status})\nargv:\n{refused_args:#?}\n\
         stderr:\n{}",
        read_log(&refused_log)
    );
}
