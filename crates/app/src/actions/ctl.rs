//! The single entry point for every `reims-ctl` invocation.
//!
//! The launcher never builds its own QEMU command line: the bundled
//! `reims-ctl` owns the authoritative one. This module resolves the binary,
//! exports the portable environment it needs and maps its failures onto
//! [`AppError`] in one place.

use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use reims_core::prelude::{
    DiskCache, DiskKind, ForwardBind, ForwardProtocol, GraphicsMode, GuestForward, NetworkMode,
    VmConfig, effective_network_config, resolution_setting,
};
use reims_engine_mgr::{Tool, bundle_ovmf_code, engine_dir, tool};

use crate::error::{AppError, AppResult};
use crate::host_setup::set_portable_env;
use crate::output::{combined, stderr, stdout};
use crate::state::Studio;

mod registration;
mod socket;

pub(crate) use registration::{
    RegistrationExpectation, TOOL_DEFAULT_DISK_CONTROLLER, controller_set_args,
    ctl_registered_displays, ctl_registered_resolution, ctl_registration_stale,
    disk_cache_set_args, resume_resolution_update, usb_set_args,
};
pub(crate) use socket::{qmp_socket_for_dir, qmp_socket_path};

#[cfg(test)]
use socket::{OWN_QMP_SOCKET, hashed_socket_name, qmp_socket_made};
#[cfg(all(test, not(windows)))]
use socket::{parse_user_id, qmp_runtime_dir_in, qmp_socket_made_at};

/// Which `reims-ctl` reply a background result belongs to.
///
/// The UI displays one label per command; carrying the kind instead of a
/// pre-formatted string keeps the success/failure wording impossible to mix up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CtlReplyKind {
    /// `reims-ctl stop`.
    Stop,
    /// `reims-ctl stop --force`.
    ForceStop,
    /// `reims-ctl show`.
    Status,
    /// `reims-ctl create --ipsw` for an arm64 guest.
    ArmCreate,
}

impl CtlReplyKind {
    /// Label used in failure messages, e.g. `VM stop failed: ...`.
    pub(crate) fn label(self, tr: &crate::i18n::Translator) -> String {
        let key = match self {
            Self::Stop => "ctl-label-stop",
            Self::ForceStop => "ctl-label-force-stop",
            Self::Status => "ctl-label-status",
            Self::ArmCreate => "ctl-label-arm",
        };
        tr.format(key)
    }

    /// Label used once the command succeeded; only `stop` differs because it
    /// reads `VM stopped` rather than `VM stop`.
    pub(crate) fn success_label(self, tr: &crate::i18n::Translator) -> String {
        let key = match self {
            Self::Stop => "ctl-success-stop",
            Self::ForceStop => "ctl-success-force-stop",
            Self::Status => "ctl-success-status",
            Self::ArmCreate => "ctl-success-arm",
        };
        tr.format(key)
    }
}

/// Whether a non-default disk cache must be refused on Windows because
/// the engine bundle does not advertise the `win32-native-aio`
/// capability (the `vm-suspend` manifest pattern): the cache modes
/// select drive options the Windows native-AIO path must honor. Pure,
/// so the gate is pinned without a bundle; [`CtlClient::register`]
/// feeds it the manifest probe.
pub(crate) fn win32_native_aio_refusal(
    cache: DiskCache,
    is_windows: bool,
    has_capability: bool,
) -> bool {
    is_windows && cache != DiskCache::Default && !has_capability
}

/// Legacy environment switch a pre-shape engine's display reads to lock
/// the guest window to the guest resolution's aspect ratio. Current
/// engines take the lock from the resolution shape registered at create
/// time and ignore this switch, so it is set at start only when the
/// installed bundle's `reims-ctl` does not understand shapes (and then
/// only for the accelerated graphics mode; the safe-mode device has no
/// such switch in either shape).
pub(crate) const ASPECT_LOCK_ENV: &str = "REIMS_VGPU_WINDOW_LOCK_ASPECT";

/// Whether a start should carry the legacy [`ASPECT_LOCK_ENV`] switch:
/// aspect lock on, on a mode that supports it, against a bundle whose
/// `reims-ctl` cannot register a shape. A shape-capable bundle either
/// registers the shape (step within the bound) or ignores the switch
/// entirely, so it is never set there.
pub(crate) fn legacy_aspect_lock_env(config: &VmConfig, shape_supported: bool) -> bool {
    config.lock_aspect_ratio && config.graphics.supports_aspect_lock() && !shape_supported
}

/// Environment switches a host-drop-capable engine reads at start: the
/// loopback URL of the launcher bridge's `POST /host-drop` route (the
/// engine reports files dropped onto its window there, with the
/// normalized position) and the persistent per-VM token that route
/// requires (see `crate::bridge::host_drop_token`; the guest never learns it).
pub(crate) const HOST_DROP_URL_ENV: &str = "REIMS_HOST_DROP_URL";
pub(crate) const HOST_DROP_TOKEN_ENV: &str = "REIMS_HOST_DROP_TOKEN";

/// Whether a start should hand the engine the host-drop env: the
/// bundle advertises the `host-drop` capability AND the VM's
/// `drop_to_guest` toggle is on. The env is set even when no GUI
/// bridge will receive the reports (a CLI in-process start): the
/// engine then gets a connection refusal on a drop and warns in its
/// own log, which is preferable to the toggle silently doing nothing
/// in the GUI case.
/// (resume goes through the same `start`, so it inherits this.)
pub(crate) fn host_drop_env_enabled(capability: bool, drop_to_guest: bool) -> bool {
    capability && drop_to_guest
}

/// The `--graphics` value to pass at registration, if any.
///
/// A mode without a tool value ([`GraphicsMode::Lavapipe`], a diagnostic
/// render only) never passes the flag. A mode with a value passes it only
/// when the bundled tool advertises the flag in `create --help`; callers
/// refuse a safe-mode start on a tool without it instead of silently
/// booting the accelerated device the user tried to avoid.
pub(crate) fn graphics_flag_value(
    mode: GraphicsMode,
    flag_supported: bool,
) -> Option<&'static str> {
    if flag_supported {
        mode.ctl_value()
    } else {
        None
    }
}

