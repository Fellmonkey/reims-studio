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
//! reaches `update` immediately as [`Message::TrayEvent`]. Platform state
//! still lives in thread-locals because the Windows tray handle is
//! main-thread-only (`Rc`-based) and iced drives `boot`/`update` on the
//! event-loop thread; tests never initialise a tray, so no listener ever
//! reports an event there.

use std::sync::{Mutex, OnceLock};

use iced::futures::channel::mpsc;
use iced::futures::{SinkExt, Stream, StreamExt};

use crate::{Message, Studio};

/// Which VM lifecycle command a tray item drives: the one action that
/// matters for the current VM state, or one of the always-present
/// Restart, Fullscreen, Screenshot and Stop items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayVmKind {
    /// The state-dependent primary action (Start/Stop/Suspend/Resume).
    Primary,
    /// Restart the running VM.
    Restart,
    /// Toggle fullscreen on the running VM's guest window.
    Fullscreen,
    /// Copy a guest screenshot to the host clipboard.
    Screenshot,
    /// Stop the running VM gracefully (never the force-stop path).
    Stop,
}

/// The VM state shown by the tray icon's status dot and tooltip.
///
/// Priority is `Busy > Suspended > Running > Stopped`: any lifecycle
/// work in flight reads as busy (orange) even while the VM is running
/// or suspended, a sealed suspend record reads as suspended, and only
/// a quiescent launched VM reads as running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayVmStatus {
    /// No VM is running and none is suspended.
    Stopped,
    /// The VM is running and no lifecycle work is in flight.
    Running,
    /// The VM is suspended (a sealed suspend record exists).
    Suspended,
    /// Lifecycle work is in flight: a suspend/resume migration, any
    /// pending action job (launch, restart, …), or a snapshot/compact
    /// operation.
    Busy,
}

/// The tray status for the current studio state; see [`TrayVmStatus`]
/// for the priority order.
#[must_use]
pub(crate) fn vm_tray_status(studio: &Studio) -> TrayVmStatus {
    if studio.suspend.busy
        || studio.pending_action.is_some()
        || studio.snapshots.busy
        || studio.snapshots.compacting
    {
        TrayVmStatus::Busy
    } else if studio.suspend.info.is_some() {
        TrayVmStatus::Suspended
    } else if studio.vm.launched {
        TrayVmStatus::Running
    } else {
        TrayVmStatus::Stopped
    }
}

/// The i18n key naming `status` in the tray tooltip.
#[must_use]
pub(crate) fn tray_vm_status_label_key(status: TrayVmStatus) -> &'static str {
    match status {
        TrayVmStatus::Stopped => "tray-state-stopped",
        TrayVmStatus::Running => "tray-state-running",
        TrayVmStatus::Suspended => "tray-state-suspended",
        TrayVmStatus::Busy => "tray-state-busy",
    }
}

/// The tray tooltip for `status`: `Reims Studio — {state}`, localized.
#[must_use]
pub(crate) fn tray_tooltip(studio: &Studio, status: TrayVmStatus) -> String {
    format!(
        "Reims Studio — {}",
        studio.locale.tr(tray_vm_status_label_key(status))
    )
}

/// Whether the Screenshot tray item may run now: a VM must be launched,
/// no other capture may be in flight (`preview.busy` is the shared
/// capture guard), and the VM must not read as busy.
#[must_use]
pub(crate) fn screenshot_enabled(studio: &Studio) -> bool {
    studio.vm.launched && !studio.preview.busy && vm_tray_status(studio) != TrayVmStatus::Busy
}

/// Whether the guest window can be fullscreened/borderless-toggled in
/// this display session: a native Wayland session exposes no
/// X11/Wayland guest window to address, so both the tray Fullscreen
/// item and the Settings borderless toggle stay disabled there (the
/// dashboard button's predicate, now shared with the platform: an
/// empty display variable counts as unset).
#[must_use]
pub(crate) fn fullscreen_guest_window_supported() -> bool {
    !reims_platform::guest_window_session_is_wayland_live()
}

/// The session table behind [`fullscreen_guest_window_supported`],
/// over the two display variables' non-emptiness: native Wayland
/// (Wayland set, X11 unset) is the only unsupported combination;
/// XWayland (`DISPLAY` set) and every session without a Wayland
/// display keep the guest-window actions.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the live predicate reads the platform session check directly; this table form exists for the unit test"
    )
)]
#[must_use]
pub(crate) fn fullscreen_guest_window_supported_in(
    wayland_display: bool,
    x11_display: bool,
) -> bool {
    !reims_platform::guest_window_session_is_wayland(wayland_display, x11_display)
}

/// What a main-window close request should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseAction {
    /// True-hide the window to the tray icon (`ShowWindow(SW_HIDE)` on
    /// Windows, skip-taskbar + minimize on Linux/X11).
    Hide,
    /// Minimize to the taskbar (the tray icon, when present, still
    /// brings the window back).
    Minimize,
    /// Quit the launcher for real.
    Exit,
}

/// The close decision as a pure table: hiding needs the preference, a
/// live tray icon to return through, and platform hide support;
/// anything short of that (but with the preference on) minimizes so
/// the launcher keeps running reachable from the taskbar. An
/// already-hidden window re-hides idempotently.
#[must_use]
pub(crate) fn close_action(
    hide_pref: bool,
    tray_available: bool,
    hide_supported: bool,
    already_hidden: bool,
) -> CloseAction {
    match (hide_pref, tray_available, hide_supported, already_hidden) {
        (false, _, _, _) => CloseAction::Exit,
        (true, true, true, _) => CloseAction::Hide,
        (true, _, _, _) => CloseAction::Minimize,
    }
}

/// One entry of the tray context menu, in display order.
#[derive(Debug, Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "the menu holds eight items; the VM message payload is the point"
)]
pub(crate) enum TrayItem {
    /// Show/focus the launcher window.
    Open {
        /// Menu label, in the locale active when the model was built.
        label: String,
    },
    /// A VM lifecycle action: the primary one for the current VM state,
    /// plus the always-present Screenshot, Fullscreen, Restart and Stop
    /// items (enabled only while their state allows them).
    VmAction {
        /// Which VM command this item drives.
        kind: TrayVmKind,
        /// Menu label, e.g. `Start VM`, in the active locale.
        label: String,
        /// Whether the action may run now (a suspend/resume migration in
        /// flight disables it).
        enabled: bool,
        /// Existing message the click is routed through.
        message: Message,
    },
    /// Visual separator between the VM action and Quit.
    Separator,
    /// Quit the launcher for real.
    Quit {
        /// Menu label, in the active locale.
        label: String,
    },
}

/// A tray interaction, translated to an existing `Message` by
/// [`message_for_tray_event`] before it reaches `update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayEvent {
    /// Open/focus the window (menu item, icon click or double-click).
    Open,
    /// A VM action item was activated; its concrete message is derived
    /// from the current model at poll time, so a click can never replay a
    /// stale action after the VM state changed.
    VmAction(TrayVmKind),
    /// Quit the launcher for real.
    Quit,
}

