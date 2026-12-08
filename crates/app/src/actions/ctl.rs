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

use reims_core::prelude::{ForwardBind, ForwardProtocol, GraphicsMode, GuestForward, VmConfig};
use reims_engine_mgr::{Tool, bundle_ovmf_code, engine_dir, tool};

use crate::error::{AppError, AppResult};
use crate::host_setup::set_portable_env;
use crate::output::{combined, stderr, stdout};
use crate::state::Studio;

/// Which `reims-ctl` reply a background result belongs to.
///
/// The UI displays one label per command; carrying the kind instead of a
/// pre-formatted string keeps the success/failure wording impossible to mix up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CtlReplyKind {
    /// `reims-ctl stop`.
    Stop,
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
            Self::Status => "ctl-success-status",
            Self::ArmCreate => "ctl-success-arm",
        };
        tr.format(key)
    }
}

/// Environment switch the engine's display reads to lock the guest window
/// to the guest resolution's aspect ratio. Set only for the accelerated
/// graphics mode; the safe-mode device has no such switch.
pub(crate) const ASPECT_LOCK_ENV: &str = "REIMS_VGPU_WINDOW_LOCK_ASPECT";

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

/// Which `create` flags a `reims-ctl create --help` text advertises.
/// A named-field struct (not a tuple or adjacent positional booleans)
/// so the two support bits can never be swapped silently at a call
/// site: every consumer reads `graphics_supported` /
/// `forwards_supported` by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CreateFlagSupport {
    /// Whether `create --help` advertises `--graphics`.
    graphics_supported: bool,
    /// Whether `create --help` advertises `--forward`.
    forwards_supported: bool,
}

