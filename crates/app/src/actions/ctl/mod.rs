//! The single entry point for every `reims-ctl` invocation.
//!
//! The launcher never builds its own QEMU command line: the bundled
//! `reims-ctl` owns the authoritative one. This module resolves the binary,
//! exports the portable environment it needs and maps its failures onto
//! [`AppError`] in one place.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use reims_core::prelude::{
    DiskCache, DiskKind, GraphicsMode, NetworkMode, VmConfig, effective_network_config,
    resolution_setting,
};
use reims_engine_mgr::{Tool, bundle_ovmf_code, engine_dir, tool};

use crate::error::{AppError, AppResult};
use crate::host_setup::set_portable_env;
use crate::output::{combined, stderr, stdout};
use crate::state::Studio;

pub(crate) mod argv;
mod env;
mod fragments;
mod launch;
mod lifecycle;
mod network;
mod probe;
mod registration;
mod socket;
mod vm_config;

pub(crate) use registration::{
    RegistrationExpectation, TOOL_DEFAULT_DISK_CONTROLLER, ctl_registered_displays,
    ctl_registered_resolution, ctl_registration_stale, resume_resolution_update,
};
#[cfg(test)]
pub(crate) use registration::{controller_set_args, disk_cache_set_args, usb_set_args};
pub(crate) use socket::{qmp_socket_for_dir, qmp_socket_path};

pub(crate) use env::{
    ASPECT_LOCK_ENV, DRAG_OUT_DIR_ENV, HOST_DRAG_TOKEN_ENV, HOST_DRAG_URL_ENV, drag_in_env_enabled,
    graphics_flag_value, legacy_aspect_lock_env, win32_native_aio_refusal,
};
#[cfg(test)]
use fragments::owned_network_fragments_with_tap;
use fragments::{RegistrationContext, RegistrationExtras, VmRegistration};
pub(crate) use fragments::{join_tokens, owned_network_fragments};
#[cfg(not(target_os = "linux"))]
pub(crate) use network::bridge_tap_ifname;
pub(crate) use network::network_socket_paths;
#[cfg(test)]
use network::{NetworkSockets, tap_ifname_decision};

#[cfg(test)]
use socket::{OWN_QMP_SOCKET, hashed_socket_name, qmp_socket_made};
#[cfg(all(test, not(windows)))]
use socket::{parse_user_id, qmp_runtime_dir_in, qmp_socket_made_at};

pub(crate) use launch::ctl_vm_dir;
#[cfg(test)]
use launch::delete_help_supports_keep_files;
use launch::write_vm_launch_log;
pub(crate) use launch::{
    check_forward_port_free, delete_args, prepare_ctl_command, wait_qemu_dead,
};
use probe::flag_support;
#[cfg(test)]
use probe::stream_netdev_supported;
pub(crate) use vm_config::CtlVmConfig;

/// Deadline for a short `reims-ctl` query or `--help` capability probe: a
/// healthy tool answers in well under a second, so a minute only fires on a
/// wedged tool.
const CTL_PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// Deadline for a `reims-ctl` command that mutates a VM's registration or
/// launches QEMU: firmware copies, disk registration and the tool's own
/// shutdown waits take minutes on a slow disk.
const CTL_ACTION_TIMEOUT: Duration = Duration::from_secs(600);

/// Deadline for the arm64 `--ipsw` create: the tool may download and convert
/// a full installer before it returns.
const CTL_ARM_CREATE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Maps a bounded-runner failure onto the control-plane error.
///
/// The runner's own text already names the tool and, for a timeout, the
/// deadline it overran; a spawn failure stays the plain I/O reason.
fn bounded_output_error(error: reims_platform::BoundedToolError) -> AppError {
    AppError::Ctl(error.to_string())
}

/// `path` as a plain absolute argument: drops a Windows verbatim
/// (`\\?\`, `\\?\UNC\`) prefix so qemu-img records and opens the plain
/// spelling (a verbatim prefix on the *backing* argument would be
/// stored into the qcow2 header verbatim).
fn plain_absolute_arg(path: &Path) -> OsString {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return OsString::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => OsString::from(rest),
        None => path.as_os_str().to_os_string(),
    }
}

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

