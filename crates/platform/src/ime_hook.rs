//! Windows IME bridge hook: a `WH_KEYBOARD_LL` hook that intercepts
//! only `VK_PACKET` (`SendInput(KEYEVENTF_UNICODE)`) events aimed at
//! the running guest window and hands their code units to a coalescer
//! worker ([`crate::ime_coalesce`]), which forwards finished phrases
//! to the app.
//!
//! Port of Reims-Go `internal/host/ime_hook_windows.go`'s mechanics
//! (dedicated message-pump thread, `PeekMessageW` queue creation,
//! `PostThreadMessageW(WM_QUIT)` shutdown), adapted to this crate's
//! shapes: one target pid instead of a target map, a plain
//! `Sender<String>` for finished phrases, and explicit
//! enabled/target/agent atomics the app drives from its tick.
//!
//! Only the `vkCode` field of each key event is ever read, and only
//! to recognize `VK_PACKET`; the `scanCode` (the UTF-16 unit) is read
//! after the foreground match succeeds. Ordinary physical typing —
//! including passwords and browser input — arrives as ordinary
//! virtual-key codes, never as `VK_PACKET`, and falls straight
//! through `CallNextHookEx` unread beyond that one comparison.
//!
//! Off Windows [`ImeHookHandle::start`] is an honest no-op stub: the
//! handle never reports active and never delivers text.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
#[cfg(any(windows, test))]
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Env switch for the probe log (`REIMS_STUDIO_IME_PROBE=1`).
const PROBE_ENV: &str = "REIMS_STUDIO_IME_PROBE";
/// Env override for the probe log path.
const PROBE_LOG_ENV: &str = "REIMS_STUDIO_IME_PROBE_LOG";
/// Minimum gap between probe-log appends.
const PROBE_MIN_INTERVAL: Duration = Duration::from_secs(2);
/// Bounded code-unit channel between the hook callback and the
/// coalescer worker; a full channel drops the unit (the keystroke is
/// still suppressed, so nothing reaches the guest window twice).
#[cfg(windows)]
const UNIT_CHANNEL_CAPACITY: usize = 512;
/// Coalescer flush timer: a phrase is emitted this long after the
/// last code unit of a burst (mirrors the Go coalescer's 40 ms).
#[cfg(any(windows, test))]
const COALESCE_FLUSH_DELAY: Duration = Duration::from_millis(40);

/// Whether a `VK_PACKET` event for foreground pid `foreground_pid`
/// belongs to the bridge target. `target_pid == 0` (no target set)
/// never matches. Pure so the hook callback's gate is testable
/// without a desktop.
#[cfg(any(windows, test))]
pub(crate) fn foreground_match(target_pid: u32, foreground_pid: u32) -> bool {
    target_pid != 0 && target_pid == foreground_pid
}

/// One event travelling hook callback → coalescer worker → app
/// dispatcher. `Unit` exists only on the hook→coalescer leg (the
/// coalescer consumes it), `Phrase` only on the coalescer→dispatcher
/// leg (the hook never produces it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeHookEvent {
    /// One synthesized UTF-16 code unit addressed at pid `u32`.
    Unit(u32, u16),
    /// A coalesced phrase for the dispatcher.
    Phrase(String),
}

