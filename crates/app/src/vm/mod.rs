//! Virtual-machine lifecycle: configuration, creation, provisioning, start and resume.
//!
//! Split by concern into submodules (settings savers, guest
//! artefacts, wizard form, network sessions, lifecycle, creation);
//! this module keeps the liveness/version helpers, the module
//! documentation and the re-exports that preserve every
//! pre-split `crate::vm::*` path.

mod create;
mod form;
mod guest;
mod lifecycle;
mod network;
mod runtime_state;
mod settings;
mod share;

pub(crate) use share::{active_vm_name, drag_out_dir, share_dir};

// Re-exports preserving every pre-split `crate::vm::*` path
// (the crate root and sibling modules name these items there).
pub(crate) use create::*;
pub(crate) use form::*;
pub(crate) use guest::*;
pub(crate) use lifecycle::*;
pub(crate) use network::*;
// The runtime record's names are prefixed at the re-export so they never
// read as generic crate-wide helpers (`clear`, `load`, `probe`).
pub(crate) use runtime_state::{
    Adoption, clear as clear_runtime_record, probe as probe_runtime_record, process_created_unix,
    record_bridge_port as record_runtime_bridge_port, record_started as record_runtime_started,
    recorded_bridge_port_with as recorded_runtime_bridge_port_with,
};
pub(crate) use settings::*;

// Items the tests module reaches as `super::...`: they were private
// items of the pre-split `vm.rs`, visible to its child `tests`.
#[cfg(test)]
use lifecycle::sync_provision_args_with;
#[cfg(test)]
use network::LinuxTapPlan;
#[cfg(test)]
use network::linux_safe_iface_name;

use crate::AppResult;
use crate::CtlClient;
use crate::Message;
use crate::Studio;
use crate::catalog::engine_is_installed;
use crate::constants;
use crate::selected;
use iced::Task;
use reims_core::prelude::{HostArch, HostOs, VmConfig, load_toml};
use std::path::{Path, PathBuf};

// The tests module imports the core contract types through
// `super::` (as it did from the pre-split `vm.rs` imports).
#[cfg(test)]
use reims_core::prelude::GuestForward;

/// Stable label of a graphics mode for records that outlive one build
/// (the suspend identity and the sizing JSON): the serde spelling, never
/// `Debug` output, so a variant rename cannot invalidate a sealed
/// snapshot or change a machine-readable field.
pub(crate) fn graphics_name(graphics: reims_core::contracts::GraphicsMode) -> &'static str {
    use reims_core::contracts::GraphicsMode;
    match graphics {
        GraphicsMode::Reims => "reims",
        GraphicsMode::SvgaSafe => "svga_safe",
        GraphicsMode::Lavapipe => "lavapipe",
    }
}

/// Stable label of a disk controller, like [`graphics_name`]: the serde
/// spelling shared by records and machine-readable output.
pub(crate) fn disk_bus_name(bus: reims_core::contracts::DiskBus) -> &'static str {
    use reims_core::contracts::DiskBus;
    match bus {
        DiskBus::Nvme => "nvme",
        DiskBus::SataLegacy => "sata_legacy",
    }
}

/// Number of configured VMs whose graphics would open a reims-vgpu window.
pub(crate) fn count_windowed_vms(root: &Path) -> usize {
    let Ok(directories) = std::fs::read_dir(root.join("vms")) else {
        return 0;
    };
    directories
        .flatten()
        .filter_map(|entry| load_toml::<VmConfig>(&entry.path().join("vm.toml")).ok())
        .filter(|config| config.graphics != reims_core::contracts::GraphicsMode::SvgaSafe)
        .count()
}

pub(crate) fn tool_version(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    // Bounded like every other host probe: a wedged tool must not
    // stall the caller forever on `--version`.
    let output = reims_platform::run_bounded_output_path(
        path,
        &["--version"],
        crate::output::PROBE_TIMEOUT,
    )?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    })
}

/// Returns true when the selected engine is fully installed and usable.
pub(crate) fn engine_ready(studio: &Studio) -> bool {
    !studio.engine_install.installing
        && selected(studio).is_some_and(|engine| {
            studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str())
                && engine_is_installed(&studio.portable_root, engine)
        })
}