/// The pure `reims-ctl create` plan for one registration: the full argv
/// (starting with `create`), ready to hand to a [`Command`].
///
/// This is the single source of the create argv and of its refusals:
/// [`CtlClient::plan`] and therefore `register` delegate here, and the
/// test-only `create_command` wraps the planned argv, so pinning a plan in
/// a unit test pins what registration will run - no stub tool, subprocess
/// or filesystem is needed. The `root` is what the
/// `--dir`/`--disk`/`--opencore`/`--installer` paths in the argv are
/// derived from, and `firmware_share` is the bundle's `share/qemu` when it
/// ships one.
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
    /// The follow-up work the same spec implies: `extra_args` and the
    /// post-register `set`/`usb` argv, rendered once by
    /// [`VmRegistration::render`].
    extras: RegistrationExtras,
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
    context: &RegistrationContext<'_>,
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
        DiskKind::Image => crate::vm_paths::disk_path(root, &config.name, config).into_os_string(),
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
    let opencore_path = vm_dir.join("OpenCore.qcow2");
    let installer_path = crate::vm_paths::installer_path(root, &config.name, config);
    // One typed per-VM spec owns every fragment-bearing decision: the
    // create argv reads its fields, and its `render` produces the
    // `extra_args` string and post-register argv exactly once.
    let usb_ids = fragments::usb_ids(&config.usb_devices);
    let registration = VmRegistration {
        name: &config.name,
        firmware_share: context.firmware_share,
        network: fragments::NetworkFragments::for_config(config, &context.sockets),
        disk_controller: config.disk_bus,
        disk_cache: config.disk_cache,
        usb_ids: &usb_ids,
        forwards: &config.forwards,
        forwards_supported: flags.forwards_supported,
        offline,
        disk_cache_create_supported: flags.disk_cache_supported,
    };
    let extras = registration.render();
    // Path components go in as native `OsString`s (never lossy-decoded),
    // non-path values as owned strings; each element is exactly one
    // argv entry, so a root containing spaces stays a single argument.
    let forwards = registration.create_forwards();
    let gpu_select = gpu_select.trim();
    // The reduced shape when locked, supported and the probe says this
    // tool understands shapes; the plain size otherwise (the legacy env
    // at start covers a pre-shape tool).
    let resolution = resolution_setting(
        config.resolution,
        config.lock_aspect_ratio,
        config.graphics.supports_aspect_lock(),
        flags.shape_supported,
    );
    let spec = argv::CreateSpec {
        name: &config.name,
        ctl_dir: &ctl_dir,
        disk_path: &disk_path,
        opencore_path: &opencore_path,
        vcpus: config.vcpus,
        ram_mib: config.ram_mib,
        resolution: &resolution,
        // The configured choice (`create --audio` exists on current
        // tools): a VM saved without sound registers without sound
        // devices instead of the old unconditional `true`.
        audio: config.audio,
        // Upstream: an offline installer must not fetch a second copy of
        // the release while it installs. Bridge/off modes also register
        // `--network false`: the tool's own main NIC would collide with
        // the owned fragments applied by the post-register `set`.
        network: registration.network_flag(),
        mac,
        graphics: graphics_flag,
        displays: config.displays,
        forwards: &forwards,
        gpu_select: (!gpu_select.is_empty()).then_some(gpu_select),
        // A non-default disk cache rides `create` only when the tool
        // advertises the flag; on a set-only tool it is applied after
        // registration (the plan already refused a tool offering neither).
        // The default cache passes no flag at all.
        disk_cache: registration.disk_cache_create(),
        // Only an attached installer belongs into the registration; after an
        // eject the VM must boot the installed system, not the installer.
        installer_path: config
            .installer_attached
            .then_some(installer_path.as_path()),
    };
    Ok(RegistrationPlan {
        argv: argv::create_args(&spec),
        extras,
    })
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

/// Restores the preserved OVMF NVRAM when registration unwinds after the ctl
/// directory was deleted.
///
/// `register` recreates the whole ctl dir (reims-ctl generates a fresh
/// firmware template) and the preserved variables used to be written back
/// only at the very end: any failure in between - a follow-up `set`/`usb`,
/// a failed create - lost the live NVRAM (boot order, boot entries) for
/// good. [`Self::restore`] is called right after a successful create and
/// `Drop` retries it on every error path, so the bytes survive either way.
/// The write is atomic and owner-only: a crash mid-restore cannot truncate
/// the file, and NVRAM may carry secure-boot material.
struct PreservedNvram {
    /// Where the next registration reads its firmware variables from.
    path: PathBuf,
    /// The preserved bytes; `None` once restored (or when there was
    /// nothing to preserve), which disarms the drop.
    bytes: Option<Vec<u8>>,
}

