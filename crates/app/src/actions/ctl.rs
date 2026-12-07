//! The single entry point for every `reims-ctl` invocation.
//!
//! The launcher never builds its own QEMU command line: the bundled
//! `reims-ctl` owns the authoritative one. This module resolves the binary,
//! exports the portable environment it needs and maps its failures onto
//! [`AppError`] in one place.

use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use reims_core::prelude::{ForwardBind, ForwardProtocol, GuestForward, VmConfig};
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
    pub(crate) fn start(&self, name: &str) -> AppResult<()> {
        self.ensure_bin()?;
        if !ctl_vm_dir(&self.root, name).join("vm.toml").is_file() {
            return Err(AppError::Ctl(String::from(
                "VM is not registered in reims-ctl yet",
            )));
        }
        let output = self
            .output(&["start", name])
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

    /// Whether this engine's `reims-ctl` accepts `--forward`: asked of its own
    /// `create --help`, so a launcher older than the flag, or an engine older
    /// than this launcher, never passes it to a tool that would refuse it.
    fn supports_forwards(&self) -> bool {
        self.ensure_bin().is_ok()
            && self
                .output(&["create", "--help"])
                .is_ok_and(|output| combined(&output).contains("--forward"))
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
        // Refuse before anything is unregistered: an engine too old for
        // `--forward`, or a forwarded host port this host already uses, must
        // not cost the VM its existing registration.
        if !config.forwards.is_empty() {
            if !self.supports_forwards() {
                return Err(AppError::Ctl(String::from(
                    "this engine's reims-ctl has no --forward; update the engine \
                     or remove the forwarded ports from this VM",
                )));
            }
            for forward in &config.forwards {
                check_forward_port_free(forward)?;
            }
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
        let mut command = self.command();
        command
            .arg("create")
            .arg(&config.name)
            .arg("--dir")
            .arg(&ctl_dir)
            .arg("--disk")
            .arg(vm_dir.join("disk.qcow2"))
            .args(["--disk-mode", "in-place"])
            .arg("--opencore")
            .arg(vm_dir.join("OpenCore.qcow2"))
            .args(["--cpus", &config.vcpus.to_string()])
            .args(["--memory", &format!("{}M", config.ram_mib)])
            .arg("--resolution")
            .arg(format!(
                "{}x{}",
                config.resolution.width, config.resolution.height
            ))
            .args([
                "--audio",
                "true",
                "--network",
                if offline {
                    // Upstream: an offline installer must not fetch a second
                    // copy of the release while it installs.
                    "false"
                } else {
                    "true"
                },
            ])
            .arg("--mac")
            .arg(&mac);
        for forward in &config.forwards {
            command.arg("--forward").arg(forward.hostfwd());
        }
        if !gpu_select.trim().is_empty() {
            command.arg("--gpu").arg(gpu_select.trim());
        }
        // Only an attached installer belongs into the registration; after an
        // eject the VM must boot the installed system, not the installer.
        if config.installer_attached {
            command.arg("--installer").arg(vm_dir.join("installer.img"));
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
        if let Ok(raw) = std::fs::read_to_string("/proc/self/loginuid")
            && let Ok(uid) = raw.trim().parse::<u32>()
        {
            return uid;
        }
    }
    0
}

/// `reims-ctl`'s runtime directory on this host, mirroring its `paths`.
fn qmp_runtime_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::temp_dir().join("reims-ctl")
    }
    #[cfg(not(windows))]
    {
        if let Some(runtime) =
            std::env::var_os("XDG_RUNTIME_DIR").filter(|value| Path::new(value).is_absolute())
        {
            return PathBuf::from(runtime).join("reims-ctl");
        }
        let tmp = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        tmp.join(format!("reims-ctl-{}", user_id()))
    }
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
        let own = dir.join(OWN_QMP_SOCKET);
        if own.as_os_str().len() < 100 {
            return own;
        }
        let named = qmp_runtime_dir().join(format!("{name}.qmp"));
        if named.as_os_str().len() <= SOCKET_PATH_MAX {
            return named;
        }
        let hashed = hashed_socket_name(name.as_bytes());
        let in_runtime = qmp_runtime_dir().join(&hashed);
        if in_runtime.as_os_str().len() <= SOCKET_PATH_MAX {
            in_runtime
        } else {
            qmp_short_runtime_dir().join(hashed)
        }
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
) -> bool {
    let toml = ctl_vm_dir(root, name).join("vm.toml");
    let Ok(text) = std::fs::read_to_string(&toml) else {
        return true;
    };
    let normalized = text.replace('\\', "/").to_lowercase();
    let disk = root
        .join("vms")
        .join(name)
        .join("disk.qcow2")
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    let engine = root
        .join("engines")
        .join(engine_id)
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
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
    let missing_share = share.is_dir() && !normalized.contains("share/qemu");
    !normalized.contains(&disk)
        || !normalized.contains(&engine)
        || ctl_attaches_installer != installer_attached
        || missing_share
        || !ctl_forwards_match(&text, forwards)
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
    use reims_core::prelude::GuestForward;
    use reims_engine_mgr::Tool;
    use reims_engine_mgr::tool;
    use std::path::Path;
    use std::process::Command;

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

    #[test]
    fn registration_is_stale_after_a_portable_move_or_engine_switch() {
        let root = std::env::temp_dir().join(format!("reims-ctl-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let engine = "win64-master-test";
        assert!(
            ctl_registration_stale(&root, "vm1", engine, false, &[]),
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
            !ctl_registration_stale(&root, "vm1", engine, false, &[]),
            "matching registration is fresh"
        );
        assert!(
            ctl_registration_stale(&root, "vm1", engine, true, &[]),
            "an attached installer missing from the registration is stale"
        );
        assert!(
            ctl_registration_stale(&root, "vm1", "win64-other-engine", false, &[]),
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
            ctl_registration_stale(&root, "vm1", engine, false, &[]),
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
            !ctl_registration_stale(&root, "vm1", engine, false, &[GuestForward::smb_lan()]),
            "a registration holding the configured forward is fresh"
        );
        assert!(
            ctl_registration_stale(&root, "vm1", engine, false, &[]),
            "a registration holding a forward the VM no longer asks for is stale"
        );
        assert!(
            ctl_registration_stale(&root, "vm1", engine, false, &[GuestForward::ssh_loopback()]),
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

    #[test]
    fn reply_labels_match_the_previous_status_lines() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(CtlReplyKind::Stop.success_label(&tr), "VM stopped");
        assert_eq!(CtlReplyKind::Stop.label(&tr), "VM stop");
        assert_eq!(CtlReplyKind::Status.label(&tr), "VM status");
        assert_eq!(CtlReplyKind::ArmCreate.label(&tr), "arm64 VM");
    }
}