/// One counter set for the IME probe/spike instrumentation.
///
/// Counters are plain numbers only — this type has no way to carry
/// typed text, and the probe log line built from it
/// ([`format_probe_line`]) therefore cannot contain input content.
/// Counting itself is unconditional (seven counters); file output is
/// gated on `PROBE_ENV` and throttled. The four state mirrors
/// (`installed`/`enabled`/`agent_active`/`target_pid`) are not
/// counters: the Windows hook stores a copy beside each of its own
/// gate atomics so a snapshot taken from the coalescer or the app
/// dispatcher — which hold only this struct — still reports the
/// state at write time.
#[derive(Debug, Default)]
pub struct ImeProbeCounters {
    /// `VK_PACKET` key events the callback saw.
    pub vk_packet_seen: AtomicU64,
    /// Events whose foreground pid matched the target.
    pub foreground_match: AtomicU64,
    /// Events suppressed (returned 1) instead of reaching the guest
    /// window.
    pub suppressed: AtomicU64,
    /// Phrases the coalescer flushed.
    pub coalesce_flushes: AtomicU64,
    /// Runes inside flushed phrases.
    pub runes_total: AtomicU64,
    /// Phrases the app dispatcher posted to `/input/type`.
    pub dispatcher_posts: AtomicU64,
    /// Phrases the app dispatcher dropped (transport/gate failures).
    pub dispatcher_drops: AtomicU64,
    /// Mirror of the hook's installed gate (see the type docs).
    pub installed: AtomicBool,
    /// Mirror of the hook's enabled gate.
    pub enabled: AtomicBool,
    /// Mirror of the hook's guest-agent-active gate.
    pub agent_active: AtomicBool,
    /// Mirror of the hook's target QEMU pid (0 = none).
    pub target_pid: AtomicU32,
    /// Last probe-log append, for the throttle.
    last_write: Mutex<Option<Instant>>,
}

impl ImeProbeCounters {
    /// A zeroed counter set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Point-in-time copy of every counter.
    pub fn snapshot(&self) -> ProbeSnapshot {
        ProbeSnapshot {
            vk_packet_seen: self.vk_packet_seen.load(Ordering::Relaxed),
            foreground_match: self.foreground_match.load(Ordering::Relaxed),
            suppressed: self.suppressed.load(Ordering::Relaxed),
            coalesce_flushes: self.coalesce_flushes.load(Ordering::Relaxed),
            runes_total: self.runes_total.load(Ordering::Relaxed),
            dispatcher_posts: self.dispatcher_posts.load(Ordering::Relaxed),
            dispatcher_drops: self.dispatcher_drops.load(Ordering::Relaxed),
            installed: self.installed.load(Ordering::Relaxed),
            enabled: self.enabled.load(Ordering::Relaxed),
            agent_active: self.agent_active.load(Ordering::Relaxed),
            target_pid: self.target_pid.load(Ordering::Relaxed),
        }
    }

    /// Appends one counts-only line to the probe log when the probe
    /// is enabled and at least `PROBE_MIN_INTERVAL` passed since
    /// the last append. Best effort: every failure is silent (the
    /// probe must never disturb the bridge it observes).
    pub fn maybe_write(&self) {
        let Some(path) = probe_log_path() else {
            return;
        };
        let now = Instant::now();
        let mut last = crate::proc::lock_unpoisoned(&self.last_write);
        if last.is_some_and(|written| now.duration_since(written) < PROBE_MIN_INTERVAL) {
            return;
        }
        *last = Some(now);
        let line = format_probe_line(&self.snapshot());
        drop(last);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// A plain copy of [`ImeProbeCounters`]' values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeSnapshot {
    /// `VK_PACKET` events seen.
    pub vk_packet_seen: u64,
    /// Events whose foreground pid matched the target.
    pub foreground_match: u64,
    /// Events suppressed from the guest window.
    pub suppressed: u64,
    /// Coalescer flushes.
    pub coalesce_flushes: u64,
    /// Runes in flushed phrases.
    pub runes_total: u64,
    /// Dispatcher posts to `/input/type`.
    pub dispatcher_posts: u64,
    /// Dispatcher drops.
    pub dispatcher_drops: u64,
    /// Whether the hook was installed at snapshot time.
    pub installed: bool,
    /// Whether interception was enabled at snapshot time.
    pub enabled: bool,
    /// Whether the guest agent was proven active at snapshot time.
    pub agent_active: bool,
    /// Target QEMU pid at snapshot time (0 = none).
    pub target_pid: u32,
}

/// The one probe-log line for a snapshot: counter names and numbers,
/// nothing else — there is no parameter here that could carry typed
/// text.
pub fn format_probe_line(snapshot: &ProbeSnapshot) -> String {
    format!(
        "ime-probe vk_packet_seen={} foreground_match={} suppressed={} \
         coalesce_flushes={} runes_total={} dispatcher_posts={} dispatcher_drops={} \
         installed={} enabled={} agent={} target={}",
        snapshot.vk_packet_seen,
        snapshot.foreground_match,
        snapshot.suppressed,
        snapshot.coalesce_flushes,
        snapshot.runes_total,
        snapshot.dispatcher_posts,
        snapshot.dispatcher_drops,
        u8::from(snapshot.installed),
        u8::from(snapshot.enabled),
        u8::from(snapshot.agent_active),
        snapshot.target_pid,
    )
}

/// The probe log path when the probe is enabled, else `None`. The
/// env is read once per process.
fn probe_log_path() -> Option<&'static PathBuf> {
    static PROBE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PROBE
        .get_or_init(|| {
            if std::env::var(PROBE_ENV).ok().as_deref() != Some("1") {
                return None;
            }
            match std::env::var_os(PROBE_LOG_ENV) {
                Some(path) if !path.is_empty() => Some(PathBuf::from(path)),
                _ => Some(std::env::temp_dir().join("reims-ime-probe.log")),
            }
        })
        .as_ref()
}