impl PreservedNvram {
    fn new(path: PathBuf, bytes: Option<Vec<u8>>) -> Self {
        Self { path, bytes }
    }

    /// Writes the preserved bytes atomically and disarms the guard; a no-op
    /// when there was nothing to preserve or the restore already happened.
    ///
    /// # Errors
    ///
    /// Returns the folder-recreate or atomic-write failure; the guard stays
    /// armed so the drop still makes its best-effort retry.
    fn restore(&mut self) -> AppResult<()> {
        let Some(bytes) = self.bytes.as_deref() else {
            return Ok(());
        };
        // A create that failed before recreating the ctl dir leaves no
        // folder to write into: the NVRAM itself is what must survive, so
        // recreate its folder rather than skip the restore.
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(AppError::io)?;
        }
        crate::fsutil::write_atomic_private(&self.path, bytes).map_err(AppError::io)?;
        self.bytes = None;
        Ok(())
    }
}

impl Drop for PreservedNvram {
    fn drop(&mut self) {
        // Best effort on an error path: the error that unwinds is the one
        // reported, but the NVRAM must not be lost with it.
        let _ = self.restore();
    }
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

    /// Runs `reims-ctl` with `args` under [`CTL_PROBE_TIMEOUT`].
    fn output<I, S>(&self, args: I) -> AppResult<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.output_bounded(args, CTL_PROBE_TIMEOUT)
    }

    /// Runs `reims-ctl` with `args` under an explicit deadline.
    fn output_bounded<I, S>(&self, args: I, timeout: Duration) -> AppResult<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut command = self.command();
        command.args(args);
        Self::bounded_output(&mut command, timeout)
    }

    /// Runs one configured `reims-ctl` command through the shared bounded
    /// runner: on expiry the child is killed and reaped and the failure is
    /// the typed [`AppError::Ctl`] naming the deadline.
    fn bounded_output(command: &mut Command, timeout: Duration) -> AppResult<Output> {
        Self::bounded_output_typed(command, timeout).map_err(bounded_output_error)
    }

    /// [`Self::bounded_output`] keeping the typed failure (timeout versus
    /// spawn) apart, for callers that must reconcile what a timed-out tool
    /// left behind.
    fn bounded_output_typed(
        command: &mut Command,
        timeout: Duration,
    ) -> Result<Output, reims_platform::BoundedToolError> {
        reims_platform::run_bounded_output_command(command, timeout)
    }

    /// Handles one bounded `reims-ctl` failure.
    ///
    /// A timeout is the dangerous case: the runner kills only the direct
    /// tool child, while `reims-ctl start` launches QEMU as a detached
    /// grandchild that survives on Unix. The VM's pidfile is re-read, a
    /// live QEMU is stopped through the normal force-stop path, and the
    /// returned error states what was actually proven - never a clean
    /// success. `drop_registration` additionally removes the half-written
    /// `reims-ctl` registration after a failed `create`, and the attempt is
    /// written to the VM's launch log. Spawn failures map like
    /// [`bounded_output_error`] and touch nothing.
    fn reconcile_failed_ctl(
        &self,
        error: reims_platform::BoundedToolError,
        name: &str,
        drop_registration: bool,
    ) -> AppError {
        match error {
            reims_platform::BoundedToolError::Timeout { tool, timeout } => {
                let outcome = self.reconcile_after_timeout(name);
                let mut text = format!(
                    "{} timed out after {timeout:?}; {}",
                    tool.display(),
                    outcome.describe()
                );
                if drop_registration {
                    let ctl_dir = ctl_vm_dir(&self.root, name);
                    match std::fs::remove_dir_all(&ctl_dir) {
                        Ok(()) => text.push_str("; the partial registration was removed"),
                        Err(remove_error)
                            if remove_error.kind() == std::io::ErrorKind::NotFound =>
                        {
                            text.push_str("; no partial registration was left");
                        }
                        Err(remove_error) => text.push_str(&format!(
                            "; the partial registration could not be removed: {remove_error}"
                        )),
                    }
                }
                write_vm_launch_log(
                    &self.root.join("vms").join(name).join("vm-launch.log"),
                    &text,
                );
                AppError::Ctl(text)
            }
            other => bounded_output_error(other),
        }
    }

    /// Runs `reims-ctl` with `args` and returns its trimmed output.
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr (or the spawn failure) when it does not exit
    /// successfully.
    pub(crate) fn run<I, S>(&self, args: I) -> AppResult<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.ensure_bin()?;
        let output = self
            .output_bounded(args, CTL_ACTION_TIMEOUT)
            .map_err(|error| AppError::Ctl(format!("cannot run reims-ctl: {error}")))?;
        let text = combined(&output);
        if output.status.success() {
            Ok(text.trim().to_owned())
        } else {
            Err(AppError::Ctl(format!("reims-ctl failed: {}", text.trim())))
        }
    }
}

