use std::cell::RefCell;
use std::sync::mpsc::{Sender, channel};

use ksni::blocking::TrayMethods as _;

use super::{TrayInit, parse_name_has_owner, tray_init_outcome};
use crate::tray::icon::{TRAY_ICON_SIZE, tray_icon_rgba_for_status};
use crate::tray::model::{TrayEvent, TrayItem, TrayVmStatus};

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
fn argb_icon(status: TrayVmStatus, attention: bool) -> Option<ksni::Icon> {
    let rgba = tray_icon_rgba_for_status(status, attention)?;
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

/// Runs the StatusNotifierWatcher probe on the calling thread (a bounded
/// `gdbus` call): `Some(true/false)` when the session bus answered,
/// `None` when the probe is indeterminate (gdbus missing, timed out or
/// unparsable). Boot runs it inline; retries run it on a worker via
/// [`crate::tray::watcher_probe_task`].
pub(super) fn probe_watcher() -> Option<bool> {
    crate::output::run_gdbus(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus.NameHasOwner",
        &["org.kde.StatusNotifierWatcher"],
    )
    .and_then(|text| parse_name_has_owner(&text))
}

/// Creates the tray item, reporting the probe outcome: ready when a
/// watcher was confirmed and the spawn landed, [`TrayInit::NoWatcher`]
/// when the probe proved none exists (nothing spawned), and
/// indeterminate for the soft-wait fallback or a failed spawn.
fn init_inner(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    has_watcher: Option<bool>,
    attention: bool,
) -> TrayInit {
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
        let assume_sni_available = match has_watcher {
            Some(true) => false,
            Some(false) => return TrayInit::NoWatcher,
            None => true,
        };
        let (sender, events) = channel();
        let tray = LinuxTray {
            sender,
            items: items.to_vec(),
            icon: argb_icon(status, attention),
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

/// Creates the tray item, probing the session bus for a watcher inline
/// (the boot path, before the window exists).
pub(super) fn init_status(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    attention: bool,
) -> TrayInit {
    init_inner(items, status, tooltip, probe_watcher(), attention)
}

/// [`init_status`] with the watcher probe already answered on a worker.
pub(super) fn init_status_with_watcher(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    watcher: Option<bool>,
    attention: bool,
) -> TrayInit {
    init_inner(items, status, tooltip, watcher, attention)
}

/// Pushes the new menu model, status icon and tooltip into the
/// running ksni service. `false` (no service, or the update
/// failed) keeps the old render.
pub(super) fn rebuild(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    attention: bool,
) -> bool {
    STATE.with(|slot| {
        let slot = slot.borrow();
        let Some(state) = slot.as_ref() else {
            return false;
        };
        let items = items.to_vec();
        let icon = argb_icon(status, attention);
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