/// Derives [`CreateFlagSupport`] from a `create --help` text — the exact
/// substring logic the old per-flag probes used (`--graphics` /
/// `--forward` anywhere in the help text), pinned field-by-field by the
/// unit tests below.
fn flag_support(help_text: &str) -> CreateFlagSupport {
    CreateFlagSupport {
        graphics_supported: help_text.contains("--graphics"),
        forwards_supported: help_text.contains("--forward"),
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
/// Refusal precedence is graphics first, then forwards: Safe Mode on a
/// tool without `--graphics` is refused even when configured forwards
/// would also be refused on the same tool. Both refusals are returned
/// before any argv is built, and callers must obtain (and propagate)
/// the plan before mutating anything — unregistering the VM or
/// recreating its directory — so a refused registration keeps the VM's
/// existing registration intact.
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
/// (checked first), or with the forwards refusal when forwards were
/// configured on a tool that does not accept `--forward`.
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
    if !config.forwards.is_empty() && !flags.forwards_supported {
        return Err(AppError::Ctl(String::from(
            "this engine's reims-ctl has no --forward; update the engine \
             or remove the forwarded ports from this VM",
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
        OsString::from(format!(
            "{}x{}",
            config.resolution.width, config.resolution.height
        )),
        OsString::from("--audio"),
        OsString::from("true"),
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
/// without `--graphics` before forwards without `--forward`, as
/// [`plan_registration`] orders them) is reported before the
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
            .installed_engine_id
            .as_deref()
            .or_else(|| crate::selected(studio).map(|engine| engine.engine_id.as_str()))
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
    /// # Errors
    ///
    /// Returns the tool's failure text and writes the same text to
    /// `vms/<name>/vm-launch.log`.
    pub(crate) fn start(&self, name: &str, lock_aspect: bool) -> AppResult<()> {
        self.ensure_bin()?;
        if !ctl_vm_dir(&self.root, name).join("vm.toml").is_file() {
            return Err(AppError::Ctl(String::from(
                "VM is not registered in reims-ctl yet",
            )));
        }
        let mut command = self.command();
        command.arg("start").arg(name);
        if lock_aspect {
            command.env(ASPECT_LOCK_ENV, "1");
        }
        let output = command
            .output()
            .map_err(|error| AppError::Ctl(format!("cannot start VM with reims-ctl: {error}")))?;
        let text = combined(&output);
        let log = self.root.join("vms").join(name).join("vm-launch.log");
        // Diagnostic log only: a failed write must not replace the truthful
        // start result the caller is about to receive.
        let _ = std::fs::write(&log, &text);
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
        if reims_platform::qemu_process_is_alive(pid) {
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

    /// Pid of the VM's QEMU process from reims-ctl's pidfile, when present.
    fn qemu_pid(&self, name: &str) -> Option<u32> {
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
    /// Mode graphics on a tool that does not accept `--graphics`, or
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
        let flags = flag_support(&help_text);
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
        // `create_command`), which is where both tool-flag refusals
        // live (Safe Mode without `--graphics` first, then configured
        // forwards without `--forward`), and the port-busy refusal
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

/// The QMP socket name inside a VM's directory when older `reims-ctl`
/// builds put it there.
const OWN_QMP_SOCKET: &str = "qmp.sock";

/// The longest path a Unix socket takes on this host, as `reims-ctl`
/// bounds it before letting QEMU listen.
#[cfg(windows)]
const SOCKET_PATH_MAX: usize = 107;
#[cfg(not(windows))]
const SOCKET_PATH_MAX: usize = 103;

/// 16 hex digits of the FNV-1a hash of `bytes`: `reims-ctl`'s socket name
/// in the runtime directory.
fn hashed_socket_name(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}.qmp")
}

/// The user id for the runtime directory fallback, without a libc
/// dependency: the loginuid on Linux, 0 elsewhere (the XDG runtime
/// directory is set on any normal Linux login, so the fallback path is
/// only a best effort there).
#[cfg(not(windows))]
fn user_id() -> u32 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = std::fs::read_to_string("/proc/self/loginuid") {
            return parse_user_id(Some(&raw));
        }
    }
    0
}

/// Parses a loginuid value; unreadable or unparseable text is uid 0.
#[cfg(not(windows))]
fn parse_user_id(raw: Option<&str>) -> u32 {
    raw.and_then(|raw| raw.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// `reims-ctl`'s runtime directory on this host, mirroring its `paths`.
fn qmp_runtime_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::temp_dir().join("reims-ctl")
    }
    #[cfg(not(windows))]
    {
        qmp_runtime_dir_in(
            std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
            std::env::var_os("TMPDIR").as_deref(),
            user_id(),
        )
    }
}

/// [`qmp_runtime_dir`] from explicit environment values, so tests never
/// depend on the developer's environment.
#[cfg(not(windows))]
fn qmp_runtime_dir_in(
    xdg_runtime_dir: Option<&std::ffi::OsStr>,
    tmpdir: Option<&std::ffi::OsStr>,
    uid: u32,
) -> PathBuf {
    if let Some(runtime) = xdg_runtime_dir.filter(|value| Path::new(value).is_absolute()) {
        return PathBuf::from(runtime).join("reims-ctl");
    }
    let tmp = tmpdir
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    tmp.join(format!("reims-ctl-{uid}"))
}

/// The short runtime directory for a socket path that leaves the runtime
/// directory no room; Windows has no shorter one, as in `reims-ctl`.
fn qmp_short_runtime_dir() -> PathBuf {
    #[cfg(windows)]
    {
        qmp_runtime_dir()
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(format!("/tmp/reims-ctl-{}", user_id()))
    }
}

/// The QMP socket a `reims-ctl` start makes for the VM in `dir`, mirroring
/// `Vm::qmp_socket_made`: on Windows always outside the VM's directory in
/// the runtime directory, named by the FNV-1a hash of the canonical
/// directory (a Unix socket there is a reparse point some filesystems
/// cannot hold); elsewhere the socket in the directory where its path
/// fits, else in the runtime directory.
fn qmp_socket_made(dir: &Path, name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = name;
        let spelled = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let hashed = hashed_socket_name(spelled.as_os_str().as_encoded_bytes());
        let in_runtime = qmp_runtime_dir().join(&hashed);
        if in_runtime.as_os_str().len() <= SOCKET_PATH_MAX {
            in_runtime
        } else {
            qmp_short_runtime_dir().join(hashed)
        }
    }
    #[cfg(not(windows))]
    {
        qmp_socket_made_at(dir, name, &qmp_runtime_dir(), &qmp_short_runtime_dir())
    }
}

/// The non-Windows socket choice with explicit runtime directories, so the
/// long-path branches are testable without touching the environment.
#[cfg(not(windows))]
fn qmp_socket_made_at(dir: &Path, name: &str, runtime: &Path, short: &Path) -> PathBuf {
    let own = dir.join(OWN_QMP_SOCKET);
    if own.as_os_str().len() < 100 {
        return own;
    }
    let named = runtime.join(format!("{name}.qmp"));
    if named.as_os_str().len() <= SOCKET_PATH_MAX {
        return named;
    }
    let hashed = hashed_socket_name(name.as_bytes());
    let in_runtime = runtime.join(&hashed);
    if in_runtime.as_os_str().len() <= SOCKET_PATH_MAX {
        in_runtime
    } else {
        short.join(hashed)
    }
}

/// The QMP socket of the VM in `dir`: the one a current `reims-ctl` start
/// makes, or `qmp.sock` in the directory where only that one is there (a
/// VM an older `reims-ctl` started, still running after an update).
pub(crate) fn qmp_socket_for_dir(dir: &Path, name: &str) -> PathBuf {
    let made = qmp_socket_made(dir, name);
    let earlier = dir.join(OWN_QMP_SOCKET);
    if made != earlier
        && std::fs::symlink_metadata(&made).is_err()
        && std::fs::symlink_metadata(&earlier).is_ok()
    {
        earlier
    } else {
        made
    }
}

/// The QMP socket of `name`'s QEMU under the portable `root`.
pub(crate) fn qmp_socket_path(root: &Path, name: &str) -> PathBuf {
    qmp_socket_for_dir(&ctl_vm_dir(root, name), name)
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
/// or disagrees about the forwarded host ports it holds.
pub(crate) fn ctl_registration_stale(
    root: &Path,
    name: &str,
    engine_id: &str,
    installer_attached: bool,
    forwards: &[GuestForward],
    graphics: GraphicsMode,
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
        || ctl_attaches_installer != installer_attached
        || missing_share
        || !ctl_forwards_match(&text, forwards)
        || ctl_graphics_stale(&text, graphics)
}

/// Whether a registration text mentions `path`: separators are normalized
/// (reims-ctl may write either), and case is folded only on a
/// case-insensitive host (Windows). On Linux a case-only difference is a
/// different path and must count as stale.
fn paths_match(registered: &str, actual: &str, case_insensitive: bool) -> bool {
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
fn ctl_graphics_stale(text: &str, graphics: GraphicsMode) -> bool {
    let expected = graphics.ctl_value();
    match ctl_registered_graphics(text) {
        Some(registered) => Some(registered.as_str()) != expected,
        None => graphics == GraphicsMode::SvgaSafe,
    }
}

/// The `graphics = "…"` value of a `reims-ctl` settings file, if present.
fn ctl_registered_graphics(text: &str) -> Option<String> {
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
    use reims_core::prelude::{GraphicsMode, GuestForward, VmConfig};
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
            graphics_supported,
            forwards_supported,
        )
    }

    /// [`plan_argv`] at an explicit root; renders the plan's `OsString`
    /// argv lossily for exact comparisons.
    fn plan_argv_at(
        root: &Path,
        config: &VmConfig,
        mac: &str,
        offline: bool,
        gpu_select: &str,
        graphics_supported: bool,
        forwards_supported: bool,
    ) -> Result<Vec<String>, AppError> {
        super::plan_registration(
            root,
            config,
            mac,
            offline,
            gpu_select,
            super::CreateFlagSupport {
                graphics_supported,
                forwards_supported,
            },
        )
        .map(|plan| {
            plan.argv
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect()
        })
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
    /// `--graphics`, then each `--forward`, then `--gpu`, then
    /// `--installer` last. Tests pass the literal flag values they pin.
    fn expected_create_argv(
        graphics: Option<&str>,
        forward_values: &[&str],
        gpu: Option<&str>,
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
        use super::paths_match;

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
            ctl_registration_stale(&root, "vm1", engine, false, &[], GraphicsMode::Reims),
            "missing registration is stale"
        );

        let dir = ctl_vm_dir(&root, "vm1");
        std::fs::create_dir_all(&dir).expect("ctl vm dir");
        let disk = root.join("vms").join("vm1").join("disk.qcow2");
        std::fs::write(
            dir.join("vm.toml"),
            format!(
                "disk = '{}'\nextra_args = [\"-L\", \"{}\"]\n",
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
            !ctl_registration_stale(&root, "vm1", engine, false, &[], GraphicsMode::Reims),
            "matching registration is fresh"
        );
        assert!(
            ctl_registration_stale(&root, "vm1", engine, true, &[], GraphicsMode::Reims),
            "an attached installer missing from the registration is stale"
        );
        assert!(
            ctl_registration_stale(
                &root,
                "vm1",
                "win64-other-engine",
                false,
                &[],
                GraphicsMode::Reims
            ),
            "an engine switch makes the registration stale"
        );

        let share = root.join("engines").join(engine).join("share").join("qemu");
        std::fs::create_dir_all(&share).expect("share dir");
        std::fs::write(
            dir.join("vm.toml"),
            format!(
                "disk = '{}'\n",
                disk.display().to_string().replace('\\', "/")
            ),
        )
        .expect("vm.toml without share");
        assert!(
            ctl_registration_stale(&root, "vm1", engine, false, &[], GraphicsMode::Reims),
            "a registration that lost its -L share path is stale"
        );

        // A registration holding the configured forwards is fresh for them and
        // stale for any other set, including none.
        std::fs::write(
            dir.join("vm.toml"),
            format!(
                "disk = '{}'\nextra_args = [\"-L\", \"{}\"]\n[network]\n\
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
            !ctl_registration_stale(
                &root,
                "vm1",
                engine,
                false,
                &[GuestForward::smb_lan()],
                GraphicsMode::Reims
            ),
            "a registration holding the configured forward is fresh"
        );
        assert!(
            ctl_registration_stale(&root, "vm1", engine, false, &[], GraphicsMode::Reims),
            "a registration holding a forward the VM no longer asks for is stale"
        );
        assert!(
            ctl_registration_stale(
                &root,
                "vm1",
                engine,
                false,
                &[GuestForward::ssh_loopback()],
                GraphicsMode::Reims
            ),
            "a registration holding a different forward is stale"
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
                forwards_supported: true
            }
        );
        assert_eq!(
            flag_support("usage: create [--graphics <mode>]"),
            CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: false
            }
        );
        assert_eq!(
            flag_support("usage: create [--forward <rule>]"),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: true
            }
        );
        assert_eq!(
            flag_support("usage: create"),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: false
            }
        );
        assert_eq!(
            flag_support(""),
            CreateFlagSupport {
                graphics_supported: false,
                forwards_supported: false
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
        let argv = plan_argv_at(root, &config, "52:54:00:11:22:33", false, "", true, true)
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

    #[test]
    fn a_graphics_change_makes_the_registration_stale() {
        use super::ctl_graphics_stale;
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
}
