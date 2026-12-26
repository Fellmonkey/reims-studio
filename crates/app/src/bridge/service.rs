//! Persistent headless guest bridge daemon for CLI-started VMs.
//!
//! A `--cli` command exits immediately after finishing, so a listener owned
//! by its thread would die with it. This module runs the same loopback bridge
//! as the GUI in a detached launcher process (`--serve-bridge`), one per
//! running VM, with an OS file lock so only one daemon owns a VM at a time.
//! It exits when the VM stops, when a stop marker appears, or when a GUI
//! instance appears and takes over the VM's port.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::fsutil::FileLock;

/// Lock file held for the whole life of one VM's daemon.
const LOCK_FILE: &str = "bridge-daemon.lock";
/// Marker written by `stop_for_vm` to ask the daemon to release its listener.
const STOP_FILE: &str = "bridge-daemon.stop";
/// Best-effort log of daemon startup/exit errors (no console on Windows).
const LOG_FILE: &str = "bridge-daemon.log";
/// How long `ensure_for_vm` waits for `/health` after spawning.
const HEALTH_WAIT: Duration = Duration::from_secs(5);
/// Poll cadence of the daemon's liveness/handoff loop.
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Grace period before QEMU liveness can end a freshly started daemon.
const STARTUP_GRACE: Duration = Duration::from_secs(10);

/// Outcome of asking for a VM's persistent headless bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServiceStatus {
    /// A new daemon process was spawned and answered `/health`.
    Started,
    /// A daemon already holds the VM's lock and is serving.
    AlreadyRunning,
}

fn daemon_dir(root: &Path, vm_name: &str) -> PathBuf {
    root.join("vms").join(vm_name)
}

fn lock_path(root: &Path, vm_name: &str) -> PathBuf {
    daemon_dir(root, vm_name).join(LOCK_FILE)
}

fn stop_path(root: &Path, vm_name: &str) -> PathBuf {
    daemon_dir(root, vm_name).join(STOP_FILE)
}

fn log_path(root: &Path, vm_name: &str) -> PathBuf {
    daemon_dir(root, vm_name).join(LOG_FILE)
}

fn log(root: &Path, vm_name: &str, message: &str) {
    let path = log_path(root, vm_name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| {
            use std::io::Write as _;
            writeln!(file, "{message}")
        });
}

fn healthy(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(400),
    )
    .is_ok()
}

/// Ensures a persistent headless bridge is serving `vm_name` on `port`.
///
/// Best-effort by design: the VM is already running when this is called, so
/// a bind/spawn failure is reported for honesty (and logged beside the VM)
/// instead of turning a successful `vm start` into a false failure.
pub(crate) fn ensure_for_vm(
    root: &Path,
    vm_name: &str,
    port: u16,
) -> Result<ServiceStatus, String> {
    match FileLock::try_acquire(&lock_path(root, vm_name)) {
        Err(error) => return Err(format!("cannot open the bridge daemon lock: {error}")),
        Ok(None) => {
            return if healthy(port) {
                Ok(ServiceStatus::AlreadyRunning)
            } else {
                Err(format!(
                    "another process holds {vm_name}'s bridge daemon lock, \
                     but nothing answers on 127.0.0.1:{port}"
                ))
            };
        }
        Ok(Some(lock)) => {
            // Release our probe lock before spawning: the daemon must be able
            // to acquire it. A concurrent second spawn simply loses the lock
            // race and exits; the winner serves.
            drop(lock);
        }
    }
    let _ = std::fs::remove_file(stop_path(root, vm_name));
    spawn_daemon(root, vm_name, port)?;
    let deadline = Instant::now() + HEALTH_WAIT;
    while Instant::now() < deadline {
        if healthy(port) {
            return Ok(ServiceStatus::Started);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Err(format!(
        "the headless bridge daemon did not become ready on 127.0.0.1:{port}; \
         see {}",
        log_path(root, vm_name).display()
    ))
}

/// Spawns one detached launcher process in `--serve-bridge` mode.
fn spawn_daemon(root: &Path, vm_name: &str, port: u16) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("cannot locate the launcher executable: {error}"))?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("--serve-bridge")
        .arg(vm_name)
        .arg("--port")
        .arg(port.to_string())
        .env("REIMS_PORTABLE_DIR", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW:
        // never hold the caller's console or flash a window on Windows.
        command.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("cannot start the headless bridge daemon: {error}"))
}

/// Asks `vm_name`'s daemon to exit and release its listener.
///
/// Idempotent and synchronous in effect (the daemon polls the marker every
/// 500 ms), so a fast `vm restart` can bind the port again.
pub(crate) fn stop_for_vm(root: &Path, vm_name: &str) {
    let path = stop_path(root, vm_name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = crate::fsutil::write_atomic_private(&path, b"1\n");
}

/// The daemon's main loop: own the lock, serve one VM's bridge, exit on stop,
/// GUI handoff or VM shutdown.
pub(crate) fn run_service(root: &Path, vm_name: &str, port: u16) -> i32 {
    let lock = match FileLock::acquire(&lock_path(root, vm_name), Duration::from_secs(2)) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            log(root, vm_name, "another bridge daemon already owns this VM");
            return 0;
        }
        Err(error) => {
            log(
                root,
                vm_name,
                &format!("cannot acquire the daemon lock: {error}"),
            );
            return 1;
        }
    };
    let _ = std::fs::remove_file(stop_path(root, vm_name));
    let vm_dir = daemon_dir(root, vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let install_secret = (!token.is_empty()).then(|| crate::bridge::install_secret(&token));
    let mut params = crate::bridge::config::params_from_config(root, vm_name, port, install_secret);
    params.drag_in = None;
    let bridge = match crate::bridge::config::build(&params)
        .map(|setup| crate::bridge::HeadlessBridge::from_config(setup.config, port))
    {
        Ok(bridge) => bridge,
        Err(error) => {
            log(
                root,
                vm_name,
                &format!("cannot start the headless bridge: {error}"),
            );
            return 1;
        }
    };
    crate::vm::record_runtime_bridge_port(root, vm_name, port);
    log(
        root,
        vm_name,
        &format!("headless bridge listening on {port}"),
    );
    let started = Instant::now();
    loop {
        if stop_path(root, vm_name).exists() {
            log(root, vm_name, "stop marker observed; exiting");
            break;
        }
        if crate::pipe_proto::try_ping_existing(root) {
            log(root, vm_name, "GUI took over; yielding the bridge port");
            break;
        }
        if started.elapsed() > STARTUP_GRACE && !crate::vm::vm_is_running_for(root, vm_name) {
            log(root, vm_name, "VM stopped; exiting");
            break;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    drop(bridge);
    let _ = std::fs::remove_file(stop_path(root, vm_name));
    drop(lock);
    0
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod service_tests;