/// Whether the QEMU process named by one VM's own `qemu.pid` is alive:
/// the pidfile-only liveness signal the Machines page and the CLI use per
/// VM name, with no TCP fallback and no global process scan.
pub(crate) fn vm_is_running_for(root: &Path, name: &str) -> bool {
    let vm_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    crate::vm_inventory::pidfile_pid(&vm_dir).is_some_and(reims_platform::qemu_process_is_alive)
}

/// Whether this VM's QEMU process is still alive.
///
/// `reims-ctl` owns the VM and does not expose a TCP QMP port: it starts QEMU
/// with `-qmp unix:<socket>,...` (see [`crate::actions::ctl::qmp_socket_path`])
/// and records the spawned pid in
/// `<vm dir>/qemu.pid`. The pidfile is the VM-specific liveness signal and,
/// when present, the only one consulted. The legacy TCP fallback for engines
/// that still publish QMP on the port from `settings.toml` is a connect-only
/// check on this synchronous path: callers include UI/action handlers
/// (engine update, catalog, snapshots, VM pages), so it must never wait for a
/// QMP greeting. Whether the port actually speaks QMP is decided by the
/// worker probe in [`vm_liveness_nonblocking`]. Replacing a running engine's
/// binaries underneath it would corrupt the session, as upstream's
/// `reims-ctl update` also refuses to do.
pub(crate) fn vm_is_running(studio: &Studio) -> bool {
    #[cfg(test)]
    if let Some(result) = studio.vm.liveness_override {
        return result;
    }
    let vm_dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm.name);
    // The ctl registration (`qemu.pid`) is authoritative: when it exists,
    // liveness is exactly whether that QEMU process is alive. The TCP port
    // is not consulted at all then - whatever listens there is not this VM.
    if let Some(pid) = crate::vm_inventory::pidfile_pid(&vm_dir) {
        return reims_platform::qemu_process_is_alive(pid);
    }
    let Ok(port) = studio.form.qmp_port.trim().parse::<u16>() else {
        return false;
    };
    // A fresh greeting answer is the more truthful liveness (it requires the
    // peer to actually speak QMP and matches what the tick declares); fall
    // back to the cheap connect-only probe only when the cache is cold, so
    // this path never waits for a greeting but never disagrees with the tick
    // while a greeting answer is already in hand.
    match cached_legacy_tcp_answer(port) {
        Some(answer) => answer,
        None => legacy_tcp_connectable(port),
    }
}

/// Whether something accepts connections on the legacy TCP QMP port: the
/// cheap, greeting-free liveness answer for the synchronous
/// [`vm_is_running`] path. The greeting check lives on the worker probe
/// ([`vm_liveness_nonblocking`]) instead, so a port that listens but never
/// speaks QMP cannot block a UI/action caller.
fn legacy_tcp_connectable(port: u16) -> bool {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    crate::qmp::connect_tcp_loopback(address, constants::VM_STATUS_TIMEOUT).is_ok()
}

/// How long one legacy TCP QMP answer is reused: the probe dials and reads
/// a greeting, and one message batch may ask several times.
const LEGACY_TCP_PROBE_TTL: std::time::Duration = std::time::Duration::from_secs(2);

/// One non-blocking liveness answer for the tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LivenessAnswer {
    /// The pidfile names a live process, or the legacy TCP port answered
    /// with QEMU's QMP greeting.
    Running,
    /// The pidfile names a dead process, or the legacy TCP port answered
    /// without a QMP greeting.
    NotRunning,
    /// The legacy TCP probe has no fresh answer yet (first dial, or its
    /// cached answer expired). A probe was spawned at most once; the caller
    /// must neither reset nor count a liveness miss.
    Unknown,
}

/// Latest worker answer for the legacy TCP probe: port, answer, when.
static LEGACY_TCP_ANSWER: std::sync::Mutex<Option<(u16, bool, std::time::Instant)>> =
    std::sync::Mutex::new(None);