/// The coalescer worker: owns the flush timer via `recv_timeout`
/// (each received unit restarts the window), drains the channel on
/// disconnect, and flushes a final phrase on the way out. Lives in
/// this facade (not the Windows hook file) so the channel discipline
/// is fake-channel tested on every host; only the Windows hook
/// spawns it in production.
#[cfg(any(windows, test))]
pub(crate) fn coalesce_loop(
    rx: Receiver<ImeHookEvent>,
    out: Sender<ImeHookEvent>,
    probe: Arc<ImeProbeCounters>,
) {
    use crate::ime_coalesce::ImeCoalescer;

    fn emit(phrase: Option<(u32, String)>, out: &Sender<ImeHookEvent>, probe: &ImeProbeCounters) {
        if let Some((_, text)) = phrase {
            probe.coalesce_flushes.fetch_add(1, Ordering::Relaxed);
            probe
                .runes_total
                .fetch_add(text.chars().count() as u64, Ordering::Relaxed);
            probe.maybe_write();
            let _ = out.send(ImeHookEvent::Phrase(text));
        }
    }

    let mut coalescer = ImeCoalescer::new();
    loop {
        match rx.recv_timeout(COALESCE_FLUSH_DELAY) {
            Ok(ImeHookEvent::Unit(pid, unit)) => {
                emit(coalescer.push(pid, unit), &out, &probe);
                // The hook callback only bumps atomics; this thread owns
                // the throttled probe-line write (throttled inside).
                probe.maybe_write();
            }
            // Phrases are produced here, never received.
            Ok(ImeHookEvent::Phrase(_)) => {}
            Err(RecvTimeoutError::Timeout) => emit(coalescer.flush(), &out, &probe),
            Err(RecvTimeoutError::Disconnected) => {
                // Drain whatever is still queued, then final-flush.
                while let Ok(event) = rx.try_recv() {
                    match event {
                        ImeHookEvent::Unit(pid, unit) => {
                            emit(coalescer.push(pid, unit), &out, &probe);
                        }
                        ImeHookEvent::Phrase(_) => {}
                    }
                }
                emit(coalescer.flush(), &out, &probe);
                break;
            }
        }
    }
}

/// The Windows hook thread; see `ime_hook_windows.rs`.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 low-level keyboard hook FFI edge; every block carries a SAFETY comment"
)]
#[path = "ime_hook_windows.rs"]
mod windows_impl;

/// The off-Windows stub: same API, never installs, never delivers.
#[cfg(not(windows))]
mod stub_impl {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use super::{ImeHookEvent, ImeProbeCounters};

    /// No-op hook (the bridge is a Windows-host feature).
    pub(super) struct PlatformHook {
        probe: Arc<ImeProbeCounters>,
    }

    impl PlatformHook {
        pub(super) fn start(_out: std::sync::mpsc::Sender<ImeHookEvent>) -> Result<Self, String> {
            Ok(Self {
                probe: Arc::new(ImeProbeCounters::new()),
            })
        }

        // The stub never installs (installed stays false), but the
        // probe mirrors still track the gates it was handed.
        pub(super) fn set_target(&self, pid: u32) {
            self.probe.target_pid.store(pid, Ordering::Relaxed);
        }

