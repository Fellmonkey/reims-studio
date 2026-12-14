use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::pointer::{button_command, button_event_value, key_event_command};
use super::qmp::qmp_send;

/// How long a held key/button stays down without being touched again.
/// Every `note_down` (a fresh press, or a repeat `key-down` of the same
/// key) re-arms this TTL, so a client holding a modifier and acting on
/// it periodically never trips the sweeper mid-gesture.
const HELD_TTL: Duration = Duration::from_secs(120);

/// Re-arm delay after a release the guest VM actively refused (a QMP
/// `error` reply): the VM is alive, so the release is retried rather
/// than dropped.
const HELD_REARM: Duration = Duration::from_secs(30);

/// Sweeper tick: expired entries are released within one tick of their
/// deadline, so the effective hold is TTL plus at most this interval.
const HELD_SWEEP_INTERVAL: Duration = Duration::from_secs(5);

/// One held input: a guest key qcode or a named pointer button.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum HeldKey {
    Key(String),
    Button(String),
}

impl HeldKey {
    /// The `key:<qcode>` / `button:<name>` spelling the `release`
    /// command and its reports use.
    pub(super) fn label(&self) -> String {
        match self {
            HeldKey::Key(qcode) => format!("key:{qcode}"),
            HeldKey::Button(button) => format!("button:{button}"),
        }
    }
}

/// Ledger state for one held input: which process-local root releases
/// it, the generation a stale sweeper snapshot must match, and the
/// instant after which the sweeper takes over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeldRecord {
    pub(super) root: PathBuf,
    pub(super) generation: u64,
    pub(super) deadline: Instant,
}

/// A snapshot of one ledger entry, the unit the sweeper and `release`
/// work from: `generation` is re-checked before anything is sent, so a
/// snapshot taken before a re-press can never release the new press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeldEntry {
    pub(super) vm: String,
    pub(super) key: HeldKey,
    pub(super) root: PathBuf,
    pub(super) generation: u64,
    pub(super) deadline: Instant,
}

/// The result of one release send, classified for the ledger: a QMP
/// `error` reply (`Operational`) proves the VM is alive and refused —
/// retry later; any connection/settings failure (`Unavailable`) is
/// treated as a dead VM and the record is forgotten (see
/// [`HeldLedger::finish_release`] for the honest limit of that call).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReleaseSendResult {
    Ok,
    Operational(String),
    Unavailable(String),
}

/// What [`HeldLedger::finish_release`] did with one snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReleaseDisposition {
    /// Released and removed from the ledger.
    Released,
    /// The VM could not be reached; the record was forgotten.
    Forgotten,
    /// The VM refused the release; the record was re-armed +30 s.
    Rearmed,
    /// The snapshot generation no longer matches (a newer press owns
    /// the key now, or the entry is already gone): nothing was touched.
    Stale,
}

/// The process-local held-input ledger. Pure map logic over caller
/// supplied `Instant`s so tests drive expiry with a fake clock; the
/// production sweeper feeds it real time.
#[derive(Debug, Default)]
pub(super) struct HeldLedger {
    records: HashMap<(String, HeldKey), HeldRecord>,
}

impl HeldLedger {
    pub(super) fn new() -> Self {
        Self {
            records: HashMap::new(),
        }
    }

    /// Records (or re-records) one press *before* its down event is
    /// sent — the send may never return answers while the key is
    /// already down in the guest, and the sweeper must still know.
    /// Returns the new generation; the deadline re-arms to now + TTL.
    pub(super) fn note_down(&mut self, root: &Path, vm: &str, key: HeldKey, now: Instant) -> u64 {
        let record = self
            .records
            .entry((vm.to_owned(), key))
            .or_insert_with(|| HeldRecord {
                root: root.to_path_buf(),
                generation: 0,
                deadline: now,
            });
        record.root = root.to_path_buf();
        record.generation = record.generation.saturating_add(1);
        record.deadline = now + HELD_TTL;
        record.generation
    }

    /// Drops one entry after a successful explicit key/button up.
    pub(super) fn note_up(&mut self, vm: &str, key: &HeldKey) -> Option<HeldEntry> {
        self.records
            .remove(&(vm.to_owned(), key.clone()))
            .map(|record| HeldEntry {
                vm: vm.to_owned(),
                key: key.clone(),
                root: record.root.clone(),
                generation: record.generation,
                deadline: record.deadline,
            })
    }

    pub(super) fn record(&self, vm: &str, key: &HeldKey) -> Option<&HeldRecord> {
        self.records.get(&(vm.to_owned(), key.clone()))
    }

