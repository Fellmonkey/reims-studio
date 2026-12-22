//! Packetbridge sessions for a VM's network mode: the open
//! bridge/relay-listener registry, bridge counters, and the
//! Linux TAP preparation for bridge mode. Split out of `vm.rs`
//! (now `vm/mod.rs`) by concern; the TAP counters and session
//! handling here are byte-for-byte the pre-split code.

use super::create::load_vm_config;
#[cfg(any(target_os = "linux", test))]
use crate::host_setup;
use reims_core::prelude::{NetworkMode, VmConfig, effective_network_config};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// How long an open waits for another lifecycle operation on the same VM
/// (the per-VM `op.lock`) before refusing. The TAP preparation can hold it
/// while an elevation prompt is up, hence the generous bound.
const OP_LOCK_WAIT: Duration = Duration::from_secs(30);

/// How long a close waits for the same lock before falling back to the
/// registry watermark. Deliberately short: a stop of an already-stopped VM
/// must not block behind a start's TAP preparation (or a dismissed
/// elevation prompt), and the watermark below is what actually keeps a
/// superseded open from installing after the close.
const CLOSE_OP_LOCK_WAIT: Duration = Duration::from_secs(2);

/// One VM's open packetbridge endpoints: the main bridge (bridge mode
/// only, Windows capture path) and the management relay (bridge and
/// off modes). On Linux bridge mode there is no `Bridge` at all: the
/// main NIC is a kernel TAP device prepared at open and owned through
/// `linux_tap`/`linux_tap_created` below (always `None`/`false` off
/// Linux).
struct PacketBridgeSession {
    /// Registry generation this session was opened under. A close
    /// carrying an older token must never touch it: a start's failure
    /// path can race a newer start for the same VM.
    generation: u64,
    bridge: Option<reims_packetbridge::Bridge>,
    /// The management relay: it binds the two AF_UNIX listeners the
    /// rendered QEMU management chardevs (`reimstools-out-chardev` /
    /// `reimstools-in-chardev`) connect to as clients before start.
    /// No QEMU object references those chardevs, so the relay forwards
    /// no frames in the current shape; its listeners are still needed
    /// because QEMU aborts the launch when a chardev cannot connect.
    relay: Option<reims_packetbridge::relay::ManagementRelay>,
    /// Windows direct-TAP holder key (the normalized TAP adapter
    /// GUID) when this session's main NIC is a QEMU tap netdev on
    /// that adapter: the TAP driver admits one opener, so the
    /// registry doubles as the exclusivity check for a second VM
    /// naming the same adapter. `None` on every other path.
    windows_tap: Option<String>,
    /// The TAP interface this session prepared for the VM (Linux
    /// bridge mode only).
    linux_tap: Option<String>,
    /// Whether this session created `linux_tap` (a pre-existing TAP
    /// from a crashed launcher is reused and left in place at close).
    linux_tap_created: bool,
}

/// Opaque identity of one successfully opened packetbridge session,
/// returned by [`open_network_session`]. A close compares it with the
/// session's stored generation, so a stale start failure path can never
/// tear down a newer start's listeners.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NetworkSessionToken(u64);

impl PacketBridgeSession {
    fn close(&mut self) {
        if let Some(mut bridge) = self.bridge.take() {
            bridge.close();
        }
        if let Some(mut relay) = self.relay.take() {
            relay.close();
        }
        // Best-effort TAP cleanup, only for a TAP this session created:
        // a manually removed device (or a dismissed elevation prompt)
        // must never fail the VM stop. The shared bridge (`reimsbr0`)
        // is host state and is never torn down here.
        if let Some(tap) = self.linux_tap.take()
            && self.linux_tap_created
        {
            delete_linux_tap(&tap);
        }
        self.linux_tap_created = false;
    }
}

/// Every way a session leaves the registry closes its endpoints: a
/// replaced or forgotten entry (a bug) must leak nothing, not even the
/// Linux TAP device it created. `close` is idempotent (it takes each
/// handle), so an explicit close before the drop is free.
impl Drop for PacketBridgeSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Process-wide registry of open packetbridge sessions, by VM name —
/// the minimal home for `Bridge`/`ManagementRelay` handles that must
/// outlive the start/resume worker threads but die with the VM. Stop
/// paths close through it (see `CtlClient::stop`/`stop_force`); open
/// replaces any previous session for the VM (resume after suspend,
/// restart), so a leftover from a suspend that sealed while the bridge
/// was up is closed here before the new listeners bind the same
/// sockets. A launcher crash while a VM runs leaves the QEMU chardevs
/// pointing at dead sockets — the guest's bridge/off NIC simply has no
/// carrier until the next launcher session reopens the session at the
/// next start; that is the documented MVP limitation.
static NETWORK_SESSIONS: OnceLock<Mutex<HashMap<String, VmNetworkState>>> = OnceLock::new();

/// One VM's registry slot. Slots outlive their session: the closed
/// watermark must still supersede an open that is building when a
/// close runs, so entries are never removed.
#[derive(Default)]
struct VmNetworkState {
    /// Portable root the VM was last opened under: where `op.lock` lives.
    root: PathBuf,
    /// Newest generation an open has claimed for this VM.
    latest_generation: u64,
    /// Every open at or below this generation is superseded: a close
    /// ran after it started. An open that finishes building at or below
    /// the watermark must not install its session.
    closed_through: u64,
    /// The live session, when one is open.
    session: Option<PacketBridgeSession>,
}

