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

/// One entry of the tray context menu, in display order.
#[derive(Debug, Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "the menu holds four items; the VM message payload is the point"
)]
pub(crate) enum TrayItem {
    /// Show/focus the launcher window.
    Open,
    /// The single VM lifecycle action for the current VM state.
    VmAction {
        /// Menu label, e.g. `Start VM`.
        label: &'static str,
        /// Whether the action may run now (a suspend/resume migration in
        /// flight disables it).
        enabled: bool,
        /// Existing message the click is routed through.
        message: Message,
    },
    /// Visual separator between the VM action and Quit.
    Separator,
    /// Quit the launcher for real.
    Quit,
}

/// A tray interaction, translated to an existing `Message` by
/// [`message_for_tray_event`] before it reaches `update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayEvent {
    /// Open/focus the window (menu item, icon click or double-click).
    Open,
    /// The VM action item was activated; its concrete message is derived
    /// from the current model at poll time, so a click can never replay a
    /// stale action after the VM state changed.
    VmAction,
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
    let vm_action = if studio.suspended.is_some() {
        TrayItem::VmAction {
            label: "Resume VM",
            enabled: !studio.suspend_busy,
            message: Message::ResumeVm,
        }
    } else if studio.vm_launched {
        if studio.suspend_supported {
            TrayItem::VmAction {
                label: "Suspend VM",
                enabled: !studio.suspend_busy,
                message: Message::SuspendVm,
            }
        } else {
            TrayItem::VmAction {
                label: "Stop VM",
                enabled: !studio.suspend_busy,
                message: Message::StopVm,
            }
        }
    } else {
        TrayItem::VmAction {
            label: "Start VM",
            enabled: !studio.suspend_busy,
            message: Message::StartVm,
        }
    };
    vec![
        TrayItem::Open,
        vm_action,
        TrayItem::Separator,
        TrayItem::Quit,
    ]
}

/// A stable text signature of a menu model: label plus enabled state per
/// entry. The tick handler rebuilds the real menu only when this changes.
pub(crate) fn tray_menu_signature(items: &[TrayItem]) -> String {
    let mut signature = String::new();
    for item in items {
        match item {
            TrayItem::Open => signature.push_str("open\n"),
            TrayItem::VmAction { label, enabled, .. } => {
                signature.push_str("vm:");
                signature.push_str(label);
                signature.push_str(if *enabled { ":on\n" } else { ":off\n" });
            }
            TrayItem::Separator => signature.push_str("separator\n"),
            TrayItem::Quit => signature.push_str("quit\n"),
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
        TrayEvent::VmAction => tray_menu_model(studio)
            .into_iter()
            .find_map(|item| match item {
                TrayItem::VmAction {
                    enabled: true,
                    message,
                    ..
                } => Some(message),
                _ => None,
            }),
    }
}

/// Creates the platform tray icon with `items` as its menu. Returns
/// `false` (silently) when the platform, the icon render or the desktop
/// integration is unavailable; the launcher then simply has no tray.
pub(crate) fn init_tray(items: &[TrayItem]) -> bool {
    platform::init(items)
}

/// Replaces the tray menu with `items` (a no-op without a tray).
pub(crate) fn rebuild_tray(items: &[TrayItem]) {
    platform::rebuild(items);
}

/// Drains pending tray interactions without blocking (non-empty only
/// after a successful [`init_tray`] on this thread).
pub(crate) fn poll_tray_events() -> Vec<TrayEvent> {
    platform::poll_events()
}

/// Pixel size of the rendered tray icon (square).
#[cfg(any(windows, target_os = "linux"))]
const TRAY_ICON_SIZE: u32 = 32;

/// The dashboard preview's monitor artwork, reused as the tray icon.
#[cfg(any(windows, target_os = "linux"))]
const MONITOR_SVG: &[u8] = include_bytes!("../assets/monitor.svg");

/// Cache of the rendered 32x32 RGBA icon, rendered at most once.
#[cfg(any(windows, target_os = "linux"))]
static TRAY_ICON_RGBA: OnceLock<Option<Vec<u8>>> = OnceLock::new();

/// The rendered tray icon pixels (32x32 RGBA), rendered once and cached.
#[cfg(any(windows, target_os = "linux"))]
fn tray_icon_rgba() -> Option<&'static [u8]> {
    TRAY_ICON_RGBA.get_or_init(render_tray_icon_rgba).as_deref()
}