        pub(super) fn set_enabled(&self, on: bool) {
            self.probe.enabled.store(on, Ordering::Relaxed);
        }

        pub(super) fn set_agent_active(&self, on: bool) {
            self.probe.agent_active.store(on, Ordering::Relaxed);
        }

        pub(super) fn is_active(&self) -> bool {
            false
        }

        pub(super) fn probe(&self) -> Arc<ImeProbeCounters> {
            self.probe.clone()
        }
    }
}

#[cfg(not(windows))]
use stub_impl::PlatformHook;
#[cfg(windows)]
use windows_impl::PlatformHook;

/// Owns the IME hook: its message-pump thread and coalescer worker.
/// Created by the app while the bridge setting is on and the VM
/// runs; dropping it unhooks and joins both threads (the coalescer
/// drains and flushes on the way out).
pub struct ImeHookHandle {
    inner: PlatformHook,
}

impl ImeHookHandle {
    /// Installs the hook and starts the coalescer worker forwarding
    /// finished phrases (`ImeHookEvent::Phrase`) to `out`.
    ///
    /// # Errors
    ///
    /// Returns the install failure text (thread spawn or
    /// `SetWindowsHookExW`). Off Windows this never fails and never
    /// installs anything.
    pub fn start(out: std::sync::mpsc::Sender<ImeHookEvent>) -> Result<Self, String> {
        Ok(Self {
            inner: PlatformHook::start(out)?,
        })
    }

    /// Points the hook at QEMU pid `pid` (0 = match nothing).
    pub fn set_target(&self, pid: u32) {
        self.inner.set_target(pid);
    }

    /// Enables or suspends interception without uninstalling the
    /// hook. While enabled the hook intercepts `VK_PACKET` text
    /// (agent-gated, see [`Self::set_agent_active`]). While
    /// disabled everything passes through exactly as if the hook
    /// were absent.
    pub fn set_enabled(&self, on: bool) {
        self.inner.set_enabled(on);
    }

    /// Mirrors the guest agent's liveness into the hook: while the
    /// agent is not proven active the hook passes `VK_PACKET` text
    /// through (honest pass-through, never swallowing input it
    /// cannot deliver).
    pub fn set_agent_active(&self, on: bool) {
        self.inner.set_agent_active(on);
    }

    /// Whether the hook is installed and currently intercepting.
    pub fn is_active(&self) -> bool {
        self.inner.is_active()
    }

    /// The shared probe counters (the app's dispatcher increments
    /// its post/drop counters here).
    pub fn probe(&self) -> Arc<ImeProbeCounters> {
        self.inner.probe()
    }
}

#[cfg(test)]
mod tests {
    use super::{ImeProbeCounters, ProbeSnapshot, foreground_match, format_probe_line};

    #[test]
    fn foreground_match_requires_a_set_target() {
        assert!(
            !foreground_match(0, 0),
            "pid 0 never matches, not even itself"
        );
        assert!(!foreground_match(0, 42));
        assert!(foreground_match(42, 42));
        assert!(!foreground_match(42, 43));
        assert!(!foreground_match(42, 0));
    }

    #[test]
    fn probe_line_carries_counts_only_never_text() {
        // The formatter takes nothing but numbers, so typed content
        // cannot reach the line by construction. Pin the exact line
        // (field order and the trailing state tail included): every
        // counter renders, booleans render as 0/1, and letters that
        // could only come from sample input never appear.
        let line = format_probe_line(&ProbeSnapshot {
            vk_packet_seen: 11,
            foreground_match: 22,
            suppressed: 33,
            coalesce_flushes: 44,
            runes_total: 55,
            dispatcher_posts: 66,
            dispatcher_drops: 77,
            installed: true,
            enabled: false,
            agent_active: true,
            target_pid: 4242,
        });
        assert_eq!(
            line,
            "ime-probe vk_packet_seen=11 foreground_match=22 suppressed=33 \
             coalesce_flushes=44 runes_total=55 dispatcher_posts=66 dispatcher_drops=77 \
             installed=1 enabled=0 agent=1 target=4242"
        );
        // Uppercase letters exist in no counter name; sample typed
        // text ("SECRET你好🎉") shares none of them with the line.
        for secret in ["S", "E", "C", "R", "T", "你", "好", "🎉"] {
            assert!(!line.contains(secret), "{secret:?} leaked into {line}");
        }
    }