/// Source of session generations: process-wide and monotonic, so a token
/// is unique across VMs and can never be mistaken for another open's.
static NEXT_SESSION_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_generation() -> u64 {
    NEXT_SESSION_GENERATION.fetch_add(1, Ordering::Relaxed)
}

fn network_sessions() -> &'static Mutex<HashMap<String, VmNetworkState>> {
    NETWORK_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The registry guard, recovering from a poisoned lock: a panic in one
/// session close must not disable every later close (that would leak
/// listeners). The map is never left half-mutated, so the recovered
/// value is usable.
fn lock_sessions() -> std::sync::MutexGuard<'static, HashMap<String, VmNetworkState>> {
    network_sessions()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The per-VM lifecycle operation lock: one open/close at a time for a
/// VM, across threads and launcher processes.
fn op_lock_path(root: &Path, name: &str) -> PathBuf {
    root.join("vms").join(name).join("op.lock")
}

/// Waits (bounded) for the VM's lifecycle lock with the open-path budget.
fn acquire_op_lock(root: &Path, name: &str) -> Result<crate::fsutil::FileLock, String> {
    acquire_op_lock_with(root, name, OP_LOCK_WAIT)
}

/// [`acquire_op_lock`] under an explicit wait: an open rides out a slow TAP
/// preparation, while a close gives up early and relies on the registry
/// watermark instead of stalling a stop.
fn acquire_op_lock_with(
    root: &Path,
    name: &str,
    wait: Duration,
) -> Result<crate::fsutil::FileLock, String> {
    crate::fsutil::FileLock::acquire(&op_lock_path(root, name), wait)
        .map_err(|error| format!("cannot lock the {name} lifecycle operation: {error}"))?
        .ok_or_else(|| format!("another lifecycle operation for {name} is still running"))
}

/// The close path's lifecycle lock: a short bounded wait. A failed acquire
/// is not printed here (library code has no log sink and the rule keeps
/// console output at the CLI surface); the close still runs because the
/// registry watermark (set under the registry lock) is what supersedes an
/// in-flight open, and the lock only keeps the common case from
/// interleaving at all.
fn close_op_lock(root: &Path, name: &str, wait: Duration) -> Option<crate::fsutil::FileLock> {
    acquire_op_lock_with(root, name, wait).ok()
}

/// Live packetbridge counters for `name` — `(sent, received,
/// dropped, is_tap)` — when a bridge session is open for it (bridge
/// mode, VM started). On the Windows capture path the counters are
/// the bridge hub's frame counts; on Linux there is no hub, so the
/// TAP device's kernel sysfs counters stand in (sent/received are
/// `tx_bytes`/`rx_bytes`, dropped is `rx_dropped + tx_dropped`)
/// and `is_tap` marks the source. The dashboard network card reads
/// these for its status line; `None` means no bridge is up
/// (NAT/off, or the VM is stopped). The registry lock is held only
/// for the counter reads, never across a close (the sysfs reads
/// run after it drops).
pub(crate) fn bridge_stats(name: &str) -> Option<(u64, u64, u64, bool)> {
    let tap = {
        let sessions = lock_sessions();
        let session = sessions.get(name)?.session.as_ref()?;
        if let Some(bridge) = session.bridge.as_ref() {
            let (sent, received) = bridge.stats();
            return Some((sent, received, bridge.dropped(), false));
        }
        if session.windows_tap.is_some() {
            // Direct Windows TAP: QEMU owns the adapter; no hub (and
            // currently no counter source) stands behind it.
            return None;
        }
        session.linux_tap.clone()?
    };
    #[cfg(target_os = "linux")]
    {
        let (sent, received, dropped) = tap_sysfs_stats(&tap)?;
        Some((sent, received, dropped, true))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = tap;
        None
    }
}

/// The sysfs root the Linux TAP counters live under
/// (`/sys/class/net` on a real host; tests pass a fixture tree to
/// [`tap_sysfs_stats_at`] instead).
#[cfg(target_os = "linux")]
const TAP_SYSFS_ROOT: &str = "/sys/class/net";