    /// Snapshots the entries for one VM (`None` = every VM), in a
    /// deterministic `(vm, label)` order so reports and tests are stable.
    pub(super) fn snapshot_held(&self, vm: Option<&str>) -> Vec<HeldEntry> {
        let mut entries: Vec<HeldEntry> = self
            .records
            .iter()
            .filter(|((entry_vm, _), _)| vm.is_none_or(|vm| vm == entry_vm.as_str()))
            .map(|((entry_vm, key), record)| HeldEntry {
                vm: entry_vm.clone(),
                key: key.clone(),
                root: record.root.clone(),
                generation: record.generation,
                deadline: record.deadline,
            })
            .collect();
        entries.sort_by(|left, right| {
            left.vm
                .cmp(&right.vm)
                .then_with(|| left.key.label().cmp(&right.key.label()))
        });
        entries
    }

    /// Snapshots every entry whose deadline has passed at `now`.
    pub(super) fn snapshot_expired(&self, now: Instant) -> Vec<HeldEntry> {
        self.snapshot_held(None)
            .into_iter()
            .filter(|entry| entry.deadline <= now)
            .collect()
    }

    /// Snapshots the entries an explicit `release` targets: all held
    /// for `vm` when `filter` is `None`, else the listed inputs that
    /// are actually held, in the caller's order (duplicates dropped).
    /// A listed-but-not-held input is simply absent — releasing it
    /// again would be a no-op on the guest anyway.
    pub(super) fn snapshot_selected(&self, vm: &str, filter: Option<&[HeldKey]>) -> Vec<HeldEntry> {
        let Some(filter) = filter else {
            return self.snapshot_held(Some(vm));
        };
        let mut seen: Vec<&HeldKey> = Vec::new();
        let mut entries = Vec::new();
        for key in filter {
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            if let Some(record) = self.record(vm, key) {
                entries.push(HeldEntry {
                    vm: vm.to_owned(),
                    key: key.clone(),
                    root: record.root.clone(),
                    generation: record.generation,
                    deadline: record.deadline,
                });
            }
        }
        entries
    }

    /// The generation guard: `true` only while the snapshot still
    /// describes the ledger's current press of this input.
    pub(super) fn should_release(&self, entry: &HeldEntry) -> bool {
        self.record(&entry.vm, &entry.key)
            .is_some_and(|record| record.generation == entry.generation)
    }

    /// Applies one send result to a snapshot taken earlier. The
    /// generation is checked again here: a press that landed while the
    /// send was in flight keeps its record (the sweeper will send a
    /// fresh, harmless extra key-up at its own deadline).
    ///
    /// `Unavailable` forgets the record instead of re-arming forever.
    /// A connection failure cannot be told apart from a dead VM here —
    /// `qmp_send` surfaces both as one error string — so the choice is
    /// deliberate: against a dead VM there is nothing left to release,
    /// and retrying a transient failure against a live VM is traded
    /// for not pinning a corpse's entry in the ledger indefinitely.
    /// The residue (a transient blip on a live VM can leave the guest
    /// key down until reset) is documented in `docs/MCP.md`.
    pub(super) fn finish_release(
        &mut self,
        entry: &HeldEntry,
        now: Instant,
        result: ReleaseSendResult,
    ) -> ReleaseDisposition {
        if !self.should_release(entry) {
            return ReleaseDisposition::Stale;
        }
        match result {
            ReleaseSendResult::Ok => {
                self.records.remove(&(entry.vm.clone(), entry.key.clone()));
                ReleaseDisposition::Released
            }
            ReleaseSendResult::Unavailable(_) => {
                self.records.remove(&(entry.vm.clone(), entry.key.clone()));
                ReleaseDisposition::Forgotten
            }
            ReleaseSendResult::Operational(_) => {
                if let Some(record) = self.record_mut(&entry.vm, &entry.key) {
                    record.deadline = now + HELD_REARM;
                }
                ReleaseDisposition::Rearmed
            }
        }
    }

    fn record_mut(&mut self, vm: &str, key: &HeldKey) -> Option<&mut HeldRecord> {
        self.records.get_mut(&(vm.to_owned(), key.clone()))
    }

    /// Releases one snapshot entry, checking the generation guard
    /// *before* sending: a stale snapshot (superseded by a re-press)
    /// never reaches the guest at all. Test-facing convenience: the
    /// production sweeper applies the same steps lock-by-lock so it
    /// never holds the ledger lock across a QMP round-trip.
    #[cfg(test)]
    pub(super) fn release_entry<F>(
        &mut self,
        entry: &HeldEntry,
        now: Instant,
        send: &mut F,
    ) -> ReleaseDisposition
    where
        F: FnMut(&HeldEntry) -> ReleaseSendResult,
    {
        if !self.should_release(entry) {
            return ReleaseDisposition::Stale;
        }
        let result = send(entry);
        self.finish_release(entry, now, result)
    }