/// Builds the tray menu for the current studio state.
///
/// A suspended VM offers Resume, a running VM offers Suspend (when the
/// engine advertises `vm-suspend`) or Stop, and a stopped VM offers
/// Start. Any suspend/resume migration in flight (`suspend_busy`)
/// disables the action.
///
/// Order, top to bottom: the safe items first (Open, Screenshot,
/// Fullscreen), then the state-changing group (the primary action,
/// Restart, Stop) — suspend/restart/stop sit together at the bottom,
/// away from the items a casual click is most likely to hit — and Quit
/// last, behind a separator.
pub(crate) fn tray_menu_model(studio: &Studio) -> Vec<TrayItem> {
    let tr = &studio.locale;
    // Screenshot needs a running VM with no lifecycle work or capture
    // already in flight.
    let screenshot_action = TrayItem::VmAction {
        kind: TrayVmKind::Screenshot,
        label: tr.tr("tray-screenshot"),
        enabled: screenshot_enabled(studio),
        message: Message::TrayScreenshot,
    };
    // Fullscreen needs a running VM (the tick applies it to the guest
    // window once discovered) and a session that exposes that window
    // at all — disabled on a native Wayland session, like the
    // dashboard button.
    let fullscreen_action = TrayItem::VmAction {
        kind: TrayVmKind::Fullscreen,
        label: tr.tr("act-fullscreen-vm"),
        enabled: studio.vm.launched && fullscreen_guest_window_supported(),
        message: Message::ToggleFullscreen,
    };
    let primary = TrayVmKind::Primary;
    let vm_action = if studio.suspend.info.is_some() {
        TrayItem::VmAction {
            kind: primary,
            label: tr.tr("act-resume-vm"),
            enabled: !studio.suspend.busy,
            message: Message::ResumeVm,
        }
    } else if studio.vm.launched {
        if studio.suspend.supported {
            TrayItem::VmAction {
                kind: primary,
                label: tr.tr("act-suspend-vm"),
                enabled: !studio.suspend.busy,
                message: Message::SuspendVm,
            }
        } else {
            TrayItem::VmAction {
                kind: primary,
                label: tr.tr("act-stop-vm"),
                enabled: !studio.suspend.busy,
                message: Message::StopVm,
            }
        }
    } else {
        TrayItem::VmAction {
            kind: primary,
            label: tr.tr("act-start-vm"),
            enabled: !studio.suspend.busy,
            message: Message::StartVm,
        }
    };
    // Restart needs a running VM and no lifecycle work already in flight.
    let lifecycle_busy = studio.suspend.busy
        || studio.vm.deleting
        || studio.pending_action.as_ref().is_some_and(|job| {
            matches!(
                job.kind,
                crate::ActionKind::Launch | crate::ActionKind::Restart
            )
        });
    let restart_action = TrayItem::VmAction {
        kind: TrayVmKind::Restart,
        label: tr.tr("act-restart-vm"),
        enabled: studio.vm.launched && !lifecycle_busy,
        message: Message::RestartVm,
    };
    // Stop closes the state-changing group: an explicit graceful stop
    // (the plain `StopVm` path, never force-stop — that stays behind the
    // dashboard confirmation and the CLI) for a launched VM whose tray
    // status is not Busy, the same busy definition Screenshot uses.
    let stop_action = TrayItem::VmAction {
        kind: TrayVmKind::Stop,
        label: tr.tr("act-stop-vm"),
        enabled: studio.vm.launched && vm_tray_status(studio) != TrayVmStatus::Busy,
        message: Message::StopVm,
    };
    // The explicit Stop item is omitted when the primary action already
    // IS Stop (a running VM whose engine cannot suspend): two identical
    // "Stop VM" entries would sit back to back in the menu.
    let primary_is_stop =
        studio.vm.launched && studio.suspend.info.is_none() && !studio.suspend.supported;
    let mut items = vec![
        TrayItem::Open {
            label: tr.tr("tray-open"),
        },
        screenshot_action,
        fullscreen_action,
        vm_action,
        restart_action,
    ];
    if !primary_is_stop {
        items.push(stop_action);
    }
    items.push(TrayItem::Separator);
    items.push(TrayItem::Quit {
        label: tr.tr("tray-quit"),
    });
    items
}

/// A stable text signature of a menu model: label plus enabled state per
/// entry. The tick handler rebuilds the real menu only when this changes.
pub(crate) fn tray_menu_signature(items: &[TrayItem]) -> String {
    let mut signature = String::new();
    for item in items {
        match item {
            TrayItem::Open { label } => {
                signature.push_str("open:");
                signature.push_str(label);
                signature.push('\n');
            }
            TrayItem::VmAction {
                kind,
                label,
                enabled,
                ..
            } => {
                signature.push_str(match kind {
                    TrayVmKind::Primary => "vm:",
                    TrayVmKind::Restart => "restart:",
                    TrayVmKind::Fullscreen => "fullscreen:",
                    TrayVmKind::Screenshot => "screenshot:",
                    TrayVmKind::Stop => "stop:",
                });
                signature.push_str(label);
                signature.push_str(if *enabled { ":on\n" } else { ":off\n" });
            }
            TrayItem::Separator => signature.push_str("separator\n"),
            TrayItem::Quit { label } => {
                signature.push_str("quit:");
                signature.push_str(label);
                signature.push('\n');
            }
        }
    }
    signature
}

/// The full tray render signature: the menu signature plus the VM
/// status that selects the status-dot icon (and tooltip state). The
/// tick handler compares this before rebuilding, so a pure status flip
/// (same menu labels, different dot) still re-renders the icon, and it
/// only advances after the platform rebuild reports success.
pub(crate) fn tray_render_signature(items: &[TrayItem], status: TrayVmStatus) -> String {
    format!("{}\nstatus:{status:?}", tray_menu_signature(items))
}

/// Translates a tray interaction into the existing message that performs
/// it, or `None` when the action is currently disabled (a stale click).
pub(crate) fn message_for_tray_event(studio: &Studio, event: TrayEvent) -> Option<Message> {
    match event {
        TrayEvent::Open => Some(Message::TrayOpen),
        TrayEvent::Quit => Some(Message::Exit),
        TrayEvent::VmAction(kind) => {
            tray_menu_model(studio)
                .into_iter()
                .find_map(|item| match item {
                    TrayItem::VmAction {
                        kind: item_kind,
                        enabled: true,
                        message,
                        ..
                    } if item_kind == kind => Some(message),
                    _ => None,
                })
        }
    }
}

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

/// Creates the platform tray icon with `items` as its menu. Returns
/// `false` when the platform, the icon render or the desktop
/// integration is unavailable; the launcher then simply has no tray.
/// Boot diagnostics that must distinguish *why* use
/// [`init_tray_status`] instead.
pub(crate) fn init_tray(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> bool {
    platform::init(items, status, tooltip)
}

/// Creates the platform tray icon like [`init_tray`], reporting how the
/// attempt ended so the caller can explain a missing tray (Linux:
/// watcher absent versus probe indeterminate) instead of failing
/// silently.
pub(crate) fn init_tray_status(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
) -> TrayInit {
    platform::init_status(items, status, tooltip)
}

/// Replaces the tray menu with `items` (a no-op without a tray).
/// Returns whether the platform menu now holds `items`; on failure the
/// previous menu stays in place, so a caller can retry instead of
/// advancing its rebuild signature past a menu that never landed.
/// Silent like [`init_tray`]: the tray exposes no log channel.
pub(crate) fn rebuild_tray(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> bool {
    platform::rebuild(items, status, tooltip)
}

/// The sink the platform listener threads push [`TrayEvent`]s into; set
/// when the iced subscription stream starts and replaced if it restarts.
static TRAY_EVENT_SINK: Mutex<Option<mpsc::UnboundedSender<TrayEvent>>> = Mutex::new(None);

/// Delivers a platform tray interaction to the UI subscription without
/// blocking (a no-op until the subscription stream is running).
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

/// Pixel size of the rendered tray icon (square).
#[cfg(any(windows, target_os = "linux"))]
const TRAY_ICON_SIZE: u32 = 32;

/// The application icon (also the exe/window icon), decoded for the tray.
#[cfg(any(windows, target_os = "linux"))]
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/reims-studio.png");

/// Cache of the decoded 32x32 RGBA icon, rendered at most once.
#[cfg(any(windows, target_os = "linux"))]
static TRAY_ICON_RGBA: OnceLock<Option<Vec<u8>>> = OnceLock::new();

/// The tray icon pixels (32x32 RGBA), decoded once and cached.
#[cfg(any(windows, target_os = "linux"))]
fn tray_icon_rgba() -> Option<&'static [u8]> {
    TRAY_ICON_RGBA.get_or_init(render_tray_icon_rgba).as_deref()
}

/// Decodes the bundled app icon PNG and downscales it to a 32x32 RGBA bitmap.
#[cfg(any(windows, target_os = "linux"))]
fn render_tray_icon_rgba() -> Option<Vec<u8>> {
    let decoded = image::load_from_memory(APP_ICON_PNG).ok()?;
    let resized = decoded.resize_exact(
        TRAY_ICON_SIZE,
        TRAY_ICON_SIZE,
        image::imageops::FilterType::Triangle,
    );
    Some(resized.to_rgba8().into_raw())
}

/// Status-dot geometry in the 32x32 icon: a circle centred near the
/// bottom-right corner, supersampled 4x4 per pixel (the dot-pixel
/// approach of the Go tray this ports).
#[cfg(any(windows, target_os = "linux"))]
const DOT_CENTER: f32 = 25.5;
/// Outer dot radius in pixels.
#[cfg(any(windows, target_os = "linux"))]
const DOT_RADIUS: f32 = 6.5;
/// Inner (hole) radius of the stopped state's grey ring.
#[cfg(any(windows, target_os = "linux"))]
const DOT_RING_INNER: f32 = 3.5;
/// Green of the running dot.
#[cfg(any(windows, target_os = "linux"))]
const DOT_RUNNING: [u8; 3] = [0x30, 0xD1, 0x58];
/// Orange of the suspended/busy marks.
#[cfg(any(windows, target_os = "linux"))]
const DOT_ORANGE: [u8; 3] = [0xFF, 0x9F, 0x0A];
/// Grey of the stopped ring.
#[cfg(any(windows, target_os = "linux"))]
const DOT_STOPPED: [u8; 3] = [0x8E, 0x8E, 0x93];

/// How much of pixel `(x, y)` the status mark covers, per
/// classification, from 4x4 supersampling: `(filled, ring, hole)`.
/// Running/Busy fill the circle, Suspended fills two pause bars
/// (counted as `filled`), Stopped fills only the ring band and clears
/// the hole. Subsample points are the pixel's 4x4 grid centres.
#[cfg(any(windows, target_os = "linux"))]
fn dot_coverage(x: u32, y: u32, status: TrayVmStatus) -> (f32, f32, f32) {
    let mut filled = 0_u32;
    let mut ring = 0_u32;
    let mut hole = 0_u32;
    for sub_y in 0..4_u32 {
        for sub_x in 0..4_u32 {
            #[expect(
                clippy::cast_precision_loss,
                reason = "pixel coordinates and quarter offsets are tiny integers exactly representable in f32"
            )]
            let (px, py) = (
                x as f32 + (sub_x as f32 + 0.5) / 4.0,
                y as f32 + (sub_y as f32 + 0.5) / 4.0,
            );
            let inside = match status {
                TrayVmStatus::Running | TrayVmStatus::Busy => {
                    let dx = px - DOT_CENTER;
                    let dy = py - DOT_CENTER;
                    dx * dx + dy * dy <= DOT_RADIUS * DOT_RADIUS
                }
                TrayVmStatus::Suspended => {
                    // Two pause bars inside the dot's bounding square.
                    (21.0..24.0).contains(&px) || (27.0..30.0).contains(&px)
                }
                TrayVmStatus::Stopped => false,
            };
            if inside {
                filled += 1;
                continue;
            }
            if status == TrayVmStatus::Stopped {
                let dx = px - DOT_CENTER;
                let dy = py - DOT_CENTER;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq <= DOT_RING_INNER * DOT_RING_INNER {
                    hole += 1;
                } else if dist_sq <= DOT_RADIUS * DOT_RADIUS {
                    ring += 1;
                }
            }
        }
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "counts are 0..=16, exactly representable in f32"
    )]
    (filled as f32 / 16.0, ring as f32 / 16.0, hole as f32 / 16.0)
}