/// One sysfs counter of `tap` (`file` under
/// `<root>/<tap>/statistics`), parsed from its decimal text. `None`
/// on any read/parse failure (device gone, host without sysfs) —
/// the caller then shows no stats line.
#[cfg(any(target_os = "linux", test))]
fn tap_sysfs_counter_at(root: &Path, tap: &str, file: &str) -> Option<u64> {
    if !linux_safe_iface_name(tap) {
        return None;
    }
    let path = root.join(tap).join("statistics").join(file);
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// `(tx_bytes, rx_bytes, rx_dropped + tx_dropped)` of the Linux TAP
/// device `tap` under `root`, in the `(sent, received, dropped)`
/// order [`bridge_stats`] reports.
#[cfg(any(target_os = "linux", test))]
fn tap_sysfs_stats_at(root: &Path, tap: &str) -> Option<(u64, u64, u64)> {
    let dropped = tap_sysfs_counter_at(root, tap, "rx_dropped")?
        .saturating_add(tap_sysfs_counter_at(root, tap, "tx_dropped")?);
    Some((
        tap_sysfs_counter_at(root, tap, "tx_bytes")?,
        tap_sysfs_counter_at(root, tap, "rx_bytes")?,
        dropped,
    ))
}

/// [`tap_sysfs_stats_at`] under the real `/sys/class/net` root.
#[cfg(target_os = "linux")]
fn tap_sysfs_stats(tap: &str) -> Option<(u64, u64, u64)> {
    tap_sysfs_stats_at(Path::new(TAP_SYSFS_ROOT), tap)
}

/// Closes `name`'s packetbridge session, whichever generation is current.
/// Called by the stop paths in `actions::ctl` once QEMU is gone: it also
/// supersedes an open that is still building, so no listener can be
/// installed after the close has run.
pub(crate) fn close_network_session(name: &str) {
    close_network_session_with_wait(name, CLOSE_OP_LOCK_WAIT);
}

/// [`close_network_session`] under an explicit lifecycle-lock wait (a
/// parameter so tests can prove the short-wait fallback without waiting the
/// production budget).
fn close_network_session_with_wait(name: &str, wait: Duration) {
    let Some(root) = lock_sessions().get(name).map(|state| state.root.clone()) else {
        return;
    };
    // Bounded wait, not a try: a close that skipped the lock could run
    // while another process's open sits between its generation claim and
    // its install, and that opener would then install listeners after the
    // stop. An open that outlives the wait is still superseded by the
    // watermark below - which is why the close proceeds (reported) even
    // when the short wait expires.
    let _op_lock = close_op_lock(&root, name, wait);
    let session = {
        let mut sessions = lock_sessions();
        let Some(state) = sessions.get_mut(name) else {
            return;
        };
        // Every open that started before this close is superseded, even
        // one that has not installed its session yet.
        state.closed_through = state.latest_generation;
        state.session.take()
    };
    // Close outside the registry lock: joining bridge threads must not
    // block other VMs' starts.
    if let Some(mut session) = session {
        session.close();
    }
}

/// Closes `name`'s session only when `token` still names the installed one.
/// The start/resume failure paths call this: an older start's failure
/// must never tear down a newer start's listeners.
///
/// The decision is the session's own generation, not the newest claimed
/// one: a later open that merely claimed a generation and then failed
/// must not keep this token's still-installed session open forever.
pub(crate) fn close_network_session_if(name: &str, token: NetworkSessionToken) {
    let Some(root) = lock_sessions().get(name).map(|state| state.root.clone()) else {
        return;
    };
    // Same short bounded wait and reported fallback as
    // `close_network_session`: the opener must not be able to install
    // between this close's decision and its take, but a stop must not stall
    // on a held lock either.
    let _op_lock = close_op_lock(&root, name, CLOSE_OP_LOCK_WAIT);
    close_session_if_installed(name, token);
}

/// [`close_network_session_if`]'s take-and-close without the lifecycle
/// lock: the caller already holds it (a close) or is the open that claimed
/// it. A no-op when `token`'s session is no longer the installed one, so an
/// older open's cleanup can never tear down a newer session.
fn close_session_if_installed(name: &str, token: NetworkSessionToken) {
    let session = {
        let mut sessions = lock_sessions();
        let Some(state) = sessions.get_mut(name) else {
            return;
        };
        if state.session.as_ref().map(|session| session.generation) != Some(token.0) {
            return;
        }
        // Only this generation is consumed: a newer open that has claimed
        // a generation but not installed yet still survives.
        state.closed_through = state.closed_through.max(token.0);
        state.session.take()
    };
    // Close outside the registry lock: joining bridge threads must not
    // block other VMs' starts.
    if let Some(mut session) = session {
        session.close();
    }
}

/// The generation of `name`'s current session (or of its newest claimed
/// open when nothing is installed, the NAT shape), if the VM has a registry
/// slot. Captured before an attempt so its failure path closes exactly the
/// session that attempt opened (through `close_network_session_if`), never a
/// newer start's.
pub(crate) fn network_session_generation(name: &str) -> Option<NetworkSessionToken> {
    lock_sessions().get(name).map(|state| {
        NetworkSessionToken(
            state
                .session
                .as_ref()
                .map_or(state.latest_generation, |session| session.generation),
        )
    })
}

/// What the direct-TAP start path must do about Windows bridge
/// membership, from the cheap probe's answer.
#[cfg(any(not(target_os = "linux"), test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TapPrepare {
    /// Membership is proven: nothing to do.
    Skip,
    /// Membership is missing or unproven: run the idempotent elevated
    /// prepare.
    Prepare,
}

/// The decision table: only a proven membership skips the prepare.
/// `None` means the probe could not answer (netsh failed, timed out, or
/// the adapter has no row); the prepare is idempotent and re-verifies,
/// so attempting it is strictly better than starting an unbridged TAP
/// with no LAN and no message.
#[cfg(any(not(target_os = "linux"), test))]
pub(super) fn tap_prepare_decision(bridged: Option<bool>) -> TapPrepare {
    match bridged {
        Some(true) => TapPrepare::Skip,
        Some(false) | None => TapPrepare::Prepare,
    }
}

