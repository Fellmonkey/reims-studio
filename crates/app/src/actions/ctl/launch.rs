//! Free helpers shared by the `reims-ctl` modules: argv builders, pid
//! waiting, the VM directory and the portable command environment.

use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use reims_core::prelude::{ForwardBind, ForwardProtocol, GuestForward};
use reims_engine_mgr::{Tool, tool};

use crate::error::{AppError, AppResult};
use crate::host_setup::set_portable_env;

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
pub(super) fn delete_help_supports_keep_files(help_text: &str) -> bool {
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
pub(super) fn write_vm_launch_log(log: &Path, text: &str) {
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
pub(super) fn ctl_network_mac(text: &str) -> Option<String> {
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