impl CtlClient {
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
    #[cfg(test)]
    fn create_command(
        &self,
        config: &VmConfig,
        mac: &str,
        offline: bool,
        gpu_select: &str,
        flags: CreateFlagSupport,
    ) -> AppResult<Command> {
        let plan = self.plan(config, mac, offline, gpu_select, flags)?;
        let mut command = self.command();
        command.args(&plan.argv);
        Ok(command)
    }

    /// The full registration plan for `config`: the create argv plus the
    /// follow-up work, rendered from one spec. The `-L` firmware share is
    /// included only when the engine bundle actually ships `share/qemu`.
    fn plan(
        &self,
        config: &VmConfig,
        mac: &str,
        offline: bool,
        gpu_select: &str,
        flags: CreateFlagSupport,
    ) -> AppResult<RegistrationPlan> {
        let share = engine_dir(&self.root, &self.engine_id)
            .join("share")
            .join("qemu");
        let context = RegistrationContext {
            firmware_share: share.is_dir().then_some(share.as_path()),
            sockets: network_socket_paths(&self.root, &config.name),
        };
        plan_registration(
            &self.root, config, mac, offline, gpu_select, flags, &context,
        )
    }

    /// Drops the previous `reims-ctl` registration before re-registering.
    ///
    /// Runs under the action budget: `delete` may wait out the tool's own
    /// 90 s stop wait, far past the probe budget. A non-zero exit carries no
    /// information ("not found" is the normal first-registration answer),
    /// but a timeout or spawn failure does - the tool may still be running
    /// or the registry locked - so it is returned instead of being
    /// discarded.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Ctl`] when the cleanup could not be run to
    /// completion.
    fn drop_registration(&self, name: &str) -> AppResult<()> {
        self.drop_registration_bounded(name, CTL_ACTION_TIMEOUT)
    }

