use std::cell::RefCell;
use std::sync::OnceLock;

use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::TrayInit;
use crate::tray::icon::{TRAY_ICON_SIZE, tray_icon_rgba_for_status};
use crate::tray::model::{TrayEvent, TrayItem, TrayVmKind, TrayVmStatus};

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
fn status_icon(status: TrayVmStatus, attention: bool) -> Option<tray_icon::Icon> {
    let rgba = tray_icon_rgba_for_status(status, attention)?;
    tray_icon::Icon::from_rgba(rgba.to_vec(), TRAY_ICON_SIZE, TRAY_ICON_SIZE).ok()
}

/// Creates the tray icon; `false` when the icon render or the shell
/// tray is unavailable.
fn init_inner(items: &[TrayItem], status: TrayVmStatus, tooltip: &str, attention: bool) -> bool {
    TRAY.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return true;
        }
        let Some(icon) = status_icon(status, attention) else {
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

/// [`init_inner`] as a [`TrayInit`]: ready when the icon was created,
/// indeterminate (and not running) otherwise.
pub(super) fn init_status(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    attention: bool,
) -> TrayInit {
    if init_inner(items, status, tooltip, attention) {
        TrayInit::Ready
    } else {
        TrayInit::Indeterminate { running: false }
    }
}

/// No host probe on Windows, so the pre-answered watcher is ignored.
pub(super) fn init_status_with_watcher(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    _watcher: Option<bool>,
    attention: bool,
) -> TrayInit {
    init_status(items, status, tooltip, attention)
}

/// Replaces the tray menu with a fresh muda menu for `items` and
/// re-renders the status-dot icon and tooltip for `status`.
/// `false` (no tray, or the shell rejected an item/icon) leaves the
/// previous render in place so the caller retries next tick.
pub(super) fn rebuild(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    attention: bool,
) -> bool {
    TRAY.with(|slot| {
        let slot = slot.borrow();
        let Some(tray) = slot.as_ref() else {
            return false;
        };
        let Some(menu) = build_menu(items) else {
            return false;
        };
        let Some(icon) = status_icon(status, attention) else {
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
    use crate::tray::model::{TrayEvent, TrayVmKind};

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