/// Opens `name`'s packetbridge session for `config`'s network mode,
/// replacing any previous one, and returns the token that names it: NAT
/// opens nothing, off binds only the management relay's two listeners,
/// bridge additionally opens the main bridge on the configured uplink
/// (or prepares the kernel TAP on Linux). Listeners bind before QEMU
/// starts, so the guest chardevs can connect as clients; in the current
/// shape no QEMU object references the management chardevs, so the relay
/// forwards no frames and only its bound listeners matter. On Linux
/// bridge mode opens no main-bridge listener at all: it prepares the
/// VM's kernel TAP device on the selected bridge instead (see
/// `prepare_linux_bridge_tap`), and only the relay binds. On Windows a
/// TAP-Windows uplink opens no hub at all (QEMU's tap netdev owns the
/// adapter; this session only records the holder and checks the OS
/// bridge membership). An unavailable capture driver (on Windows hub
/// paths), an unbridged or doubly-held TAP adapter, or a
/// down/wireless/missing uplink (everywhere) is refused here, before
/// QEMU exists.
///
/// Concurrent opens for one VM are serialized by `vms/<name>/op.lock`,
/// and every open claims a generation before it waits: a close that runs
/// meanwhile supersedes it, so a session is never installed after the
/// close that was meant to end it. A failed open leaves no session behind.
pub(super) fn open_network_session(
    root: &Path,
    name: &str,
    config: &VmConfig,
) -> Result<NetworkSessionToken, String> {
    let network = effective_network_config(config);
    // Claim the generation and remember the root before any slow work or
    // waiting: a concurrent close from here on can supersede this open.
    let generation = {
        let mut sessions = lock_sessions();
        let state = sessions.entry(name.to_owned()).or_default();
        state.root = root.to_path_buf();
        state.latest_generation = next_generation();
        state.latest_generation
    };
    let token = NetworkSessionToken(generation);

    // One bring-up per VM at a time, across threads and processes: two
    // starts must not prepare the same TAP or bind the same sockets.
    let _op_lock = acquire_op_lock(root, name)?;

    // A close (or a newer open) that ran while this one waited wins.
    if is_superseded(name, generation) {
        return Err(format!(
            "network session for {name} was closed by a concurrent operation"
        ));
    }
    // Retire the previous session under the lifecycle lock, so its
    // listeners are gone before the new ones bind the same paths.
    if let Some(mut previous) = take_session(name) {
        previous.close();
    }

    if matches!(network.mode, NetworkMode::Nat) {
        return Ok(token);
    }

    let sockets = crate::actions::ctl::network_socket_paths(root, name);
    let mut session = PacketBridgeSession {
        generation,
        bridge: None,
        relay: None,
        windows_tap: None,
        linux_tap: None,
        linux_tap_created: false,
    };
    if matches!(network.mode, NetworkMode::Bridge) {
        // Linux: the main NIC is a kernel TAP device on a host bridge.
        // No capture hub is opened (there is none on Linux by design);
        // preparing the TAP is the whole main-NIC session, and the
        // relay below is shared with every platform.
        #[cfg(target_os = "linux")]
        {
            if network.needs_uplink() {
                return Err(format!(
                    "cannot start bridge networking for {name}: no uplink adapter is configured"
                ));
            }
            let stored_key = network.uplink_guid.as_deref().unwrap_or_default();
            let (tap, created) = prepare_linux_bridge_tap(name, stored_key)?;
            session.linux_tap = Some(tap);
            session.linux_tap_created = created;
        }
        // Windows (and every other non-Linux host): a TAP-Windows
        // uplink renders the direct tap netdev — QEMU opens the TAP
        // adapter itself (by connection alias) and the Windows OS
        // bridge carries frames to the physical adapter, so no
        // capture hub is opened. Every other uplink keeps the
        // packetbridge capture hub. Adapter matching is delegated to
        // the crate's `resolve_by_key` — the single point that keeps
        // stored `"{GUID}"` spellings matching — instead of
        // re-implementing GUID normalization here.
        #[cfg(not(target_os = "linux"))]
        {
            if network.needs_uplink() {
                return Err(format!(
                    "cannot start bridge networking for {name}: no uplink adapter is configured"
                ));
            }
            let stored_key = network.uplink_guid.as_deref().unwrap_or_default();
            if reims_packetbridge::is_tap_adapter_guid(stored_key) {
                // Direct TAP: the alias lookup doubles as the
                // adapter-still-exists check, and the exclusivity
                // check runs at install time (under the registry
                // lock, together with the insert). Bridge membership
                // is created automatically when missing (the elevated
                // netsh prepare, mirroring the Linux TAP prep) — the
                // user never bridges adapters by hand.
                if reims_packetbridge::adapter_alias_for_guid(stored_key).is_none() {
                    return Err(format!(
                        "cannot start bridge networking for {name}: TAP-Windows adapter {stored_key} was not found"
                    ));
                }
                match tap_prepare_decision(crate::host_facts::tap_adapter_bridged()) {
                    TapPrepare::Skip => {}
                    TapPrepare::Prepare => {
                        crate::host_setup::ensure_tap_bridged(stored_key).map_err(|error| {
                            format!(
                                "cannot start bridge networking for {name}: joining the TAP-Windows adapter to the physical adapter failed: {error}"
                            )
                        })?;
                    }
                }
                session.windows_tap = Some(reims_packetbridge::normalize_adapter_key(stored_key));
            } else {
                reims_packetbridge::available().map_err(|error| {
                    format!("cannot start bridge networking for {name}: {error}")
                })?;
                let resolved = reims_packetbridge::resolve_by_key(stored_key).map_err(|error| {
                    format!(
                        "cannot start bridge networking for {name}: uplink adapter {stored_key} was not found or cannot bridge: {error}"
                    )
                })?;
                if resolved.wireless {
                    return Err(format!(
                        "cannot start bridge networking for {name}: {}",
                        reims_packetbridge::WIRELESS_UPLINK_UNSUPPORTED
                    ));
                }
                let mac = reims_packetbridge::parse_mac(&config.mac)
                    .map_err(|error| format!("invalid guest MAC for {name}: {error}"))?;
                let cfg = reims_packetbridge::BridgeConfig::new(
                    sockets.bridge.clone(),
                    mac,
                    resolved.capture_guid,
                    resolved.physical_index,
                );
                session.bridge =
                    Some(reims_packetbridge::Bridge::open(cfg).map_err(|error| {
                        format!("cannot open packetbridge for {name}: {error}")
                    })?);
            }
        }
    }
    // Bridge and off both render the management chardevs, so their
    // listeners must be bound before QEMU starts (a socket chardev
    // whose connect fails aborts the launch). The relay supplies them;
    // since no QEMU object references those chardevs in the current
    // shape, it receives no frames — the guest-bridge portal rides the
    // management netdev's guestfwd instead.
    match reims_packetbridge::relay::ManagementRelay::open(&sockets.mgmt_out, &sockets.mgmt_in) {
        Ok(relay) => session.relay = Some(relay),
        Err(error) => {
            session.close();
            return Err(format!("cannot open management relay for {name}: {error}"));
        }
    }
    install_session(name, session)?;
    // A close can take the just-installed session before this open returns
    // its token, and a newer open can claim the VM: re-check under the
    // registry lock, so a caller never gets a token for a session that is
    // already gone.
    if !installed_session_is_current(name, generation) {
        // This open lost the race after installing, and its caller never
        // receives the token, so this is the last place that can release
        // the listeners/TAP it installed. The token-checked close is a
        // no-op when a newer owner already took the slot.
        close_session_if_installed(name, token);
        return Err(format!(
            "network session for {name} was closed by a concurrent operation"
        ));
    }
    Ok(token)
}