    /// [`Self::drop_registration`] under an explicit deadline (a parameter
    /// so tests can prove the failure is propagated without waiting the
    /// action budget).
    fn drop_registration_bounded(&self, name: &str, timeout: Duration) -> AppResult<()> {
        let mut cleanup = self.command();
        cleanup.args(argv::delete_cleanup_args(name));
        reims_platform::run_bounded_output_command(&mut cleanup, timeout)
            .map(|_output| ())
            .map_err(|error| {
                AppError::Ctl(format!(
                    "cannot drop the previous reims-ctl registration: {error}"
                ))
            })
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
        let preserved_mac = CtlVmConfig::load(&ctl_dir.join("vm.toml"))
            .and_then(|registered| registered.network_mac());
        let mac = preserved_mac.unwrap_or_else(|| config.mac.clone());
        // Build (but do not run) the create command here, sequenced with
        // the forwarded-port check by `registration_preflight`. This
        // ordering is load-bearing — preflight before mutation: building
        // the command plans the registration (`plan_registration`, via
        // `CtlClient::plan`), which is where the tool-flag refusals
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
        let plan =
            registration_preflight(self.plan(config, &mac, offline, gpu_select, flags), || {
                for forward in &config.forwards {
                    check_forward_port_free(forward)?;
                }
                Ok(())
            })?;
        let mut command = self.command();
        command.args(&plan.argv);
        // Re-registration recreates this directory and reims-ctl generates a
        // fresh OVMF_VARS template into it: keep the live firmware variables
        // (boot order, NVRAM entries) across the recreate, preferring the
        // running copy over the launcher's provisioned one.
        let preserved_vars = std::fs::read(ctl_dir.join("OVMF_VARS.fd"))
            .ok()
            .or_else(|| std::fs::read(vm_dir.join("OVMF_VARS.fd")).ok());
        // Armed before anything is unregistered or deleted: from here on
        // every early return (a failed delete, a partial `remove_dir_all`, a
        // failed create, a failed follow-up set/usb) restores the live NVRAM
        // on drop instead of leaving reims-ctl's fresh template in place.
        let mut preserved_nvram = PreservedNvram::new(ctl_dir.join("OVMF_VARS.fd"), preserved_vars);
        // Removing the directory is not enough: reims-ctl keeps a registry
        // entry, so drop it first - before anything below deletes the ctl
        // dir - and let a timeout or spawn failure propagate (see
        // `drop_registration`): re-registering over a still-running or
        // locked tool would race, and the existing registration stays
        // intact on that refusal. "Not found" is the normal
        // first-registration answer, so the exit status alone is ignored.
        self.drop_registration(&config.name)?;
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
        let output = match Self::bounded_output_typed(&mut command, CTL_ACTION_TIMEOUT) {
            Ok(output) => output,
            Err(error) => return Err(self.reconcile_failed_ctl(error, &config.name, true)),
        };
        if !output.status.success() {
            return Err(AppError::Ctl(format!(
                "reims-ctl create failed: {}",
                stderr(&output)
            )));
        }
        // The registration now exists with a fresh firmware template: put
        // the live NVRAM back immediately, before any follow-up step below
        // can fail and abandon it (a failure there keeps this restored copy;
        // the drop guard covers everything above).
        preserved_nvram.restore()?;
        // One `set --extra-args` carries both: the `-L` firmware share
        // (when the bundle has one) and this launcher's owned network
        // fragments for bridge/off modes, rendered once from the typed
        // registration spec (idempotent by construction: the spec owns the
        // whole string, never a partial concatenation).
        if !plan.extras.extra_args.is_empty() {
            let mut set = self.command();
            set.args(argv::set_extra_args(&config.name, &plan.extras.extra_args));
            let result = Self::bounded_output(&mut set, CTL_ACTION_TIMEOUT)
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
        if let Some(args) = plan.extras.controller_set {
            let mut set = self.command();
            set.args(&args);
            let result = Self::bounded_output(&mut set, CTL_ACTION_TIMEOUT)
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
        if let Some(args) = plan.extras.disk_cache_set {
            let mut set = self.command();
            set.args(&args);
            let result = Self::bounded_output(&mut set, CTL_ACTION_TIMEOUT)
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
        if let Some(args) = plan.extras.usb_set {
            let mut usb = self.command();
            usb.args(&args);
            let result = Self::bounded_output(&mut usb, CTL_ACTION_TIMEOUT)
                .map_err(|error| AppError::Ctl(format!("cannot set USB devices: {error}")))?;
            if !result.status.success() {
                return Err(AppError::Ctl(format!(
                    "reims-ctl usb failed: {}",
                    stderr(&result)
                )));
            }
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
            .args(argv::arm_create_args(name))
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
        let mut command = self.arm_command(name, util, root);
        let output = Self::bounded_output(&mut command, CTL_ARM_CREATE_TIMEOUT)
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

#[cfg(test)]
mod bounded_tests {
    use super::{
        CTL_ACTION_TIMEOUT, CTL_ARM_CREATE_TIMEOUT, CTL_PROBE_TIMEOUT, CtlClient,
        bounded_output_error, ctl_vm_dir,
    };
    use crate::AppError;
    use std::time::Duration;

    /// A timeout is the typed control-plane error naming the tool and the
    /// deadline carried by the error itself, not the runner's debug output
    /// and not an empty message.
    #[test]
    fn a_ctl_timeout_maps_to_a_typed_deadline_message() {
        let error = bounded_output_error(reims_platform::BoundedToolError::Timeout {
            tool: std::path::PathBuf::from("reims-ctl"),
            timeout: CTL_PROBE_TIMEOUT,
        });
        match error {
            AppError::Ctl(text) => {
                assert!(text.contains("reims-ctl"), "the tool is named: {text}");
                assert!(text.contains("timed out"), "{text}");
                assert!(text.contains("60s"), "{text}");
            }
            other => panic!("expected AppError::Ctl, got {other:?}"),
        }
    }

    /// A timed-out `create` is reconciled, not left half-registered: with no
    /// QEMU pidfile the report says so honestly, the partial ctl dir is
    /// removed and the same text lands in the VM's launch log. Runs without a
    /// stub tool because no QEMU process is recorded.
    #[test]
    fn a_ctl_create_timeout_removes_the_partial_registration_and_reports_it() {
        let root = reims_testkit::temp_root();
        let client = CtlClient::at(root.path(), "test-engine");
        let ctl_dir = ctl_vm_dir(root.path(), "vm1");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::create_dir_all(root.path().join("vms").join("vm1")).expect("vm dir");
        std::fs::write(ctl_dir.join("vm.toml"), "disk = 'x'\n").expect("vm.toml");
        let error = client.reconcile_failed_ctl(
            reims_platform::BoundedToolError::Timeout {
                tool: std::path::PathBuf::from("reims-ctl"),
                timeout: CTL_ACTION_TIMEOUT,
            },
            "vm1",
            true,
        );
        assert!(
            !ctl_dir.exists(),
            "the half-written registration must not survive the timeout"
        );
        let text = match error {
            AppError::Ctl(text) => text,
            other => panic!("expected AppError::Ctl, got {other:?}"),
        };
        assert!(text.contains("timed out"), "{text}");
        assert!(text.contains("no QEMU process was recorded"), "{text}");
        let log = root.path().join("vms").join("vm1").join("vm-launch.log");
        assert_eq!(
            std::fs::read_to_string(&log).expect("the launch log is written"),
            text,
            "the launch log carries the same honest report"
        );
    }

    /// A spawn failure never touched the registration, so it keeps it and
    /// surfaces the plain I/O reason instead of the reconciliation text.
    #[test]
    fn a_ctl_spawn_failure_keeps_the_registration() {
        let root = reims_testkit::temp_root();
        let client = CtlClient::at(root.path(), "test-engine");
        let ctl_dir = ctl_vm_dir(root.path(), "vm1");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        let error = client.reconcile_failed_ctl(
            reims_platform::BoundedToolError::Spawn {
                tool: std::path::PathBuf::from("reims-ctl"),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "no such tool"),
            },
            "vm1",
            true,
        );
        assert!(ctl_dir.exists(), "a spawn failure must not clean anything");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.contains("no such tool")),
            "{error:?}"
        );
    }

    /// The budgets are policy numbers: a slow create or the tool's own
    /// 90 s shutdown wait fits the action budget, while a help probe stays
    /// short enough that a wedged tool cannot stall registration for long.
    /// This cannot be a behavior test - the constants *are* the policy; the
    /// behavior they bound (a hung tool is killed at the deadline) is pinned
    /// by `a_hung_reims_ctl_is_killed_at_the_deadline`.
    #[test]
    fn ctl_budgets_stay_generous_for_actions_and_short_for_probes() {
        assert_eq!(CTL_PROBE_TIMEOUT, Duration::from_secs(60));
        assert_eq!(CTL_ACTION_TIMEOUT, Duration::from_secs(600));
        assert!(
            CTL_ACTION_TIMEOUT > Duration::from_secs(90),
            "the action budget must cover the tool's own 90 s stop wait"
        );
        assert!(CTL_ARM_CREATE_TIMEOUT >= Duration::from_secs(30 * 60));
        assert!(CTL_PROBE_TIMEOUT < CTL_ACTION_TIMEOUT);
    }

    /// A `reims-ctl` that never answers is killed at the deadline and the
    /// call returns the typed timeout error instead of hanging. Unix-only
    /// because on Windows the tool path is `reims-ctl.exe`, where no script
    /// stub can stand (the same limit the registration tests document).
    #[cfg(unix)]
    #[test]
    fn a_hung_reims_ctl_is_killed_at_the_deadline() {
        use reims_engine_mgr::{Tool, tool};

        let root = reims_testkit::temp_root();
        let bin = tool(root.path(), "test-engine", Tool::ReimsCtl);
        let bin_dir = bin.parent().expect("bin dir");
        std::fs::create_dir_all(bin_dir).expect("bin dir");
        reims_testkit::write_executable(
            bin_dir,
            "reims-ctl",
            "",
            "#!/bin/sh\nwhile :; do :; done\n",
        );
        let client = CtlClient::at(root.path(), "test-engine");
        let started = std::time::Instant::now();
        let error = client
            .output_bounded(["show", "vm1"], Duration::from_millis(200))
            .expect_err("a hung reims-ctl must hit the deadline");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.contains("timed out")),
            "{error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline bounds the call, took {:?}",
            started.elapsed()
        );
    }

    /// A hung registry cleanup is reported, not discarded: the timeout is
    /// propagated before the caller can delete or re-register the ctl dir.
    /// Unix-only for the same `reims-ctl.exe` stub limit as above.
    #[cfg(unix)]
    #[test]
    fn a_hung_registration_cleanup_is_reported_not_swallowed() {
        use reims_engine_mgr::{Tool, tool};

        let root = reims_testkit::temp_root();
        let bin = tool(root.path(), "test-engine", Tool::ReimsCtl);
        let bin_dir = bin.parent().expect("bin dir");
        std::fs::create_dir_all(bin_dir).expect("bin dir");
        reims_testkit::write_executable(
            bin_dir,
            "reims-ctl",
            "",
            "#!/bin/sh\nwhile :; do :; done\n",
        );
        let client = CtlClient::at(root.path(), "test-engine");
        let started = std::time::Instant::now();
        let error = client
            .drop_registration_bounded("vm1", Duration::from_millis(200))
            .expect_err("a hung cleanup must not be swallowed");
        assert!(
            matches!(&error, AppError::Ctl(text)
                if text.contains("cannot drop the previous reims-ctl registration")
                    && text.contains("timed out")),
            "{error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline bounds the cleanup, took {:?}",
            started.elapsed()
        );
    }
}

/// NVRAM preservation across the register path's ctl-dir recreation.
///
/// The stub-tool tests are Unix-only for the same reason as the bounded
/// tests: on Windows the tool path is `reims-ctl.exe`, where no script can
/// stand. The guard's own drop/restore mechanics are pinned on every host.
#[cfg(test)]
mod nvram_tests {
    #[cfg(unix)]
    use std::path::{Path, PathBuf};