/// Which `create` features a `reims-ctl create --help` text advertises.
/// A named-field struct (not a tuple or adjacent positional booleans)
/// so the support bits can never be swapped silently at a call
/// site: every consumer reads the support bits by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CreateFlagSupport {
    /// Whether `create --help` advertises `--graphics`.
    graphics_supported: bool,
    /// Whether `create --help` advertises `--forward`.
    forwards_supported: bool,
    /// Whether `create --help` advertises the resolution shape grammar
    /// (`WIDTH:HEIGHT`): only then does `--resolution a:b` register a
    /// shape the window keeps; an older tool would refuse or misread it,
    /// so its starts keep the plain size plus the legacy lock env.
    shape_supported: bool,
    /// Whether `create --help` advertises `--displays`: only then can a
    /// registration ask for more than one display; an older tool would
    /// refuse the flag, so a multi-display VM is refused here instead
    /// of silently registering with one display.
    displays_supported: bool,
    /// Whether `set --help` advertises `--disk-controller`: the launcher
    /// applies a non-default disk controller with a post-register
    /// `set` (there is no such `create` flag), so a tool without it can
    /// only register the default controller — a VM configured with any
    /// other is refused instead of silently booting on the wrong bus.
    disk_controller_supported: bool,
    /// Whether `usb --help` advertises `--add`: the launcher applies
    /// the configured USB passthrough devices with a post-register
    /// `usb` command (there is no such `create` flag), so a tool without
    /// it can only register a VM without the devices — a VM configured
    /// with any is refused instead of silently booting without them.
    /// This bit is never derived from the `create --help` text
    /// ([`flag_support`] leaves it `false`); `register` fills it from
    /// the `usb --help` probe, like the disk-controller bit from `set`.
    usb_supported: bool,
    /// Whether `create --help` advertises `--disk-cache`: only then can
    /// a non-default cache ride the create argv. On a tool without it
    /// the cache is applied by a post-register `set` instead (see
    /// `disk_cache_set_supported`), and a tool offering neither refuses
    /// a non-default cache before anything is mutated.
    disk_cache_supported: bool,
    /// Whether `set --help` advertises `--disk-cache`: the fallback when
    /// `create` has no such flag. Never derived from the `create --help`
    /// text ([`flag_support`] leaves it `false`); `register` fills it
    /// from the `set --help` probe, like the disk-controller bit.
    disk_cache_set_supported: bool,
    /// Whether the bundled QEMU advertises the `stream` netdev in
    /// `qemu -netdev help`: bridge/off network modes attach the guest
    /// NIC through it, so a QEMU without it refuses those modes at
    /// planning time. Never derived from the `create --help` text
    /// ([`flag_support`] leaves it `false`); `register` fills it from
    /// the QEMU probe, like the disk-controller bit from `set`.
    stream_supported: bool,
}

/// Derives [`CreateFlagSupport`] from a `create --help` text — the exact
/// substring logic the old per-flag probes used (`--graphics` /
/// `--forward` anywhere in the help text, and `WIDTH:HEIGHT` for the
/// shape grammar), pinned field-by-field by the unit tests below.
fn flag_support(help_text: &str) -> CreateFlagSupport {
    CreateFlagSupport {
        graphics_supported: help_text.contains("--graphics"),
        forwards_supported: help_text.contains("--forward"),
        shape_supported: help_text.contains("WIDTH:HEIGHT"),
        displays_supported: help_text.contains("--displays"),
        disk_controller_supported: help_text.contains("--disk-controller"),
        // Never derived from the `create --help` text: USB passthrough
        // is applied by the post-register `usb` command, so this bit
        // stays `false` here and `register` fills it from `usb --help`.
        usb_supported: false,
        disk_cache_supported: help_text.contains("--disk-cache"),
        // Likewise never derived here: the `set` fallback bit is filled
        // by `register` from the `set --help` text.
        disk_cache_set_supported: false,
        // Likewise never derived here: stream support is a QEMU fact,
        // probed by `register` from `qemu -netdev help`.
        stream_supported: false,
    }
}

/// Whether a `qemu -netdev help` text advertises the `stream` netdev —
/// the substring logic the other probes use, pinned by the unit tests
/// against a realistic help fixture.
fn stream_netdev_supported(help_text: &str) -> bool {
    help_text.contains("stream")
}

/// The pure `reims-ctl create` plan for one registration: the full argv
/// (starting with `create`), ready to hand to a [`Command`].
///
/// This is the single source of the create argv and of its refusals:
/// [`CtlClient::create_command`] and therefore `register` delegate here,
/// so pinning a plan in a unit test pins what registration will run —
/// no stub tool, subprocess or filesystem is needed. The `root` is what
/// the `--dir`/`--disk`/`--opencore`/`--installer` paths in the argv are
/// derived from.
///
/// Refusal precedence is graphics first, then displays, then forwards,
/// then the network mode (bridge/off without a `stream` netdev), then
/// the disk controller, then USB passthrough, and the disk cache last:
/// Safe Mode on a tool without `--graphics` is refused even when
/// configured forwards would also be refused on the same tool. All
/// refusals are returned before any argv is built, and callers must
/// obtain (and propagate) the plan before mutating anything —
/// unregistering the VM or recreating its directory — so a refused
/// registration keeps the VM's existing registration intact.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RegistrationPlan {
    /// Full `reims-ctl create` argv (`OsString` so non-UTF-8 paths in
    /// the portable root reach the tool byte-for-byte instead of being
    /// lossy-decoded; a path with spaces stays one element).
    argv: Vec<OsString>,
}