/// Whether `generation` is still the installed session and no close has
/// superseded it. Read under the registry lock, so a close that took the
/// session is always seen, and reusing [`superseded`] keeps this check from
/// drifting from the one an install makes.
fn installed_session_is_current(name: &str, generation: u64) -> bool {
    lock_sessions().get(name).is_some_and(|state| {
        !superseded(state, generation)
            && state
                .session
                .as_ref()
                .is_some_and(|session| session.generation == generation)
    })
}

/// Whether `generation` was overtaken: a newer open claimed the VM, or a
/// close ran after it started. Pure, so every registry decision (install,
/// post-install re-check) uses exactly one spelling under its lock.
fn superseded(state: &VmNetworkState, generation: u64) -> bool {
    state.latest_generation != generation || state.closed_through >= generation
}

/// Whether `generation` was overtaken: a newer open claimed the VM, or a
/// close ran after it started.
fn is_superseded(name: &str, generation: u64) -> bool {
    lock_sessions()
        .get(name)
        .is_none_or(|state| superseded(state, generation))
}

/// Removes the current session from the registry, if any.
fn take_session(name: &str) -> Option<PacketBridgeSession> {
    lock_sessions().get_mut(name)?.session.take()
}

/// Installs `session` as the VM's current one, atomically with the
/// direct-TAP exclusivity check: a second VM naming the same adapter must
/// see this session (or be seen), never both pass a check before either
/// inserts. A session superseded while it was built is closed instead.
fn install_session(name: &str, mut session: PacketBridgeSession) -> Result<(), String> {
    let generation = session.generation;
    let mut sessions = lock_sessions();
    if sessions
        .get(name)
        .is_none_or(|state| superseded(state, generation))
    {
        drop(sessions);
        session.close();
        return Err(format!(
            "network session for {name} was closed by a concurrent operation"
        ));
    }
    let holder = session.windows_tap.clone();
    if let Some(holder) = holder.as_deref()
        && let Some(other) = sessions.iter().find_map(|(other_name, state)| {
            (other_name.as_str() != name
                && state
                    .session
                    .as_ref()
                    .and_then(|other| other.windows_tap.as_deref())
                    == Some(holder))
            .then(|| other_name.clone())
        })
    {
        drop(sessions);
        session.close();
        return Err(format!(
            "cannot start bridge networking for {name}: TAP-Windows adapter {holder} is already in use by {other}"
        ));
    }
    let displaced = sessions
        .entry(name.to_owned())
        .or_default()
        .session
        .replace(session);
    drop(sessions);
    // A displaced session is closed outside the lock (it joins threads).
    if let Some(mut displaced) = displaced {
        displaced.close();
    }
    Ok(())
}

/// Whether `name` is safe to interpolate into an `ip link` command: a
/// kernel interface name (1–15 bytes — `IFNAMSIZ` minus the NUL — of
/// `[A-Za-z0-9_.-]`, never starting with `-`, never `.`/`..`). Anything
/// the shell could read as an option or a separator is refused, so the
/// elevated command strings built below stay inert. Compiled on
/// Linux, where the `ip` commands run, and in tests, which pin the
/// decision on every host.
#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_safe_iface_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && !name.starts_with('-')
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