    #[cfg(unix)]
    use reims_core::prelude::{DiskBus, VmConfig};
    #[cfg(unix)]
    use reims_engine_mgr::{Tool, tool};

    use super::PreservedNvram;
    #[cfg(unix)]
    use super::{CtlClient, ctl_vm_dir};
    #[cfg(unix)]
    use crate::error::AppError;

    /// The live firmware variables the test expects to survive.
    const OLD_NVRAM: &[u8] = b"live NVRAM: boot order + entries";

    /// The template a real `reims-ctl create` would regenerate.
    const FRESH_NVRAM: &[u8] = b"fresh template";

    /// An engine manifest that speaks the `reims-ctl` capability
    /// namespace: the help probes are answered from it, so the stub is
    /// only ever invoked for real commands (`delete`, `create`, `set`).
    #[cfg(unix)]
    fn write_ctl_manifest(root: &Path) {
        let dir = root.join("engines").join("test-engine");
        std::fs::create_dir_all(&dir).expect("engine dir");
        std::fs::write(
            dir.join("manifest.json"),
            br#"{"capabilities":["reims-ctl-set-disk-controller"]}"#,
        )
        .expect("manifest");
    }

    /// Writes a stub `reims-ctl` that logs every invocation, succeeds
    /// `delete`, runs `create` (writing the fresh template) with
    /// `create_tail` appended, and runs `set` with `set_tail` appended.
    /// Returns the invocation log path.
    #[cfg(unix)]
    fn stub_ctl(root: &Path, create_tail: &str, set_tail: &str) -> PathBuf {
        let bin = tool(root, "test-engine", Tool::ReimsCtl);
        let bin_dir = bin.parent().expect("bin dir");
        std::fs::create_dir_all(bin_dir).expect("bin dir");
        let calls = root.join("calls.log");
        let ctl_dir = ctl_vm_dir(root, "vm1");
        let script = format!(
            "#!/bin/sh\n\
             echo \"$@\" >> \"{calls}\"\n\
             case \"$1\" in\n\
             create) mkdir -p \"{ctl_dir}\"; printf '%s' '{fresh}' > \"{ctl_dir}/OVMF_VARS.fd\"; {create_tail} ;;\n\
             set) {set_tail} ;;\n\
             esac\n\
             exit 0\n",
            calls = calls.display(),
            ctl_dir = ctl_dir.display(),
            fresh = String::from_utf8_lossy(FRESH_NVRAM),
        );
        reims_testkit::write_executable(bin_dir, "reims-ctl", "", &script);
        calls
    }

