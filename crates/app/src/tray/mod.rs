//! System tray: a small, important-only menu (open, screenshot,
//! fullscreen, the one VM lifecycle action that matters right now,
//! restart, stop, quit), plus a status dot
//! composited onto the tray icon's bottom-right corner ([`TrayVmStatus`]:
//! green running, orange suspended/busy, grey ring stopped).
//!
//! The menu is a pure model of the studio state ([`tray_menu_model`]), so
//! the mapping from VM state to menu entries is unit-tested without a
//! desktop. Platform backends translate that model to a real tray icon:
//!
//! - Windows: `tray-icon` + `muda`. The icon is `assets/monitor.svg`
//!   rendered to 32x32 RGBA at startup (cached in a `OnceLock`); this
//!   version of `tray-icon` accepts RGBA directly (`Icon::from_rgba`) and
//!   has no PNG-bytes constructor. Left-clicking the icon opens the
//!   launcher (`with_menu_on_left_click(false)`), right-clicking shows
//!   the menu, and a double-click opens the launcher too.
//! - Linux: `ksni` (pure Rust StatusNotifierItem over D-Bus/zbus) through
//!   its blocking API, so no GTK/libappindicator native libraries are
//!   linked and the stock CI runner builds it. Left-click (`activate`)
//!   opens the launcher; the menu carries the same entries.
//! - Other platforms: a no-op stub with the same API.
//!
//! Events never run a second event loop and never wait for the slow idle
//! `Tick`: platform callbacks are forwarded by a blocking listener thread
//! into the iced subscription built by [`tray_event_stream`], so a click
//! reaches `update` immediately as [`crate::Message::TrayEvent`]. Platform state
//! still lives in thread-locals because the Windows tray handle is
//! main-thread-only (`Rc`-based) and iced drives `boot`/`update` on the
//! event-loop thread; tests never initialise a tray, so no listener ever
//! reports an event there.

use std::sync::Mutex;

use iced::futures::channel::mpsc;
use iced::futures::{SinkExt, Stream, StreamExt};

mod icon;
mod model;
mod window;

pub(crate) use model::{
    CloseAction, TrayEvent, TrayRenderKey, close_action, fullscreen_guest_window_supported,
    message_for_tray_event, screenshot_enabled, tray_menu_model, tray_render_key,
    tray_render_signature, tray_tooltip, vm_tray_status,
};
pub(crate) use window::{
    autostart_apply_task, hide_main_window_task, hide_main_window_task_latest,
    prime_main_window_background_task, tray_open_task,
};

use model::{TrayItem, TrayVmStatus};

/// Windows backend: `tray-icon` + `muda`, created and polled on the
/// iced event-loop thread (hence the thread-local-handle).
#[cfg(windows)]
#[path = "platform/windows.rs"]
mod platform;

/// Linux backend: `ksni` (StatusNotifierItem over D-Bus) via its
/// blocking API, which owns its service thread and runtime.
#[cfg(target_os = "linux")]
#[path = "platform/linux.rs"]
mod platform;

/// Stub backend for platforms without a tray implementation.
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "platform/fallback.rs"]
mod platform;

/// How one tray-init attempt ended. The Linux backend probes for a
/// `StatusNotifierWatcher` before spawning, so its outcomes distinguish
/// "no tray host on this desktop" from "could not tell"; the other
/// platforms have no probe and only report ready/not-ready. The
/// variant set itself is unconditional, so boot logging can match one
/// outcome table on every OS (a Windows spawn failure maps to
/// `Indeterminate { running: false }`, as before).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayInit {
    /// A tray host was confirmed (Linux) or the icon was created: the
    /// tray icon is running.
    #[cfg_attr(
        not(any(windows, target_os = "linux", test)),
        expect(
            dead_code,
            reason = "the fallback backend never reports Ready; the variant stays unconditional for the shared match"
        )
    )]
    Ready,
    /// Produced by the Linux backend only: the probe answered that no
    /// `StatusNotifierWatcher` has an owner, so no tray service was
    /// spawned at all — the icon can never appear until a
    /// watcher/host shows up.
    #[cfg_attr(
        not(any(target_os = "linux", test)),
        expect(
            dead_code,
            reason = "only the Linux backend constructs it; the variant stays unconditional so boot logging matches one outcome table on every OS"
        )
    )]
    NoWatcher,
    /// The host could not be confirmed: the probe was indeterminate, or
    /// the spawn failed after a positive probe. A spawn that succeeded
    /// on the indeterminate-probe fallback keeps the service alive
    /// (`running: true`) without proving the icon is registered.
    Indeterminate {
        /// Whether a tray service/icon is running after the attempt.
        running: bool,
    },
}

