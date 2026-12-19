//! Per-VM runtime record: the launcher-owned state file
//! (`vms/<name>/runtime.json`) describing the QEMU process a VM was
//! started with, so a restarted launcher can cold-adopt a still-running
//! VM instead of treating it as orphaned.
//!
//! The record is deliberately small: the QEMU pid, the engine that
//! launched it, the guest-bridge port the guest agent was configured
//! with, and the process start time. It is written on a successful
//! start/resume, enriched with the actual bridge port when the guest
//! bridge starts, and removed when the VM stops (with the lazy
//! reconciliation below covering a launcher that died first). Every
//! read-modify-write runs under `runtime.lock`, so the probe's clean-up
//! and the bridge's port update cannot race each other across processes.
//!
//! Adoption is deliberately conservative:
//! - no record: the legacy pidfile probe still decides (VMs started by
//!   an older launcher keep working);
//! - an existing but unreadable (corrupt, or a newer schema) record:
//!   refused and kept, never silently downgraded to the legacy probe;
//! - a record that does not name the pidfile's live process, or whose
//!   start time differs from the OS process creation time (a reused
//!   pid): removed, never adopted;
//! - a record whose engine differs from the engine this launcher would
//!   drive the VM with: refused but kept, so switching the engine back
//!   makes it adoptable again;
//! - a live, matching record: adopted, and its bridge port wins over the
//!   current settings so QEMU's guestfwd (which reconnects to the
//!   recorded port) finds the restarted bridge.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// File name of the runtime record inside `vms/<name>/`, beside
/// `engine.id`, `bridge.token` and the other launcher-owned state.
pub(crate) const RUNTIME_FILE: &str = "runtime.json";

/// Lock file serializing every runtime-record update. It is never
/// deleted: the OS advisory lock lives on the open file, and removing a
/// locked path would let two processes lock different inodes.
const LOCK_FILE: &str = "runtime.lock";

/// Marker written by the previous engine-refusal policy. Never read any
/// more (a one-way refusal stranded the VM when the user switched back);
/// cleaned up with the record it accompanied.
const LEGACY_REFUSAL_FILE: &str = "runtime-refused.json";

/// The record schema this build writes and the only one it adopts. A
/// newer file (another launcher version) is refused and left untouched.
const SCHEMA_VERSION: u32 = 1;

/// Wall-clock seconds the recorded start time and the OS process
/// creation time may differ: the record is written just after QEMU
/// starts, and the two clocks are the same coarse unix seconds.
const START_TIME_TOLERANCE_SECS: u64 = 10;

/// How long one update waits for another process's short critical
/// section before giving up (the section is a couple of file operations).
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// The persisted runtime state of one VM.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct VmRuntimeRecord {
    /// Schema of this record ([`SCHEMA_VERSION`] for files this build
    /// writes).
    pub(crate) schema_version: u32,
    /// QEMU process id, as reims-ctl recorded it in `qemu.pid`.
    pub(crate) pid: u32,
    /// Unix seconds when the QEMU process started (the OS creation time
    /// when known): the identity anchor compared against a reused pid.
    #[serde(default)]
    pub(crate) started_unix: u64,
    /// Guest-bridge port the guest agent was told to use; filled in when
    /// the bridge actually starts, so it is the port the running guest
    /// expects (not whatever settings say later).
    #[serde(default)]
    pub(crate) bridge_port: Option<u16>,
    /// Engine bundle that launched the process.
    #[serde(default)]
    pub(crate) engine_id: String,
}