/// Rounds and clamps a blended channel into a byte.
#[cfg(any(windows, target_os = "linux"))]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "value is rounded and clamped into 0..=255 immediately before the conversion"
)]
fn blend_byte(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

/// Source-over blend of a solid `color` at `coverage` (0..=1) onto a
/// non-premultiplied RGBA `pixel`, in place.
#[cfg(any(windows, target_os = "linux"))]
fn blend_dot(pixel: &mut [u8], color: [u8; 3], coverage: f32) {
    if coverage <= 0.0 {
        return;
    }
    let (base_a, base_r, base_g, base_b) = (
        f32::from(pixel[3]) / 255.0,
        f32::from(pixel[0]),
        f32::from(pixel[1]),
        f32::from(pixel[2]),
    );
    let out_a = coverage + base_a * (1.0 - coverage);
    if out_a <= 0.0 {
        pixel.copy_from_slice(&[color[0], color[1], color[2], 0]);
        return;
    }
    let blend = |base: f32, over: u8| {
        let over = f32::from(over);
        (over * coverage + base * base_a * (1.0 - coverage)) / out_a
    };
    pixel[0] = blend_byte(blend(base_r, color[0]));
    pixel[1] = blend_byte(blend(base_g, color[1]));
    pixel[2] = blend_byte(blend(base_b, color[2]));
    pixel[3] = blend_byte(out_a * 255.0);
}

/// Composites the status mark for `status` onto a copy of the base
/// 32x32 icon. A base of the wrong length is returned unchanged (the
/// caller only ever passes [`render_tray_icon_rgba`]'s output).
#[cfg(any(windows, target_os = "linux"))]
fn apply_status_overlay(base: &[u8], status: TrayVmStatus) -> Vec<u8> {
    let mut pixels = base.to_vec();
    let expected = (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize;
    if pixels.len() != expected {
        return pixels;
    }
    let size = TRAY_ICON_SIZE;
    for y in 0..size {
        for x in 0..size {
            let (filled, ring, hole) = dot_coverage(x, y, status);
            if filled <= 0.0 && ring <= 0.0 && hole <= 0.0 {
                continue;
            }
            let start = ((y * size + x) * 4) as usize;
            let pixel = &mut pixels[start..start + 4];
            match status {
                TrayVmStatus::Running => blend_dot(pixel, DOT_RUNNING, filled),
                TrayVmStatus::Busy | TrayVmStatus::Suspended => {
                    blend_dot(pixel, DOT_ORANGE, filled);
                }
                TrayVmStatus::Stopped => {
                    blend_dot(pixel, DOT_STOPPED, ring);
                    // Clear the ring's hole so the centre reads as an
                    // empty ring even over opaque icon artwork.
                    let cleared = f32::from(pixel[3]) * (1.0 - hole);
                    pixel[3] = blend_byte(cleared);
                    if pixel[3] == 0 {
                        pixel[0] = 0;
                        pixel[1] = 0;
                        pixel[2] = 0;
                    }
                }
            }
        }
    }
    pixels
}

/// Cache of the per-status composited icons (Stopped, Running,
/// Suspended, Busy), each rendered at most once from the cached base.
#[cfg(any(windows, target_os = "linux"))]
static TRAY_STATUS_ICONS: OnceLock<[Option<Vec<u8>>; 4]> = OnceLock::new();

/// The tray icon pixels for `status` (base icon plus status dot),
/// cached per status.
#[cfg(any(windows, target_os = "linux"))]
fn tray_icon_rgba_for_status(status: TrayVmStatus) -> Option<&'static [u8]> {
    let cache = TRAY_STATUS_ICONS.get_or_init(|| {
        [
            TrayVmStatus::Stopped,
            TrayVmStatus::Running,
            TrayVmStatus::Suspended,
            TrayVmStatus::Busy,
        ]
        .map(|one| tray_icon_rgba().map(|base| apply_status_overlay(base, one)))
    });
    let index = match status {
        TrayVmStatus::Stopped => 0,
        TrayVmStatus::Running => 1,
        TrayVmStatus::Suspended => 2,
        TrayVmStatus::Busy => 3,
    };
    cache[index].as_deref()
}

/// Windows backend: `tray-icon` + `muda`, created and polled on the
/// iced event-loop thread (hence the thread-local-handle).
#[cfg(windows)]
mod platform {
    use std::cell::RefCell;
    use std::sync::OnceLock;

    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{
        TRAY_ICON_SIZE, TrayEvent, TrayInit, TrayItem, TrayVmKind, TrayVmStatus,
        tray_icon_rgba_for_status,
    };

    /// Menu id of the Open item.
    const ID_OPEN: &str = "reims-tray-open";
    /// Menu id of the VM action item.
    const ID_VM: &str = "reims-tray-vm";
    /// Menu id of the Restart item.
    const ID_VM_RESTART: &str = "reims-tray-vm-restart";
    /// Menu id of the Fullscreen item.
    const ID_VM_FULLSCREEN: &str = "reims-tray-vm-fullscreen";
    /// Menu id of the Screenshot item.
    const ID_VM_SCREENSHOT: &str = "reims-tray-vm-screenshot";
    /// Menu id of the Stop item.
    const ID_VM_STOP: &str = "reims-tray-vm-stop";
    /// Menu id of the Quit item.
    const ID_QUIT: &str = "reims-tray-quit";

    thread_local! {
        /// The tray icon on the thread that created it (main/UI thread).
        static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    /// Builds a fresh muda menu for the model items, or `None` when the
    /// shell rejects an item: a partial menu (e.g. one missing Quit) is
    /// never shown, mirroring [`init`]'s all-or-nothing icon/build.
    fn build_menu(items: &[TrayItem]) -> Option<muda::Menu> {
        let menu = muda::Menu::new();
        for item in items {
            let appended = match item {
                TrayItem::Open { label } => {
                    menu.append(&muda::MenuItem::with_id(ID_OPEN, label, true, None))
                }
                TrayItem::VmAction {
                    kind,
                    label,
                    enabled,
                    ..
                } => {
                    let id = match kind {
                        TrayVmKind::Primary => ID_VM,
                        TrayVmKind::Restart => ID_VM_RESTART,
                        TrayVmKind::Fullscreen => ID_VM_FULLSCREEN,
                        TrayVmKind::Screenshot => ID_VM_SCREENSHOT,
                        TrayVmKind::Stop => ID_VM_STOP,
                    };
                    menu.append(&muda::MenuItem::with_id(id, label, *enabled, None))
                }
                TrayItem::Separator => menu.append(&muda::PredefinedMenuItem::separator()),
                TrayItem::Quit { label } => {
                    menu.append(&muda::MenuItem::with_id(ID_QUIT, label, true, None))
                }
            };
            appended.ok()?;
        }
        Some(menu)
    }

    /// The status-dot icon for `status` as a `tray_icon::Icon`, or
    /// `None` when the base render failed.
    fn status_icon(status: TrayVmStatus) -> Option<tray_icon::Icon> {
        let rgba = tray_icon_rgba_for_status(status)?;
        tray_icon::Icon::from_rgba(rgba.to_vec(), TRAY_ICON_SIZE, TRAY_ICON_SIZE).ok()
    }

    /// Creates the tray icon; `false` when the icon render or the shell
    /// tray is unavailable.
    fn init_inner(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> bool {
        TRAY.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_some() {
                return true;
            }
            let Some(icon) = status_icon(status) else {
                return false;
            };
            let Some(menu) = build_menu(items) else {
                return false;
            };
            let built = TrayIconBuilder::new()
                .with_id("reims-studio")
                .with_menu(Box::new(menu))
                .with_icon(icon)
                .with_tooltip(tooltip)
                // Left-click opens the window (polled below); right-click
                // still shows the menu. A double-click opens too.
                .with_menu_on_left_click(false)
                .build();
            match built {
                Ok(tray) => {
                    *slot = Some(tray);
                    true
                }
                Err(_) => false,
            }
        })
    }

    /// Creates the tray icon, reporting only the boolean outcome: there
    /// is no host probe on Windows.
    pub(super) fn init(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> bool {
        init_status(items, status, tooltip).available()
    }

    /// [`init_inner`] as a [`TrayInit`]: ready when the icon was created,
    /// indeterminate (and not running) otherwise.
    pub(super) fn init_status(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> TrayInit {
        if init_inner(items, status, tooltip) {
            TrayInit::Ready
        } else {
            TrayInit::Indeterminate { running: false }
        }
    }

    /// Replaces the tray menu with a fresh muda menu for `items` and
    /// re-renders the status-dot icon and tooltip for `status`.
    /// `false` (no tray, or the shell rejected an item/icon) leaves the
    /// previous render in place so the caller retries next tick.
    pub(super) fn rebuild(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> bool {
        TRAY.with(|slot| {
            let slot = slot.borrow();
            let Some(tray) = slot.as_ref() else {
                return false;
            };
            let Some(menu) = build_menu(items) else {
                return false;
            };
            let Some(icon) = status_icon(status) else {
                return false;
            };
            tray.set_menu(Some(Box::new(menu)));
            tray.set_icon(Some(icon)).is_ok() && tray.set_tooltip(Some(tooltip)).is_ok()
        })
    }

    /// Maps a muda menu item id to its tray interaction.
    fn menu_event_to_tray(id: &str) -> Option<TrayEvent> {
        if id == ID_OPEN {
            Some(TrayEvent::Open)
        } else if id == ID_VM {
            Some(TrayEvent::VmAction(TrayVmKind::Primary))
        } else if id == ID_VM_RESTART {
            Some(TrayEvent::VmAction(TrayVmKind::Restart))
        } else if id == ID_VM_FULLSCREEN {
            Some(TrayEvent::VmAction(TrayVmKind::Fullscreen))
        } else if id == ID_VM_SCREENSHOT {
            Some(TrayEvent::VmAction(TrayVmKind::Screenshot))
        } else if id == ID_VM_STOP {
            Some(TrayEvent::VmAction(TrayVmKind::Stop))
        } else if id == ID_QUIT {
            Some(TrayEvent::Quit)
        } else {
            None
        }
    }

    /// Maps a tray-icon click/double-click to its tray interaction.
    fn icon_event_to_tray(event: &TrayIconEvent) -> Option<TrayEvent> {
        match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Down,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => Some(TrayEvent::Open),
            _ => None,
        }
    }

    /// Starts the blocking listener threads for muda and tray-icon events
    /// once: each thread parks on its channel and forwards interactions
    /// straight into the iced subscription stream.
    pub(super) fn start_forwarding() {
        static STARTED: OnceLock<()> = OnceLock::new();
        STARTED.get_or_init(|| {
            let menu_events = muda::MenuEvent::receiver().clone();
            let _ = std::thread::Builder::new()
                .name(String::from("reims-tray-menu"))
                .spawn(move || {
                    while let Ok(event) = menu_events.recv() {
                        if let Some(tray_event) = menu_event_to_tray(event.id.as_ref()) {
                            super::emit_tray_event(tray_event);
                        }
                    }
                });
            let icon_events = TrayIconEvent::receiver().clone();
            let _ = std::thread::Builder::new()
                .name(String::from("reims-tray-icon"))
                .spawn(move || {
                    while let Ok(event) = icon_events.recv() {
                        if let Some(tray_event) = icon_event_to_tray(&event) {
                            super::emit_tray_event(tray_event);
                        }
                    }
                });
        });
    }

    #[cfg(test)]
    mod tests {
        use super::{
            ID_OPEN, ID_QUIT, ID_VM, ID_VM_FULLSCREEN, ID_VM_RESTART, ID_VM_SCREENSHOT, ID_VM_STOP,
            menu_event_to_tray,
        };
        use crate::tray::{TrayEvent, TrayVmKind};

        /// Every tray menu id maps to the interaction of its own item, and
        /// unknown ids are ignored.
        #[test]
        fn menu_ids_map_to_tray_events() {
            assert_eq!(menu_event_to_tray(ID_OPEN), Some(TrayEvent::Open));
            assert_eq!(
                menu_event_to_tray(ID_VM),
                Some(TrayEvent::VmAction(TrayVmKind::Primary))
            );
            assert_eq!(
                menu_event_to_tray(ID_VM_RESTART),
                Some(TrayEvent::VmAction(TrayVmKind::Restart))
            );
            assert_eq!(
                menu_event_to_tray(ID_VM_FULLSCREEN),
                Some(TrayEvent::VmAction(TrayVmKind::Fullscreen))
            );
            assert_eq!(
                menu_event_to_tray(ID_VM_SCREENSHOT),
                Some(TrayEvent::VmAction(TrayVmKind::Screenshot))
            );
            assert_eq!(
                menu_event_to_tray(ID_VM_STOP),
                Some(TrayEvent::VmAction(TrayVmKind::Stop))
            );
            assert_eq!(menu_event_to_tray(ID_QUIT), Some(TrayEvent::Quit));
            assert_eq!(menu_event_to_tray("some-other-menu"), None);
        }

        /// Every menu item owns a distinct id, so a click can never be
        /// routed to the wrong item.
        #[test]
        fn menu_ids_are_unique() {
            let mut ids = [
                ID_OPEN,
                ID_VM,
                ID_VM_RESTART,
                ID_VM_FULLSCREEN,
                ID_VM_SCREENSHOT,
                ID_VM_STOP,
                ID_QUIT,
            ]
            .to_vec();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), 7, "menu ids must be unique: {ids:?}");
        }
    }
}

/// Linux backend: `ksni` (StatusNotifierItem over D-Bus) via its
/// blocking API, which owns its service thread and runtime.
#[cfg(target_os = "linux")]
mod platform {
    use std::cell::RefCell;
    use std::sync::mpsc::{Sender, channel};

    use ksni::blocking::TrayMethods as _;

    use super::{
        TRAY_ICON_SIZE, TrayEvent, TrayInit, TrayItem, TrayVmStatus, parse_name_has_owner,
        tray_icon_rgba_for_status, tray_init_outcome,
    };

    /// Live ksni state: the service handle used to push menu/model
    /// changes to the D-Bus service.
    struct State {
        /// Handle used to push menu model changes to the D-Bus service.
        handle: ksni::blocking::Handle<LinuxTray>,
    }

    thread_local! {
        /// The ksni tray on the thread that created it (main/UI thread).
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    /// The `ksni::Tray` implementation: its `menu()` renders whatever
    /// model snapshot `items` currently holds, and its callbacks only
    /// enqueue [`TrayEvent`]s for the forwarding listener thread.
    struct LinuxTray {
        /// Channel to the forwarding listener thread.
        sender: Sender<TrayEvent>,
        /// Current menu model snapshot.
        items: Vec<TrayItem>,
        /// Rendered monitor icon (with status dot) as ARGB32, when
        /// rendering succeeded.
        icon: Option<ksni::Icon>,
        /// Current tooltip text (`Reims Studio — {state}`).
        tooltip: String,
    }

    /// Converts the rendered RGBA icon for `status` to ksni's ARGB32
    /// pixmap format.
    fn argb_icon(status: TrayVmStatus) -> Option<ksni::Icon> {
        let rgba = tray_icon_rgba_for_status(status)?;
        let mut data = rgba.to_vec();
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1);
        }
        Some(ksni::Icon {
            width: i32::try_from(TRAY_ICON_SIZE).unwrap_or(i32::MAX),
            height: i32::try_from(TRAY_ICON_SIZE).unwrap_or(i32::MAX),
            data,
        })
    }

    impl LinuxTray {
        /// One clickable standard menu entry that enqueues `event`.
        fn standard(&self, label: &str, enabled: bool, event: TrayEvent) -> ksni::MenuItem<Self> {
            let sender = self.sender.clone();
            ksni::menu::StandardItem {
                label: label.to_owned(),
                enabled,
                activate: Box::new(move |_this: &mut Self| {
                    let _ = sender.send(event);
                }),
                ..Default::default()
            }
            .into()
        }
    }

    impl ksni::Tray for LinuxTray {
        fn id(&self) -> String {
            String::from("reims-studio")
        }

        fn title(&self) -> String {
            String::from("Reims Studio")
        }

        fn icon_name(&self) -> String {
            // The pixmap below is the real icon; the name is only a
            // fallback for hosts that cannot take pixmaps.
            String::from("reims-studio")
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            self.icon.clone().into_iter().collect()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                icon_name: String::new(),
                icon_pixmap: Vec::new(),
                title: String::new(),
                description: self.tooltip.clone(),
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            // Left-click on the tray icon opens the launcher; the menu
            // is one right-click away (MENU_ON_ACTIVATE stays false).
            let _ = self.sender.send(TrayEvent::Open);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            self.items
                .iter()
                .map(|item| match item {
                    TrayItem::Open { label } => self.standard(label, true, TrayEvent::Open),
                    TrayItem::VmAction {
                        kind,
                        label,
                        enabled,
                        ..
                    } => self.standard(label, *enabled, TrayEvent::VmAction(*kind)),
                    TrayItem::Separator => ksni::MenuItem::Separator,
                    TrayItem::Quit { label } => self.standard(label, true, TrayEvent::Quit),
                })
                .collect()
        }
    }

    /// Creates the tray item, reporting the probe outcome: ready when a
    /// watcher was confirmed and the spawn landed, [`TrayInit::NoWatcher`]
    /// when the probe proved none exists (nothing spawned), and
    /// indeterminate for the soft-wait fallback or a failed spawn.
    fn init_inner(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> TrayInit {
        STATE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_some() {
                return TrayInit::Ready;
            }
            // Probe for a StatusNotifierWatcher (absent on a stock GNOME
            // session): with one present, `assume_sni_available(false)`
            // fails fast when the host never answers; with none present,
            // do not spawn an invisible service at all — the tick
            // handler's retry re-probes when a watcher/extension appears.
            // An indeterminate probe (gdbus missing/timed out/unparsable)
            // keeps the old soft-wait fallback.
            let has_watcher = crate::output::run_gdbus(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus.NameHasOwner",
                &["org.kde.StatusNotifierWatcher"],
            )
            .and_then(|text| parse_name_has_owner(&text));
            let assume_sni_available = match has_watcher {
                Some(true) => false,
                Some(false) => return TrayInit::NoWatcher,
                None => true,
            };
            let (sender, events) = channel();
            let tray = LinuxTray {
                sender,
                items: items.to_vec(),
                icon: argb_icon(status),
                tooltip: tooltip.to_owned(),
            };
            // Keep the service alive across a not-yet-ready desktop
            // (watcher/host may appear moments after login launch) when
            // only the indeterminate-probe fallback spawned it.
            match tray.assume_sni_available(assume_sni_available).spawn() {
                Ok(handle) => {
                    *slot = Some(State { handle });
                    // `ksni` callbacks run on its own service thread and
                    // push into the std channel; this listener parks on the
                    // receiver and wakes the iced subscription immediately.
                    let _ = std::thread::Builder::new()
                        .name(String::from("reims-tray-events"))
                        .spawn(move || {
                            while let Ok(event) = events.recv() {
                                super::emit_tray_event(event);
                            }
                        });
                    tray_init_outcome(has_watcher, true)
                }
                Err(_) => tray_init_outcome(has_watcher, false),
            }
        })
    }

    /// Creates the tray item; `false` when no session bus or
    /// StatusNotifier host answers (see [`init_inner`] for the split).
    pub(super) fn init(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> bool {
        init_status(items, status, tooltip).available()
    }

    /// Creates the tray item, reporting the probe outcome.
    pub(super) fn init_status(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> TrayInit {
        init_inner(items, status, tooltip)
    }

    /// Pushes the new menu model, status icon and tooltip into the
    /// running ksni service. `false` (no service, or the update
    /// failed) keeps the old render.
    pub(super) fn rebuild(items: &[TrayItem], status: TrayVmStatus, tooltip: &str) -> bool {
        STATE.with(|slot| {
            let slot = slot.borrow();
            let Some(state) = slot.as_ref() else {
                return false;
            };
            let items = items.to_vec();
            let icon = argb_icon(status);
            let tooltip = tooltip.to_owned();
            state
                .handle
                .update(|tray: &mut LinuxTray| {
                    tray.items = items;
                    tray.icon = icon;
                    tray.tooltip = tooltip;
                })
                .is_some()
        })
    }

    /// The Linux listener thread starts with the tray service itself
    /// (see `init_inner`), so there is nothing to start here.
    pub(super) fn start_forwarding() {}
}

/// Stub backend for platforms without a tray implementation.
#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::{TrayInit, TrayItem, TrayVmStatus};

    /// No tray on this platform.
    pub(super) fn init(_items: &[TrayItem], _status: TrayVmStatus, _tooltip: &str) -> bool {
        init_status(_items, _status, _tooltip).available()
    }

    /// No tray on this platform: never ready, never confirmed absent —
    /// indeterminate and not running, like a failed Windows init.
    pub(super) fn init_status(
        _items: &[TrayItem],
        _status: TrayVmStatus,
        _tooltip: &str,
    ) -> TrayInit {
        TrayInit::Indeterminate { running: false }
    }

    /// No tray to rebuild.
    pub(super) fn rebuild(_items: &[TrayItem], _status: TrayVmStatus, _tooltip: &str) -> bool {
        false
    }

    /// No tray events on this platform.
    pub(super) fn start_forwarding() {}
}