impl TrayInit {
    /// Whether a tray icon is running after the attempt: the boolean
    /// the pre-diagnostics callers used.
    pub(crate) fn available(self) -> bool {
        match self {
            Self::Ready => true,
            Self::NoWatcher => false,
            Self::Indeterminate { running } => running,
        }
    }
}

/// Creates the platform tray icon with `items` as its menu, reporting how
/// the attempt ended so the caller can explain a missing tray (Linux:
/// watcher absent versus probe indeterminate) instead of failing
/// silently.
pub(crate) fn init_tray_status(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    attention: bool,
) -> TrayInit {
    platform::init_status(items, status, tooltip, attention)
}

/// Creates the platform tray icon like [`init_tray_status`], with the
/// Linux watcher probe already answered by `watcher` (see
/// [`watcher_probe_task`]) instead of running `gdbus` on the caller's
/// thread. Other platforms have no probe and ignore it (`watcher` is
/// `None` there).
pub(crate) fn init_tray_with_watcher(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    watcher: Option<bool>,
    attention: bool,
) -> bool {
    platform::init_status_with_watcher(items, status, tooltip, watcher, attention).available()
}

/// First retry delay after a failed tray creation, in ticks; each further
/// failure doubles it up to [`TRAY_RETRY_MAX_TICKS`] (about 5 minutes on
/// the 2 s idle tick).
const TRAY_RETRY_BASE_TICKS: u8 = 5;
/// Ceiling of the tray-creation retry backoff, in ticks.
const TRAY_RETRY_MAX_TICKS: u8 = 150;

/// The retry delay after `level` consecutive tray-creation failures
/// (level 0 is the first failure): exponential, clamped to
/// [`TRAY_RETRY_MAX_TICKS`].
#[must_use]
pub(crate) fn tray_retry_delay(level: u8) -> u8 {
    let factor = 1u8.checked_shl(u32::from(level)).unwrap_or(u8::MAX);
    TRAY_RETRY_BASE_TICKS
        .saturating_mul(factor)
        .clamp(TRAY_RETRY_BASE_TICKS, TRAY_RETRY_MAX_TICKS)
}

/// Starts one off-thread StatusNotifierWatcher probe when none is running
/// and no answer is cached (Linux); the answer comes back as an ordinary
/// tick, which the tray retry then consumes via [`take_watcher_probe`].
/// Other platforms have no host probe and return `None`.
#[cfg(target_os = "linux")]
pub(crate) fn watcher_probe_task() -> Option<iced::Task<crate::Message>> {
    linux_probe::task()
}

/// [`watcher_probe_task`] for platforms without a probe: nothing to spawn.
#[cfg(not(target_os = "linux"))]
pub(crate) fn watcher_probe_task() -> Option<iced::Task<crate::Message>> {
    None
}

/// Takes a finished StatusNotifierWatcher probe answer, if any. On
/// platforms without a probe this reports "no watcher information" so the
/// caller proceeds with the ordinary creation attempt.
#[cfg(target_os = "linux")]
pub(crate) fn take_watcher_probe() -> Option<Option<bool>> {
    linux_probe::take()
}

/// [`take_watcher_probe`] for platforms without a probe.
#[cfg(not(target_os = "linux"))]
pub(crate) fn take_watcher_probe() -> Option<Option<bool>> {
    Some(None)
}

/// Shared state of the off-thread watcher probe: the UI thread only spawns
/// it and consumes its answer, never runs `gdbus` itself.
#[cfg(target_os = "linux")]
mod linux_probe {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// `Some(answer)` once a probe finished and was not consumed yet.
    static ANSWER: Mutex<Option<Option<bool>>> = Mutex::new(None);
    /// One probe at a time.
    static IN_FLIGHT: AtomicBool = AtomicBool::new(false);