    /// Sweeps every entry expired at `now`, releasing through `send`.
    #[cfg(test)]
    pub(super) fn sweep_expired<F>(
        &mut self,
        now: Instant,
        mut send: F,
    ) -> Vec<(HeldEntry, ReleaseDisposition)>
    where
        F: FnMut(&HeldEntry) -> ReleaseSendResult,
    {
        self.snapshot_expired(now)
            .iter()
            .map(|entry| {
                let disposition = self.release_entry(entry, now, &mut send);
                (entry.clone(), disposition)
            })
            .collect()
    }
}

/// The one process-local ledger. It lives in whichever process
/// executes the input commands — the GUI process on the pipe path, the
/// MCP/`--cli` process itself otherwise — which is why the held
/// commands are `execute` arms: the pipe must deliver them to the
/// process whose ledger (and sweeper) owns the press.
static HELD_LEDGER: OnceLock<Mutex<HeldLedger>> = OnceLock::new();
static HELD_SWEEPER: Once = Once::new();

pub(super) fn lock_held_ledger() -> MutexGuard<'static, HeldLedger> {
    HELD_LEDGER
        .get_or_init(|| Mutex::new(HeldLedger::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Starts the sweeper thread on first use: one tick every
/// [`HELD_SWEEPER_INTERVAL`] releases whatever expired in this process.
/// Detached — a process exits with its threads, and the MCP EOF hook
/// (or the executing process's own death) is covered separately.
fn ensure_held_sweeper() {
    HELD_SWEEPER.call_once(|| {
        let _spawned = std::thread::Builder::new()
            .name(String::from("reims-held-sweeper"))
            .spawn(|| {
                loop {
                    std::thread::sleep(HELD_SWEEP_INTERVAL);
                    sweep_held_expired(Instant::now());
                }
            });
    });
}

pub(super) fn note_down_held(root: &Path, vm: &str, key: HeldKey, now: Instant) -> u64 {
    ensure_held_sweeper();
    lock_held_ledger().note_down(root, vm, key, now)
}

pub(super) fn note_up_held(vm: &str, key: &HeldKey) -> Option<HeldEntry> {
    lock_held_ledger().note_up(vm, key)
}

/// The up command one held entry releases with.
fn up_command_for_key(key: &HeldKey) -> Value {
    match key {
        HeldKey::Key(qcode) => key_event_command(qcode, false),
        // Button names only enter the ledger through `validate_button`.
        HeldKey::Button(button) => {
            button_command(button, false).unwrap_or_else(|_| button_event_value(button, false))
        }
    }
}

/// Sends one release over QMP and classifies the outcome for the
/// ledger: a `QMP error:` reply proves a live VM refused (re-arm and
/// retry); every other failure (connection, settings, closed socket)
/// is `Unavailable` — the VM is treated as gone and the record is
/// forgotten rather than retried forever. See
/// [`HeldLedger::finish_release`].
pub(super) fn send_up_for_entry(entry: &HeldEntry) -> ReleaseSendResult {
    match qmp_send(&entry.root, &entry.vm, &up_command_for_key(&entry.key)) {
        Ok(()) => ReleaseSendResult::Ok,
        Err(error) if error.starts_with("QMP error:") => ReleaseSendResult::Operational(error),
        Err(error) => ReleaseSendResult::Unavailable(error),
    }
}

/// One sweeper pass over the shared ledger with the real clock. The
/// lock is never held across a QMP round-trip: snapshot, re-check the
/// generation guard under the lock, send unlocked, then apply the
/// result under the lock (which re-checks the generation).
fn sweep_held_expired(now: Instant) {
    let snapshots = lock_held_ledger().snapshot_expired(now);
    for entry in snapshots {
        if !lock_held_ledger().should_release(&entry) {
            continue;
        }
        let result = send_up_for_entry(&entry);
        lock_held_ledger().finish_release(&entry, Instant::now(), result);
    }
}

/// Releases every held input this process knows about, best effort —
/// the MCP stdio EOF hook calls it so a cleanly closed local MCP
/// server never leaves guest keys down. On the pipe path the ledger
/// lives in the GUI process, where this is a no-op for the MCP
/// process and the GUI sweeper releases at TTL instead (see
/// `docs/MCP.md`).
pub(crate) fn release_all_local() {
    let snapshots = lock_held_ledger().snapshot_held(None);
    for entry in snapshots {
        if !lock_held_ledger().should_release(&entry) {
            continue;
        }
        let result = send_up_for_entry(&entry);
        lock_held_ledger().finish_release(&entry, Instant::now(), result);
    }
}
