//! System tray: a small, important-only menu (open, the one VM lifecycle
//! action that matters right now, quit).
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
//! Events never run a second event loop: tray/menu callbacks only enqueue
//! [`TrayEvent`]s, which the existing 250 ms `Tick` handler drains via
//! [`poll_tray_events`] and routes through the normal `Message` handlers.
//! Platform state lives in thread-locals because the Windows backend is
//! main-thread-only (`Rc`-based) and iced drives `boot`/`update` on the
//! event-loop thread; tests never initialise a tray, so polling there is
//! always an empty no-op.

use std::sync::OnceLock;

use crate::{Message, Studio};

/// Which VM lifecycle command a tray item drives: the one action that
/// matters for the current VM state, or the always-present Restart and
/// Fullscreen items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayVmKind {
    /// The state-dependent primary action (Start/Stop/Suspend/Resume).
    Primary,
    /// Restart the running VM.
    Restart,
    /// Toggle fullscreen on the running VM's guest window.
    Fullscreen,
}

/// One entry of the tray context menu, in display order.
#[derive(Debug, Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "the menu holds five items; the VM message payload is the point"
)]
pub(crate) enum TrayItem {
    /// Show/focus the launcher window.
    Open {
        /// Menu label, in the locale active when the model was built.
        label: String,
    },
    /// A VM lifecycle action: the primary one for the current VM state,
    /// plus Restart while the VM runs.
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
pub(crate) fn tray_menu_model(studio: &Studio) -> Vec<TrayItem> {
    let tr = &studio.locale;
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
    // Restart sits between the primary action and the separator; it needs
    // a running VM and no lifecycle work already in flight.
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
    // Fullscreen sits beside Restart; it needs a running VM (the tick
    // applies it to the guest window once discovered).
    let fullscreen_action = TrayItem::VmAction {
        kind: TrayVmKind::Fullscreen,
        label: tr.tr("act-fullscreen-vm"),
        enabled: studio.vm.launched,
        message: Message::ToggleFullscreen,
    };
    vec![
        TrayItem::Open {
            label: tr.tr("tray-open"),
        },
        vm_action,
        restart_action,
        fullscreen_action,
        TrayItem::Separator,
        TrayItem::Quit {
            label: tr.tr("tray-quit"),
        },
    ]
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
/// platforms have no probe and only report ready/not-ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayInit {
    /// A tray host was confirmed (Linux) or the icon was created: the
    /// tray icon is running.
    Ready,
    /// Linux only: the probe answered that no `StatusNotifierWatcher`
    /// has an owner, so no tray service was spawned at all — the icon
    /// can never appear until a watcher/host shows up.
    #[cfg(any(target_os = "linux", test))]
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
            #[cfg(any(target_os = "linux", test))]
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
pub(crate) fn init_tray(items: &[TrayItem]) -> bool {
    platform::init(items)
}

/// Creates the platform tray icon like [`init_tray`], reporting how the
/// attempt ended so the caller can explain a missing tray (Linux:
/// watcher absent versus probe indeterminate) instead of failing
/// silently.
pub(crate) fn init_tray_status(items: &[TrayItem]) -> TrayInit {
    platform::init_status(items)
}

/// Replaces the tray menu with `items` (a no-op without a tray).
/// Returns whether the platform menu now holds `items`; on failure the
/// previous menu stays in place, so a caller can retry instead of
/// advancing its rebuild signature past a menu that never landed.
/// Silent like [`init_tray`]: the tray exposes no log channel.
pub(crate) fn rebuild_tray(items: &[TrayItem]) -> bool {
    platform::rebuild(items)
}

/// Drains pending tray interactions without blocking (non-empty only
/// after a successful [`init_tray`] on this thread).
pub(crate) fn poll_tray_events() -> Vec<TrayEvent> {
    platform::poll_events()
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

/// Windows backend: `tray-icon` + `muda`, created and polled on the
/// iced event-loop thread (hence the thread-local-handle).
#[cfg(windows)]
mod platform {
    use std::cell::RefCell;

    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{TRAY_ICON_SIZE, TrayEvent, TrayInit, TrayItem, TrayVmKind, tray_icon_rgba};

    /// Menu id of the Open item.
    const ID_OPEN: &str = "reims-tray-open";
    /// Menu id of the VM action item.
    const ID_VM: &str = "reims-tray-vm";
    /// Menu id of the Restart item.
    const ID_VM_RESTART: &str = "reims-tray-vm-restart";
    /// Menu id of the Fullscreen item.
    const ID_VM_FULLSCREEN: &str = "reims-tray-vm-fullscreen";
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

    /// Creates the tray icon; `false` when the icon render or the shell
    /// tray is unavailable.
    fn init_inner(items: &[TrayItem]) -> bool {
        TRAY.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_some() {
                return true;
            }
            let Some(rgba) = tray_icon_rgba() else {
                return false;
            };
            let Ok(icon) =
                tray_icon::Icon::from_rgba(rgba.to_vec(), TRAY_ICON_SIZE, TRAY_ICON_SIZE)
            else {
                return false;
            };
            let Some(menu) = build_menu(items) else {
                return false;
            };
            let built = TrayIconBuilder::new()
                .with_id("reims-studio")
                .with_menu(Box::new(menu))
                .with_icon(icon)
                .with_tooltip("Reims Studio")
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
    pub(super) fn init(items: &[TrayItem]) -> bool {
        init_status(items).available()
    }

    /// [`init_inner`] as a [`TrayInit`]: ready when the icon was created,
    /// indeterminate (and not running) otherwise.
    pub(super) fn init_status(items: &[TrayItem]) -> TrayInit {
        if init_inner(items) {
            TrayInit::Ready
        } else {
            TrayInit::Indeterminate { running: false }
        }
    }

    /// Replaces the tray menu with a fresh muda menu for `items`.
    /// `false` (no tray, or the shell rejected an item) keeps the
    /// previous menu in place.
    pub(super) fn rebuild(items: &[TrayItem]) -> bool {
        TRAY.with(|slot| {
            let slot = slot.borrow();
            let Some(tray) = slot.as_ref() else {
                return false;
            };
            let Some(menu) = build_menu(items) else {
                return false;
            };
            tray.set_menu(Some(Box::new(menu)));
            true
        })
    }

    /// Drains queued muda menu events and tray-icon click events.
    pub(super) fn poll_events() -> Vec<TrayEvent> {
        let ready = TRAY.with(|slot| slot.borrow().is_some());
        if !ready {
            return Vec::new();
        }
        let mut events = Vec::new();
        while let Ok(event) = muda::MenuEvent::receiver().try_recv() {
            let id: &str = event.id.as_ref();
            if id == ID_OPEN {
                events.push(TrayEvent::Open);
            } else if id == ID_VM {
                events.push(TrayEvent::VmAction(TrayVmKind::Primary));
            } else if id == ID_VM_RESTART {
                events.push(TrayEvent::VmAction(TrayVmKind::Restart));
            } else if id == ID_VM_FULLSCREEN {
                events.push(TrayEvent::VmAction(TrayVmKind::Fullscreen));
            } else if id == ID_QUIT {
                events.push(TrayEvent::Quit);
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Down,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => events.push(TrayEvent::Open),
                _ => {}
            }
        }
        events
    }
}

/// Linux backend: `ksni` (StatusNotifierItem over D-Bus) via its
/// blocking API, which owns its service thread and runtime.
#[cfg(target_os = "linux")]
mod platform {
    use std::cell::RefCell;
    use std::sync::mpsc::{Receiver, Sender, channel};

    use ksni::blocking::TrayMethods as _;

    use super::{
        TRAY_ICON_SIZE, TrayEvent, TrayInit, TrayItem, TrayVmKind, parse_name_has_owner,
        tray_icon_rgba, tray_init_outcome,
    };

    /// Live ksni state: the service handle plus the event receiver the
    /// menu callbacks send into.
    struct State {
        /// Handle used to push menu model changes to the D-Bus service.
        handle: ksni::blocking::Handle<LinuxTray>,
        /// Tray interactions queued by ksni callbacks, drained on Tick.
        events: Receiver<TrayEvent>,
    }

    thread_local! {
        /// The ksni tray on the thread that created it (main/UI thread).
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    /// The `ksni::Tray` implementation: its `menu()` renders whatever
    /// model snapshot `items` currently holds, and its callbacks only
    /// enqueue [`TrayEvent`]s for the tick handler.
    struct LinuxTray {
        /// Channel to the tick handler.
        sender: Sender<TrayEvent>,
        /// Current menu model snapshot.
        items: Vec<TrayItem>,
        /// Rendered monitor icon as ARGB32, when rendering succeeded.
        icon: Option<ksni::Icon>,
    }

    /// Converts the rendered RGBA icon to ksni's ARGB32 pixmap format.
    fn argb_icon() -> Option<ksni::Icon> {
        let rgba = tray_icon_rgba()?;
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
    fn init_inner(items: &[TrayItem]) -> TrayInit {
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
                icon: argb_icon(),
            };
            // Keep the service alive across a not-yet-ready desktop
            // (watcher/host may appear moments after login launch) when
            // only the indeterminate-probe fallback spawned it.
            match tray.assume_sni_available(assume_sni_available).spawn() {
                Ok(handle) => {
                    *slot = Some(State { handle, events });
                    tray_init_outcome(has_watcher, true)
                }
                Err(_) => tray_init_outcome(has_watcher, false),
            }
        })
    }

    /// Creates the tray item; `false` when no session bus or
    /// StatusNotifier host answers (see [`init_inner`] for the split).
    pub(super) fn init(items: &[TrayItem]) -> bool {
        init_status(items).available()
    }

    /// Creates the tray item, reporting the probe outcome.
    pub(super) fn init_status(items: &[TrayItem]) -> TrayInit {
        init_inner(items)
    }

    /// Pushes the new menu model into the running ksni service.
    /// `false` (no service, or the update failed) keeps the old model.
    pub(super) fn rebuild(items: &[TrayItem]) -> bool {
        STATE.with(|slot| {
            let slot = slot.borrow();
            let Some(state) = slot.as_ref() else {
                return false;
            };
            let items = items.to_vec();
            state
                .handle
                .update(|tray: &mut LinuxTray| tray.items = items)
                .is_some()
        })
    }

    /// Drains interactions queued by ksni callbacks.
    pub(super) fn poll_events() -> Vec<TrayEvent> {
        STATE.with(|slot| {
            let mut slot = slot.borrow_mut();
            let mut events = Vec::new();
            if let Some(state) = slot.as_mut() {
                while let Ok(event) = state.events.try_recv() {
                    events.push(event);
                }
            }
            events
        })
    }
}

/// Stub backend for platforms without a tray implementation.
#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::{TrayEvent, TrayInit, TrayItem};

    /// No tray on this platform.
    pub(super) fn init(_items: &[TrayItem]) -> bool {
        init_status(_items).available()
    }

    /// No tray on this platform: never ready, never confirmed absent —
    /// indeterminate and not running, like a failed Windows init.
    pub(super) fn init_status(_items: &[TrayItem]) -> TrayInit {
        TrayInit::Indeterminate { running: false }
    }

    /// No tray to rebuild.
    pub(super) fn rebuild(_items: &[TrayItem]) -> bool {
        false
    }

    /// No tray events on this platform.
    pub(super) fn poll_events() -> Vec<TrayEvent> {
        Vec::new()
    }
}

/// Restores and focuses the main window from the tray: un-minimize first
/// (focus does not take while minimized), then gain focus. Tasks are
/// chained, not batched, so the order is guaranteed.
pub(crate) fn tray_open_task() -> iced::Task<Message> {
    iced::window::latest().then(|id| match id {
        Some(id) => {
            iced::window::minimize::<()>(id, false).then(move |()| iced::window::gain_focus(id))
        }
        None => iced::Task::none(),
    })
}

#[cfg(test)]
mod tests {
    use crate::Message;
    use crate::test_support::{suspended_info, test_studio};
    use crate::tray::TRAY_ICON_SIZE;
    use crate::tray::TrayEvent;
    use crate::tray::TrayInit;
    use crate::tray::TrayItem;
    use crate::tray::TrayVmKind;
    use crate::tray::message_for_tray_event;
    use crate::tray::parse_name_has_owner;
    use crate::tray::tray_icon_rgba;
    use crate::tray::tray_init_outcome;
    use crate::tray::tray_menu_model;
    use crate::tray::tray_menu_signature;

    /// The single VM action of a model, with its label/enabled/message.
    fn vm_action(items: &[TrayItem]) -> (String, bool, &Message) {
        match items.get(1) {
            Some(TrayItem::VmAction {
                label,
                enabled,
                message,
                ..
            }) => (label.clone(), *enabled, message),
            other => panic!("expected a VM action at index 1, got {other:?}"),
        }
    }

    /// The fixed frame around the VM actions: Open, primary action,
    /// Restart, Fullscreen, separator, Quit.
    fn assert_frame(items: &[TrayItem]) {
        assert_eq!(items.len(), 6, "{items:?}");
        assert!(matches!(items.first(), Some(TrayItem::Open { .. })));
        assert!(matches!(
            items.get(2),
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Restart,
                ..
            })
        ));
        assert!(matches!(
            items.get(3),
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Fullscreen,
                ..
            })
        ));
        assert!(matches!(items.get(4), Some(TrayItem::Separator)));
        assert!(matches!(items.get(5), Some(TrayItem::Quit { .. })));
    }

    /// The Restart item of a model, with its label and enabled state.
    fn restart_action(items: &[TrayItem]) -> (String, bool) {
        match items.get(2) {
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Restart,
                label,
                enabled,
                ..
            }) => (label.clone(), *enabled),
            other => panic!("expected a Restart action at index 2, got {other:?}"),
        }
    }

    /// The Fullscreen item of a model, with its label, enabled state
    /// and message.
    fn fullscreen_action(items: &[TrayItem]) -> (String, bool, &Message) {
        match items.get(3) {
            Some(TrayItem::VmAction {
                kind: TrayVmKind::Fullscreen,
                label,
                enabled,
                message,
            }) => (label.clone(), *enabled, message),
            other => panic!("expected a Fullscreen action at index 3, got {other:?}"),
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

        // A lifecycle job in flight disables Restart (no double restart).
        studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Restart));
        let items = tray_menu_model(&studio);
        assert_eq!(restart_action(&items), (String::from("Restart VM"), false));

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

        // Resume in flight for a suspended VM.
        studio.vm.launched = false;
        studio.suspend.info = Some(suspended_info(&studio));
        let items = tray_menu_model(&studio);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Resume VM");
        assert!(!enabled);
        assert!(matches!(message, Message::ResumeVm));

        // And a busy stop is disabled too: stopping mid-migration is unsafe.
        studio.suspend.info = None;
        studio.vm.launched = true;
        studio.suspend.supported = false;
        let items = tray_menu_model(&studio);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Stop VM");
        assert!(!enabled);
        assert!(matches!(message, Message::StopVm));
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

        studio.suspend.supported = true;
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)),
            Some(Message::SuspendVm)
        ));

        studio.suspend.info = Some(suspended_info(&studio));
        studio.vm.launched = false;
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)),
            Some(Message::ResumeVm)
        ));

        // A stale click while a migration runs maps to nothing.
        studio.suspend.busy = true;
        assert!(
            message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)).is_none()
        );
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
