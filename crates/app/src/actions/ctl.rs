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
    ForwardBind, ForwardProtocol, GraphicsMode, GuestForward, VmConfig, resolution_setting,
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
    resume_resolution_update,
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
    }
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
/// Refusal precedence is graphics first, then displays, then forwards:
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
/// or with the forwards refusal when forwards were configured on a tool
/// that does not accept `--forward`.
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
    let vm_dir = root.join("vms").join(&config.name);
    let ctl_dir = ctl_vm_dir(root, &config.name);
    // Path components go in as native `OsString`s (never lossy-decoded),
    // non-path values as owned strings; each element is exactly one
    // argv entry, so a root containing spaces stays a single argument.
    let mut argv: Vec<OsString> = vec![
        OsString::from("create"),
        OsString::from(&config.name),
        OsString::from("--dir"),
        ctl_dir.into_os_string(),
        OsString::from("--disk"),
        vm_dir.join("disk.qcow2").into_os_string(),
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
        // the release while it installs.
        OsString::from(if offline { "false" } else { "true" }),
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
    if flags.forwards_supported {
        for forward in &config.forwards {
            argv.push(OsString::from("--forward"));
            argv.push(OsString::from(forward.hostfwd()));
        }
    }
    if !gpu_select.trim().is_empty() {
        argv.push(OsString::from("--gpu"));
        argv.push(OsString::from(gpu_select.trim()));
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
            return Ok(String::from("VM stopped"));
        };
        if !reims_platform::qemu_process_is_alive(pid) {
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

    /// Whether the installed bundle's `reims-ctl` advertises the
    /// resolution shape grammar in `create --help`: one probe of the
    /// same text [`Self::register`] reads for its flag support.
    pub(crate) fn shape_supported(&self) -> bool {
        flag_support(&self.create_help_text()).shape_supported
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
    /// than one display on a tool that does not accept `--displays`, or
    /// configured forwards on a tool that does not accept `--forward`.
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
        flags.disk_controller_supported = self.set_help_text().contains("--disk-controller");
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
        if bios.is_dir() {
            // extra_args is shell-split: quote the path because the portable
            // folder may contain spaces (e.g. "C:\Users\me\Documents\reims studio").
            let arg = format!("-L \"{}\"", bios.to_string_lossy().replace('\\', "/"));
            let mut set = self.command();
            set.args(["set", &config.name, "--extra-args", &arg]);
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
fn check_forward_port_free(forward: &GuestForward) -> AppResult<()> {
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
mod tests {
    use crate::CtlClient;
    use crate::CtlReplyKind;
    use crate::actions::ctl::ctl_registration_stale;
    use crate::actions::ctl::ctl_vm_dir;
    use crate::error::AppError;
    use reims_core::prelude::{DiskBus, GraphicsMode, GuestForward, VmConfig};
    use reims_engine_mgr::Tool;
    use reims_engine_mgr::tool;
    use std::path::Path;
    use std::process::Command;

    fn args_of(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn create_command_args(
        graphics: GraphicsMode,
        graphics_supported: bool,
    ) -> Result<Vec<String>, AppError> {
        let client = CtlClient::at(Path::new("C:/ReimsStudio"), "win64-master-test");
        let mut config = VmConfig::new("vm1");
        config.graphics = graphics;
        client
            .create_command(
                &config,
                &config.mac,
                false,
                "",
                super::CreateFlagSupport {
                    graphics_supported,
                    forwards_supported: true,
                    shape_supported: true,
                    displays_supported: true,
                    disk_controller_supported: true,
                },
            )
            .map(|command| args_of(&command))
    }

    /// The values passed immediately after each `--graphics`, in order.
    fn graphics_values(args: &[String]) -> Vec<&str> {
        args.windows(2)
            .filter(|pair| pair[0].as_str() == "--graphics")
            .map(|pair| pair[1].as_str())
            .collect()
    }

    fn plan_argv(
        config: &VmConfig,
        mac: &str,
        offline: bool,
        gpu_select: &str,
        graphics_supported: bool,
        forwards_supported: bool,
    ) -> Result<Vec<String>, AppError> {
        plan_argv_at(
            Path::new("C:/ReimsStudio"),
            config,
            mac,
            offline,
            gpu_select,
            super::CreateFlagSupport {
                graphics_supported,
                forwards_supported,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: true,
            },
        )
    }

    /// [`plan_argv`] at an explicit root and flag support; renders the
    /// plan's `OsString` argv lossily for exact comparisons.
    fn plan_argv_at(
        root: &Path,
        config: &VmConfig,
        mac: &str,
        offline: bool,
        gpu_select: &str,
        flags: super::CreateFlagSupport,
    ) -> Result<Vec<String>, AppError> {
        super::plan_registration(root, config, mac, offline, gpu_select, flags).map(|plan| {
            plan.argv
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect()
        })
    }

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
            },
        )
    }

    /// A config whose every argv-bound field is pinned here, so the exact
    /// expected argv below does not silently follow a default elsewhere.
    fn planner_config(graphics: GraphicsMode) -> VmConfig {
        let mut config = VmConfig::new("vm1");
        config.graphics = graphics;
        config.ram_mib = 8192;
        config.vcpus = 4;
        config.resolution.width = 1920;
        config.resolution.height = 1080;
        config.mac = String::from("52:54:00:11:22:33");
        config.installer_attached = true;
        config
    }

    /// The exact `create` argv expected for [`planner_config`] (online,
    /// installer attached, the pinned MAC), in the order `create_command`
    /// has always produced it: head flags and paths first, then
    /// `--graphics`, then `--displays` (above one display only), then
    /// each `--forward`, then `--gpu`, then `--installer` last. Tests
    /// pass the literal flag values they pin.
    fn expected_create_argv(
        graphics: Option<&str>,
        forward_values: &[&str],
        gpu: Option<&str>,
    ) -> Vec<String> {
        expected_create_argv_with_displays(graphics, forward_values, gpu, None)
    }

    /// [`expected_create_argv`] with an explicit `--displays` expectation
    /// (Some above one display, mirroring the planner's emission).
    fn expected_create_argv_with_displays(
        graphics: Option<&str>,
        forward_values: &[&str],
        gpu: Option<&str>,
        displays: Option<u32>,
    ) -> Vec<String> {
        let root = Path::new("C:/ReimsStudio");
        let vm_dir = root.join("vms").join("vm1");
        let mut expected = vec![
            String::from("create"),
            String::from("vm1"),
            String::from("--dir"),
            ctl_vm_dir(root, "vm1").to_string_lossy().into_owned(),
            String::from("--disk"),
            vm_dir.join("disk.qcow2").to_string_lossy().into_owned(),
            String::from("--disk-mode"),
            String::from("in-place"),
            String::from("--opencore"),
            vm_dir.join("OpenCore.qcow2").to_string_lossy().into_owned(),
            String::from("--cpus"),
            String::from("4"),
            String::from("--memory"),
            String::from("8192M"),
            String::from("--resolution"),
            String::from("1920x1080"),
            String::from("--audio"),
            String::from("true"),
            String::from("--network"),
            String::from("true"),
            String::from("--mac"),
            String::from("52:54:00:11:22:33"),
        ];
        if let Some(graphics) = graphics {
            expected.push(String::from("--graphics"));
            expected.push(graphics.to_owned());
        }
        if let Some(displays) = displays {
            expected.push(String::from("--displays"));
            expected.push(displays.to_string());
        }
        for value in forward_values {
            expected.push(String::from("--forward"));
            expected.push((*value).to_owned());
        }
        if let Some(gpu) = gpu {
            expected.push(String::from("--gpu"));
            expected.push(gpu.to_owned());
        }
        expected.push(String::from("--installer"));
        expected.push(vm_dir.join("installer.img").to_string_lossy().into_owned());
        expected
    }

    fn env_of(command: &Command) -> Vec<(String, String)> {
        command
            .get_envs()
            .filter_map(|(key, value)| {
                Some((
                    key.to_str()?.to_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .collect()
    }

    /// Windows paths are case-insensitive, Linux paths are not: a
    /// registration with the wrong case is fresh only on Windows, while
    /// separator differences are normalized on both hosts.
    #[test]
    fn registration_paths_follow_the_host_case_rules() {
        use super::registration::paths_match;

        let registered = r"disk = 'C:\Users\Alice\ReimsStudio\vms\vm1\disk.qcow2'";
        let actual = "C:/Users/Alice/ReimsStudio/vms/vm1/disk.qcow2";
        // Backslash/slash differences never matter.
        assert!(paths_match(registered, actual, false));
        assert!(paths_match(registered, actual, true));
        // A case-only difference is the same path on Windows...
        assert!(paths_match(registered, &actual.to_lowercase(), true));
        // ...but a different path on Linux.
        assert!(!paths_match(registered, &actual.to_lowercase(), false));
        // And a genuinely different path matches nowhere.
        assert!(!paths_match(registered, "C:/Other/vm1/disk.qcow2", true));
        assert!(!paths_match(registered, "C:/Other/vm1/disk.qcow2", false));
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

    #[test]
    fn the_binary_is_the_bundled_reims_ctl() {
        let root = Path::new("C:/ReimsStudio");
        let client = CtlClient::at(root, "win64-master-test");
        assert_eq!(
            client.bin(),
            tool(root, "win64-master-test", Tool::ReimsCtl)
        );
    }

    #[test]
    fn every_command_carries_the_portable_environment() {
        let root = Path::new("C:/ReimsStudio");
        let client = CtlClient::at(root, "win64-master-test");
        let command = client.command();
        let env = env_of(&command);
        let has = |key: &str, value: &Path| {
            env.iter()
                .any(|(name, actual)| name == key && Path::new(actual) == value)
        };
        assert!(has("HOME", root), "{env:?}");
        assert!(has("XDG_CACHE_HOME", &root.join("cache")), "{env:?}");
        assert!(has("XDG_DATA_HOME", &root.join("reims-ctl")), "{env:?}");
        assert!(
            has(
                "REIMS_CTL_UTIL",
                &tool(root, "win64-master-test", Tool::ReimsUtil)
            ),
            "{env:?}"
        );
        assert!(
            has(
                "REIMS_CTL_QEMU",
                &tool(root, "win64-master-test", Tool::Qemu)
            ),
            "{env:?}"
        );
        assert_eq!(command.get_current_dir(), Some(root));
    }

    #[test]
    fn arm64_creation_uses_its_own_data_directory() {
        let root = Path::new("C:/ReimsStudio");
        let client = CtlClient::at(root, "linux64-master-test");
        let util = root.join("engines/linux64-master-test/bin/reims-util");
        let command = client.arm_command("macos-tahoe-arm64", &util, root);
        let env = env_of(&command);
        assert!(
            env.iter().any(|(key, value)| {
                key == "XDG_DATA_HOME" && Path::new(value) == root.join("reims-ctl-data")
            }),
            "{env:?}"
        );
        assert!(
            env.iter()
                .any(|(key, value)| { key == "REIMS_CTL_UTIL" && Path::new(value) == util }),
            "{env:?}"
        );
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            ["create", "macos-tahoe-arm64", "--ipsw", "latest", "--start"]
        );
    }

    #[test]
    fn hashed_socket_name_is_the_fnv1a_hex_of_the_bytes() {
        assert_eq!(
            super::hashed_socket_name(b"macos-tahoe"),
            "bb01bf05fea94c16.qmp"
        );
        assert_eq!(super::hashed_socket_name(b""), "cbf29ce484222325.qmp");
    }

    #[test]
    fn qmp_socket_prefers_the_made_path_and_falls_back_to_the_old_one() {
        use super::{OWN_QMP_SOCKET, qmp_socket_for_dir, qmp_socket_made};
        let dir = std::env::temp_dir().join(format!(
            "reims-studio-qmp-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |span| span.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("vm dir");
        let made = qmp_socket_made(&dir, "macos-tahoe");
        let earlier = dir.join(OWN_QMP_SOCKET);
        // Neither present: the made path wins.
        assert_eq!(qmp_socket_for_dir(&dir, "macos-tahoe"), made);
        // Only the older in-directory socket present: it wins, so a VM an
        // older reims-ctl started is still reached.
        std::fs::write(&earlier, b"").expect("earlier socket file");
        if made != earlier {
            assert_eq!(qmp_socket_for_dir(&dir, "macos-tahoe"), earlier);
            // Both present: the made path wins again.
            if let Some(parent) = made.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&made, b"").expect("made socket file");
            assert_eq!(qmp_socket_for_dir(&dir, "macos-tahoe"), made);
            let _ = std::fs::remove_file(&made);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn qmp_socket_made_on_windows_is_outside_the_vm_dir() {
        use super::qmp_socket_made;
        let dir = std::env::temp_dir().join("reims-studio-qmp-win-test");
        let made = qmp_socket_made(&dir, "macos-tahoe");
        assert!(
            made.starts_with(std::env::temp_dir().join("reims-ctl")),
            "{made:?}"
        );
        let name = made.file_name().expect("socket name").to_string_lossy();
        assert_eq!(name.len(), "0123456789abcdef.qmp".len(), "{name}");
        assert!(name.ends_with(".qmp"), "{name}");
    }

    #[cfg(not(windows))]
    #[test]
    fn runtime_dir_honors_xdg_then_falls_back_to_tmpdir() {
        use super::qmp_runtime_dir_in;
        use std::ffi::OsStr;
        use std::path::PathBuf;

        assert_eq!(
            qmp_runtime_dir_in(
                Some(OsStr::new("/run/user/1000")),
                Some(OsStr::new("/tmp")),
                1000
            ),
            PathBuf::from("/run/user/1000/reims-ctl")
        );
        // A relative XDG value is ignored, like an unset variable.
        assert_eq!(
            qmp_runtime_dir_in(
                Some(OsStr::new("relative")),
                Some(OsStr::new("/var/tmp")),
                7
            ),
            PathBuf::from("/var/tmp/reims-ctl-7")
        );
        // No TMPDIR: the /tmp default, keyed by uid.
        assert_eq!(
            qmp_runtime_dir_in(None, None, 42),
            PathBuf::from("/tmp/reims-ctl-42")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn user_id_parses_the_loginuid_and_defaults_to_zero() {
        use super::parse_user_id;
        assert_eq!(parse_user_id(Some("1000\n")), 1000);
        assert_eq!(parse_user_id(Some(" 0 ")), 0);
        assert_eq!(parse_user_id(Some("not a uid")), 0);
        assert_eq!(parse_user_id(None), 0);
    }

    #[cfg(not(windows))]
    #[test]
    fn long_vm_dirs_use_named_then_hashed_runtime_sockets() {
        use super::hashed_socket_name;
        use super::qmp_socket_made_at;
        use std::path::{Path, PathBuf};

        let runtime = Path::new("/run/user/1000/reims-ctl");
        let short_runtime = Path::new("/tmp/reims-ctl-1000");
        // A VM dir long enough that dir/qmp.sock no longer fits.
        let long_dir = PathBuf::from(format!("/tmp/{}", "v".repeat(100)));
        assert_eq!(
            qmp_socket_made_at(&long_dir, "macos-tahoe", runtime, short_runtime),
            runtime.join("macos-tahoe.qmp"),
            "the named socket fits the runtime dir"
        );

        // A runtime dir where the named socket does not fit but the
        // 16-hex-digit hash does.
        let tight = PathBuf::from(format!("/run/user/1000/{}", "r".repeat(65)));
        assert_eq!(tight.as_os_str().len(), 80, "test pins the path length");
        let name = "n".repeat(60);
        assert_eq!(
            qmp_socket_made_at(&long_dir, &name, &tight, short_runtime),
            tight.join(hashed_socket_name(name.as_bytes())),
            "the hashed socket fits the runtime dir"
        );

        // Both too long: the short /tmp runtime dir is the last resort.
        let too_long = PathBuf::from(format!("/run/user/1000/{}", "r".repeat(90)));
        assert_eq!(
            qmp_socket_made_at(&long_dir, &name, &too_long, short_runtime),
            short_runtime.join(hashed_socket_name(name.as_bytes()))
        );

        // A short VM dir keeps the socket inside the VM directory.
        let short_dir = Path::new("/tmp/vm");
        assert_eq!(
            qmp_socket_made_at(short_dir, "macos-tahoe", runtime, short_runtime),
            short_dir.join(super::OWN_QMP_SOCKET)
        );
    }

    #[test]
    fn reply_labels_match_the_previous_status_lines() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(CtlReplyKind::Stop.success_label(&tr), "VM stopped");
        assert_eq!(CtlReplyKind::Stop.label(&tr), "VM stop");
        assert_eq!(CtlReplyKind::Status.label(&tr), "VM status");
        assert_eq!(CtlReplyKind::ArmCreate.label(&tr), "arm64 VM");
    }

    #[test]
    fn flag_support_maps_help_text_to_named_fields() {
        use super::{CreateFlagSupport, flag_support};
        // Named fields: each single-flag case pins its own field, so
        // neither bit can silently take the other's place.
        // A stub-tool registration test (asserting the Safe-Mode refusal
        // never invokes `delete`) is not feasible cheaply: the tool path
        // is derived by `engine_mgr::tool` from root+engine id rather
        // than injected, and on Windows a script cannot stand at the
        // `reims-ctl.exe` path `Command::new` requires. The refusal
        // itself (before anything runs or is unregistered) is pinned by
        // `create_command_refuses_safe_mode_when_the_tool_lacks_the_graphics_flag`.
        // The planner's two refusals and their precedence (graphics before
        // forwards) are pinned by
        // `plan_registration_refuses_safe_mode_graphics_before_forwards_when_both_flags_are_missing`
        // and `plan_registration_refuses_forwards_when_the_tool_lacks_the_forward_flag`;
        // `register` obtains its plan before any deletion step (see the
        // load-bearing ordering comment at that call site).
        assert_eq!(
            flag_support("usage: create [--graphics <mode>] [--forward <rule>]"),
            CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: true,
                shape_supported: false,
                displays_supported: false,
                disk_controller_supported: false,
            }
        );
        assert_eq!(
            flag_support("usage: create [--graphics <mode>]"),
            CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: false,
                shape_supported: false,
                displays_supported: false,
                disk_controller_supported: false,
            }
        );
        assert_eq!(
            flag_support("usage: create [--forward <rule>]"),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: true,
                shape_supported: false,
                displays_supported: false,
                disk_controller_supported: false,
            }
        );
        assert_eq!(
            flag_support("usage: create"),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: false,
                shape_supported: false,
                displays_supported: false,
                disk_controller_supported: false,
            }
        );
        assert_eq!(
            flag_support(""),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: false,
                shape_supported: false,
                displays_supported: false,
                disk_controller_supported: false,
            }
        );
        // The shape grammar is probed by its `WIDTH:HEIGHT` spelling in
        // the resolution help, like the flags by their names.
        assert_eq!(
            flag_support("usage: create [--resolution WIDTH:HEIGHT]"),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: false,
                shape_supported: true,
                displays_supported: false,
                disk_controller_supported: false,
            }
        );
        // The display count is probed by its `--displays` flag name.
        assert_eq!(
            flag_support("usage: create [--displays <N>]"),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: false,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: false,
            }
        );
        // The disk controller is probed by its `--disk-controller` flag
        // name (in practice read from `set --help`, where the flag lives).
        assert_eq!(
            flag_support("usage: set [--disk-controller <CONTROLLER>]"),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: false,
                shape_supported: false,
                displays_supported: false,
                disk_controller_supported: true,
            }
        );
    }

    #[test]
    fn graphics_flag_is_passed_only_when_the_tool_supports_it() {
        use super::graphics_flag_value;
        assert_eq!(
            graphics_flag_value(GraphicsMode::SvgaSafe, true),
            Some("vmware-svga")
        );
        assert_eq!(
            graphics_flag_value(GraphicsMode::Reims, true),
            Some("reims-vgpu")
        );
        assert_eq!(graphics_flag_value(GraphicsMode::SvgaSafe, false), None);
        assert_eq!(graphics_flag_value(GraphicsMode::Lavapipe, true), None);
        assert_eq!(graphics_flag_value(GraphicsMode::Lavapipe, false), None);
    }

    #[test]
    fn create_command_passes_the_graphics_flag_when_the_tool_supports_it() {
        // Regression 070: registration must actually pass `--graphics` in
        // the create argv, not only compute the right helper value.
        let safe_mode = create_command_args(GraphicsMode::SvgaSafe, true)
            .expect("supported Safe Mode builds a command");
        assert_eq!(safe_mode[0], "create");
        assert_eq!(safe_mode[1], "vm1");
        assert_eq!(graphics_values(&safe_mode), ["vmware-svga"]);

        let accelerated = create_command_args(GraphicsMode::Reims, true)
            .expect("supported accelerated mode builds a command");
        assert_eq!(graphics_values(&accelerated), ["reims-vgpu"]);
    }

    #[test]
    fn create_command_refuses_safe_mode_when_the_tool_lacks_the_graphics_flag() {
        // Building the command is where register() refuses, before any
        // command runs or anything is unregistered: no command is built.
        let error = create_command_args(GraphicsMode::SvgaSafe, false)
            .expect_err("Safe Mode on a tool without --graphics must be refused");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.contains("has no --graphics") && text.contains("Safe Mode")),
            "{error:?}"
        );
    }

    #[test]
    fn create_command_passes_no_graphics_flag_for_lavapipe() {
        for supported in [true, false] {
            let args = create_command_args(GraphicsMode::Lavapipe, supported)
                .expect("Lavapipe is never refused");
            assert!(graphics_values(&args).is_empty(), "{args:?}");
            assert!(!args.iter().any(|arg| arg == "--graphics"), "{args:?}");
        }
    }

    #[test]
    fn create_command_passes_no_graphics_flag_for_the_default_without_support() {
        // The accelerated default on a tool without the flag keeps the
        // tool's own default device; only Safe Mode is refused there.
        let args = create_command_args(GraphicsMode::Reims, false)
            .expect("accelerated default on a tool without --graphics");
        assert!(graphics_values(&args).is_empty(), "{args:?}");
    }

    #[test]
    fn plan_registration_passes_svga_safe_graphics_when_supported() {
        let config = planner_config(GraphicsMode::SvgaSafe);
        let argv = plan_argv(&config, "52:54:00:11:22:33", false, "", true, true)
            .expect("supported Safe Mode plans a registration");
        assert_eq!(argv, expected_create_argv(Some("vmware-svga"), &[], None));
        // Exactly one --graphics, carrying the Safe Mode value.
        assert_eq!(graphics_values(&argv), ["vmware-svga"]);
    }

    #[test]
    fn plan_registration_passes_reims_graphics_when_supported() {
        let config = planner_config(GraphicsMode::Reims);
        let argv = plan_argv(&config, "52:54:00:11:22:33", false, "", true, true)
            .expect("supported accelerated mode plans a registration");
        assert_eq!(argv, expected_create_argv(Some("reims-vgpu"), &[], None));
        assert_eq!(graphics_values(&argv), ["reims-vgpu"]);
    }

    #[test]
    fn plan_registration_passes_no_graphics_for_lavapipe_in_either_support_state() {
        // Lavapipe has no tool value: no --graphics whether or not the
        // tool advertises the flag, and never a refusal.
        for graphics_supported in [true, false] {
            let config = planner_config(GraphicsMode::Lavapipe);
            let argv = plan_argv(
                &config,
                "52:54:00:11:22:33",
                false,
                "",
                graphics_supported,
                true,
            )
            .expect("Lavapipe is never refused");
            assert_eq!(
                argv,
                expected_create_argv(None, &[], None),
                "graphics_supported={graphics_supported}"
            );
            assert!(
                !argv.iter().any(|arg| arg == "--graphics"),
                "graphics_supported={graphics_supported}: {argv:?}"
            );
        }
    }

    #[test]
    fn plan_registration_passes_forwards_after_graphics_when_supported() {
        // The exact sequence pins today's ordering end to end:
        // create <name> ... --mac ... --graphics ... --forward ...
        // --forward ... --gpu ... --installer ..., with each forward's
        // hostfwd value literal and the gpu selection trimmed.
        let mut config = planner_config(GraphicsMode::Reims);
        config.forwards = vec![GuestForward::ssh_loopback(), GuestForward::smb_lan()];
        let argv = plan_argv(&config, "52:54:00:11:22:33", false, " gpu0 ", true, true)
            .expect("supported forwards plan a registration");
        assert_eq!(
            argv,
            expected_create_argv(
                Some("reims-vgpu"),
                &["tcp:127.0.0.1:2222-:22", "tcp:0.0.0.0:1445-:445"],
                Some("gpu0"),
            )
        );
    }

    /// Static multi-display at registration: `--displays N` is passed
    /// only above one display (a single `--resolution` entry, which the
    /// tool replicates), and several displays on a tool without the flag
    /// are refused — never silently registered as one display.
    #[test]
    fn plan_registration_passes_displays_only_above_one_and_refuses_without_support() {
        let root = Path::new("C:/ReimsStudio");
        let plan = |config: &VmConfig, displays_supported: bool| {
            plan_argv_at(
                root,
                config,
                "52:54:00:11:22:33",
                false,
                "",
                super::CreateFlagSupport {
                    graphics_supported: true,
                    forwards_supported: true,
                    shape_supported: false,
                    displays_supported,
                    disk_controller_supported: true,
                },
            )
        };

        // One display: no flag, whether or not the tool supports it.
        let single = planner_config(GraphicsMode::Reims);
        for supported in [true, false] {
            let argv = plan(&single, supported).expect("one display always plans");
            assert_eq!(
                argv,
                expected_create_argv(Some("reims-vgpu"), &[], None),
                "displays_supported={supported}"
            );
            assert!(!argv.iter().any(|arg| arg == "--displays"), "{argv:?}");
        }

        // Several displays on a supporting tool: one `--displays N`,
        // resolution still a single entry.
        let mut multi = planner_config(GraphicsMode::Reims);
        multi.displays = 3;
        let argv = plan(&multi, true).expect("supported multi-display plans");
        assert_eq!(
            argv,
            expected_create_argv_with_displays(Some("reims-vgpu"), &[], None, Some(3))
        );
        assert_eq!(resolution_value(&argv), "1920x1080");

        // Several displays on a tool without the flag: refused.
        let error =
            plan(&multi, false).expect_err("multi-display without --displays must be refused");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --displays; update the engine or reduce the display count to 1"),
            "{error:?}"
        );
    }

    #[test]
    fn plan_registration_refuses_forwards_when_the_tool_lacks_the_forward_flag() {
        let mut config = planner_config(GraphicsMode::Reims);
        config.forwards = vec![GuestForward::ssh_loopback()];
        let error = plan_argv(&config, "52:54:00:11:22:33", false, "", true, false)
            .expect_err("configured forwards on a tool without --forward must be refused");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --forward; update the engine or remove the forwarded ports from this VM"),
            "{error:?}"
        );
    }

    #[test]
    fn plan_registration_refuses_safe_mode_graphics_before_forwards_when_both_flags_are_missing() {
        // Precedence: with Safe Mode unsupported *and* configured forwards
        // unsupported, the refusal is the graphics one. `register` obtains
        // this plan before any `delete`/`remove_dir_all`, so either refusal
        // leaves the existing registration untouched (see the call-site
        // comment in `register`; a stub-tool test of `register` itself is
        // not feasible on Windows).
        let mut config = planner_config(GraphicsMode::SvgaSafe);
        config.forwards = vec![GuestForward::ssh_loopback()];
        let error = plan_argv(&config, "52:54:00:11:22:33", false, "", false, false)
            .expect_err("Safe Mode on a tool without --graphics must be refused");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --graphics; update the engine to use Safe Mode graphics"),
            "{error:?}"
        );
    }

    #[test]
    fn registration_preflight_reports_planner_refusal_before_port_busy() {
        use std::cell::Cell;
        // (a) Safe Mode without `--graphics` *and* a busy forwarded
        // port: the planner's graphics refusal wins, exactly as
        // `register` orders it today (plan first, port check second),
        // and the port check is not even run.
        let mut config = planner_config(GraphicsMode::SvgaSafe);
        config.forwards = vec![GuestForward::ssh_loopback()];
        let plan_result = super::plan_registration(
            Path::new("C:/ReimsStudio"),
            &config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: false,
                shape_supported: false,
                displays_supported: false,
                disk_controller_supported: false,
            },
        );
        let port_check_ran = Cell::new(false);
        let error = super::registration_preflight(plan_result, || {
            port_check_ran.set(true);
            Err(AppError::Ctl(String::from(
                "host port 2222 for the forward to guest port 22 is already in use on this host",
            )))
        })
        .expect_err("planner refusal must win over port-busy");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --graphics; update the engine to use Safe Mode graphics"),
            "{error:?}"
        );
        assert!(
            !port_check_ran.get(),
            "the port check must not run when the plan already refused"
        );

        // Same precedence for the forwards refusal: configured forwards
        // on a tool without `--forward` beat a busy forwarded port.
        let config = {
            let mut config = planner_config(GraphicsMode::Reims);
            config.forwards = vec![GuestForward::ssh_loopback()];
            config
        };
        let plan_result = super::plan_registration(
            Path::new("C:/ReimsStudio"),
            &config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: false,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: true,
            },
        );
        let port_check_ran = Cell::new(false);
        let error = super::registration_preflight(plan_result, || {
            port_check_ran.set(true);
            Err(AppError::Ctl(String::from(
                "host port 2222 for the forward to guest port 22 is already in use on this host",
            )))
        })
        .expect_err("forwards refusal must win over port-busy");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --forward; update the engine or remove the forwarded ports from this VM"),
            "{error:?}"
        );
        assert!(!port_check_ran.get());
    }

    #[test]
    fn registration_preflight_reports_port_busy_when_the_plan_passes() {
        // (b) Plan acceptable, forwarded port busy: the port-busy
        // refusal surfaces verbatim (the exact `check_forward_port_free`
        // text for the ssh_loopback forward).
        let mut config = planner_config(GraphicsMode::Reims);
        config.forwards = vec![GuestForward::ssh_loopback()];
        let plan_result = super::plan_registration(
            Path::new("C:/ReimsStudio"),
            &config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: true,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: true,
            },
        );
        let error = super::registration_preflight(plan_result, || {
            Err(AppError::Ctl(String::from(
                "host port 2222 for the forward to guest port 22 is already in use on this host",
            )))
        })
        .expect_err("busy port must refuse a good plan");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.as_str() == "host port 2222 for the forward to guest port 22 is already in use on this host"),
            "{error:?}"
        );
    }

    #[test]
    fn registration_preflight_returns_the_plan_unchanged_when_both_pass() {
        // (c) Plan ok + ports free: the preflight returns the plan
        // itself, byte-for-byte the `plan_registration` result.
        let config = planner_config(GraphicsMode::Reims);
        let flags = super::CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: true,
            shape_supported: false,
            displays_supported: true,
            disk_controller_supported: true,
        };
        let expected = super::plan_registration(
            Path::new("C:/ReimsStudio"),
            &config,
            "52:54:00:11:22:33",
            false,
            "",
            flags,
        )
        .expect("supported plan");
        let plan_result = super::plan_registration(
            Path::new("C:/ReimsStudio"),
            &config,
            "52:54:00:11:22:33",
            false,
            "",
            flags,
        );
        let plan = super::registration_preflight(plan_result, || Ok(()))
            .expect("both preflight checks pass");
        assert_eq!(plan, expected);
    }

    #[test]
    fn plan_registration_keeps_a_spaced_root_as_single_argv_elements() {
        // The portable folder may contain spaces (the repo itself lives
        // in one): every path argument must remain exactly one argv
        // element, never shell-split or joined.
        let root = Path::new("C:/Reims Studio");
        let config = planner_config(GraphicsMode::Reims);
        let argv = plan_argv_at(
            root,
            &config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: true,
                shape_supported: true,
                displays_supported: true,
                disk_controller_supported: true,
            },
        )
        .expect("supported plan");
        let value_after = |flag: &str| {
            argv.windows(2)
                .find(|pair| pair[0] == flag)
                .map(|pair| pair[1].as_str())
                .expect("flag present")
        };
        assert_eq!(
            value_after("--dir"),
            ctl_vm_dir(root, "vm1").to_string_lossy()
        );
        let vm_dir = root.join("vms").join("vm1");
        assert_eq!(
            value_after("--disk"),
            vm_dir.join("disk.qcow2").to_string_lossy()
        );
        assert_eq!(
            value_after("--opencore"),
            vm_dir.join("OpenCore.qcow2").to_string_lossy()
        );
        assert_eq!(
            value_after("--installer"),
            vm_dir.join("installer.img").to_string_lossy()
        );
        // Element count matches the spaceless plan: nothing split.
        let plain =
            plan_argv(&config, "52:54:00:11:22:33", false, "", true, true).expect("supported plan");
        assert_eq!(argv.len(), plain.len(), "{argv:?}");
    }

    #[test]
    fn plan_registration_passes_network_false_when_offline() {
        let config = planner_config(GraphicsMode::Reims);
        let argv =
            plan_argv(&config, "52:54:00:11:22:33", true, "", true, true).expect("offline plan");
        let network = argv
            .windows(2)
            .find(|pair| pair[0] == "--network")
            .map(|pair| pair[1].as_str())
            .expect("--network present");
        assert_eq!(network, "false", "{argv:?}");
        // And the full sequence is otherwise the pinned online argv
        // with only that one value flipped.
        let mut expected = expected_create_argv(Some("reims-vgpu"), &[], None);
        let at = expected
            .windows(2)
            .position(|pair| pair[0] == "--network")
            .expect("network in expected")
            + 1;
        expected[at] = String::from("false");
        assert_eq!(argv, expected);
    }

    /// A VM saved without sound registers `--audio false`, not the old
    /// unconditional `true` (the flag exists on current tools).
    #[test]
    fn plan_registration_passes_the_configured_audio_choice() {
        let mut config = planner_config(GraphicsMode::Reims);
        config.audio = false;
        let argv =
            plan_argv(&config, "52:54:00:11:22:33", false, "", true, true).expect("no-audio plan");
        let mut expected = expected_create_argv(Some("reims-vgpu"), &[], None);
        let at = expected
            .windows(2)
            .position(|pair| pair[0] == "--audio")
            .expect("audio in expected")
            + 1;
        expected[at] = String::from("false");
        assert_eq!(argv, expected);
    }

    /// The disk controller is applied by a post-register `set`, so the
    /// create plan carries no controller flag either way; a non-default
    /// controller on a tool without `set --disk-controller` is refused
    /// (last, after graphics/displays/forwards), while the NVMe default
    /// is never refused.
    #[test]
    fn plan_registration_refuses_a_non_default_controller_without_set_support() {
        let root = Path::new("C:/ReimsStudio");
        let plan = |config: &VmConfig, forwards_supported: bool, controller_supported: bool| {
            plan_argv_at(
                root,
                config,
                "52:54:00:11:22:33",
                false,
                "",
                super::CreateFlagSupport {
                    graphics_supported: true,
                    forwards_supported,
                    shape_supported: false,
                    displays_supported: true,
                    disk_controller_supported: controller_supported,
                },
            )
        };

        // SATA on a supporting tool: plans like the NVMe default (the
        // controller itself rides the post-register `set`).
        let mut sata = planner_config(GraphicsMode::Reims);
        sata.disk_bus = DiskBus::SataLegacy;
        let argv = plan(&sata, true, true).expect("supported SATA plans");
        assert_eq!(argv, expected_create_argv(Some("reims-vgpu"), &[], None));
        assert!(
            !argv.iter().any(|arg| arg == "--disk-controller"),
            "{argv:?}"
        );

        // SATA on a tool whose `set` cannot take it: refused.
        let error =
            plan(&sata, true, false).expect_err("SATA without --disk-controller must refuse");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --disk-controller; update the engine or switch the disk controller back to NVMe"),
            "{error:?}"
        );

        // The NVMe default needs no `set` and is never refused.
        let nvme = planner_config(GraphicsMode::Reims);
        assert!(
            plan(&nvme, true, false).is_ok(),
            "the default controller always plans"
        );

        // Precedence is pinned after forwards: configured forwards on a
        // tool without `--forward` are refused before the controller.
        let mut sata_forwards = sata.clone();
        sata_forwards.forwards = vec![GuestForward::ssh_loopback()];
        let error = plan(&sata_forwards, false, false)
            .expect_err("forwards refusal must win over the controller refusal");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --forward; update the engine or remove the forwarded ports from this VM"),
            "{error:?}"
        );
    }

    #[test]
    fn controller_set_args_only_moves_non_default_controllers() {
        let mut config = VmConfig::new("vm1");
        assert_eq!(
            super::controller_set_args(&config),
            None,
            "NVMe is the tool default"
        );
        config.disk_bus = DiskBus::SataLegacy;
        assert_eq!(
            super::controller_set_args(&config),
            Some(vec![
                String::from("set"),
                String::from("vm1"),
                String::from("--disk-controller"),
                String::from("ahci"),
            ])
        );
    }

    /// Sizing/audio/gpu/controller staleness: a present value that
    /// disagrees is stale, a matching one is fresh, and an absent key
    /// (whose older-tool spelling no fixture pins) is never stale.
    #[test]
    fn sizing_audio_gpu_and_controller_changes_make_the_registration_stale() {
        use super::registration::{
            ctl_audio_stale, ctl_disk_controller_stale, ctl_gpu_stale, ctl_sizing_stale,
        };

        let bare = "disk = 'x'\nresolution = \"1920x1080\"\n";
        assert!(
            !ctl_sizing_stale(bare, 4, 8192),
            "absent cpus/memory never stale"
        );
        assert!(!ctl_audio_stale(bare, true), "absent audio never stale");
        assert!(!ctl_gpu_stale(bare, "gpu0"), "absent gpu never stale");
        assert!(
            !ctl_disk_controller_stale(bare, DiskBus::SataLegacy),
            "absent disk_controller never stale"
        );

        let full = "cpus = 4\nmemory = \"8192M\"\naudio = true\ngpu = \"gpu0\"\ndisk_controller = \"nvme\"\n";
        assert!(!ctl_sizing_stale(full, 4, 8192));
        assert!(!ctl_audio_stale(full, true));
        assert!(!ctl_gpu_stale(full, "gpu0"));
        assert!(!ctl_disk_controller_stale(full, DiskBus::Nvme));

        assert!(ctl_sizing_stale(full, 8, 8192), "a vCPU change is stale");
        assert!(ctl_sizing_stale(full, 4, 4096), "a RAM change is stale");
        assert!(ctl_audio_stale(full, false), "an audio change is stale");
        assert!(ctl_gpu_stale(full, "gpu1"), "a GPU change is stale");
        assert!(
            ctl_disk_controller_stale(full, DiskBus::SataLegacy),
            "a controller change is stale"
        );

        // Memory spellings `create --memory` accepts all read as MiB.
        assert!(!ctl_sizing_stale("memory = \"8G\"\n", 4, 8192));
        assert!(!ctl_sizing_stale("memory = 8192\n", 4, 8192));
        // An automatic (empty) GPU expectation never stales.
        assert!(!ctl_gpu_stale(full, ""));
    }

    #[test]
    fn a_graphics_change_makes_the_registration_stale() {
        use super::registration::ctl_graphics_stale;
        // Legacy registrations carry no graphics key: the accelerated
        // default matches them, Safe Mode does not.
        assert!(!ctl_graphics_stale("disk = 'x'\n", GraphicsMode::Reims));
        assert!(ctl_graphics_stale("disk = 'x'\n", GraphicsMode::SvgaSafe));
        assert!(!ctl_graphics_stale(
            "graphics = \"vmware-svga\"\n",
            GraphicsMode::SvgaSafe
        ));
        assert!(!ctl_graphics_stale(
            "graphics = \"reims-vgpu\"\n",
            GraphicsMode::Reims
        ));
        assert!(ctl_graphics_stale(
            "graphics = \"reims-vgpu\"\n",
            GraphicsMode::SvgaSafe
        ));
        assert!(ctl_graphics_stale(
            "graphics = \"vmware-svga\"\n",
            GraphicsMode::Reims
        ));
    }

    /// A registered size against an expected shape (and vice versa) is
    /// stale both ways; only an exact spelling match is fresh, and a
    /// registration with no resolution line proves nothing.
    #[test]
    fn a_resolution_change_makes_the_registration_stale() {
        use super::registration::ctl_resolution_stale;
        assert!(!ctl_resolution_stale(
            "resolution = \"1920x1080\"\n",
            "1920x1080"
        ));
        assert!(!ctl_resolution_stale("resolution = \"16:9\"\n", "16:9"));
        assert!(ctl_resolution_stale("resolution = \"1920x1080\"\n", "16:9"));
        assert!(ctl_resolution_stale("resolution = \"16:9\"\n", "1920x1080"));
        assert!(ctl_resolution_stale("disk = 'x'\n", "1920x1080"));
        assert!(ctl_resolution_stale("disk = 'x'\n", "16:9"));
    }

    /// The registered `[display] count` drives staleness: a missing line
    /// reads as one (pre-multi-display registrations, which upstream
    /// never save the default), an explicit count matches only itself,
    /// and a `count` outside the `[display]` section never counts.
    #[test]
    fn a_display_count_change_makes_the_registration_stale() {
        use super::registration::{ctl_displays_stale, ctl_registered_displays};

        let one = "[display]\ncount = 1\nresolution = \"1920x1080\"\n";
        assert_eq!(ctl_registered_displays(one), 1);
        assert!(!ctl_displays_stale(one, 1));
        assert!(ctl_displays_stale(one, 3));

        let missing = "[display]\nresolution = \"1920x1080\"\n";
        assert_eq!(ctl_registered_displays(missing), 1);
        assert!(!ctl_displays_stale(missing, 1));
        assert!(ctl_displays_stale(missing, 2));

        let three = "[display]\ncount = 3\nresolution = \"1920x1080\"\n";
        assert_eq!(ctl_registered_displays(three), 3);
        assert!(!ctl_displays_stale(three, 3));
        assert!(ctl_displays_stale(three, 2));

        assert_eq!(ctl_registered_displays("count = 4\ndisk = 'x'\n"), 1);
        assert_eq!(
            ctl_registered_displays("[other]\ncount = 4\n[display]\nresolution = \"16:9\"\n"),
            1
        );
    }

    /// A resume sets the expected resolution only when the registered one
    /// differs and the display count is unchanged; a count change (a
    /// topology change a suspended machine cannot take) and an unreadable
    /// registration leave the resume untouched.
    #[test]
    fn a_resume_resolution_update_needs_a_difference_and_the_same_count() {
        use super::resume_resolution_update;

        assert_eq!(
            resume_resolution_update(Some("1920x1080"), "16:9", true).as_deref(),
            Some("16:9")
        );
        assert_eq!(
            resume_resolution_update(Some("16:9"), "1920x1080", true).as_deref(),
            Some("1920x1080")
        );
        assert_eq!(resume_resolution_update(Some("16:9"), "16:9", true), None);
        assert_eq!(
            resume_resolution_update(Some("16:9"), "1920x1080", false),
            None
        );
        assert_eq!(resume_resolution_update(None, "16:9", true), None);
    }

    /// The `--resolution` value in one planned argv.
    fn resolution_value(argv: &[String]) -> &str {
        argv.windows(2)
            .find(|pair| pair[0].as_str() == "--resolution")
            .map(|pair| pair[1].as_str())
            .expect("--resolution present")
    }

    /// Locked planner variants: a shape only for a locked, supported
    /// mode against a shape-capable tool; the plain size for a
    /// pre-shape tool, Lavapipe, Safe Mode, and a shape past the step
    /// bound.
    #[test]
    fn plan_registration_shapes_the_resolution_only_when_locked_and_supported() {
        let root = Path::new("C:/ReimsStudio");
        let plan = |config: &VmConfig, shape_supported: bool| {
            plan_argv_at(
                root,
                config,
                "52:54:00:11:22:33",
                false,
                "",
                super::CreateFlagSupport {
                    graphics_supported: true,
                    forwards_supported: true,
                    shape_supported,
                    displays_supported: true,
                    disk_controller_supported: true,
                },
            )
            .expect("plan")
        };
        let locked = |graphics: GraphicsMode, width: u32, height: u32| {
            let mut config = planner_config(graphics);
            config.lock_aspect_ratio = true;
            config.resolution.width = width;
            config.resolution.height = height;
            config
        };

        assert_eq!(
            resolution_value(&plan(&locked(GraphicsMode::Reims, 1920, 1080), true)),
            "16:9"
        );
        assert_eq!(
            resolution_value(&plan(&locked(GraphicsMode::Reims, 1920, 1080), false)),
            "1920x1080"
        );
        assert_eq!(
            resolution_value(&plan(&locked(GraphicsMode::Lavapipe, 1920, 1080), true)),
            "1920x1080"
        );
        assert_eq!(
            resolution_value(&plan(&locked(GraphicsMode::SvgaSafe, 1920, 1080), true)),
            "1920x1080"
        );
        assert_eq!(
            resolution_value(&plan(&locked(GraphicsMode::Reims, 3440, 1440), true)),
            "3440x1440"
        );
        // Unlocked stays plain even on a shape-capable tool.
        assert_eq!(
            resolution_value(&plan(&planner_config(GraphicsMode::Reims), true)),
            "1920x1080"
        );
    }

    /// The legacy env is owed only to a pre-shape tool: locked and
    /// supported, but not when the tool registers shapes itself, not
    /// unlocked, and not on a mode without a lock.
    #[test]
    fn legacy_aspect_lock_env_is_only_for_pre_shape_tools() {
        use super::legacy_aspect_lock_env;

        let mut config = planner_config(GraphicsMode::Reims);
        config.lock_aspect_ratio = true;
        assert!(legacy_aspect_lock_env(&config, false));
        assert!(!legacy_aspect_lock_env(&config, true));

        let mut unlocked = config.clone();
        unlocked.lock_aspect_ratio = false;
        assert!(!legacy_aspect_lock_env(&unlocked, false));

        let mut safe = config.clone();
        safe.graphics = GraphicsMode::SvgaSafe;
        assert!(!legacy_aspect_lock_env(&safe, false));
    }

    /// The host-drop env goes out only when a capable engine meets an
    /// opted-in VM: either half alone never sets it.
    #[test]
    fn host_drop_env_requires_capability_and_toggle() {
        use super::host_drop_env_enabled;

        assert!(host_drop_env_enabled(true, true));
        assert!(!host_drop_env_enabled(true, false));
        assert!(!host_drop_env_enabled(false, true));
        assert!(!host_drop_env_enabled(false, false));
    }

    #[test]
    fn vm_launch_log_rotates_before_overwrite() {
        let directory = tempfile::tempdir().expect("temp dir");
        let log = directory.path().join("vm-launch.log");
        let marker = "ROTATED-VM-LAUNCH-MARKER\n";
        let max_bytes = usize::try_from(reims_core::log::MAX_LOG_BYTES)
            .expect("MAX_LOG_BYTES fits usize on the test host");
        let repeats = max_bytes / marker.len() + 1;
        let seeded = marker.repeat(repeats);
        assert!(
            seeded.len() >= max_bytes,
            "seeded log must reach the rotation bound"
        );
        std::fs::write(&log, &seeded).expect("seed vm-launch.log");

        super::write_vm_launch_log(&log, "fresh launch one\n");
        super::write_vm_launch_log(&log, "fresh launch two\n");

        let rotated = std::path::PathBuf::from(format!("{}.1", log.display()));
        let rotated_text = std::fs::read_to_string(&rotated).expect("rotated vm-launch.log.1");
        assert!(
            rotated_text.contains("ROTATED-VM-LAUNCH-MARKER"),
            "the .1 file must hold the seeded marker"
        );
        assert!(
            !rotated_text.contains("fresh launch"),
            "the .1 file must not hold the fresh text"
        );

        let current = std::fs::read_to_string(&log).expect("current vm-launch.log");
        assert_eq!(current, "fresh launch two\n");
        assert!(!current.contains("ROTATED-VM-LAUNCH-MARKER"));

        for entry in std::fs::read_dir(directory.path()).expect("log dir") {
            let entry = entry.expect("log dir entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "vm-launch.log" {
                continue;
            }
            let suffix = name
                .strip_prefix("vm-launch.log.")
                .unwrap_or_else(|| panic!("unexpected file in log dir: {name}"));
            let index: usize = suffix
                .parse()
                .unwrap_or_else(|_| panic!("unexpected rotated file: {name}"));
            assert!(
                (1..=reims_core::log::KEEP_ROTATED).contains(&index),
                "rotated file outside the retention window: {name}"
            );
        }
    }

    #[test]
    fn delete_args_adds_keep_files_only_when_asked() {
        use super::delete_args;
        assert_eq!(delete_args("vm1", false), ["delete", "vm1", "-y"]);
        assert_eq!(
            delete_args("vm1", true),
            ["delete", "vm1", "--keep-files", "-y"]
        );
    }

    #[test]
    fn delete_help_probe_reads_the_keep_files_flag() {
        use super::delete_help_supports_keep_files;
        assert!(delete_help_supports_keep_files(
            "Usage: delete [OPTIONS] <NAME>\n      --keep-files  Leave the VM's directory where it is\n"
        ));
        assert!(!delete_help_supports_keep_files(
            "Usage: delete [OPTIONS] <NAME>\n  -y, --yes  Do not ask\n"
        ));
        assert!(!delete_help_supports_keep_files(""));
    }

    /// A VM with no pidfile is already stopped: force-stop succeeds without
    /// spawning the tool (no real QEMU in unit tests).
    #[test]
    fn force_stop_on_a_stopped_vm_is_already_done() {
        let directory = tempfile::tempdir().expect("temp dir");
        let client = CtlClient::at(directory.path(), "win64-master-test");
        assert!(client.stop_force("vm1").is_ok());
        assert!(super::wait_qemu_dead(
            u32::MAX - 1,
            std::time::Duration::ZERO
        ));
    }
}