    #[test]
    fn probe_counters_round_trip_through_a_snapshot() {
        let counters = ImeProbeCounters::new();
        counters
            .vk_packet_seen
            .fetch_add(3, std::sync::atomic::Ordering::Relaxed);
        counters
            .dispatcher_drops
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        counters
            .installed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        counters
            .agent_active
            .store(true, std::sync::atomic::Ordering::Relaxed);
        counters
            .target_pid
            .store(777, std::sync::atomic::Ordering::Relaxed);
        let snapshot = counters.snapshot();
        assert_eq!(snapshot.vk_packet_seen, 3);
        assert_eq!(snapshot.dispatcher_drops, 1);
        assert_eq!(snapshot.suppressed, 0);
        assert!(snapshot.installed);
        assert!(!snapshot.enabled);
        assert!(snapshot.agent_active);
        assert_eq!(snapshot.target_pid, 777);
    }

    /// Fake-channel discipline for the coalescer worker (here, not
    /// the Windows hook file, so it runs on every host): a burst
    /// flushes after the idle window with the sender still open, and
    /// disconnect drains + final-flushes what is left; probe
    /// counters track both flushes.
    #[test]
    fn coalesce_loop_flushes_on_idle_and_disconnect() {
        use super::{ImeHookEvent, coalesce_loop};
        use std::sync::Arc;
        use std::time::Duration;

        let (unit_tx, unit_rx) = std::sync::mpsc::channel();
        let (out_tx, out_rx) = std::sync::mpsc::channel();
        let probe = Arc::new(ImeProbeCounters::new());
        let worker_probe = probe.clone();
        let worker = std::thread::spawn(move || coalesce_loop(unit_rx, out_tx, worker_probe));

        let next_phrase = |label: &str| {
            out_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_else(|error| panic!("{label}: {error}"))
        };

        // A stray Phrase on the unit channel is ignored.
        unit_tx
            .send(ImeHookEvent::Phrase(String::from("bogus")))
            .expect("unit send");
        unit_tx
            .send(ImeHookEvent::Unit(7, u16::from(b'a')))
            .expect("unit send");
        unit_tx
            .send(ImeHookEvent::Unit(7, u16::from(b'b')))
            .expect("unit send");
        // Idle flush (sender still open): the burst arrives whole.
        assert_eq!(
            next_phrase("idle flush"),
            ImeHookEvent::Phrase(String::from("ab"))
        );

        // Disconnect final-flush: trailing units drain, then flush.
        unit_tx
            .send(ImeHookEvent::Unit(7, u16::from(b'c')))
            .expect("unit send");
        drop(unit_tx);
        assert_eq!(
            next_phrase("disconnect flush"),
            ImeHookEvent::Phrase(String::from("c"))
        );
        worker.join().expect("coalescer worker exits");

        let snapshot = probe.snapshot();
        assert_eq!(snapshot.coalesce_flushes, 2);
        assert_eq!(snapshot.runes_total, 3);
    }

    #[test]
    fn stub_or_real_handle_starts_inactive() {
        // Off Windows this is the stub; on Windows a real handle is
        // created here too but starts disabled with no target, so it
        // never intercepts anything in the test process.
        let (tx, _rx) = std::sync::mpsc::channel();
        let handle = super::ImeHookHandle::start(tx).expect("hook starts");
        assert!(!handle.is_active());
        handle.set_target(0);
        handle.set_enabled(false);
        assert!(!handle.is_active());
        // The process-wide hook state admits one owner: a second live
        // handle would overwrite the first's state and its Drop would
        // disarm the first.
        #[cfg(windows)]
        assert!(
            super::ImeHookHandle::start(std::sync::mpsc::channel().0).is_err(),
            "a second hook must be refused while the first is alive"
        );
    }
}