    /// Seeds an existing registration whose NVRAM must survive.
    #[cfg(unix)]
    fn seed_registration(root: &Path) -> PathBuf {
        let ctl_dir = ctl_vm_dir(root, "vm1");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::create_dir_all(root.join("vms").join("vm1")).expect("vm dir");
        std::fs::write(ctl_dir.join("vm.toml"), "disk = 'x'\n").expect("vm.toml");
        std::fs::write(ctl_dir.join("OVMF_VARS.fd"), OLD_NVRAM).expect("nvram");
        ctl_dir
    }

    /// A config that needs one post-register `set` (non-default disk
    /// controller), so a failure can be staged *after* a successful create.
    #[cfg(unix)]
    fn registering_config() -> VmConfig {
        let mut config = VmConfig::new("vm1");
        config.disk_bus = DiskBus::SataLegacy;
        config
    }

    /// A failure after create (the follow-up controller `set`) must keep the
    /// live NVRAM: the restore happens right after the successful create,
    /// not at the end of registration.
    #[cfg(unix)]
    #[test]
    fn a_failed_follow_up_set_keeps_the_preserved_nvram() {
        let root = reims_testkit::temp_root();
        write_ctl_manifest(root.path());
        let calls = stub_ctl(root.path(), "exit 0", "echo boom >&2; exit 1");
        let ctl_dir = seed_registration(root.path());
        let client = CtlClient::at(root.path(), "test-engine");

        let error = client
            .register(&registering_config(), false, "")
            .expect_err("the controller set must fail the registration");

        assert!(
            matches!(&error, AppError::Ctl(text) if text.contains("reims-ctl set failed")),
            "{error:?}"
        );
        let log = std::fs::read_to_string(&calls).expect("calls log");
        let commands: Vec<&str> = log.lines().collect();
        let create_at = commands
            .iter()
            .position(|line| line.starts_with("create"))
            .expect("create ran");
        let set_at = commands
            .iter()
            .position(|line| line.starts_with("set"))
            .expect("set ran");
        assert!(
            create_at < set_at,
            "the failure must be staged after a successful create: {log}"
        );
        assert_eq!(
            std::fs::read(ctl_dir.join("OVMF_VARS.fd")).expect("NVRAM survives"),
            OLD_NVRAM,
            "a post-create failure must not leave the regenerated template"
        );
    }

