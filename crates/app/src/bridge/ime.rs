//! IME dispatcher: turns coalesced Windows-IME phrases into guest
//! input, on its own worker thread (never an iced task — the hook
//! must not wait on the UI loop).
//!
//! Phrases arrive from the platform coalescer worker
//! ([`reims_platform::ImeHookHandle`]). A second coalescing level
//! glues neighbouring non-control phrases inside a ~250 ms window
//! (the Reims-Go `runRemoteTextQueue` shape), then:
//!
//! * control-only phrases (only `'\n'`/`'\t'`/`'\r'`) never enter
//!   the bridge queue: each character becomes a QMP `ret`/`tab`
//!   press through [`super::typing::press_keys`]. A physical Enter
//!   already passed the hook into QEMU as a key event; a
//!   `VK_PACKET` newline is synthetic text and must become a key,
//!   not a paste.
//! * ordinary text is posted to `/input/type` (the pattern of
//!   `cli_cmd`'s `queue_type_via_bridge`) with no waiting for the
//!   paste: the agent stages it and the existing GUI tick presses
//!   Cmd+V under its claim (`tasks.rs`), so pressing here would
//!   double-press. Transport errors and 429s drop the phrase (never
//!   retried — stale text arriving late is worse than lost text),
//!   bump the probe drop counter, and rate-limit the log notice to
//!   one per 15 s. The notice carries no text, only the count.
//!   QMP errors take the same counted, throttled drop path.
//!
//! Sends are gated on the bridge-health flag the tick keeps synced
//! from `BridgeUiState.healthy`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use reims_platform::{ImeHookEvent, ImeProbeCounters};

use crate::Studio;

/// Second-level merge window for neighbouring phrases.
const MERGE_WINDOW: Duration = Duration::from_millis(250);
/// How often the dispatcher may ask for a drop log line.
const DROP_LOG_INTERVAL: Duration = Duration::from_secs(15);
/// Idle wakeups: the loop re-checks the merge deadline and the stop
/// flag on this cadence.
const IDLE_POLL: Duration = Duration::from_millis(50);
/// A dispatcher event the tick renders into the log. Carries no
/// typed text by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImeNotice {
    /// One or more phrases were dropped; the tick reads the running
    /// drop count from the probe counters.
    Dropped,
}

/// Whether `text` consists solely of control characters that must
/// travel as keys (`ret`/`tab`), never as pasted text. The empty
/// string is not control-only (there is nothing to press).
pub(crate) fn is_control_only(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| matches!(c, '\n' | '\t' | '\r'))
}

/// Whether the IME bridge is effectively enabled: a stored `true` carried
/// over from a Windows folder means nothing where the hook cannot run
/// (the platform capability const), so it reads as off there while the
/// stored `vm.toml` value survives for the move back.
pub(crate) fn ime_bridge_effective(stored: bool, supported: bool) -> bool {
    stored && supported
}

/// Installs the platform IME hook (when the setting is on and this
/// is Windows) and spawns the dispatcher feeding on its phrases.
///
/// Returns `Ok(true)` when a hook was created by this call (the
/// caller logs the started line), `Ok(false)` when nothing was
/// started (setting off, wrong platform, or already running).
///
/// # Errors
///
/// The hook install failure text, for the failed log line.
pub(crate) fn start_ime_hook(studio: &mut Studio) -> Result<bool, String> {
    // Only inside a live bridge session: `start_bridge` sets the
    // stop token before calling, and the settings toggle on a
    // stopped VM must not install anything (the next start will).
    // The platform capability const gates the hook (the Settings
    // toggle disables itself on the same const): off Windows the
    // hook backend is a no-op stub that never installs.
    if !studio.form.ime_bridge
        || !reims_platform::IME_BRIDGE_SUPPORTED
        || studio.bridge.stop.is_none()
    {
        return Ok(false);
    }
    if studio.bridge.ime_hook.is_some() {
        if let Some(hook) = &studio.bridge.ime_hook {
            hook.set_enabled(true);
        }
        return Ok(false);
    }
    let port = studio
        .form
        .bridge_port
        .trim()
        .parse::<u16>()
        .map_err(|_| String::from("bridge port is not a number"))?;
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge_token.clone());
    let (tx, rx) = std::sync::mpsc::channel::<ImeHookEvent>();
    let hook = reims_platform::ImeHookHandle::start(tx)?;
    let probe = hook.probe();
    // On dispatcher-spawn failure the local `hook` drops at scope
    // exit (unhook + coalescer join) and the error propagates.
    let (stop, join, notice_rx) = spawn_dispatcher(
        rx,
        port,
        token.trim().to_owned(),
        crate::vm::vm_qmp_socket(studio),
        studio.bridge.ime_healthy_flag.clone(),
        probe.clone(),
    )?;
    studio.bridge.ime_hook = Some(hook);
    studio.bridge.ime_probe = Some(probe);
    studio.bridge.ime_dispatcher_stop = Some(stop);
    studio.bridge.ime_dispatcher_join = Some(join);
    studio.bridge.ime_log_rx = Some(notice_rx);
    Ok(true)
}