/// One Linux TAP preparation broken into the exact `ip` steps it needs.
/// Pure data plus rendering, so the command strings are pinned by tests
/// on every host; only [`prepare_linux_bridge_tap`] (Linux-only) runs
/// them. Every field is validated by the builder's callers before the
/// plan exists — the rendering never sanitizes, it interpolates.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LinuxTapPlan {
    pub(super) tap: String,
    pub(super) bridge: String,
    pub(super) uplink: String,
    pub(super) user: String,
    pub(super) create_tap: bool,
    pub(super) attach_uplink: bool,
    pub(super) bridge_up: bool,
    pub(super) attach_tap: bool,
    pub(super) tap_up: bool,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxTapPlan {
    /// The `ip` steps, in execution order: create the TAP owned by the
    /// invoking user, claim the physical uplink for the shared bridge
    /// (once — later starts find it attached), bring the bridge up,
    /// enslave the TAP, bring it up. Steps already in their desired
    /// state are absent, so a warm attach renders an empty plan.
    pub(super) fn commands(&self) -> Vec<String> {
        let mut commands = Vec::new();
        if self.create_tap {
            commands.push(format!(
                "ip tuntap add dev {} mode tap user {}",
                self.tap, self.user
            ));
        }
        if self.attach_uplink {
            commands.push(format!(
                "ip link set {} master {}",
                self.uplink, self.bridge
            ));
        }
        if self.bridge_up {
            commands.push(format!("ip link set {} up", self.bridge));
        }
        if self.attach_tap {
            commands.push(format!("ip link set {} master {}", self.tap, self.bridge));
        }
        if self.tap_up {
            commands.push(format!("ip link set {} up", self.tap));
        }
        commands
    }

    /// The steps as one elevated shell line (`a && b && ...`).
    pub(super) fn shell(&self) -> String {
        self.commands().join(" && ")
    }

    /// The manual equivalent of running the plan, for error messages
    /// when elevation is unavailable or refused. The names in a plan
    /// are validated shell-inert (see [`linux_safe_iface_name`] and
    /// `host_setup::validated_username`), so single-quoting the joined
    /// line cannot break out.
    pub(super) fn manual(&self) -> String {
        format!("pkexec sh -c '{}'", self.shell())
    }
}

/// The pure TAP-preparation decision: given the resolved uplink, the
/// enumerated adapters, this VM's deterministic TAP name derived from
/// `vm_name`, and the raw `$USER` value, the `(plan, created)` the
/// Linux start path must execute — or the refusal detail (without the
/// `cannot start bridge networking for <name>:` prefix the caller
/// adds). No host probing, no spawns, no sysfs: every fact arrives as
/// a parameter, so the missing-bridge / foreign-bridge-port /
/// occupied-TAP-name / invalid-user refusals are testable on every
/// host, not only on Linux. `user_raw` is validated only when the
/// plan actually creates the TAP (the only step that names an owner).
#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_tap_decision(
    vm_name: &str,
    uplink_name: &str,
    uplink_is_bridge: bool,
    uplink_bridge_of: Option<&str>,
    adapters: &[reims_packetbridge::Adapter],
    user_raw: Option<&str>,
) -> Result<(LinuxTapPlan, bool), String> {
    if !linux_safe_iface_name(uplink_name) {
        return Err(format!(
            "uplink interface name {uplink_name:?} is not safe to hand to ip link"
        ));
    }
    let by_key = |key: &str| adapters.iter().find(|adapter| adapter.key == key);

    let (bridge, attach_uplink, bridge_up) = if uplink_is_bridge {
        let up = by_key(uplink_name).is_some_and(|adapter| adapter.status != "Up");
        (uplink_name.to_owned(), false, up)
    } else {
        let bridge_name = reims_packetbridge::LINUX_DEFAULT_BRIDGE;
        let Some(bridge_adapter) = by_key(bridge_name) else {
            return Err(format!(
                "bridge {bridge_name} does not exist: apply the bridge-prepare Doctor \
                 fix or run: sudo ip link add name {bridge_name} type bridge && \
                 sudo ip link set {bridge_name} up"
            ));
        };
        if !bridge_adapter.is_bridge {
            return Err(format!(
                "interface {bridge_name} exists but is not a bridge; remove it or \
                 pick a bridge interface as the uplink adapter"
            ));
        }
        match uplink_bridge_of {
            Some(member) if member == bridge_name => {
                (bridge_name.to_owned(), false, bridge_adapter.status != "Up")
            }
            Some(other) => {
                return Err(format!(
                    "uplink {uplink_name} is already a port of bridge {other}: pick {other} as \
                     the uplink adapter instead of moving it"
                ));
            }
            None => (bridge_name.to_owned(), true, bridge_adapter.status != "Up"),
        }
    };
    if !linux_safe_iface_name(&bridge) {
        return Err(format!(
            "bridge interface name {bridge:?} is not safe to hand to ip link"
        ));
    }

    let tap = reims_packetbridge::tap_ifname_for(vm_name);
    let (create_tap, attach_tap, tap_up, created) = match by_key(&tap) {
        Some(existing) => {
            if existing.loopback || existing.wireless || existing.is_bridge {
                return Err(format!(
                    "interface {tap} already exists and is not a free TAP name \
                     (loopback={}, wireless={}, bridge={}); refusing to claim it",
                    existing.loopback, existing.wireless, existing.is_bridge
                ));
            }
            (
                false,
                existing.bridge_of.as_deref() != Some(bridge.as_str()),
                existing.status != "Up",
                false,
            )
        }
        None => (true, true, true, true),
    };

    // The TAP must be owned by the invoking user so QEMU (same user)
    // can open it; the name is only interpolated into the create step,
    // and only validated names ever reach the elevated shell.
    let user = if create_tap {
        host_setup::validated_username(user_raw).ok_or_else(|| {
            format!(
                "no validated user name ($USER) to own the TAP device; run manually: \
                 sudo ip tuntap add dev {tap} mode tap user <your-user-name> && \
                 sudo ip link set {tap} master {bridge} && sudo ip link set {tap} up"
            )
        })?
    } else {
        String::new()
    };

    Ok((
        LinuxTapPlan {
            tap,
            bridge,
            uplink: uplink_name.to_owned(),
            user,
            create_tap,
            attach_uplink,
            bridge_up,
            attach_tap,
            tap_up,
        },
        created,
    ))
}