    /// A failed create unwinds through the drop guard: the ctl dir it
    /// half-recreated is restored with the live NVRAM, not abandoned.
    #[cfg(unix)]
    #[test]
    fn a_failed_create_keeps_the_preserved_nvram() {
        let root = reims_testkit::temp_root();
        write_ctl_manifest(root.path());
        stub_ctl(root.path(), "exit 1", "exit 0");
        let ctl_dir = seed_registration(root.path());
        let client = CtlClient::at(root.path(), "test-engine");

        let error = client
            .register(&registering_config(), false, "")
            .expect_err("the create must fail");

        assert!(
            matches!(&error, AppError::Ctl(text) if text.contains("reims-ctl create failed")),
            "{error:?}"
        );
        assert_eq!(
            std::fs::read(ctl_dir.join("OVMF_VARS.fd")).expect("NVRAM survives"),
            OLD_NVRAM,
            "the drop guard must restore the NVRAM after a failed create"
        );
    }

    /// The guard writes atomically, recreates a missing ctl dir, and is
    /// disarmed by an explicit restore so a later drop cannot overwrite what
    /// reims-ctl wrote afterwards.
    #[test]
    fn the_nvram_guard_restores_on_drop_until_disarmed() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("ctl").join("OVMF_VARS.fd");
        let mut guard = PreservedNvram::new(path.clone(), Some(OLD_NVRAM.to_vec()));
        guard
            .restore()
            .expect("explicit restore creates the folder");
        assert_eq!(std::fs::read(&path).expect("restored"), OLD_NVRAM);
        std::fs::write(&path, FRESH_NVRAM).expect("tool rewrites");
        drop(guard);
        assert_eq!(
            std::fs::read(&path).expect("read"),
            FRESH_NVRAM,
            "a disarmed guard must not overwrite the tool's later write"
        );

        let path = directory.path().join("fresh").join("OVMF_VARS.fd");
        drop(PreservedNvram::new(path.clone(), Some(OLD_NVRAM.to_vec())));
        assert_eq!(
            std::fs::read(&path).expect("dropped guard restores"),
            OLD_NVRAM
        );

        // Nothing to preserve: the drop touches no file.
        let path = directory.path().join("absent").join("OVMF_VARS.fd");
        drop(PreservedNvram::new(path.clone(), None));
        assert!(!path.exists());
    }
}

#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;