/// Whether a legacy TCP probe is already running (one at a time).
static LEGACY_TCP_PROBE_RUNNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Serializes the tests that drive the process-wide legacy TCP probe cache
/// (the in-flight mark and the cached answer are shared across threads).
#[cfg(test)]
pub(crate) static LEGACY_TCP_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The cached legacy TCP answer for `port`, if it is still fresh.
fn cached_legacy_tcp_answer(port: u16) -> Option<bool> {
    let cache = crate::qmp::lock_unpoisoned(&LEGACY_TCP_ANSWER);
    match *cache {
        Some((cached_port, answer, at))
            if cached_port == port && at.elapsed() < LEGACY_TCP_PROBE_TTL =>
        {
            Some(answer)
        }
        _ => None,
    }
}

/// Records one legacy TCP probe answer for `port`.
fn store_legacy_tcp_answer(port: u16, answer: bool) {
    *crate::qmp::lock_unpoisoned(&LEGACY_TCP_ANSWER) =
        Some((port, answer, std::time::Instant::now()));
}

/// Runs one legacy TCP greeting probe and caches its answer (the worker
/// body, also driven directly by tests).
fn probe_legacy_tcp(port: u16) -> bool {
    let answer = crate::qmp::tcp_qmp_answers(port, constants::VM_STATUS_TIMEOUT);
    store_legacy_tcp_answer(port, answer);
    answer
}

/// Runs one greeting probe and caches it, as the worker task would.
#[cfg(test)]
pub(crate) fn probe_legacy_tcp_for_test(port: u16) -> bool {
    probe_legacy_tcp(port)
}

/// Forgets the cached legacy TCP answer and any in-flight mark, as the TTL
/// expiry and an idle probe would (tests drive probe rounds by hand).
#[cfg(test)]
pub(crate) fn reset_legacy_tcp_probe_for_test() {
    LEGACY_TCP_PROBE_RUNNING.store(false, std::sync::atomic::Ordering::Release);
    *crate::qmp::lock_unpoisoned(&LEGACY_TCP_ANSWER) = None;
}

/// Starts the greeting probe on a worker (at most one at a time); its answer
/// lands in [`LEGACY_TCP_ANSWER`] and the task wakes the tick to read it.
fn spawn_legacy_tcp_probe(port: u16) -> Task<Message> {
    use std::sync::atomic::Ordering;

    if LEGACY_TCP_PROBE_RUNNING.swap(true, Ordering::AcqRel) {
        return Task::none();
    }
    Task::perform(
        async move {
            // A panicking worker loses only this probe; the next tick retries.
            tokio::task::spawn_blocking(move || probe_legacy_tcp(port))
                .await
                .unwrap_or(false);
            LEGACY_TCP_PROBE_RUNNING.store(false, Ordering::Release);
            Message::Tick
        },
        std::convert::identity,
    )
}

/// Liveness for one tick without blocking it: the pidfile answer is cheap
/// and final, while the legacy TCP greeting probe runs on a worker and
/// reports back through a `Tick`.
///
/// The answer is tri-state on purpose. An expired cache must read as
/// [`LivenessAnswer::Unknown`], never as "alive": reporting alive there would
/// reset the caller's consecutive-miss counter every [`LEGACY_TCP_PROBE_TTL`]
/// and a dead legacy-TCP VM would flap forever instead of reaching the down
/// verdict. Only a real [`LivenessAnswer::Running`] resets that counter.
pub(crate) fn vm_liveness_nonblocking(studio: &Studio) -> (LivenessAnswer, Task<Message>) {
    #[cfg(test)]
    if let Some(result) = studio.vm.liveness_override {
        let answer = if result {
            LivenessAnswer::Running
        } else {
            LivenessAnswer::NotRunning
        };
        return (answer, Task::none());
    }
    let vm_dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm.name);
    if let Some(pid) = crate::vm_inventory::pidfile_pid(&vm_dir) {
        let answer = if reims_platform::qemu_process_is_alive(pid) {
            LivenessAnswer::Running
        } else {
            LivenessAnswer::NotRunning
        };
        return (answer, Task::none());
    }
    let Ok(port) = studio.form.qmp_port.trim().parse::<u16>() else {
        return (LivenessAnswer::NotRunning, Task::none());
    };
    match cached_legacy_tcp_answer(port) {
        Some(true) => (LivenessAnswer::Running, Task::none()),
        Some(false) => (LivenessAnswer::NotRunning, Task::none()),
        None => (LivenessAnswer::Unknown, spawn_legacy_tcp_probe(port)),
    }
}