/// Outcome of probing one VM's runtime record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Adoption {
    /// The record names a live QEMU of the expected engine: adopt it.
    Adopted {
        /// Backdated start instant, from the OS process creation time.
        started_at: Instant,
        /// Bridge port the guest expects, when the bridge ever started.
        bridge_port: Option<u16>,
    },
    /// No record: the caller keeps the legacy pidfile behaviour.
    NoRecord,
    /// A record exists but cannot be trusted (corrupt, newer schema, or
    /// the update lock never became available). It was kept in place and
    /// adoption must be refused: falling back to the pidfile would adopt
    /// exactly what the unreadable record was meant to vouch for.
    Unreadable {
        /// Operator-facing reason for the refusal.
        reason: String,
    },
    /// The record no longer names the live QEMU: it was removed.
    StalePid,
    /// The recorded engine is not the one the caller would drive the VM
    /// with. The record is kept: switching the engine back adopts again.
    EngineMismatch,
}

/// One runtime file as read from disk.
enum RecordFile {
    /// No record at all: the legacy probe owns the decision.
    Missing,
    /// A record of the schema this build understands.
    Current(VmRuntimeRecord),
    /// The file exists but cannot be used (corrupt or another schema).
    Unusable(String),
}

/// Path of one VM's runtime record.
pub(crate) fn runtime_path(root: &Path, name: &str) -> PathBuf {
    root.join("vms").join(name).join(RUNTIME_FILE)
}

/// Path of one VM's runtime-record lock.
fn lock_path(root: &Path, name: &str) -> PathBuf {
    root.join("vms").join(name).join(LOCK_FILE)
}

/// Path of the legacy engine-refusal marker.
fn legacy_refusal_path(root: &Path, name: &str) -> PathBuf {
    root.join("vms").join(name).join(LEGACY_REFUSAL_FILE)
}

/// Reads a VM's runtime file, classifying "no file" separately from
/// "a file this build cannot use".
fn read_record(root: &Path, name: &str) -> RecordFile {
    let path = runtime_path(root, name);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return RecordFile::Missing,
        Err(error) => {
            return RecordFile::Unusable(format!("{} cannot be read: {error}", path.display()));
        }
    };
    match serde_json::from_str::<VmRuntimeRecord>(&text) {
        Ok(record) if record.schema_version == SCHEMA_VERSION => RecordFile::Current(record),
        Ok(record) => RecordFile::Unusable(format!(
            "{} uses schema {} but this launcher understands {SCHEMA_VERSION}",
            path.display(),
            record.schema_version
        )),
        Err(error) => RecordFile::Unusable(format!("{} is corrupt: {error}", path.display())),
    }
}

/// Reads a VM's runtime record when it exists and this build understands
/// it. A corrupt or newer record reads as `None` but is never deleted:
/// [`probe`] refuses adoption for it instead of falling back to the
/// pidfile.
pub(crate) fn load(root: &Path, name: &str) -> Option<VmRuntimeRecord> {
    match read_record(root, name) {
        RecordFile::Current(record) => Some(record),
        RecordFile::Missing | RecordFile::Unusable(_) => None,
    }
}

/// Writes one record atomically (temp + rename, like the other
/// launcher-owned state files). Callers sharing the file with another
/// process must hold the runtime lock (the `record_*` functions do).
pub(crate) fn write(root: &Path, name: &str, record: &VmRuntimeRecord) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(record).map_err(|error| error.to_string())?;
    crate::fsutil::write_atomic(&runtime_path(root, name), &bytes)
        .map_err(|error| error.to_string())
}

/// Acquires the VM's runtime lock, waiting a bounded time.
fn lock_runtime(root: &Path, name: &str) -> Option<crate::fsutil::FileLock> {
    crate::fsutil::FileLock::acquire(&lock_path(root, name), LOCK_WAIT)
        .ok()
        .flatten()
}

/// Runs `f` under the VM's runtime lock; `None` when the lock stayed
/// busy (the caller must then refuse rather than race).
fn with_runtime_lock<T>(root: &Path, name: &str, f: impl FnOnce() -> T) -> Option<T> {
    let lock = lock_runtime(root, name)?;
    let value = f();
    drop(lock);
    Some(value)
}

/// Unix seconds now, saturating where the clock is before the epoch.
fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// When `pid` was created, as unix seconds, when the OS reports it.
pub(crate) fn process_created_unix(pid: u32) -> Option<u64> {
    reims_platform::process_created_at(pid)
        .and_then(|created| created.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs())
}