/// Runs one elevated shell line through the desktop privilege helper
/// (`pkexec`, falling back to `sudo` — the `host_setup::apply` pattern),
/// bounded so a dismissed prompt cannot hang the start worker forever.
///
/// # Errors
///
/// Returns the helper's failure detail (empty output, spawn failure, or
/// the 300 s bound) for the caller to wrap with the manual command.
#[cfg(target_os = "linux")]
fn run_linux_pkexec(shell: &str) -> Result<(), String> {
    let helper = reims_platform::elevation_helper();
    let output = reims_platform::run_bounded_output_path(
        Path::new(helper),
        &["sh", "-c", shell],
        std::time::Duration::from_secs(300),
    )
    .ok_or_else(|| format!("{helper} did not answer within 300 seconds"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(crate::output::detail(&output))
    }
}

/// Deletes a TAP device this session created, elevated and best-effort:
/// every failure (already gone, prompt dismissed, timeout) is ignored —
/// a stale TAP is reused by the next start's deterministic name, while
/// a failed VM stop would be the worse outcome. Linux only: off Linux
/// no session ever carries a `linux_tap`, and running the elevated
/// `ip` shell there would be nonsense (the platform's Windows
/// elevation helper is the latent `sudo` fallback), so the body is a
/// no-op everywhere else.
fn delete_linux_tap(tap: &str) {
    #[cfg(target_os = "linux")]
    {
        if !linux_safe_iface_name(tap) {
            return;
        }
        let helper = reims_platform::elevation_helper();
        let shell = format!("ip link del dev {tap}");
        let _ = reims_platform::run_bounded_output_path(
            Path::new(helper),
            &["sh", "-c", &shell],
            std::time::Duration::from_secs(60),
        );
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = tap;
    }
}

/// Prepares the kernel TAP device for `name`'s Linux bridge mode and
/// returns `(tap_ifname, created)`: the deterministic per-VM TAP name
/// (see `reims_packetbridge::tap_ifname_for`) and whether this call
/// created it (only then does the session delete it at close).
///
/// Steps, each refused before QEMU exists with the manual command in
/// the sentence: the TAP prerequisites (iproute2 + `/dev/net/tun`), the
/// stored uplink resolved by key through the packetbridge crate
/// (wireless/loopback/down/missing already refused there), then —
/// only when something is not already in its desired state — one
/// elevated `ip` sequence: create the TAP owned by the invoking user,
/// enslave the selected physical uplink to the shared `reimsbr0`
/// bridge (once, when it is not a port of any bridge; a port of a
/// *different* bridge is refused instead of being silently moved),
/// bring the bridge up, enslave the TAP, bring it up. When the
/// selected uplink is itself a bridge the TAP joins that bridge and
/// `reimsbr0` is never touched. A missing `reimsbr0` refuses with the
/// Doctor `bridge-prepare` fix named — creating host bridges is a
/// Doctor action, not a silent start side effect; attaching the
/// *chosen uplink* to the existing bridge at start is the one
/// documented exception (it is the VM's own selection taking effect).
#[cfg(target_os = "linux")]
fn prepare_linux_bridge_tap(name: &str, stored_key: &str) -> Result<(String, bool), String> {
    let fail = |detail: String| format!("cannot start bridge networking for {name}: {detail}");

    let prerequisites = reims_packetbridge::linux_prerequisites();
    if !prerequisites.is_ready() {
        return Err(fail(format!(
            "Linux TAP bridge prerequisites are missing: {}. Install iproute2 and \
             load the tun module (modprobe tun).",
            prerequisites.missing().join(", ")
        )));
    }
    let resolved = reims_packetbridge::resolve_by_key(stored_key).map_err(|error| {
        fail(format!(
            "uplink adapter {stored_key} was not found or cannot bridge: {error}"
        ))
    })?;
    let adapters = reims_packetbridge::list_adapters()
        .map_err(|error| fail(format!("cannot enumerate network adapters: {error}")))?;
    let user_raw = std::env::var("USER").ok();
    // The bridge/tap plan itself is the pure decision in
    // `linux_tap_decision` (host-probed facts in, plan or refusal
    // detail out); this wrapper only adds the name prefix and runs
    // the elevated shell when the plan is not already satisfied.
    let (plan, created) = linux_tap_decision(
        name,
        &resolved.name,
        resolved.is_bridge,
        resolved.bridge_of.as_deref(),
        &adapters,
        user_raw.as_deref(),
    )
    .map_err(fail)?;
    let shell = plan.shell();
    if !shell.is_empty() {
        run_linux_pkexec(&shell).map_err(|detail| {
            fail(format!(
                "preparing the TAP device failed ({detail}); run manually: {}",
                plan.manual()
            ))
        })?;
    }
    Ok((plan.tap.clone(), created))
}

/// Mints a management MAC for `config` when its network mode needs one
/// (bridge/off) and it has none yet: a locally administered
/// `52:54:00:xx:xx:xx` unlike the guest's main MAC and every address in
/// `taken` (case-insensitive). Pure apart from the randomness, so the
/// VM-settings setter can use it with the addresses it knows; the
/// start path passes every sibling VM's MACs (see
/// [`ensure_network_mgmt_mac`]). NAT configs and configs that already
/// carry a management MAC are left untouched.
///
/// The draw itself is the canonical clone generator
/// ([`crate::vm_clone::generate_unique_mac`], byte-injected here with
/// `rand`): it spells uppercase hex, so a MAC minted here lands in
/// `vm.toml` uppercase where this function used to write lowercase.
/// The contract validator accepts either case (`is_hex_id` covers
/// `a-fA-F`) and every comparison of stored MACs is case-insensitive,
/// so the spelling change is inert.
pub(crate) fn enable_bridge_mac(config: &mut VmConfig, taken: &[String]) {
    let mut network = effective_network_config(config);
    if matches!(network.mode, NetworkMode::Nat) || network.mgmt_mac.is_some() {
        return;
    }
    let mut taken: Vec<String> = taken.to_vec();
    taken.push(config.mac.clone());
    loop {
        if let Some(mac) =
            crate::vm_clone::generate_unique_mac(&taken, &mut || rand::random::<u8>())
        {
            network.mgmt_mac = Some(mac);
            break;
        }
    }
    config.set_network_config(network);
}

/// Every saved MAC a freshly minted management MAC must avoid: each
/// sibling VM's main and management address, read best-effort from
/// `vms/*/vm.toml` (the list [`enable_bridge_mac`] takes on the settings
/// save and the start path).
pub(crate) fn sibling_macs(root: &Path) -> Vec<String> {
    let mut taken = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("vms")) {
        for entry in entries.flatten() {
            let Some(sibling) = load_vm_config(root, &entry.file_name().to_string_lossy()) else {
                continue;
            };
            let sibling_mgmt = effective_network_config(&sibling).mgmt_mac;
            taken.push(sibling.mac);
            if let Some(mac) = sibling_mgmt {
                taken.push(mac);
            }
        }
    }
    taken
}