    /// Spawns the probe on a blocking worker unless one is in flight or an
    /// answer waits to be consumed. The completion is delivered as
    /// `Message::Tick`: a tick is the wake-up the tray retry already runs on.
    pub(super) fn task() -> Option<iced::Task<crate::Message>> {
        if IN_FLIGHT.load(Ordering::Relaxed) {
            return None;
        }
        {
            let answer = ANSWER
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if answer.is_some() {
                return None;
            }
        }
        IN_FLIGHT.store(true, Ordering::Relaxed);
        Some(iced::Task::perform(
            async {
                tokio::task::spawn_blocking(super::platform::probe_watcher)
                    .await
                    .unwrap_or(None)
            },
            |answer| {
                *ANSWER
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(answer);
                IN_FLIGHT.store(false, Ordering::Relaxed);
                crate::Message::Tick
            },
        ))
    }

    /// Takes the cached answer, if one finished.
    pub(super) fn take() -> Option<Option<bool>> {
        ANSWER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Replaces the tray menu with `items` (a no-op without a tray).
/// Returns whether the platform menu now holds `items`; on failure the
/// previous menu stays in place, so a caller can retry instead of
/// advancing its rebuild signature past a menu that never landed.
/// Silent like [`init_tray_status`]: the tray exposes no log channel.
pub(crate) fn rebuild_tray(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    attention: bool,
) -> bool {
    platform::rebuild(items, status, tooltip, attention)
}

/// The sink the platform listener threads push [`TrayEvent`]s into; set
/// when the iced subscription stream starts and replaced if it restarts.
static TRAY_EVENT_SINK: Mutex<Option<mpsc::UnboundedSender<TrayEvent>>> = Mutex::new(None);

/// Delivers a platform tray interaction to the UI subscription without
/// blocking (a no-op until the subscription stream is running).
#[cfg_attr(
    not(any(windows, target_os = "linux")),
    expect(
        dead_code,
        reason = "the fallback backend has no listener thread to deliver tray events to"
    )
)]
pub(crate) fn emit_tray_event(event: TrayEvent) {
    let sink = TRAY_EVENT_SINK.lock().ok().and_then(|sink| sink.clone());
    if let Some(sink) = sink {
        let _ = sink.unbounded_send(event);
    }
}

/// Event-driven tray subscription stream: wakes the UI the moment a
/// menu item or tray icon is activated instead of waiting for the next
/// `Tick` poll.
pub(crate) fn tray_event_stream() -> impl Stream<Item = TrayEvent> + 'static {
    iced::stream::channel(64, async |mut output| {
        let (sender, mut receiver) = mpsc::unbounded();
        if let Ok(mut sink) = TRAY_EVENT_SINK.lock() {
            *sink = Some(sender);
        }
        platform::start_forwarding();
        while let Some(event) = receiver.next().await {
            if output.send(event).await.is_err() {
                break;
            }
        }
    })
}

/// Parses `gdbus call ... org.freedesktop.DBus.NameHasOwner` output:
/// `(true,)` when the named service has an owner, `(false,)` when it
/// does not, and `None` for anything else (probe indeterminate).
#[cfg(any(target_os = "linux", test))]
fn parse_name_has_owner(text: &str) -> Option<bool> {
    match text.trim() {
        "(true,)" => Some(true),
        "(false,)" => Some(false),
        _ => None,
    }
}

/// Maps the Linux watcher probe plus the spawn result to a [`TrayInit`]:
/// a confirmed watcher with a successful spawn is ready, a confirmed
/// absence wins over everything (nothing was spawned), and every other
/// combination is indeterminate — carrying whether the service is
/// nevertheless running.
#[cfg(any(target_os = "linux", test))]
fn tray_init_outcome(probe: Option<bool>, spawn_ok: bool) -> TrayInit {
    match probe {
        Some(false) => TrayInit::NoWatcher,
        Some(true) if spawn_ok => TrayInit::Ready,
        _ => TrayInit::Indeterminate { running: spawn_ok },
    }
}

#[cfg(test)]
mod tests;