/// Fully unloads the IME bridge: drops the hook handle (unhook,
/// coalescer drains and final-flushes into the dispatcher channel)
/// and stops the dispatcher. Used when the setting is toggled off.
pub(crate) fn stop_ime_hook(studio: &mut Studio) {
    if let Some(hook) = studio.bridge.ime_hook.take() {
        hook.set_enabled(false);
        hook.set_target(0);
        drop(hook);
    }
    if let Some(stop) = studio.bridge.ime_dispatcher_stop.take() {
        stop.store(true, Ordering::Relaxed);
    }
    // Detached on purpose: the worker exits on the stop flag or the
    // channel disconnect (the dropped hook closes it); joining here
    // could stall the UI thread behind a slow POST.
    let _ = studio.bridge.ime_dispatcher_join.take();
    studio.bridge.ime_log_rx = None;
    studio.bridge.ime_probe = None;
}

/// Suspends interception for a bridge stop without unloading the
/// hook: the callback passes everything through again until the
/// next bridge start re-enables it.
pub(crate) fn disable_ime_hook(studio: &mut Studio) {
    if let Some(hook) = &studio.bridge.ime_hook {
        hook.set_enabled(false);
        hook.set_target(0);
        hook.set_agent_active(false);
    }
    studio
        .bridge
        .ime_healthy_flag
        .store(false, Ordering::Relaxed);
}

/// Spawns the dispatcher worker. Returns the stop flag, the join
/// handle, and the receiver the tick drains for drop notices.
#[expect(
    clippy::type_complexity,
    reason = "the three returned handles are used exactly once each at the call site; a struct would only rename them"
)]
fn spawn_dispatcher(
    rx: Receiver<ImeHookEvent>,
    port: u16,
    token: String,
    qmp_socket: PathBuf,
    healthy: Arc<AtomicBool>,
    probe: Arc<ImeProbeCounters>,
) -> Result<
    (
        Arc<AtomicBool>,
        std::thread::JoinHandle<()>,
        Receiver<ImeNotice>,
    ),
    String,
> {
    let stop = Arc::new(AtomicBool::new(false));
    let (notice_tx, notice_rx) = std::sync::mpsc::channel::<ImeNotice>();
    let worker_stop = stop.clone();
    let join = std::thread::Builder::new()
        .name(String::from("reims-ime-dispatch"))
        .spawn(move || {
            run(
                rx,
                port,
                &token,
                &qmp_socket,
                &healthy,
                &probe,
                &worker_stop,
                &notice_tx,
            )
        })
        .map_err(|error| error.to_string())?;
    Ok((stop, join, notice_rx))
}