/// The `reims-ctl create` argv for `config`, or the refusal for a tool
/// that cannot honor the configured graphics mode or forwards.
///
/// Pure: performs no I/O and spawns nothing. `flags` is the
/// [`CreateFlagSupport`] [`flag_support`] derives from one
/// `create --help` text, consumed field-by-field so the two support
/// bits cannot be swapped unnoticed.
///
/// # Errors
///
/// Returns [`AppError::Ctl`] with the graphics refusal when Safe Mode
/// graphics were configured on a tool that does not accept `--graphics`
/// (checked first), with the displays refusal when more than one
/// display was configured on a tool that does not accept `--displays`,
/// with the forwards refusal when forwards were configured on a tool
/// that does not accept `--forward`, with the disk-controller refusal
/// when a non-default controller was configured on a tool that does not
/// accept `--disk-controller` on `set`, with the USB refusal when
/// USB devices were configured on a tool whose `usb` command does not
/// accept `--add`, or — last — with the disk-cache refusal when a
/// non-default cache was configured on a tool offering `--disk-cache`
/// on neither `create` nor `set`.
fn plan_registration(
    root: &Path,
    config: &VmConfig,
    mac: &str,
    offline: bool,
    gpu_select: &str,
    flags: CreateFlagSupport,
) -> AppResult<RegistrationPlan> {
    let graphics_flag = graphics_flag_value(config.graphics, flags.graphics_supported);
    if config.graphics == GraphicsMode::SvgaSafe && graphics_flag.is_none() {
        return Err(AppError::Ctl(String::from(
            "this engine's reims-ctl has no --graphics; update the engine \
             to use Safe Mode graphics",
        )));
    }
    if config.displays > 1 && !flags.displays_supported {
        return Err(AppError::Ctl(String::from(
            "this engine's reims-ctl has no --displays; update the engine \
             or reduce the display count to 1",
        )));
    }
    if !config.forwards.is_empty() && !flags.forwards_supported {
        return Err(AppError::Ctl(String::from(
            "this engine's reims-ctl has no --forward; update the engine \
             or remove the forwarded ports from this VM",
        )));
    }
    // Bridge/off attach the guest NIC through the QEMU `stream` netdev,
    // which lives on the QEMU binary, not on `reims-ctl create`: a QEMU
    // whose `-netdev help` lacks it can only boot NAT VMs — refuse here,
    // while the existing registration is still intact. The owned
    // fragments for these modes ride `set --extra-args` after creation
    // (see `register`), never this argv; `--network false` below keeps
    // the tool from registering its own main NIC over them.
    let network_mode = effective_network_config(config).mode;
    if !matches!(network_mode, NetworkMode::Nat) && !flags.stream_supported {
        return Err(AppError::Ctl(String::from(
            "engine QEMU lacks stream netdev (bridge/off network modes \
             attach the guest NIC through it); update the engine or \
             switch the network mode back to NAT",
        )));
    }
    // Last in the pinned precedence (graphics, displays, forwards, then
    // the disk controller): a non-default controller is applied by a
    // post-register `set`, so a tool without `--disk-controller` in
    // `set --help` can only boot the default bus — refuse here, while the
    // existing registration is still intact, instead of silently
    // starting on the wrong controller. The default controller itself
    // needs no `set` and is never refused.
    if config.disk_bus != TOOL_DEFAULT_DISK_CONTROLLER && !flags.disk_controller_supported {
        return Err(AppError::Ctl(String::from(
            "this engine's reims-ctl has no --disk-controller; update the engine \
             or switch the disk controller back to NVMe",
        )));
    }
    // USB passthrough, like the disk controller, has no `create` flag:
    // the devices are applied by a post-register `usb --add`, so a tool
    // whose `usb --help` does not advertise `--add` can only boot a VM
    // without them — refuse here, while the existing registration is
    // still intact, instead of silently starting without the devices
    // the user configured. A VM with no devices needs no `usb` command
    // and is never refused. USB is deliberately not added to the
    // `create` argv below.
    if !config.usb_devices.is_empty() && !flags.usb_supported {
        return Err(AppError::Ctl(String::from(
            "this engine's reims-ctl has no usb passthrough (--add); update the engine \
             or remove the USB devices from this VM",
        )));
    }
    // Last in the pinned precedence (graphics, displays, forwards, the
    // disk controller, USB passthrough, then the disk cache): a
    // non-default cache rides `create --disk-cache` when the tool
    // advertises it, else a post-register `set`; a tool offering neither
    // can only boot its default cache — refuse here, while the existing
    // registration is still intact. The default cache itself needs no
    // flag anywhere and is never refused.
    if config.disk_cache != DiskCache::Default
        && !flags.disk_cache_supported
        && !flags.disk_cache_set_supported
    {
        return Err(AppError::Ctl(String::from(
            "this engine's reims-ctl has no --disk-cache; update the engine \
             or switch the disk cache back to Default",
        )));
    }
    let vm_dir = root.join("vms").join(&config.name);
    let ctl_dir = ctl_vm_dir(root, &config.name);
    // The disk registration names: the launcher-owned image for an
    // image-backed VM, the stored host device for a raw passthrough one
    // (in-place either way; a raw device never takes a `--disk-size`).
    let disk_path: std::ffi::OsString = match config.disk_kind {
        DiskKind::Image => vm_dir.join("disk.qcow2").into_os_string(),
        DiskKind::Raw => match config
            .raw_disk_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            Some(device) => Path::new(device).as_os_str().to_owned(),
            None => {
                return Err(AppError::Ctl(String::from(
                    "this VM is configured for a raw disk but names no device path; \
                     pick the raw disk again in the wizard",
                )));
            }
        },
    };
    // Path components go in as native `OsString`s (never lossy-decoded),
    // non-path values as owned strings; each element is exactly one
    // argv entry, so a root containing spaces stays a single argument.
    let mut argv: Vec<OsString> = vec![
        OsString::from("create"),
        OsString::from(&config.name),
        OsString::from("--dir"),
        ctl_dir.into_os_string(),
        OsString::from("--disk"),
        disk_path,
        OsString::from("--disk-mode"),
        OsString::from("in-place"),
        OsString::from("--opencore"),
        vm_dir.join("OpenCore.qcow2").into_os_string(),
        OsString::from("--cpus"),
        OsString::from(config.vcpus.to_string()),
        OsString::from("--memory"),
        OsString::from(format!("{}M", config.ram_mib)),
        OsString::from("--resolution"),
        // The reduced shape when locked, supported and the probe says
        // this tool understands shapes; the plain size otherwise (the
        // legacy env at start covers a pre-shape tool).
        OsString::from(resolution_setting(
            config.resolution,
            config.lock_aspect_ratio,
            config.graphics.supports_aspect_lock(),
            flags.shape_supported,
        )),
        OsString::from("--audio"),
        // The configured choice (`create --audio` exists on current
        // tools): a VM saved without sound registers without sound
        // devices instead of the old unconditional `true`.
        OsString::from(if config.audio { "true" } else { "false" }),
        OsString::from("--network"),
        // Upstream: an offline installer must not fetch a second copy of
        // the release while it installs. Bridge/off modes also register
        // `--network false`: the tool's own main NIC would collide with
        // the owned fragments applied by the post-register `set`.
        OsString::from(if offline || !matches!(network_mode, NetworkMode::Nat) {
            "false"
        } else {
            "true"
        }),
        OsString::from("--mac"),
        OsString::from(mac),
    ];
    if let Some(graphics) = graphics_flag {
        argv.push(OsString::from("--graphics"));
        argv.push(OsString::from(graphics));
    }
    // Static display count: passed only above one (the tool's default),
    // as a single count — it replicates the one `--resolution` entry
    // above to every display.
    if config.displays > 1 {
        argv.push(OsString::from("--displays"));
        argv.push(OsString::from(config.displays.to_string()));
    }
    // Forwards are hostfwd listeners on the user netdev: NAT only. The
    // contract already refuses forwards outside NAT at load time; the
    // gate here keeps a hand-built config from silently emitting them.
    if flags.forwards_supported && matches!(network_mode, NetworkMode::Nat) {
        for forward in &config.forwards {
            argv.push(OsString::from("--forward"));
            argv.push(OsString::from(forward.hostfwd()));
        }
    }
    if !gpu_select.trim().is_empty() {
        argv.push(OsString::from("--gpu"));
        argv.push(OsString::from(gpu_select.trim()));
    }
    // A non-default disk cache rides `create` only when the tool
    // advertises the flag; on a set-only tool it is applied after
    // registration (the plan already refused a tool offering neither).
    // The default cache passes no flag at all.
    if config.disk_cache != DiskCache::Default && flags.disk_cache_supported {
        argv.push(OsString::from("--disk-cache"));
        argv.push(OsString::from(config.disk_cache.ctl_value()));
    }
    // Only an attached installer belongs into the registration; after an
    // eject the VM must boot the installed system, not the installer.
    if config.installer_attached {
        argv.push(OsString::from("--installer"));
        argv.push(vm_dir.join("installer.img").into_os_string());
    }
    Ok(RegistrationPlan { argv })
}

/// Sequences the two registration preflight refusals in their pinned
/// precedence: the planner refusal carried by `first` (Safe Mode
/// without `--graphics` before several displays without `--displays`
/// before forwards without `--forward`, as [`plan_registration`]
/// orders them) is reported before the
/// forwarded-port check is even run; the port-busy refusal from
/// `check_forward_ports` only surfaces once the plan (or the command
/// built from it) is acceptable.
///
/// This ordering is load-bearing and pinned by the
/// `registration_preflight_*` tests below: a Safe-Mode VM whose tool
/// lacks `--graphics` *and* whose forwarded port is busy must report
/// the graphics refusal, not the port one — and neither refusal may
/// move below `register`'s `delete`/`remove_dir_all` steps, or a
/// refused registration would destroy the existing one. The port
/// check stays a closure so lazily doing the real socket binds only
/// when the plan passed (as `register` did inline) is preserved.
fn registration_preflight<T>(
    first: AppResult<T>,
    check_forward_ports: impl FnOnce() -> AppResult<()>,
) -> AppResult<T> {
    let value = first?;
    check_forward_ports()?;
    Ok(value)
}

/// A `reims-ctl` binary bound to one portable root and engine bundle.
pub(crate) struct CtlClient {
    root: PathBuf,
    engine_id: String,
}