/// Renders `monitor.svg` to a 32x32 demultiplied RGBA bitmap.
#[cfg(any(windows, target_os = "linux"))]
fn render_tray_icon_rgba() -> Option<Vec<u8>> {
    let tree = usvg::Tree::from_data(MONITOR_SVG, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale_x = TRAY_ICON_SIZE as f32 / size.width();
    let scale_y = TRAY_ICON_SIZE as f32 / size.height();
    let transform = resvg::tiny_skia::Transform::from_scale(scale_x, scale_y);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(TRAY_ICON_SIZE, TRAY_ICON_SIZE)?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(
        pixmap
            .pixels()
            .iter()
            .flat_map(|color| {
                let color = color.demultiply();
                [color.red(), color.green(), color.blue(), color.alpha()]
            })
            .collect(),
    )
}

/// Windows backend: `tray-icon` + `muda`, created and polled on the
/// iced event-loop thread (hence the thread-local-handle).
#[cfg(windows)]
mod platform {
    use std::cell::RefCell;

    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{TRAY_ICON_SIZE, TrayEvent, TrayItem, tray_icon_rgba};

    /// Menu id of the Open item.
    const ID_OPEN: &str = "reims-tray-open";
    /// Menu id of the VM action item.
    const ID_VM: &str = "reims-tray-vm";
    /// Menu id of the Quit item.
    const ID_QUIT: &str = "reims-tray-quit";

    thread_local! {
        /// The tray icon on the thread that created it (main/UI thread).
        static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    /// Builds a fresh muda menu for the model items.
    fn build_menu(items: &[TrayItem]) -> muda::Menu {
        let menu = muda::Menu::new();
        for item in items {
            match item {
                TrayItem::Open => {
                    let _ = menu.append(&muda::MenuItem::with_id(
                        ID_OPEN,
                        "Open Reims Studio",
                        true,
                        None,
                    ));
                }
                TrayItem::VmAction { label, enabled, .. } => {
                    let _ = menu.append(&muda::MenuItem::with_id(ID_VM, *label, *enabled, None));
                }
                TrayItem::Separator => {
                    let _ = menu.append(&muda::PredefinedMenuItem::separator());
                }
                TrayItem::Quit => {
                    let _ = menu.append(&muda::MenuItem::with_id(ID_QUIT, "Quit", true, None));
                }
            }
        }
        menu
    }

    /// Creates the tray icon; `false` when the icon render or the shell
    /// tray is unavailable.
    pub(super) fn init(items: &[TrayItem]) -> bool {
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
            let built = TrayIconBuilder::new()
                .with_id("reims-studio")
                .with_menu(Box::new(build_menu(items)))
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

    /// Replaces the tray menu with a fresh muda menu for `items`.
    pub(super) fn rebuild(items: &[TrayItem]) {
        TRAY.with(|slot| {
            if let Some(tray) = slot.borrow().as_ref() {
                tray.set_menu(Some(Box::new(build_menu(items))));
            }
        });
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
                events.push(TrayEvent::VmAction);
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

    use super::{TRAY_ICON_SIZE, TrayEvent, TrayItem, tray_icon_rgba};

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
            width: TRAY_ICON_SIZE as i32,
            height: TRAY_ICON_SIZE as i32,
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
                    TrayItem::Open => self.standard("Open Reims Studio", true, TrayEvent::Open),
                    TrayItem::VmAction { label, enabled, .. } => {
                        self.standard(label, *enabled, TrayEvent::VmAction)
                    }
                    TrayItem::Separator => ksni::MenuItem::Separator,
                    TrayItem::Quit => self.standard("Quit", true, TrayEvent::Quit),
                })
                .collect()
        }
    }

    /// Creates the tray item; `false` when no session bus or
    /// StatusNotifier host answers.
    pub(super) fn init(items: &[TrayItem]) -> bool {
        STATE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_some() {
                return true;
            }
            let (sender, events) = channel();
            let tray = LinuxTray {
                sender,
                items: items.to_vec(),
                icon: argb_icon(),
            };
            // Keep the service alive across a not-yet-ready desktop
            // (watcher/host may appear moments after login launch).
            match tray.assume_sni_available(true).spawn() {
                Ok(handle) => {
                    *slot = Some(State { handle, events });
                    true
                }
                Err(_) => false,
            }
        })
    }

    /// Pushes the new menu model into the running ksni service.
    pub(super) fn rebuild(items: &[TrayItem]) {
        STATE.with(|slot| {
            let slot = slot.borrow();
            if let Some(state) = slot.as_ref() {
                let items = items.to_vec();
                let _ = state
                    .handle
                    .update(|tray: &mut LinuxTray| tray.items = items);
            }
        });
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
    use super::{TrayEvent, TrayItem};

    /// No tray on this platform.
    pub(super) fn init(_items: &[TrayItem]) -> bool {
        false
    }

    /// No tray to rebuild.
    pub(super) fn rebuild(_items: &[TrayItem]) {}

    /// No tray events on this platform.
    pub(super) fn poll_events() -> Vec<TrayEvent> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_flow::boot_with_root;

    /// A booted studio on a live temp root, with the temp dir kept alive.
    fn test_studio() -> (tempfile::TempDir, Studio) {
        let directory = tempfile::tempdir().expect("temp dir");
        let studio = boot_with_root(directory.path());
        (directory, studio)
    }

    /// A dummy suspended-VM record for `studio`.
    fn suspended_info(studio: &Studio) -> crate::suspend::SuspendInfo {
        crate::suspend::SuspendInfo {
            schema_version: 1,
            vm_name: studio.vm_name.clone(),
            ram_mib: 8192,
            vcpus: 4,
            resolution: String::from("1920x1080"),
            graphics: String::from("Reims"),
            disk_bus: String::from("Nvme"),
            config_hash: String::from("hash"),
            engine_id: String::new(),
            qemu_revision: String::new(),
            media: vec![String::from("C:/vm/disk.qcow2")],
            created_at_unix: 1_700_000_000,
            vmstate_size: 42,
        }
    }

    /// The single VM action of a model, with its label/enabled/message.
    fn vm_action(items: &[TrayItem]) -> (&'static str, bool, &Message) {
        match items.get(1) {
            Some(TrayItem::VmAction {
                label,
                enabled,
                message,
            }) => (label, *enabled, message),
            other => panic!("expected a VM action at index 1, got {other:?}"),
        }
    }

    /// The fixed frame around the VM action: Open, action, separator, Quit.
    fn assert_frame(items: &[TrayItem]) {
        assert_eq!(items.len(), 4, "{items:?}");
        assert!(matches!(items.first(), Some(TrayItem::Open)));
        assert!(matches!(items.get(2), Some(TrayItem::Separator)));
        assert!(matches!(items.get(3), Some(TrayItem::Quit)));
    }

    #[test]
    fn tray_menu_model_stopped_vm_offers_start_vm() {
        let (_directory, studio) = test_studio();
        let items = tray_menu_model(&studio);
        assert_frame(&items);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Start VM");
        assert!(enabled);
        assert!(matches!(message, Message::StartVm));
    }

    #[test]
    fn tray_menu_model_running_vm_with_suspend_offers_suspend_vm() {
        let (_directory, mut studio) = test_studio();
        studio.vm_launched = true;
        studio.suspend_supported = true;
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
        studio.vm_launched = true;
        studio.suspend_supported = false;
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
        studio.suspended = Some(suspended_info(&studio));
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
        studio.vm_launched = true;
        studio.suspend_supported = true;
        studio.suspend_busy = true;
        let items = tray_menu_model(&studio);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Suspend VM");
        assert!(!enabled);
        assert!(matches!(message, Message::SuspendVm));

        // Resume in flight for a suspended VM.
        studio.vm_launched = false;
        studio.suspended = Some(suspended_info(&studio));
        let items = tray_menu_model(&studio);
        let (label, enabled, message) = vm_action(&items);
        assert_eq!(label, "Resume VM");
        assert!(!enabled);
        assert!(matches!(message, Message::ResumeVm));

        // And a busy stop is disabled too: stopping mid-migration is unsafe.
        studio.suspended = None;
        studio.vm_launched = true;
        studio.suspend_supported = false;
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

        studio.vm_launched = true;
        let running = tray_menu_signature(&tray_menu_model(&studio));
        assert_ne!(stopped, running, "Stop label differs from Start");

        studio.suspend_supported = true;
        let suspending = tray_menu_signature(&tray_menu_model(&studio));
        assert_ne!(running, suspending, "Suspend label differs from Stop");

        studio.suspend_busy = true;
        let busy = tray_menu_signature(&tray_menu_model(&studio));
        assert_ne!(suspending, busy, "disabling the action changes it");

        studio.vm_launched = false;
        studio.suspend_busy = false;
        studio.suspended = Some(suspended_info(&studio));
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
            message_for_tray_event(&studio, TrayEvent::VmAction),
            Some(Message::StartVm)
        ));

        studio.vm_launched = true;
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction),
            Some(Message::StopVm)
        ));

        studio.suspend_supported = true;
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction),
            Some(Message::SuspendVm)
        ));

        studio.suspended = Some(suspended_info(&studio));
        studio.vm_launched = false;
        assert!(matches!(
            message_for_tray_event(&studio, TrayEvent::VmAction),
            Some(Message::ResumeVm)
        ));

        // A stale click while a migration runs maps to nothing.
        studio.suspend_busy = true;
        assert!(message_for_tray_event(&studio, TrayEvent::VmAction).is_none());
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