/// The dispatcher loop: merge, classify, post/press, drop loudly
/// (counted, throttled) but never with text.
#[expect(
    clippy::too_many_arguments,
    reason = "one worker's fixed wiring (channel, endpoints, flags, probe); a struct would only rename the same fields"
)]
fn run(
    rx: Receiver<ImeHookEvent>,
    port: u16,
    token: &str,
    qmp_socket: &std::path::Path,
    healthy: &AtomicBool,
    probe: &ImeProbeCounters,
    stop: &AtomicBool,
    notice_tx: &Sender<ImeNotice>,
) {
    let mut pending: Option<String> = None;
    let mut deadline = Instant::now();
    let mut last_drop_log: Option<Instant> = None;

    // Closure-shaped helpers as macros would hide the control flow;
    // small free-standing blocks inline instead. `flush` and
    // `note_drop` are plain closures over the wiring.
    let note_drop = |probe: &ImeProbeCounters,
                     last_drop_log: &mut Option<Instant>,
                     notice_tx: &Sender<ImeNotice>| {
        probe.dispatcher_drops.fetch_add(1, Ordering::Relaxed);
        probe.maybe_write();
        let now = Instant::now();
        if last_drop_log.is_none_or(|written| now.duration_since(written) >= DROP_LOG_INTERVAL) {
            *last_drop_log = Some(now);
            let _ = notice_tx.send(ImeNotice::Dropped);
        }
    };

    let flush = |text: String,
                 healthy: &AtomicBool,
                 probe: &ImeProbeCounters,
                 last_drop_log: &mut Option<Instant>,
                 notice_tx: &Sender<ImeNotice>| {
        if is_control_only(&text) {
            for character in text.chars() {
                let key = match character {
                    '\n' | '\r' => "ret",
                    '\t' => "tab",
                    _ => continue,
                };
                let socket = qmp_socket.to_path_buf();
                let key_key = crate::qmp::SessionKey::new(Some(socket), 0);
                let pressed = crate::qmp::with_qmp_session(&key_key, |reader| {
                    super::typing::press_keys(reader, &[key])
                });
                if pressed.is_err() {
                    note_drop(probe, last_drop_log, notice_tx);
                }
            }
            return;
        }
        if !healthy.load(Ordering::Relaxed) {
            note_drop(probe, last_drop_log, notice_tx);
            return;
        }
        let agent = crate::http::loopback_agent(Duration::from_secs(3));
        let posted = agent
            .post(&format!("http://127.0.0.1:{port}/input/type"))
            .header("Authorization", format!("Bearer {token}"))
            .send(text);
        match posted {
            Ok(_) => {
                probe.dispatcher_posts.fetch_add(1, Ordering::Relaxed);
                probe.maybe_write();
            }
            Err(_) => note_drop(probe, last_drop_log, notice_tx),
        }
    };

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match rx.recv_timeout(IDLE_POLL) {
            Ok(ImeHookEvent::Phrase(text)) => {
                if is_control_only(&text) {
                    // Keys go out immediately, after any merged text
                    // that preceded them (ordering is the point).
                    if let Some(merged) = pending.take() {
                        flush(merged, healthy, probe, &mut last_drop_log, notice_tx);
                    }
                    flush(text, healthy, probe, &mut last_drop_log, notice_tx);
                } else {
                    let newline = text.contains('\n');
                    match &mut pending {
                        None => pending = Some(text),
                        Some(buffer) => buffer.push_str(&text),
                    }
                    deadline = Instant::now() + MERGE_WINDOW;
                    if newline && let Some(merged) = pending.take() {
                        flush(merged, healthy, probe, &mut last_drop_log, notice_tx);
                    }
                }
            }
            // Code units are consumed by the platform coalescer and
            // never reach the dispatcher.
            Ok(ImeHookEvent::Unit(..)) => {}
            Err(RecvTimeoutError::Timeout) => {
                if pending.is_some()
                    && Instant::now() >= deadline
                    && let Some(merged) = pending.take()
                {
                    flush(merged, healthy, probe, &mut last_drop_log, notice_tx);
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(merged) = pending.take() {
                    flush(merged, healthy, probe, &mut last_drop_log, notice_tx);
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_control_only;

    #[test]
    fn control_only_phrases_are_keys_not_text() {
        assert!(is_control_only("\n"));
        assert!(is_control_only("\r"));
        assert!(is_control_only("\t"));
        assert!(is_control_only("\n\t\n\r"));
        // Mixed or ordinary text travels the bridge queue instead.
        assert!(!is_control_only(""));
        assert!(!is_control_only("a"));
        assert!(!is_control_only("a\n"));
        assert!(!is_control_only("\nabc"));
        assert!(!is_control_only(" "));
    }

    /// A portable `vm.toml` moved from Windows may carry
    /// `ime_bridge = true`; the effective state is off where the hook
    /// cannot run.
    #[test]
    fn ime_bridge_effective_requires_platform_support() {
        for (stored, supported, expected) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ] {
            assert_eq!(
                super::ime_bridge_effective(stored, supported),
                expected,
                "stored={stored} supported={supported}"
            );
        }
    }
}