impl CtlClient {
    /// Binds to the engine the launcher has installed, or the selected one.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Ctl`] when no engine was selected yet.
    pub(crate) fn for_studio(studio: &Studio) -> AppResult<Self> {
        let engine_id = studio
            .engine_id()
            .ok_or_else(|| AppError::Ctl(String::from("no installed engine selected")))?;
        Ok(Self::at(&studio.portable_root, engine_id))
    }

    /// Binds to an explicit root and engine id.
    pub(crate) fn at(root: impl Into<PathBuf>, engine_id: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            engine_id: engine_id.into(),
        }
    }

    /// Path of the bundled `reims-ctl` for this engine.
    pub(crate) fn bin(&self) -> PathBuf {
        tool(&self.root, &self.engine_id, Tool::ReimsCtl)
    }

    /// A command with the portable environment, QEMU/utility overrides and the
    /// portable root as its working directory.
    fn command(&self) -> Command {
        let mut command = Command::new(self.bin());
        prepare_ctl_command(&mut command, &self.root, &self.engine_id);
        command.current_dir(&self.root);
        command
    }

    /// Refuses to spawn when the engine bundle has no `reims-ctl`.
    fn ensure_bin(&self) -> AppResult<()> {
        if self.bin().is_file() {
            Ok(())
        } else {
            Err(AppError::Ctl(String::from(
                "engine bundle has no reims-ctl binary",
            )))
        }
    }

    fn output(&self, args: &[&str]) -> std::io::Result<Output> {
        self.command().args(args).output()
    }

    /// Runs `reims-ctl` with `args` and returns its trimmed output.
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr (or the spawn failure) when it does not exit
    /// successfully.
    pub(crate) fn run(&self, args: &[&str]) -> AppResult<String> {
        self.ensure_bin()?;
        let output = self
            .output(args)
            .map_err(|error| AppError::Ctl(format!("cannot run reims-ctl: {error}")))?;
        let text = combined(&output);
        if output.status.success() {
            Ok(text.trim().to_owned())
        } else {
            Err(AppError::Ctl(format!("reims-ctl failed: {}", text.trim())))
        }
    }

    /// Starts a registered VM.
    ///
    /// `set_legacy_aspect_lock_env` is [`legacy_aspect_lock_env`] for the
    /// config being started: the pre-shape engines' aspect-lock switch,
    /// set only against a bundle whose tool cannot register a shape. A
    /// shape registered at create time needs no env at start (current
    /// engines ignore the switch), so callers pass the probe outcome
    /// rather than the raw lock setting.
    ///
    /// # Errors
    ///
    /// Returns the tool's failure text and writes the same text to
    /// `vms/<name>/vm-launch.log`.
    pub(crate) fn start(&self, name: &str, set_legacy_aspect_lock_env: bool) -> AppResult<()> {
        self.ensure_bin()?;
        if !ctl_vm_dir(&self.root, name).join("vm.toml").is_file() {
            return Err(AppError::Ctl(String::from(
                "VM is not registered in reims-ctl yet",
            )));
        }
        let mut command = self.command();
        command.arg("start").arg(name);
        if set_legacy_aspect_lock_env {
            command.env(ASPECT_LOCK_ENV, "1");
        }
        // Host-drop: a capable engine whose VM opted in learns where
        // to report drops onto its window (see `host_drop_env_enabled`
        // for why the env goes out even without a GUI bridge).
        let drop_enabled = host_drop_env_enabled(
            crate::engine_supports_host_drop(&self.root, &self.engine_id),
            crate::load_vm_config(&self.root, name).is_some_and(|config| config.drop_to_guest),
        );
        if drop_enabled {
            command.env(
                HOST_DROP_URL_ENV,
                format!(
                    "http://127.0.0.1:{}/host-drop",
                    crate::bridge_port_in(&self.root)
                ),
            );
            // Same persisted token file `start_bridge` installs.
            command.env(
                HOST_DROP_TOKEN_ENV,
                crate::host_drop_token(&self.root.join("vms").join(name)),
            );
        }
        let output = command
            .output()
            .map_err(|error| AppError::Ctl(format!("cannot start VM with reims-ctl: {error}")))?;
        let text = combined(&output);
        let log = self.root.join("vms").join(name).join("vm-launch.log");
        write_vm_launch_log(&log, &text);
        if output.status.success() {
            Ok(())
        } else {
            Err(AppError::Ctl(format!(
                "reims-ctl start failed: {}",
                text.trim()
            )))
        }
    }

    /// Stops a VM: graceful `reims-ctl stop` first, QMP `quit` as fallback.
    ///
    /// `reims-ctl stop` sends ACPI power-down and waits out the VM's full
    /// `stop_timeout_secs` (90 s by default) before powering off; a guest
    /// that ignores ACPI (installer, Recovery) makes Stop feel hung next to
    /// closing the QEMU window by hand. Give the graceful path a short
    /// grace period, then quit over QMP — the same teardown as closing the
    /// window, minus the wait.
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr when it refuses to stop the VM, or when the
    /// VM is still alive after both paths.
    pub(crate) fn stop(&self, name: &str) -> AppResult<String> {
        /// Grace period for ACPI shutdown before the QMP `quit` fallback.
        const STOP_GRACE: Duration = Duration::from_secs(8);
        let Some(pid) = self.qemu_pid(name) else {
            // No pidfile to poll: keep the tool's own bounded wait.
            let output = self
                .output(&["stop", name])
                .map_err(|error| AppError::Ctl(format!("cannot stop VM: {error}")))?;
            return if output.status.success() {
                crate::vm::close_network_session(name);
                Ok(stdout(&output))
            } else {
                Err(AppError::Ctl(stderr(&output)))
            };
        };
        let mut child = self
            .command()
            .args(["stop", name])
            .spawn()
            .map_err(|error| AppError::Ctl(format!("cannot stop VM: {error}")))?;
        let deadline = Instant::now() + STOP_GRACE;
        loop {
            if child.try_wait().ok().flatten().is_some()
                || !reims_platform::qemu_process_is_alive(pid)
            {
                break;
            }
            if Instant::now() >= deadline {
                self.qmp_quit(name);
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        // Reap the stop child with a bound so a lingering `reims-ctl stop`
        // cannot outlive the VM it was stopping.
        let reap_deadline = Instant::now() + Duration::from_secs(15);
        while child.try_wait().ok().flatten().is_none() && Instant::now() < reap_deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        let output = child.wait_with_output().ok();
        if !wait_qemu_dead(pid, Duration::from_secs(5)) {
            return Err(AppError::Ctl(String::from(
                "VM did not stop after graceful shutdown and QMP quit",
            )));
        }
        // QEMU is gone: its packetbridge listeners must not outlive it.
        crate::vm::close_network_session(name);
        match output {
            Some(output) if output.status.success() => Ok(stdout(&output)),
            Some(output) => {
                let text = combined(&output);
                let text = text.trim();
                if text.is_empty() {
                    Ok(String::from("VM stopped"))
                } else {
                    Ok(text.to_owned())
                }
            }
            None => Ok(String::from("VM stopped")),
        }
    }

    /// Powers a VM off at once: `reims-ctl stop --force`, QMP `quit` as
    /// fallback.
    ///
    /// Unlike [`Self::stop`] this never waits for the guest's ACPI shutdown:
    /// the tool powers QEMU off immediately. A VM whose pidfile is missing
    /// or names a dead process is already off, so this succeeds without
    /// spawning anything.
    ///
    /// # Errors
    ///
    /// Returns an error when QEMU is still alive after the forced stop
    /// and the QMP `quit` fallback.
    pub(crate) fn stop_force(&self, name: &str) -> AppResult<String> {
        /// How long the forced power-off gets to take QEMU down.
        const FORCE_STOP_TIMEOUT: Duration = Duration::from_secs(15);
        let Some(pid) = self.qemu_pid(name) else {
            crate::vm::close_network_session(name);
            return Ok(String::from("VM stopped"));
        };
        if !reims_platform::qemu_process_is_alive(pid) {
            crate::vm::close_network_session(name);
            return Ok(String::from("VM stopped"));
        }
        self.ensure_bin()?;
        let mut child = self
            .command()
            .args(["stop", name, "--force"])
            .spawn()
            .map_err(|error| AppError::Ctl(format!("cannot force-stop VM: {error}")))?;
        if !wait_qemu_dead(pid, FORCE_STOP_TIMEOUT) {
            self.qmp_quit(name);
            let _ = wait_qemu_dead(pid, Duration::from_secs(5));
        }
        // Reap the stop child with a bound, as in `stop`.
        let reap_deadline = Instant::now() + Duration::from_secs(15);
        while child.try_wait().ok().flatten().is_none() && Instant::now() < reap_deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        let output = child.wait_with_output().ok();
        if reims_platform::qemu_process_is_alive(pid) {
            return Err(AppError::Ctl(String::from(
                "VM did not stop after force stop and QMP quit",
            )));
        }
        // QEMU is gone: close its packetbridge session too.
        crate::vm::close_network_session(name);
        match output {
            Some(output) if output.status.success() => Ok(stdout(&output)),
            Some(output) => {
                let text = combined(&output);
                let text = text.trim();
                if text.is_empty() {
                    Ok(String::from("VM stopped"))
                } else {
                    Ok(text.to_owned())
                }
            }
            None => Ok(String::from("VM stopped")),
        }
    }

    /// Pid of the VM's QEMU process from reims-ctl's pidfile, when present.
    pub(crate) fn qemu_pid(&self, name: &str) -> Option<u32> {
        std::fs::read_to_string(ctl_vm_dir(&self.root, name).join("qemu.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// Asks QEMU to exit over its QMP socket; failures are ignored because
    /// the caller re-checks liveness through the pidfile.
    fn qmp_quit(&self, name: &str) {
        let socket = qmp_socket_path(&self.root, name);
        if let Ok(mut reader) = crate::qmp::connect_unix(&socket, Duration::from_secs(3)) {
            // QEMU exits on quit; the reply may never arrive.
            let _ = crate::qmp::send(&mut reader, &serde_json::json!({ "execute": "quit" }));
        }
    }

    /// Returns the VM's registered state (`reims-ctl show`).
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr when the query fails.
    pub(crate) fn show(&self, name: &str) -> AppResult<String> {
        let output = self
            .output(&["show", name])
            .map_err(|error| AppError::Ctl(format!("cannot query VM: {error}")))?;
        if output.status.success() {
            Ok(stdout(&output))
        } else {
            Err(AppError::Ctl(stderr(&output)))
        }
    }

    /// Deletes a VM through `reims-ctl delete`, keeping its directory when
    /// `keep_files` is set (`--keep-files`).
    ///
    /// With `keep_files` the tool must advertise `--keep-files` in its
    /// `delete --help` text; when it does not, this refuses before spawning
    /// anything, so a caller can rely on the refusal happening before any
    /// mutation.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Ctl`] when the bundle has no `reims-ctl`, when
    /// `keep_files` was asked for on a tool without `--keep-files`, or when
    /// the tool fails.
    pub(crate) fn delete(&self, name: &str, keep_files: bool) -> AppResult<String> {
        self.ensure_bin()?;
        if keep_files && !self.delete_keep_files_supported() {
            return Err(AppError::Ctl(String::from(
                "this engine's reims-ctl has no --keep-files for delete; \
                 update the engine or delete without --keep-files",
            )));
        }
        let args = delete_args(name, keep_files);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run(&refs)
    }

    /// Whether the installed bundle's `reims-ctl` advertises `--keep-files`
    /// in `delete --help`: one probe of the same shape
    /// [`Self::create_help_text`] uses for `create` flags.
    pub(crate) fn delete_keep_files_supported(&self) -> bool {
        if self.ensure_bin().is_err() {
            return false;
        }
        let output = self.output(&["delete", "--help"]);
        let text = output.map_or_else(|_| String::new(), |output| combined(&output));
        delete_help_supports_keep_files(&text)
    }

    /// Replaces the VM's extra QEMU arguments (`reims-ctl set --extra-args`).
    ///
    /// Used to add `-incoming defer` for one resume launch and restore the
    /// original arguments immediately afterwards. The value is passed as one
    /// argument; reims-ctl shell-splits it, so callers quote paths themselves.
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr when QEMU's data directory arguments cannot
    /// be updated.
    pub(crate) fn set_extra_args(&self, name: &str, args: &str) -> AppResult<()> {
        self.ensure_bin()?;
        let output = self
            .output(&["set", name, "--extra-args", args])
            .map_err(|error| AppError::Ctl(format!("cannot set extra args: {error}")))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(AppError::Ctl(format!(
                "reims-ctl set failed: {}",
                stderr(&output)
            )))
        }
    }

    /// Replaces the registered display resolution (`reims-ctl set
    /// --resolution`). Used at resume to apply a lock or resolution
    /// change made since the suspend, before the incoming start reads
    /// the registration. The tool only edits its registry here, so this
    /// is safe while the VM is suspended (no QEMU process runs).
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr when the resolution cannot be set.
    pub(crate) fn set_resolution(&self, name: &str, resolution: &str) -> AppResult<()> {
        self.ensure_bin()?;
        let output = self
            .output(&["set", name, "--resolution", resolution])
            .map_err(|error| AppError::Ctl(format!("cannot set resolution: {error}")))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(AppError::Ctl(format!(
                "reims-ctl set failed: {}",
                stderr(&output)
            )))
        }
    }

    /// Applies the resolution a fresh start would register to a suspended
    /// VM's registration, when it differs from the registered one and the
    /// display count is unchanged. A changed display count is a topology
    /// change a suspended machine cannot take, so it is left for the next
    /// fresh start's re-registration. An unreadable settings file changes
    /// nothing: the start that follows surfaces the real error.
    pub(crate) fn apply_resume_resolution(
        &self,
        name: &str,
        expected: &str,
        expected_displays: u32,
    ) -> AppResult<()> {
        let Ok(text) = std::fs::read_to_string(ctl_vm_dir(&self.root, name).join("vm.toml")) else {
            return Ok(());
        };
        let registered = ctl_registered_resolution(&text);
        let displays_match = ctl_registered_displays(&text) == expected_displays;
        if let Some(resolution) =
            resume_resolution_update(registered.as_deref(), expected, displays_match)
        {
            self.set_resolution(name, &resolution)?;
        }
        Ok(())
    }

    /// The tool's `create --help` text, fetched once: empty when the
    /// binary is missing or the probe cannot run, so every flag reads as
    /// unsupported — exactly the old per-flag probe's answer.
    fn create_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        self.output(&["create", "--help"])
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// The tool's `set --help` text, probed like [`Self::create_help_text`]
    /// (empty when the binary is missing or the probe cannot run): the
    /// disk-controller support bit is read from it, because the
    /// controller is applied with `set`, not `create`.
    fn set_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        self.output(&["set", "--help"])
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// The tool's `usb --help` text, probed like [`Self::set_help_text`]
    /// (empty when the binary is missing or the probe cannot run): the
    /// USB-passthrough support bit is read from it, because the devices
    /// are applied with `usb --add`, not with a `create` flag.
    fn usb_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        self.output(&["usb", "--help"])
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// Whether the installed bundle's `reims-ctl` advertises the
    /// resolution shape grammar in `create --help`: one probe of the
    /// same text [`Self::register`] reads for its flag support.
    pub(crate) fn shape_supported(&self) -> bool {
        flag_support(&self.create_help_text()).shape_supported
    }

    /// The bundled QEMU's `-netdev help` text (empty when the binary is
    /// missing or the probe cannot run, so every netdev reads as
    /// unsupported): the one place the `stream` netdev support bit is
    /// read from, because it is a QEMU fact, not a `reims-ctl` one.
    fn qemu_netdev_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        let qemu = tool(&self.root, &self.engine_id, Tool::Qemu);
        if !qemu.is_file() {
            return String::new();
        }
        let mut command = Command::new(&qemu);
        command.args(["-netdev", "help"]);
        crate::host_setup::no_console_window(&mut command);
        command
            .output()
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// Whether the installed bundle's QEMU advertises the `stream`
    /// netdev bridge/off network modes attach through.
    pub(crate) fn stream_supported(&self) -> bool {
        stream_netdev_supported(&self.qemu_netdev_help_text())
    }

    /// Builds the `reims-ctl create` command that registers a VM.
    ///
    /// Delegates to [`plan_registration`], the single source of the create
    /// argv and its refusals, and wraps the planned argv in a command with
    /// the portable environment. The graphics mode is part of the
    /// registration, not only of the adapter's `--check` render: the
    /// configured mode is passed here (`--graphics`) for the tool to
    /// record, so the VM actually starts on the device the user picked.
    /// `flags.graphics_supported` is whether the bundled tool advertises
    /// `--graphics` in `create --help`; callers build the command before
    /// unregistering anything, so Safe Mode on a tool without the flag is
    /// refused here instead of silently booting the accelerated device
    /// the user tried to avoid. The accelerated default on such a tool
    /// keeps the tool's own default, which is that same device.
    /// `flags.forwards_supported` is whether the tool advertises
    /// `--forward` in the same `create --help` text; only then are the
    /// configured forwards passed at all (the plan refuses when forwards
    /// were asked for on a tool without the flag).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Ctl`] when the plan refuses registration: Safe
    /// Mode graphics on a tool that does not accept `--graphics`, more
    /// than one display on a tool that does not accept `--displays`,
    /// configured forwards on a tool that does not accept `--forward`,
    /// a non-default disk controller on a tool without `set
    /// --disk-controller`, configured USB devices on a tool whose
    /// `usb` command has no `--add` (USB never rides this `create`
    /// argv), or a non-default disk cache on a tool offering
    /// `--disk-cache` on neither `create` nor `set`.
    fn create_command(
        &self,
        config: &VmConfig,
        mac: &str,
        offline: bool,
        gpu_select: &str,
        flags: CreateFlagSupport,
    ) -> AppResult<Command> {
        let plan = plan_registration(&self.root, config, mac, offline, gpu_select, flags)?;
        let mut command = self.command();
        command.args(&plan.argv);
        Ok(command)
    }

    /// Registers the launcher's already-provisioned disk, OpenCore image and
    /// installer in reims-ctl so the tool owns the QEMU command.
    ///
    /// # Errors
    ///
    /// Returns the first failing step: registry cleanup, firmware copy,
    /// `reims-ctl create` or the follow-up `reims-ctl set` for the ROM path.
    pub(crate) fn register(
        &self,
        config: &VmConfig,
        offline: bool,
        gpu_select: &str,
    ) -> AppResult<()> {
        self.ensure_bin()?;
        // One `create --help` probe serves both flag checks in the plan
        // below: both booleans derive from this single text, with the same
        // substring logic the per-flag `supports_flag` probe used.
        let help_text = self.create_help_text();
        let mut flags = flag_support(&help_text);
        // The controller flag lives on `set`, not `create` (probed live:
        // `create --help` has no `--disk-controller`), so its support bit
        // comes from the `set --help` text of the same probe shape; the
        // create-derived bits above keep their single-text derivation.
        let set_help_text = self.set_help_text();
        flags.disk_controller_supported = set_help_text.contains("--disk-controller");
        // The disk-cache flag may live on `create`, on `set`, or
        // nowhere: only when `create --help` lacks it does the `set`
        // probe decide, and the cache then rides a post-register `set`
        // (the plan refuses a tool offering neither).
        if !flags.disk_cache_supported {
            flags.disk_cache_set_supported = set_help_text.contains("--disk-cache");
        }
        // On Windows a non-default cache needs the engine's native-AIO
        // support (the `vm-suspend` capability pattern): without it the
        // drive options the cache selects cannot run there. Refused
        // here, before the plan and long before any mutation below.
        if win32_native_aio_refusal(
            config.disk_cache,
            cfg!(windows),
            crate::vm::engine_supports_win32_native_aio(&self.root, &self.engine_id),
        ) {
            return Err(AppError::Ctl(String::from(
                "this engine has no win32-native-aio capability for a non-default \
                 disk cache on Windows; update the engine or switch the disk \
                 cache back to Default",
            )));
        }
        // USB passthrough likewise lives on its own subcommand, not on
        // `create`: its support bit comes from the `usb --help` text of
        // the same probe shape.
        flags.usb_supported = self.usb_help_text().contains("--add");
        // The stream netdev lives on the QEMU binary itself: its bit
        // comes from `qemu -netdev help`, probed only when a non-NAT
        // mode is configured (the plan refuses those modes without it).
        if !matches!(effective_network_config(config).mode, NetworkMode::Nat) {
            flags.stream_supported = self.stream_supported();
        }
        let vm_dir = self.root.join("vms").join(&config.name);
        let ctl_dir = ctl_vm_dir(&self.root, &config.name);
        // The MAC a previous registration gave this VM is its ROM's low half
        // and the identity its installed system knows: keep it across the
        // recreate, exactly as the firmware variables are kept below. A VM
        // registered for the first time gets the configured MAC instead of a
        // random one, so its address on the network is stable.
        let preserved_mac = std::fs::read_to_string(ctl_dir.join("vm.toml"))
            .ok()
            .and_then(|text| ctl_network_mac(&text));
        let mac = preserved_mac.unwrap_or_else(|| config.mac.clone());
        // Build (but do not run) the create command here, sequenced with
        // the forwarded-port check by `registration_preflight`. This
        // ordering is load-bearing — preflight before mutation: building
        // the command plans the registration (`plan_registration`, via
        // `create_command`), which is where the tool-flag refusals
        // live (Safe Mode without `--graphics` first, then several
        // displays without `--displays`, then configured forwards
        // without `--forward`), and the port-busy refusal
        // (`check_forward_port_free`) is only consulted once the plan
        // passed, still before anything is unregistered: either refusal
        // returns before the `delete` / `remove_dir_all` recreation
        // below and keeps the VM's existing registration. Only the read
        // of the previous MAC above happens earlier, because the plan
        // needs it. The precedence itself is pinned without a stub
        // `reims-ctl` binary by the `registration_preflight_*` tests
        // (the helper is generic over the plan/command result, so the
        // tests drive it with raw `plan_registration` results and a
        // fake port check); do not move this call below the deletion
        // steps. The built command runs unchanged after the directory
        // is recreated.
        let mut command = registration_preflight(
            self.create_command(config, &mac, offline, gpu_select, flags),
            || {
                for forward in &config.forwards {
                    check_forward_port_free(forward)?;
                }
                Ok(())
            },
        )?;
        // Re-registration recreates this directory and reims-ctl generates a
        // fresh OVMF_VARS template into it: keep the live firmware variables
        // (boot order, NVRAM entries) across the recreate, preferring the
        // running copy over the launcher's provisioned one.
        let preserved_vars = std::fs::read(ctl_dir.join("OVMF_VARS.fd"))
            .ok()
            .or_else(|| std::fs::read(vm_dir.join("OVMF_VARS.fd")).ok());
        // Removing the directory is not enough: reims-ctl keeps a registry
        // entry. Drop it first; "not found" is the normal first-registration
        // answer, so the exit code carries no information here.
        let _ = self.output(&["delete", &config.name, "--yes"]);
        if ctl_dir.exists() {
            std::fs::remove_dir_all(&ctl_dir).map_err(AppError::io)?;
        }
        let parent = ctl_dir
            .parent()
            .ok_or_else(|| AppError::Invalid(String::from("bad VM name")))?;
        std::fs::create_dir_all(parent).map_err(AppError::io)?;
        // reims-ctl expects OVMF_CODE.fd beside the OpenCore image.
        let bundle = engine_dir(&self.root, &self.engine_id);
        let code = vm_dir.join("OVMF_CODE.fd");
        if !code.is_file()
            && let Some(bundle_code) = bundle_ovmf_code(&bundle)
        {
            std::fs::copy(&bundle_code, &code).map_err(AppError::io)?;
        }
        let output = command
            .output()
            .map_err(|error| AppError::Ctl(format!("cannot run reims-ctl create: {error}")))?;
        if !output.status.success() {
            return Err(AppError::Ctl(format!(
                "reims-ctl create failed: {}",
                stderr(&output)
            )));
        }
        // Bundled QEMU keeps its BIOS ROMs in share/qemu, not in the data dir
        // reims-ctl assumes. `-L` must use forward slashes: extra_args is
        // shell-split and backslashes would be eaten.
        let bios = engine_dir(&self.root, &self.engine_id)
            .join("share")
            .join("qemu");
        // One `set --extra-args` carries both: the `-L` firmware share
        // (when the bundle has one) and this launcher's owned network
        // fragments for bridge/off modes, merged idempotently so a
        // re-registration never stacks or strands socket paths.
        // extra_args is shell-split: paths are quoted because the
        // portable folder may contain spaces (e.g. "C:\Users\me\Documents\reims studio").
        let share_arg = if bios.is_dir() {
            format!("-L \"{}\"", bios.to_string_lossy().replace('\\', "/"))
        } else {
            String::new()
        };
        let extra_args = merge_owned_fragments(
            &share_arg,
            config,
            &network_socket_paths(&self.root, &config.name),
        );
        if !extra_args.is_empty() {
            let mut set = self.command();
            set.args(["set", &config.name, "--extra-args", &extra_args]);
            let result = set
                .output()
                .map_err(|error| AppError::Ctl(format!("cannot set QEMU data dir: {error}")))?;
            if !result.status.success() {
                return Err(AppError::Ctl(format!(
                    "reims-ctl set failed: {}",
                    stderr(&result)
                )));
            }
        }
        // A non-default disk controller has no `create` flag: apply it
        // with `set` right after registration (the plan already refused
        // a tool that cannot take it, before anything was deleted).
        if let Some(args) = controller_set_args(config) {
            let mut set = self.command();
            set.args(&args);
            let result = set
                .output()
                .map_err(|error| AppError::Ctl(format!("cannot set disk controller: {error}")))?;
            if !result.status.success() {
                return Err(AppError::Ctl(format!(
                    "reims-ctl set failed: {}",
                    stderr(&result)
                )));
            }
        }
        // A non-default disk cache on a tool whose `create` has no
        // `--disk-cache` rides a post-register `set` instead (the plan
        // already refused a tool offering neither spelling).
        if let Some(args) = disk_cache_set_args(config, flags.disk_cache_supported) {
            let mut set = self.command();
            set.args(&args);
            let result = set
                .output()
                .map_err(|error| AppError::Ctl(format!("cannot set disk cache: {error}")))?;
            if !result.status.success() {
                return Err(AppError::Ctl(format!(
                    "reims-ctl set failed: {}",
                    stderr(&result)
                )));
            }
        }
        // USB passthrough devices likewise have no `create` flag: apply
        // the configured set with `usb --add` right after registration
        // (the plan already refused a tool that cannot take it, before
        // anything was deleted). A tool failure here is propagated, not
        // swallowed: the devices the user configured must not silently
        // vanish from the boot.
        if let Some(args) = usb_set_args(config) {
            let mut usb = self.command();
            usb.args(&args);
            let result = usb
                .output()
                .map_err(|error| AppError::Ctl(format!("cannot set USB devices: {error}")))?;
            if !result.status.success() {
                return Err(AppError::Ctl(format!(
                    "reims-ctl usb failed: {}",
                    stderr(&result)
                )));
            }
        }
        if let Some(vars) = preserved_vars {
            std::fs::write(ctl_dir.join("OVMF_VARS.fd"), vars).map_err(AppError::io)?;
        }
        Ok(())
    }

    /// Command for an arm64 VM; kept separate because it uses reims-ctl's own
    /// `--ipsw` flow and its own data directory.
    fn arm_command(&self, name: &str, util: &Path, root: &Path) -> Command {
        let mut command = Command::new(self.bin());
        set_portable_env(&mut command, root);
        command
            .current_dir(root)
            .args(["create", name, "--ipsw", "latest", "--start"])
            .env(crate::constants::CTL_UTIL_ENV, util)
            .env("XDG_DATA_HOME", root.join("reims-ctl-data"));
        command
    }

    /// Creates an arm64 VM with the bundled `reims-ctl`, returning its reply.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Ctl`] when the bundle lacks the tool or the create
    /// fails.
    pub(crate) fn create_arm(&self, name: &str, util: &Path, root: &Path) -> AppResult<String> {
        if !self.bin().is_file() {
            return Err(AppError::Ctl(String::from(
                "This engine bundle has no reims-ctl for arm64 VMs.",
            )));
        }
        let output = self
            .arm_command(name, util, root)
            .output()
            .map_err(|error| AppError::Ctl(format!("cannot run reims-ctl: {error}")))?;
        if output.status.success() {
            Ok(stdout(&output))
        } else {
            Err(AppError::Ctl(format!(
                "reims-ctl failed: {}",
                stderr(&output)
            )))
        }
    }
}

/// The AF_UNIX socket paths of one VM's packetbridge endpoints: the
/// main bridge chardev and the management relay's pair. One definition
/// shared by registration (which stamps the paths into `extra_args`)
/// and the start/resume lifecycle (which binds the listeners), so the
/// two can never disagree about where QEMU should connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NetworkSockets {
    /// Main bridge chardev socket (bridge mode only).
    pub bridge: PathBuf,
    /// Management relay output socket (management NIC TX).
    pub mgmt_out: PathBuf,
    /// Management relay input socket (frames injected to the guest).
    pub mgmt_in: PathBuf,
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
    }
}