/// Path of the QMP socket `reims-ctl` gives this VM's QEMU process.
pub(crate) fn vm_qmp_socket(studio: &Studio) -> PathBuf {
    crate::actions::ctl::qmp_socket_path(&studio.portable_root, &studio.vm.name)
}

/// Whether this build can create arm64 VMs: the bundled `reims-ctl`
/// create-arm path exists only on Linux hosts, independent of the CPU
/// architecture the launcher itself was built for (the engine runs the
/// guest). The settings button, its needs-host note and the ambrosia
/// firmware check all read this one predicate.
pub(crate) fn arm64_vm_supported() -> bool {
    cfg!(target_os = "linux")
}

/// Whether this host can run x86_64 macOS VMs: the engine hands the guest
/// x86_64 hardware, so it needs an x86_64 host. An ARM host can only run
/// arm64 macOS VMs through `reims-ctl`; an x86_64 macOS VM needs an
/// x86_64 host.
pub(crate) fn x86_64_vm_supported() -> bool {
    cfg!(target_arch = "x86_64")
}

/// Refuses the x86_64 VM path when `supported` is false, naming the host
/// the VM needs and the host we are on. The fact is injected so the
/// refusal stays testable on an x86_64 CI host.
fn ensure_x86_64_vm_host(supported: bool) -> Result<(), String> {
    if supported {
        return Ok(());
    }
    Err(format!(
        "x86_64 macOS VMs need an x86_64 host, but this host is {}/{}; on an arm64 host use an arm64 VM through reims-ctl",
        HostOs::current(),
        HostArch::current()
    ))
}

/// Builds the full QEMU invocation, including the environment, for the current VM.
pub(crate) fn render_command(studio: &Studio) -> AppResult<String> {
    CtlClient::for_studio(studio)?.run(crate::actions::ctl::argv::command_args(&studio.vm.name))
}

#[cfg(test)]
mod host_arch_tests {
    use super::{ensure_x86_64_vm_host, x86_64_vm_supported};
    use reims_core::prelude::HostArch;

    /// The x86 VM path is guarded once: an x86_64 host runs x86_64 VMs,
    /// any other host is refused with both sides named (an ARM host uses
    /// reims-ctl's arm64 VM path instead).
    #[test]
    fn x86_64_vm_support_follows_the_host_arch() {
        assert_eq!(x86_64_vm_supported(), cfg!(target_arch = "x86_64"));
        ensure_x86_64_vm_host(true).expect("an x86_64 host runs x86_64 VMs");
        let error = ensure_x86_64_vm_host(false).expect_err("a non-x86_64 host must refuse");
        assert!(error.contains("x86_64"), "{error}");
        assert!(error.contains("reims-ctl"), "{error}");
        assert!(
            error.contains(&HostArch::current().to_string()),
            "the refusal names this host's architecture: {error}"
        );
    }
}

#[cfg(test)]
mod liveness_probe_tests {
    use super::{
        LivenessAnswer, reset_legacy_tcp_probe_for_test, vm_is_running, vm_liveness_nonblocking,
    };
    use std::io::Write;
    use std::net::TcpListener;

    /// The synchronous probe is pidfile-first and connect-only: a silent
    /// listener counts as alive without waiting for a greeting, and a
    /// pidfile naming a dead process wins over any listener.
    #[test]
    fn sync_liveness_is_pidfile_first_and_never_waits_for_a_greeting() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        // A listener that never speaks QMP.
        let silent = TcpListener::bind("127.0.0.1:0").expect("silent listener");
        studio.form.qmp_port = silent.local_addr().expect("address").port().to_string();
        let started = std::time::Instant::now();
        assert!(vm_is_running(&studio), "a connectable legacy port is alive");
        assert!(
            started.elapsed() < crate::constants::VM_STATUS_TIMEOUT,
            "the sync probe must not wait for a QMP greeting"
        );