/// The raw handle of an iced main window as a platform `u64` (Win32
/// `HWND` or X11 XID), extracted through the `window::run` callback:
/// the pinned iced re-exports `raw_window_handle` from
/// `iced::window`, and its `Window` trait gives `window_handle()`
/// directly, so no new dependency edge is needed for this. Other
/// handle kinds (Wayland, …) yield `None` — there is no honest raw id
/// to hand the platform hide to.
fn raw_handle_u64(window: &dyn iced::window::Window) -> Option<u64> {
    use iced::window::raw_window_handle::RawWindowHandle;

    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => u64::try_from(handle.hwnd.get()).ok(),
        RawWindowHandle::Xlib(handle) => {
            // `c_ulong` is u64 on Linux (LP64) and u32 on Windows, where
            // this arm is compiled but never taken.
            #[cfg(target_os = "linux")]
            {
                Some(handle.window)
            }
            #[cfg(not(target_os = "linux"))]
            {
                Some(u64::from(handle.window))
            }
        }
        _ => None,
    }
}

/// True-hides the main window `id` through the platform layer.
///
/// The platform call itself runs inside the `window::run` callback, on
/// iced's event-loop thread, where `ShowWindow` belongs; the boolean
/// result comes back as [`Message::WindowHiddenApplied`] so the
/// handler can fall back to minimizing when the hide did not land and
/// can record `hidden` only on success. On Linux/X11 the platform
/// half is only the skip-taskbar message (variant C′), so a successful
/// hide chains the app-side minimize before reporting applied —
/// otherwise the window would stay mapped with no taskbar entry.
pub(crate) fn hide_main_window_task(id: iced::window::Id) -> iced::Task<Message> {
    iced::window::run(id, |window| {
        raw_handle_u64(window).is_some_and(reims_platform::hide_main_window)
    })
    .then(move |applied| {
        #[cfg(target_os = "linux")]
        if applied {
            return iced::window::minimize::<()>(id, true)
                .then(move |()| iced::Task::done(Message::WindowHiddenApplied(id, true)));
        }
        iced::Task::done(Message::WindowHiddenApplied(id, applied))
    })
}