/// The QEMU fragments this launcher *owns* for `config`'s network mode,
/// as one `extra_args` string: bridge mode's main netdev (a `stream`
/// netdev on the packetbridge chardev, or a kernel `tap` netdev on
/// Linux), plus (bridge and off) the management pair
/// — a `user` netdev (`ipv6=off`) whose TX the relay strips DHCP routes
/// from and whose injected frames come back through the second
/// `filter-redirector`. NAT owns nothing (empty string): its `user`
/// netdev and forwards are the tool's own registration.
///
/// The ids are the ownership markers [`strip_owned_fragments`] and the
/// stale check recognize (`reimsbridge0*`, `reimstools-*`); QEMU
/// chardevs connect as clients because the packetbridge binds the
/// listeners before the VM starts.
pub(crate) fn owned_network_fragments(config: &VmConfig, sockets: &NetworkSockets) -> String {
    // On Linux the main NIC is a kernel TAP device on the host bridge
    // (no packetbridge chardev exists on that path); everywhere else
    // it is the packetbridge `stream` netdev. Pure dispatch here so
    // both shapes are testable on every host.
    #[cfg(target_os = "linux")]
    let tap_ifname = Some(reims_packetbridge::tap_ifname_for(&config.name));
    #[cfg(not(target_os = "linux"))]
    let tap_ifname: Option<String> = None;
    owned_network_fragments_with_tap(config, sockets, tap_ifname.as_deref())
}