        // The pidfile is authoritative over the listener.
        let pid_file =
            crate::actions::ctl::ctl_vm_dir(directory.path(), &studio.vm.name).join("qemu.pid");
        std::fs::create_dir_all(pid_file.parent().expect("vm dir")).expect("vm dir");
        std::fs::write(&pid_file, "4294967295").expect("stale pidfile");
        assert!(
            !vm_is_running(&studio),
            "a dead pidfile is not overridden by a listener"
        );
    }

    /// The tick path never blocks and is tri-state: an uncached answer is
    /// Unknown (never "alive"), only a greeting is Running, a bare listener
    /// is NotRunning, one probe runs at a time and the override still wins.
    #[test]
    fn tick_liveness_is_tri_state_and_requires_a_greeting() {
        let _serial = crate::qmp::lock_unpoisoned(&super::LEGACY_TCP_TEST_LOCK);
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        reset_legacy_tcp_probe_for_test();

        // A listener that accepts and closes without a greeting.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bare listener");
        let port = listener.local_addr().expect("address").port();
        studio.form.qmp_port = port.to_string();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            drop(stream);
        });
        let (answer, probe) = vm_liveness_nonblocking(&studio);
        assert_eq!(
            answer,
            LivenessAnswer::Unknown,
            "no fresh answer is not alive"
        );
        assert_eq!(probe.units(), 1, "the TCP probe is spawned as a task");
        let (_, probe) = vm_liveness_nonblocking(&studio);
        assert_eq!(probe.units(), 0, "one probe at a time");
        assert!(
            !super::probe_legacy_tcp_for_test(port),
            "a bare listener is not QMP"
        );
        server.join().expect("server thread");
        let (answer, probe) = vm_liveness_nonblocking(&studio);
        assert_eq!(answer, LivenessAnswer::NotRunning);
        assert_eq!(probe.units(), 0, "the cached answer costs no probe");

        // A port that speaks QMP is Running.
        reset_legacy_tcp_probe_for_test();
        let listener = TcpListener::bind("127.0.0.1:0").expect("qmp listener");
        let port = listener.local_addr().expect("address").port();
        studio.form.qmp_port = port.to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11}}}}\n")
                .expect("greeting");
            stream.flush().expect("flush");
        });
        let (answer, _probe) = vm_liveness_nonblocking(&studio);
        assert_eq!(answer, LivenessAnswer::Unknown);
        assert!(
            super::probe_legacy_tcp_for_test(port),
            "a QMP greeting proves a running VM"
        );
        server.join().expect("server thread");
        let (answer, probe) = vm_liveness_nonblocking(&studio);
        assert_eq!(answer, LivenessAnswer::Running);
        assert_eq!(probe.units(), 0);

        studio.vm.liveness_override = Some(false);
        let (answer, probe) = vm_liveness_nonblocking(&studio);
        assert_eq!(answer, LivenessAnswer::NotRunning, "the test override wins");
        assert_eq!(probe.units(), 0);
        reset_legacy_tcp_probe_for_test();
    }

    /// The synchronous path prefers a fresh cached greeting answer over its
    /// own connect-only probe: only a cold cache falls back to connect-only,
    /// so actions cannot proceed against a VM the tick is about to declare
    /// down.
    #[test]
    fn sync_liveness_prefers_a_fresh_greeting_answer_over_connect_only() {
        let _serial = crate::qmp::lock_unpoisoned(&super::LEGACY_TCP_TEST_LOCK);
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        reset_legacy_tcp_probe_for_test();

        // A listener that accepts but never speaks QMP: connect-only would
        // call it alive, but a greeting probe says not running.
        let silent = TcpListener::bind("127.0.0.1:0").expect("silent listener");
        let port = silent.local_addr().expect("address").port();
        studio.form.qmp_port = port.to_string();
        let server = std::thread::spawn(move || {
            let (_stream, _) = silent.accept().expect("accept");
            // Keep the connection (and the listener) alive long enough for the
            // connect-only assertion below, then drop it.
            std::thread::sleep(std::time::Duration::from_millis(500));
        });

        // A fresh greeting answer exists (not running): the sync path must
        // trust it over its own connect-only probe.
        super::store_legacy_tcp_answer(port, false);
        assert!(
            !vm_is_running(&studio),
            "a fresh greeting 'not running' answer wins over connect-only"
        );
        // The fixture is genuinely connectable, proving the cache, not the
        // TCP connect, drove the decision.
        assert!(
            super::legacy_tcp_connectable(port),
            "fixture listener must be connectable"
        );
        server.join().expect("server thread");
        reset_legacy_tcp_probe_for_test();
    }
}

#[cfg(test)]
mod guest_tools_tests;
#[cfg(test)]
mod tests;