/// [`hide_main_window_task`] for the latest window, for the
/// `--background` startup path where no close request supplied an id.
pub(crate) fn hide_main_window_task_latest() -> iced::Task<Message> {
    iced::window::latest().then(|id| match id {
        Some(id) => hide_main_window_task(id),
        None => iced::Task::none(),
    })
}

/// Applies (or removes) the launch-at-login entry on a blocking
/// worker — the Windows path spawns a bounded PowerShell, which must
/// never run on the UI thread — and reports through
/// [`Message::AutostartFinished`].
pub(crate) fn autostart_apply_task(
    enabled: bool,
    exe: std::path::PathBuf,
    workdir: std::path::PathBuf,
) -> iced::Task<Message> {
    iced::Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                reims_platform::apply_autostart(enabled, &exe, &workdir)
            })
            .await
            .unwrap_or_else(|error| Err(format!("autostart task failed: {error}")))
        },
        move |result| Message::AutostartFinished { enabled, result },
    )
}

/// Restores and focuses the main window from the tray: when the window
/// was true-hidden, platform-show it first, then un-minimize (focus
/// does not take while minimized), then gain focus. Tasks are chained,
/// not batched, so the order is guaranteed. The in-memory `hidden`
/// flag clears as the open is issued — the chained minimize(false)
/// restores visibility even if the platform show raced the window
/// manager, and keeping a stale `hidden = true` would misroute the
/// next close decision.
pub(crate) fn tray_open_task(studio: &mut Studio) -> iced::Task<Message> {
    let was_hidden = studio.tray.hidden;
    studio.tray.hidden = false;
    iced::window::latest().then(move |id| match id {
        Some(id) => {
            let show: iced::Task<()> = if was_hidden {
                iced::window::run(id, |window| {
                    raw_handle_u64(window).is_some_and(reims_platform::show_main_window)
                })
                .map(|_| ())
            } else {
                iced::Task::none()
            };
            show.then(move |()| {
                iced::window::minimize::<()>(id, false).then(move |()| iced::window::gain_focus(id))
            })
        }
        None => iced::Task::none(),
    })
}