/// [`owned_network_fragments`] with the bridge main-NIC shape chosen
/// by the caller: `Some(tap)` renders the Linux kernel-TAP netdev,
/// `None` the packetbridge `stream` chardev. The netdev id is
/// `reimsbridge0` either way, so [`strip_owned_fragments`] and the
/// stale check recognize both shapes as owned.
fn owned_network_fragments_with_tap(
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
                tokens.push(String::from("-chardev"));
                tokens.push(format!(
                    "socket,id=reimsbridge0-chardev,path={}",
                    slash(&sockets.bridge)
                ));
                tokens.push(String::from("-netdev"));
                tokens.push(String::from(
                    "stream,id=reimsbridge0,chardev=reimsbridge0-chardev",
                ));
            }
        }
        tokens.push(String::from("-device"));
        tokens.push(format!(
            "virtio-net-pci,addr=0x4,netdev=reimsbridge0,ctrl_vq=off,mac={},romfile=",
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
    tokens.push(String::from("-netdev"));
    tokens.push(String::from("user,id=reimstools-net,ipv6=off"));
    tokens.push(String::from("-device"));
    tokens.push(mgmt_device);
    tokens.push(String::from("-object"));
    tokens.push(String::from(
        "filter-redirector,id=reimstools-filter-tx,netdev=reimstools-net,\
         chardev=reimstools-out-chardev,queue=tx",
    ));
    tokens.push(String::from("-object"));
    tokens.push(String::from(
        "filter-redirector,id=reimstools-filter-rx,netdev=reimstools-net,\
         chardev=reimstools-in-chardev,queue=rx",
    ));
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

/// The pure `reims-ctl delete` argv for one VM: always non-interactive
/// (`-y`), with `--keep-files` inserted only when the kept directory was
/// asked for. Pinned field-by-field by the unit tests below, as
/// [`plan_registration`] pins `create`.
pub(crate) fn delete_args(name: &str, keep_files: bool) -> Vec<String> {
    let mut args = vec![String::from("delete"), name.to_owned()];
    if keep_files {
        args.push(String::from("--keep-files"));
    }
    args.push(String::from("-y"));
    args
}

/// Whether a `delete --help` text advertises `--keep-files` — the same
/// substring logic [`flag_support`] uses for the `create` flags.
fn delete_help_supports_keep_files(help_text: &str) -> bool {
    help_text.contains("--keep-files")
}

/// Waits until QEMU process `pid` is gone, bounded by `timeout`; returns
/// whether it died within the bound. An already-dead pid answers at once.
pub(crate) fn wait_qemu_dead(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !reims_platform::qemu_process_is_alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Writes one start attempt's output to `vm-launch.log`, rotating the
/// previous log first when it reached the size bound.
///
/// Best effort throughout: this is a diagnostic log only, so a failed
/// rotation or write must not replace the truthful start result the
/// caller is about to receive.
fn write_vm_launch_log(log: &Path, text: &str) {
    let _ = reims_core::log::rotate_if_needed(
        log,
        reims_core::log::MAX_LOG_BYTES,
        reims_core::log::KEEP_ROTATED,
    );
    let _ = std::fs::write(log, text);
}

/// Folder where `reims-ctl` keeps its own copy of a VM's configuration.
pub(crate) fn ctl_vm_dir(root: &Path, name: &str) -> PathBuf {
    root.join("reims-ctl").join("vms").join(name)
}

/// The MAC a `reims-ctl` settings file names in its `[network]` table, where
/// it names one. Read as text, as the other registration checks read it: the
/// file is reims-ctl's, and only this one value is the launcher's business.
fn ctl_network_mac(text: &str) -> Option<String> {
    let mut in_network = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_network = line == "[network]";
            continue;
        }
        if in_network
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "mac"
        {
            let mac = value.trim().trim_matches('"');
            if !mac.is_empty() {
                return Some(mac.to_owned());
            }
        }
    }
    None
}

/// Whether a forward's host port can be bound on this host right now, as QEMU
/// would bind it at the next start. A port already in use is refused here,
/// while the refusal can still say which forward and what to change.
pub(crate) fn check_forward_port_free(forward: &GuestForward) -> AppResult<()> {
    let host: IpAddr = match forward.bind {
        ForwardBind::Loopback => IpAddr::from([127, 0, 0, 1]),
        ForwardBind::All => IpAddr::from([0, 0, 0, 0]),
    };
    let socket = SocketAddr::new(host, forward.host_port);
    let free = match forward.protocol {
        ForwardProtocol::Tcp => TcpListener::bind(socket).is_ok(),
        ForwardProtocol::Udp => UdpSocket::bind(socket).is_ok(),
    };
    if !free {
        return Err(AppError::Ctl(format!(
            "host port {} for the forward to guest port {} is already in use on this host",
            forward.host_port, forward.guest_port
        )));
    }
    Ok(())
}

/// Exports the portable environment and the QEMU/utility paths reims-ctl needs
/// to run without a system-wide install.
pub(crate) fn prepare_ctl_command(command: &mut Command, root: &Path, engine_id: &str) {
    set_portable_env(command, root);
    command.env(
        crate::constants::CTL_UTIL_ENV,
        tool(root, engine_id, Tool::ReimsUtil),
    );
    let qemu = tool(root, engine_id, Tool::Qemu);
    // reims-ctl otherwise looks for its own qemu/current install under its
    // data dir; our portable bundle keeps QEMU beside the tool.
    command.env(crate::constants::CTL_QEMU_ENV, &qemu);
    command.env(crate::constants::CTL_QEMU_COMPAT_ENV, &qemu);
    command.env("XDG_DATA_HOME", root.join("reims-ctl"));
}

#[cfg(test)]
mod tests;