/// Ensures `config` (one VM under `root`) carries a management MAC when
/// its mode needs one, minting and persisting it on first use. The
/// taken-list is every sibling VM's main and management MAC, read
/// best-effort from `vms/*/vm.toml` inside the config lock. Nothing is
/// written when the mode is NAT or a MAC already exists.
pub(super) fn ensure_network_mgmt_mac(
    root: &Path,
    name: &str,
    config: &mut VmConfig,
) -> Result<(), String> {
    let network = effective_network_config(config);
    if matches!(network.mode, NetworkMode::Nat) || network.mgmt_mac.is_some() {
        return Ok(());
    }
    // The mode/MAC decision and the taken-list run on the locked fresh
    // read: a concurrent save may have minted the MAC or switched the mode
    // since the caller's read.
    let (saved, _) = super::settings::update_vm_config(root, name, |saved| {
        let network = effective_network_config(saved);
        if matches!(network.mode, NetworkMode::Nat) || network.mgmt_mac.is_some() {
            return Ok(None);
        }
        let mut taken = sibling_macs(root);
        taken.push(saved.mac.clone());
        enable_bridge_mac(saved, &taken);
        Ok(Some(()))
    })
    .map_err(|error| error.to_string())?;
    *config = saved;
    Ok(())
}

#[cfg(test)]
mod tests;

/// Inline registry tests for the open's post-install cleanup: the main
/// suite lives in `tests.rs`, these pin the token-checked close that
/// `open_network_session`'s error path runs.
#[cfg(test)]
mod superseded_open_tests {
    use super::{
        NetworkSessionToken, PacketBridgeSession, VmNetworkState, close_session_if_installed,
        lock_sessions,
    };
    use std::path::PathBuf;

    fn fake_session(generation: u64) -> PacketBridgeSession {
        PacketBridgeSession {
            generation,
            bridge: None,
            relay: None,
            windows_tap: None,
            linux_tap: None,
            linux_tap_created: false,
        }
    }

    fn install_state(name: &str, latest_generation: u64, session_generation: u64) {
        lock_sessions().insert(
            name.to_owned(),
            VmNetworkState {
                root: PathBuf::from("unused"),
                latest_generation,
                closed_through: 0,
                session: Some(fake_session(session_generation)),
            },
        );
    }

    /// An open that installed its session and then lost to a newer claim
    /// must close that session before returning Err: its caller never gets
    /// the token, so nothing else would release the listeners.
    #[test]
    fn a_superseded_open_closes_the_session_it_installed() {
        let name = "inline-superseded-open-closes";
        install_state(name, 9, 5);

        close_session_if_installed(name, NetworkSessionToken(5));

        {
            let sessions = lock_sessions();
            let state = sessions.get(name).expect("the slot survives");
            assert!(state.session.is_none(), "the superseded session is closed");
            assert_eq!(
                state.closed_through, 5,
                "only the open's generation is consumed"
            );
            assert_eq!(state.latest_generation, 9, "the newer open survives");
        }
        lock_sessions().remove(name);
    }

    /// The same cleanup is a no-op once the newer open installed its own
    /// session: an older open must never tear down its successor.
    #[test]
    fn a_superseded_open_keeps_the_newer_session() {
        let name = "inline-superseded-open-keeps-newer";
        install_state(name, 9, 9);

        close_session_if_installed(name, NetworkSessionToken(5));

        let generation = lock_sessions()
            .get(name)
            .and_then(|state| state.session.as_ref())
            .map(|session| session.generation);
        assert_eq!(generation, Some(9), "the newer session survives");
        lock_sessions().remove(name);
    }
}