/// Whether the record's start time agrees with the OS creation time of
/// the process now holding its pid. Unknown on either side (0, or a
/// platform that cannot report creation times) cannot prove a mismatch.
fn start_time_matches(record: &VmRuntimeRecord, created_unix: Option<u64>) -> bool {
    match (record.started_unix, created_unix) {
        (0, _) | (_, None) => true,
        (recorded, Some(created)) => recorded.abs_diff(created) <= START_TIME_TOLERANCE_SECS,
    }
}

/// The backdated [`Instant`] a process created at `created_unix` started
/// at (clamped to now for a clock that runs ahead).
fn started_at_from_unix(created_unix: u64) -> Instant {
    let age = now_unix().saturating_sub(created_unix);
    Instant::now()
        .checked_sub(Duration::from_secs(age))
        .unwrap_or_else(Instant::now)
}

/// The pid reims-ctl just recorded, waiting briefly for the pidfile it
/// writes around QEMU's launch (a successful start returns before the file
/// is guaranteed visible). One second worst case, on a worker thread.
fn wait_for_pidfile(ctl_dir: &Path) -> Option<u32> {
    for _ in 0..20 {
        if let Some(pid) = crate::vm_inventory::pidfile_pid(ctl_dir) {
            return Some(pid);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Writes a fresh runtime record after a successful start/resume: the
/// pid reims-ctl recorded, the engine that launched it, the OS start time
/// (identity for a later probe), and no bridge port yet (the bridge start
/// fills the one it actually binds).
///
/// Best effort by design: a start that already succeeded must not be
/// reported as failed because a bookkeeping file could not be written.
/// With no pidfile there is nothing truthful to record, so the previous
/// record is left alone and adoption falls back to the pidfile.
pub(crate) fn record_started(root: &Path, name: &str, engine_id: &str) {
    let Some(pid) = wait_for_pidfile(&crate::actions::ctl::ctl_vm_dir(root, name)) else {
        return;
    };
    // Anchor on the OS creation time, not "now": a resume writes this after
    // the migration, minutes after QEMU started, and a later probe compares
    // the two. Only a platform without process times falls back to now.
    let started_unix = process_created_unix(pid).unwrap_or_else(now_unix);
    let record = VmRuntimeRecord {
        schema_version: SCHEMA_VERSION,
        pid,
        started_unix,
        bridge_port: None,
        engine_id: engine_id.trim().to_owned(),
    };
    let _ = with_runtime_lock(root, name, || {
        let _ = write(root, name, &record);
        // A fresh start supersedes any legacy engine refusal for this VM.
        let _ = std::fs::remove_file(legacy_refusal_path(root, name));
    });
}

/// Records the guest-bridge port a bridge start actually bound, so a later
/// launcher session binds the same one. Only the record of the QEMU that is
/// running now is touched: a record left from a previous process (pid no
/// longer the pidfile's) is never rewritten from this session's port. The
/// read-modify-write runs under the runtime lock, so a probe cleaning the
/// record between our read and write cannot be undone by a stale write.
pub(crate) fn record_bridge_port(root: &Path, name: &str, port: u16) {
    let _ = with_runtime_lock(root, name, || {
        let Some(mut record) = load(root, name) else {
            return;
        };
        if crate::vm_inventory::pidfile_pid(&crate::actions::ctl::ctl_vm_dir(root, name))
            != Some(record.pid)
        {
            return;
        }
        if record.bridge_port == Some(port) {
            return;
        }
        record.bridge_port = Some(port);
        let _ = write(root, name, &record);
    });
}

/// The guest-bridge port recorded for the VM's running QEMU, when the
/// record is live (its pid is alive, is still the pidfile's pid, and its
/// start time matches) and carries one. The probes are injected so the
/// check is testable without a real QEMU process.
pub(crate) fn recorded_bridge_port_with(
    root: &Path,
    name: &str,
    qemu_alive: &dyn Fn(u32) -> bool,
    process_created_unix: &dyn Fn(u32) -> Option<u64>,
) -> Option<u16> {
    let record = load(root, name)?;
    let port = record.bridge_port.filter(|port| *port != 0)?;
    let pidfile = crate::vm_inventory::pidfile_pid(&crate::actions::ctl::ctl_vm_dir(root, name));
    (pidfile == Some(record.pid)
        && qemu_alive(record.pid)
        && start_time_matches(&record, process_created_unix(record.pid)))
    .then_some(port)
}

/// [`recorded_bridge_port_with`] against the real platform probes.
pub(crate) fn recorded_bridge_port(root: &Path, name: &str) -> Option<u16> {
    recorded_bridge_port_with(
        root,
        name,
        &reims_platform::qemu_process_is_alive,
        &process_created_unix,
    )
}

/// Removes a VM's runtime record (stop, delete, or a reconciled stale
/// one) and any legacy refusal marker beside it. A missing file is the
/// normal case, not an error.
pub(crate) fn clear(root: &Path, name: &str) {
    let _ = with_runtime_lock(root, name, || {
        let _ = std::fs::remove_file(runtime_path(root, name));
        let _ = std::fs::remove_file(legacy_refusal_path(root, name));
    });
}

/// Probes one VM's runtime record before adoption.
///
/// `current_engine` is the engine the caller would drive the VM with now
/// (see the callers' shared `adoption_engine_id` helper). A live pid alone
/// is not enough: the record's pid must be the authoritative `qemu.pid`
/// pid and its start time must match the OS process creation time (a
/// reused pid belongs to another process), and the recorded engine must
/// match. The decision and the clean-up run under the runtime lock so a
/// concurrent bridge-port update sees one state.
pub(crate) fn probe(
    root: &Path,
    name: &str,
    current_engine: Option<&str>,
    qemu_alive: &dyn Fn(u32) -> bool,
    process_created_unix: &dyn Fn(u32) -> Option<u64>,
) -> Adoption {
    if matches!(read_record(root, name), RecordFile::Missing) {
        // Nothing on disk: no lock needed for the legacy decision.
        return Adoption::NoRecord;
    }
    with_runtime_lock(root, name, || {
        probe_locked(root, name, current_engine, qemu_alive, process_created_unix)
    })
    .unwrap_or_else(|| Adoption::Unreadable {
        reason: format!(
            "the runtime record of {name} is locked by another process; refusing unchecked adoption"
        ),
    })
}

/// [`probe`]'s decision, with the runtime lock already held.
fn probe_locked(
    root: &Path,
    name: &str,
    current_engine: Option<&str>,
    qemu_alive: &dyn Fn(u32) -> bool,
    process_created_unix: &dyn Fn(u32) -> Option<u64>,
) -> Adoption {
    let record = match read_record(root, name) {
        RecordFile::Missing => return Adoption::NoRecord,
        RecordFile::Unusable(reason) => return Adoption::Unreadable { reason },
        RecordFile::Current(record) => record,
    };
    let created = process_created_unix(record.pid);
    let pidfile = crate::vm_inventory::pidfile_pid(&crate::actions::ctl::ctl_vm_dir(root, name));
    if !qemu_alive(record.pid)
        || pidfile != Some(record.pid)
        || !start_time_matches(&record, created)
    {
        let _ = std::fs::remove_file(runtime_path(root, name));
        return Adoption::StalePid;
    }
    let current_engine = current_engine.map(str::trim);
    if current_engine != Some(record.engine_id.trim()) {
        // Keep the record: it still describes the live QEMU, and switching
        // the engine back must adopt it again. Its presence also keeps the
        // legacy pidfile path closed meanwhile.
        return Adoption::EngineMismatch;
    }
    Adoption::Adopted {
        started_at: created.map_or_else(Instant::now, started_at_from_unix),
        bridge_port: record.bridge_port.filter(|port| *port != 0),
    }
}

#[cfg(test)]
mod tests;