#[cfg(test)]
mod tests {
    use crate::Message;
    use crate::test_support::{suspended_info, test_studio};
    use crate::tray::CloseAction;
    use crate::tray::TRAY_ICON_SIZE;
    use crate::tray::TrayEvent;
    use crate::tray::TrayInit;
    use crate::tray::TrayItem;
    use crate::tray::TrayVmKind;
    use crate::tray::TrayVmStatus;
    use crate::tray::close_action;
    use crate::tray::message_for_tray_event;
    use crate::tray::parse_name_has_owner;
    use crate::tray::screenshot_enabled;
    use crate::tray::tray_icon_rgba;
    use crate::tray::tray_init_outcome;
    use crate::tray::tray_menu_model;
    use crate::tray::tray_menu_signature;
    use crate::tray::tray_render_signature;
    use crate::tray::vm_tray_status;

    /// The primary VM action of a model, with its label/enabled/message.
    fn vm_action(items: &[TrayItem]) -> (String, bool, &Message) {
        match items.get(3) {
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Primary,
                label,
                enabled,
                message,
            }) => (label.clone(), *enabled, message),
            other => panic!("expected a primary VM action at index 3, got {other:?}"),
        }
    }

    /// The fixed frame around the VM actions: Open, Screenshot,
    /// Fullscreen, primary action, Restart, Stop (omitted when the
    /// primary action already is Stop), separator, Quit.
    fn assert_frame(items: &[TrayItem]) {
        assert!(items.len() == 7 || items.len() == 8, "{items:?}");
        assert!(matches!(items.first(), Some(TrayItem::Open { .. })));
        assert!(matches!(
            items.get(1),
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Screenshot,
                ..
            })
        ));
        assert!(matches!(
            items.get(2),
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Fullscreen,
                ..
            })
        ));
        assert!(matches!(
            items.get(3),
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Primary,
                ..
            })
        ));
        assert!(matches!(
            items.get(4),
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Restart,
                ..
            })
        ));
        if items.len() == 8 {
            assert!(matches!(
                items.get(5),
                Some(TrayItem::VmAction {
                    kind: TrayVmKind::Stop,
                    ..
                })
            ));
            assert!(matches!(items.get(6), Some(TrayItem::Separator)));
            assert!(matches!(items.get(7), Some(TrayItem::Quit { .. })));
        } else {
            assert!(
                !items.iter().any(|item| matches!(
                    item,
                    TrayItem::VmAction {
                        kind: TrayVmKind::Stop,
                        ..
                    }
                )),
                "no explicit Stop item when the primary action already is Stop: {items:?}"
            );
            assert!(matches!(items.get(5), Some(TrayItem::Separator)));
            assert!(matches!(items.get(6), Some(TrayItem::Quit { .. })));
        }
    }

    /// The Restart item of a model, with its label and enabled state.
    fn restart_action(items: &[TrayItem]) -> (String, bool) {
        match items.get(4) {
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Restart,
                label,
                enabled,
                ..
            }) => (label.clone(), *enabled),
            other => panic!("expected a Restart action at index 4, got {other:?}"),
        }
    }

    /// The Fullscreen item of a model, with its label, enabled state
    /// and message.
    fn fullscreen_action(items: &[TrayItem]) -> (String, bool, &Message) {
        match items.get(2) {
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Fullscreen,
                label,
                enabled,
                message,
            }) => (label.clone(), *enabled, message),
            other => panic!("expected a Fullscreen action at index 2, got {other:?}"),
        }
    }

    /// The Screenshot item of a model, with its label, enabled state
    /// and message.
    fn screenshot_action(items: &[TrayItem]) -> (String, bool, &Message) {
        match items.get(1) {
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Screenshot,
                label,
                enabled,
                message,
            }) => (label.clone(), *enabled, message),
            other => panic!("expected a Screenshot action at index 1, got {other:?}"),
        }
    }

    /// The Stop item of a model, with its label, enabled state and
    /// message.
    fn stop_action(items: &[TrayItem]) -> (String, bool, &Message) {
        match items.get(5) {
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Stop,
                label,
                enabled,
                message,
            }) => (label.clone(), *enabled, message),
            other => panic!("expected a Stop action at index 5, got {other:?}"),
        }
    }

    #[test]
    fn tray_menu_model_stopped_vm_offers_start_vm() {
        let (_directory, mut studio) = test_studio();
        studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);
        let items = tray_menu_model(&studio);
        assert_frame(&items);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Start VM");
        assert!(enabled);
        assert!(matches!(message, Message::StartVm));
        // Restart needs a running VM.
        assert_eq!(restart_action(&items), (String::from("Restart VM"), false));
        // Fullscreen needs a running VM too.
        let (label, enabled, message) = fullscreen_action(&items);
        assert_eq!(label, "Fullscreen VM");
        assert!(!enabled);
        assert!(matches!(message, Message::ToggleFullscreen));
        // Screenshot needs a running VM too.
        let (label, enabled, message) = screenshot_action(&items);
        assert_eq!(label, "Screenshot");
        assert!(!enabled);
        assert!(matches!(message, Message::TrayScreenshot));
        // Stop needs a running VM too.
        let (label, enabled, message) = stop_action(&items);
        assert_eq!(label, "Stop VM");
        assert!(!enabled);
        assert!(matches!(message, Message::StopVm));
    }

    #[test]
    fn tray_menu_model_running_vm_offers_restart_next_to_the_primary_action() {
        let (_directory, mut studio) = test_studio();
        studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);
        studio.vm.launched = true;
        let items = tray_menu_model(&studio);
        assert_frame(&items);
        assert_eq!(restart_action(&items), (String::from("Restart VM"), true));
        let (label, enabled, message) = fullscreen_action(&items);
        assert_eq!(label, "Fullscreen VM");
        assert!(enabled);
        assert!(matches!(message, Message::ToggleFullscreen));
        let (label, enabled, message) = screenshot_action(&items);
        assert_eq!(label, "Screenshot");
        assert!(enabled);
        assert!(matches!(message, Message::TrayScreenshot));
        // No suspend support in this fixture, so the primary action
        // already is Stop and the explicit Stop item is omitted.
        assert!(
            !items.iter().any(|item| matches!(
                item,
                TrayItem::VmAction {
                    kind: TrayVmKind::Stop,
                    ..
                }
            )),
            "explicit Stop must be omitted when primary is Stop: {items:?}"
        );

        // A lifecycle job in flight disables Restart (no double restart).
        studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Restart));
        let items = tray_menu_model(&studio);
        assert_eq!(restart_action(&items), (String::from("Restart VM"), false));
        assert!(
            !items.iter().any(|item| matches!(
                item,
                TrayItem::VmAction {
                    kind: TrayVmKind::Stop,
                    ..
                }
            )),
            "explicit Stop must be omitted when primary is Stop: {items:?}"
        );

        // A deletion in flight disables it too.
        studio.pending_action = None;
        studio.vm.deleting = true;
        let items = tray_menu_model(&studio);
        assert_eq!(restart_action(&items), (String::from("Restart VM"), false));
    }

    #[test]
    fn tray_menu_model_running_vm_with_suspend_offers_suspend_vm() {
        let (_directory, mut studio) = test_studio();
        studio.vm.launched = true;
        studio.suspend.supported = true;
        let items = tray_menu_model(&studio);
        assert_frame(&items);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Suspend VM");
        assert!(enabled);
        assert!(matches!(message, Message::SuspendVm));
        // The explicit Stop item sits below Restart even though the
        // primary action is Suspend here.
        let (label, enabled, message) = stop_action(&items);
        assert_eq!(label, "Stop VM");
        assert!(enabled);
        assert!(matches!(message, Message::StopVm));
    }

    #[test]
    fn tray_menu_model_running_vm_without_suspend_offers_stop_vm() {
        let (_directory, mut studio) = test_studio();
        studio.vm.launched = true;
        studio.suspend.supported = false;
        let items = tray_menu_model(&studio);
        assert_frame(&items);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Stop VM");
        assert!(enabled);
        assert!(matches!(message, Message::StopVm));
        // With no suspend support the primary action already IS Stop,
        // so the explicit Stop item is omitted instead of duplicated.
        assert!(
            !items.iter().any(|item| matches!(
                item,
                TrayItem::VmAction {
                    kind: TrayVmKind::Stop,
                    ..
                }
            )),
            "explicit Stop must be omitted when primary is Stop: {items:?}"
        );
    }

    #[test]
    fn tray_menu_model_suspended_vm_offers_resume_vm() {
        let (_directory, mut studio) = test_studio();
        studio.suspend.info = Some(suspended_info(&studio));
        let items = tray_menu_model(&studio);
        assert_frame(&items);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Resume VM");
        assert!(enabled);
        assert!(matches!(message, Message::ResumeVm));
        // A suspended VM is not launched, so Stop stays disabled.
        let (label, enabled, message) = stop_action(&items);
        assert_eq!(label, "Stop VM");
        assert!(!enabled);
        assert!(matches!(message, Message::StopVm));
    }

    #[test]
    fn tray_menu_model_busy_migration_disables_the_vm_action() {
        let (_directory, mut studio) = test_studio();
        // Suspend in flight while the VM is still launched.
        studio.vm.launched = true;
        studio.suspend.supported = true;
        studio.suspend.busy = true;
        let items = tray_menu_model(&studio);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Suspend VM");
        assert!(!enabled);
        assert!(matches!(message, Message::SuspendVm));
        // Busy disables Screenshot and the explicit Stop too.
        assert!(!screenshot_action(&items).1);
        let (label, enabled, message) = stop_action(&items);
        assert_eq!(label, "Stop VM");
        assert!(!enabled);
        assert!(matches!(message, Message::StopVm));

        // Resume in flight for a suspended VM.
        studio.vm.launched = false;
        studio.suspend.info = Some(suspended_info(&studio));
        let items = tray_menu_model(&studio);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Resume VM");
        assert!(!enabled);
        assert!(matches!(message, Message::ResumeVm));

        // And a busy stop is disabled too: stopping mid-migration is unsafe.
        // With no suspend support the primary action is Stop itself, so
        // the explicit Stop item is omitted here as well.
        studio.suspend.info = None;
        studio.vm.launched = true;
        studio.suspend.supported = false;
        let items = tray_menu_model(&studio);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Stop VM");
        assert!(!enabled);
        assert!(matches!(message, Message::StopVm));
        assert!(
            !items.iter().any(|item| matches!(
                item,
                TrayItem::VmAction {
                    kind: TrayVmKind::Stop,
                    ..
                }
            )),
            "explicit Stop must be omitted when primary is Stop: {items:?}"
        );
    }

    /// The whole frame, top to bottom, per VM state: the safe items
    /// first (Open, Screenshot, Fullscreen), then the state-changing
    /// group (primary, Restart, Stop), separator, Quit last.
    #[test]
    fn tray_menu_model_frame_order_by_state() {
        fn frame(items: &[TrayItem]) -> Vec<String> {
            items
                .iter()
                .map(|item| match item {
                    TrayItem::Open { label } => format!("open:{label}"),
                    TrayItem::VmAction {
                        kind,
                        label,
                        enabled,
                        ..
                    } => format!("{kind:?}:{label}:{}", if *enabled { "on" } else { "off" }),
                    TrayItem::Separator => String::from("separator"),
                    TrayItem::Quit { label } => format!("quit:{label}"),
                })
                .collect()
        }

        let (_directory, mut studio) = test_studio();
        assert_frame(&tray_menu_model(&studio));
        // Stopped: only Open and the primary Start are enabled.
        assert_eq!(
            frame(&tray_menu_model(&studio)),
            [
                "open:Open Reims Studio",
                "Screenshot:Screenshot:off",
                "Fullscreen:Fullscreen VM:off",
                "Primary:Start VM:on",
                "Restart:Restart VM:off",
                "Stop:Stop VM:off",
                "separator",
                "quit:Quit",
            ]
            .map(String::from)
            .to_vec()
        );

        // Running with suspend support: every VM item is enabled.
        studio.vm.launched = true;
        studio.suspend.supported = true;
        assert_eq!(
            frame(&tray_menu_model(&studio)),
            [
                "open:Open Reims Studio",
                "Screenshot:Screenshot:on",
                "Fullscreen:Fullscreen VM:on",
                "Primary:Suspend VM:on",
                "Restart:Restart VM:on",
                "Stop:Stop VM:on",
                "separator",
                "quit:Quit",
            ]
            .map(String::from)
            .to_vec()
        );

        // Suspended: only Open and the primary Resume are enabled.
        studio.vm.launched = false;
        studio.suspend.info = Some(suspended_info(&studio));
        assert_eq!(
            frame(&tray_menu_model(&studio)),
            [
                "open:Open Reims Studio",
                "Screenshot:Screenshot:off",
                "Fullscreen:Fullscreen VM:off",
                "Primary:Resume VM:on",
                "Restart:Restart VM:off",
                "Stop:Stop VM:off",
                "separator",
                "quit:Quit",
            ]
            .map(String::from)
            .to_vec()
        );

        // Busy migration: Screenshot, the primary action, Restart and
        // Stop are disabled; Fullscreen keeps its launched-only gate.
        studio.vm.launched = true;
        studio.suspend.info = None;
        studio.suspend.busy = true;
        assert_eq!(
            frame(&tray_menu_model(&studio)),
            [
                "open:Open Reims Studio",
                "Screenshot:Screenshot:off",
                "Fullscreen:Fullscreen VM:on",
                "Primary:Suspend VM:off",
                "Restart:Restart VM:off",
                "Stop:Stop VM:off",
                "separator",
                "quit:Quit",
            ]
            .map(String::from)
            .to_vec()
        );
    }

    #[test]
    fn tray_menu_signature_tracks_label_and_enabled_state() {
        let (_directory, mut studio) = test_studio();
        let stopped = tray_menu_signature(&tray_menu_model(&studio));
        assert_eq!(stopped, tray_menu_signature(&tray_menu_model(&studio)));

        studio.vm.launched = true;
        let running = tray_menu_signature(&tray_menu_model(&studio));
        assert_ne!(stopped, running, "Stop label differs from Start");

        studio.suspend.supported = true;
        let suspending = tray_menu_signature(&tray_menu_model(&studio));
        assert_ne!(running, suspending, "Suspend label differs from Stop");

        studio.suspend.busy = true;
        let busy = tray_menu_signature(&tray_menu_model(&studio));
        assert_ne!(suspending, busy, "disabling the action changes it");

        studio.vm.launched = false;
        studio.suspend.busy = false;
        studio.suspend.info = Some(suspended_info(&studio));
        let suspended = tray_menu_signature(&tray_menu_model(&studio));
        assert_ne!(stopped, suspended, "Resume label differs from Start");
        assert_ne!(suspending, suspended);
    }

    #[test]
    fn tray_events_map_to_existing_messages() {
        let (_directory, mut studio) = test_studio();
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::Open),
            Some(Message::TrayOpen)
        ));
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::Quit),
            Some(Message::Exit)
        ));
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)),
            Some(Message::StartVm)
        ));

        studio.vm.launched = true;
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)),
            Some(Message::StopVm)
        ));
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Restart)),
            Some(Message::RestartVm)
        ));
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Fullscreen)),
            Some(Message::ToggleFullscreen)
        ));
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Screenshot)),
            Some(Message::TrayScreenshot)
        ));
        // No suspend support here, so the primary action already is
        // Stop and the explicit Stop item is omitted from the model:
        // a Stop event resolves to nothing (the primary StopVm item
        // right above it is the way).
        assert!(message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Stop)).is_none());

        studio.suspend.supported = true;
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)),
            Some(Message::SuspendVm)
        ));
        // The explicit Stop item resolves to the same plain StopVm even
        // while the primary action is Suspend.
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Stop)),
            Some(Message::StopVm)
        ));

        // A Stop click enqueued while running cannot replay once the VM
        // turns busy: resolution uses the fresh model, not the click's.
        studio.suspend.busy = true;
        assert!(message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Stop)).is_none());
        assert!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)).is_none()
        );
        studio.suspend.busy = false;

        studio.suspend.info = Some(suspended_info(&studio));
        studio.vm.launched = false;
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)),
            Some(Message::ResumeVm)
        ));
        // Stop stays disabled for a suspended (not launched) VM.
        assert!(message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Stop)).is_none());

        // A stale click while a migration runs maps to nothing.
        studio.suspend.busy = true;
        assert!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)).is_none()
        );
        assert!(message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Stop)).is_none());
    }

    #[test]
    fn parse_name_has_owner_covers_gdbus_boolean_tuple() {
        assert_eq!(parse_name_has_owner("(true,)"), Some(true));
        assert_eq!(parse_name_has_owner("(false,)"), Some(false));
        assert_eq!(parse_name_has_owner("(true,)\n"), Some(true));
        assert_eq!(parse_name_has_owner("garbage"), None);
        assert_eq!(parse_name_has_owner(""), None);
    }

    /// The Linux outcome table: confirmed watcher + spawn is ready, a
    /// confirmed absence spawns nothing and wins over the spawn flag,
    /// and every indeterminate probe keeps the spawn result as its
    /// running state.
    #[test]
    fn tray_init_outcome_maps_probe_and_spawn_results() {
        assert_eq!(tray_init_outcome(Some(true), true), TrayInit::Ready);
        assert_eq!(
            tray_init_outcome(Some(true), false),
            TrayInit::Indeterminate { running: false }
        );
        assert_eq!(tray_init_outcome(Some(false), false), TrayInit::NoWatcher);
        assert_eq!(tray_init_outcome(Some(false), true), TrayInit::NoWatcher);
        assert_eq!(
            tray_init_outcome(None, true),
            TrayInit::Indeterminate { running: true }
        );
        assert_eq!(
            tray_init_outcome(None, false),
            TrayInit::Indeterminate { running: false }
        );

        assert!(TrayInit::Ready.available());
        assert!(TrayInit::Indeterminate { running: true }.available());
        assert!(!TrayInit::NoWatcher.available());
        assert!(!TrayInit::Indeterminate { running: false }.available());
    }

    /// The guest-window session table: only a native Wayland session
    /// (Wayland set, X11 unset) disables the Fullscreen item;
    /// XWayland and Wayland-less sessions keep it.
    #[test]
    fn fullscreen_guest_window_session_table() {
        use crate::tray::fullscreen_guest_window_supported_in;

        assert!(!fullscreen_guest_window_supported_in(true, false));
        assert!(
            fullscreen_guest_window_supported_in(true, true),
            "XWayland keeps it"
        );
        assert!(fullscreen_guest_window_supported_in(false, false));
        assert!(fullscreen_guest_window_supported_in(false, true));
    }

    /// The status priority matrix: Busy (any in-flight work) beats
    /// Suspended, which beats Running, which beats Stopped.
    #[test]
    fn vm_tray_status_matrix() {
        let (_directory, mut studio) = test_studio();
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Stopped);

        studio.vm.launched = true;
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Running);

        studio.vm.launched = false;
        studio.suspend.info = Some(suspended_info(&studio));
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Suspended);

        // Any busy source wins over suspended and running alike.
        studio.suspend.busy = true;
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Busy);
        studio.suspend.busy = false;

        studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Launch));
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Busy);
        studio.pending_action = None;

        studio.snapshots.busy = true;
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Busy);
        studio.snapshots.busy = false;

        studio.snapshots.compacting = true;
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Busy);
        studio.snapshots.compacting = false;
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Suspended);

        // A restart pending while launched is Busy, not Running.
        studio.suspend.info = None;
        studio.vm.launched = true;
        studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Restart));
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Busy);
        studio.pending_action = None;
        assert_eq!(vm_tray_status(&studio), TrayVmStatus::Running);
    }

    /// The screenshot gate: launched, no capture in flight, not busy.
    #[test]
    fn screenshot_gate_matrix() {
        let (_directory, mut studio) = test_studio();
        assert!(!screenshot_enabled(&studio), "stopped VM");

        studio.vm.launched = true;
        assert!(screenshot_enabled(&studio), "running VM");

        studio.preview.busy = true;
        assert!(!screenshot_enabled(&studio), "capture in flight");
        studio.preview.busy = false;

        studio.suspend.busy = true;
        assert!(!screenshot_enabled(&studio), "suspend migration");
        studio.suspend.busy = false;

        studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Restart));
        assert!(!screenshot_enabled(&studio), "pending restart");
        studio.pending_action = None;

        studio.snapshots.busy = true;
        assert!(!screenshot_enabled(&studio), "snapshot work");
        studio.snapshots.busy = false;
        assert!(screenshot_enabled(&studio));
    }

    /// The close table: preference off always exits; on with a tray
    /// and hide support hides (already-hidden included); every other
    /// preference-on combination minimizes.
    #[test]
    fn close_action_table() {
        for tray_available in [false, true] {
            for hide_supported in [false, true] {
                for already_hidden in [false, true] {
                    assert_eq!(
                        close_action(false, tray_available, hide_supported, already_hidden),
                        CloseAction::Exit,
                        "pref off: tray={tray_available} supported={hide_supported} hidden={already_hidden}"
                    );
                }
            }
        }
        for already_hidden in [false, true] {
            assert_eq!(
                close_action(true, true, true, already_hidden),
                CloseAction::Hide,
                "all preconditions: hidden={already_hidden}"
            );
        }
        for (tray_available, hide_supported) in [(true, false), (false, true), (false, false)] {
            for already_hidden in [false, true] {
                assert_eq!(
                    close_action(true, tray_available, hide_supported, already_hidden),
                    CloseAction::Minimize,
                    "missing precondition: tray={tray_available} supported={hide_supported} hidden={already_hidden}"
                );
            }
        }
    }

    /// The render signature must change on a pure status flip even
    /// when the menu model is byte-identical.
    #[test]
    fn tray_render_signature_changes_with_status() {
        let (_directory, studio) = test_studio();
        let items = tray_menu_model(&studio);
        let stopped = tray_render_signature(&items, TrayVmStatus::Stopped);
        assert_eq!(
            stopped,
            tray_render_signature(&items, TrayVmStatus::Stopped)
        );
        for status in [
            TrayVmStatus::Running,
            TrayVmStatus::Suspended,
            TrayVmStatus::Busy,
        ] {
            assert_ne!(
                stopped,
                tray_render_signature(&items, status),
                "{status:?} must re-render the icon"
            );
        }
    }

    /// One pixel of a composited icon.
    #[cfg(any(windows, target_os = "linux"))]
    fn overlay_pixel(rgba: &[u8], x: usize, y: usize) -> [u8; 4] {
        let start = (y * 32 + x) * 4;
        [
            rgba[start],
            rgba[start + 1],
            rgba[start + 2],
            rgba[start + 3],
        ]
    }

    /// Pixel asserts on a transparent base: the running dot's centre
    /// is opaque green, busy is opaque orange, suspended's pause bars
    /// are orange with a transparent gap, and the stopped ring's
    /// centre is transparent while its band is opaque grey.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn status_overlay_pixel_matrix() {
        use crate::tray::apply_status_overlay;

        let blank = vec![0_u8; 32 * 32 * 4];

        let running = apply_status_overlay(&blank, TrayVmStatus::Running);
        assert_eq!(overlay_pixel(&running, 25, 25), [0x30, 0xD1, 0x58, 255]);
        assert_eq!(overlay_pixel(&running, 26, 26), [0x30, 0xD1, 0x58, 255]);
        // Far from the dot the base is untouched.
        assert_eq!(overlay_pixel(&running, 2, 2), [0, 0, 0, 0]);

        let busy = apply_status_overlay(&blank, TrayVmStatus::Busy);
        assert_eq!(overlay_pixel(&busy, 25, 25), [0xFF, 0x9F, 0x0A, 255]);

        let suspended = apply_status_overlay(&blank, TrayVmStatus::Suspended);
        assert_eq!(overlay_pixel(&suspended, 22, 25), [0xFF, 0x9F, 0x0A, 255]);
        assert_eq!(overlay_pixel(&suspended, 28, 25), [0xFF, 0x9F, 0x0A, 255]);
        assert_eq!(overlay_pixel(&suspended, 25, 25), [0, 0, 0, 0], "pause gap");

        let stopped = apply_status_overlay(&blank, TrayVmStatus::Stopped);
        assert_eq!(overlay_pixel(&stopped, 25, 25), [0, 0, 0, 0], "ring centre");
        assert_eq!(overlay_pixel(&stopped, 26, 26), [0, 0, 0, 0], "ring centre");
        assert_eq!(overlay_pixel(&stopped, 25, 19), [0x8E, 0x8E, 0x93, 255]);
    }

    /// The same asserts on the real rendered icon: the stopped hole
    /// clears even where artwork sits, and each status icon is cached.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn status_icons_render_and_cache_per_status() {
        use crate::tray::tray_icon_rgba_for_status;

        let running = tray_icon_rgba_for_status(TrayVmStatus::Running).expect("running icon");
        assert_eq!(
            running.len(),
            (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize
        );
        assert_eq!(overlay_pixel(running, 25, 25), [0x30, 0xD1, 0x58, 255]);
        assert!(std::ptr::eq(
            running,
            tray_icon_rgba_for_status(TrayVmStatus::Running).expect("cached")
        ));

        let stopped = tray_icon_rgba_for_status(TrayVmStatus::Stopped).expect("stopped icon");
        assert_eq!(
            overlay_pixel(stopped, 25, 25)[3],
            0,
            "stopped centre transparent"
        );
        assert_ne!(running, stopped);

        for status in [TrayVmStatus::Suspended, TrayVmStatus::Busy] {
            let icon = tray_icon_rgba_for_status(status).expect("status icon");
            assert_eq!(icon.len(), (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize);
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn tray_icon_renders_the_monitor_svg_at_32px() {
        let rgba = tray_icon_rgba().expect("monitor.svg renders");
        assert_eq!(rgba.len(), (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize);
        // Not an empty canvas: the monitor artwork has opaque pixels.
        assert!(
            rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0),
            "rendered icon is fully transparent"
        );
        // And it is cached: the same slice comes back on a second call.
        assert!(std::ptr::eq(
            tray_icon_rgba().expect("cached"),
            tray_icon_rgba().expect("cached")
        ));
    }
}
