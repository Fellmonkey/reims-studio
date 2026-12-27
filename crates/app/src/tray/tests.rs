use crate::Message;
use crate::test_support::{suspended_info, test_studio};
use crate::tray::TrayInit;
#[cfg(any(windows, target_os = "linux"))]
use crate::tray::icon::TRAY_ICON_SIZE;
#[cfg(any(windows, target_os = "linux"))]
use crate::tray::icon::tray_icon_rgba;
use crate::tray::model::CloseAction;
use crate::tray::model::TrayEvent;
use crate::tray::model::TrayItem;
use crate::tray::model::TrayVmKind;
use crate::tray::model::TrayVmStatus;
use crate::tray::model::close_action;
use crate::tray::model::message_for_tray_event;
use crate::tray::model::screenshot_enabled;
use crate::tray::model::tray_menu_model;
use crate::tray::model::tray_menu_signature;
use crate::tray::model::tray_render_signature;
use crate::tray::model::vm_tray_status;
use crate::tray::parse_name_has_owner;
use crate::tray::tray_init_outcome;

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
    assert!(message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)).is_none());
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
    assert!(message_for_tray_event(&studio, TrayEvent::VmAction(TrayVmKind::Primary)).is_none());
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
    use crate::tray::model::fullscreen_guest_window_supported_in;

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
    let stopped = tray_render_signature(&items, TrayVmStatus::Stopped, false);
    assert_eq!(
        stopped,
        tray_render_signature(&items, TrayVmStatus::Stopped, false)
    );
    for status in [
        TrayVmStatus::Running,
        TrayVmStatus::Suspended,
        TrayVmStatus::Busy,
    ] {
        assert_ne!(
            stopped,
            tray_render_signature(&items, status, false),
            "{status:?} must re-render the icon"
        );
    }
    // The attention badge re-renders too even when menu and status match.
    assert_ne!(
        stopped,
        tray_render_signature(&items, TrayVmStatus::Stopped, true)
    );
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
    use crate::tray::icon::apply_status_overlay;

    let blank = vec![0_u8; 32 * 32 * 4];

    let running = apply_status_overlay(&blank, TrayVmStatus::Running, false);
    assert_eq!(overlay_pixel(&running, 25, 25), [0x30, 0xD1, 0x58, 255]);
    assert_eq!(overlay_pixel(&running, 26, 26), [0x30, 0xD1, 0x58, 255]);
    // Far from the dot the base is untouched.
    assert_eq!(overlay_pixel(&running, 2, 2), [0, 0, 0, 0]);

    let busy = apply_status_overlay(&blank, TrayVmStatus::Busy, false);
    assert_eq!(overlay_pixel(&busy, 25, 25), [0xFF, 0x9F, 0x0A, 255]);

    let suspended = apply_status_overlay(&blank, TrayVmStatus::Suspended, false);
    assert_eq!(overlay_pixel(&suspended, 22, 25), [0xFF, 0x9F, 0x0A, 255]);
    assert_eq!(overlay_pixel(&suspended, 28, 25), [0xFF, 0x9F, 0x0A, 255]);
    assert_eq!(overlay_pixel(&suspended, 25, 25), [0, 0, 0, 0], "pause gap");

    let stopped = apply_status_overlay(&blank, TrayVmStatus::Stopped, false);
    assert_eq!(overlay_pixel(&stopped, 25, 25), [0, 0, 0, 0], "ring centre");
    assert_eq!(overlay_pixel(&stopped, 26, 26), [0, 0, 0, 0], "ring centre");
    assert_eq!(overlay_pixel(&stopped, 25, 19), [0x8E, 0x8E, 0x93, 255]);

    // The attention badge is a red dot in the top-right corner, clear of
    // the status mark.
    let alert = apply_status_overlay(&blank, TrayVmStatus::Running, true);
    assert_eq!(overlay_pixel(&alert, 25, 6), [0xEF, 0x44, 0x44, 255]);
    assert_eq!(overlay_pixel(&alert, 25, 25), [0x30, 0xD1, 0x58, 255]);
    assert_eq!(overlay_pixel(&alert, 2, 2), [0, 0, 0, 0]);
}

/// The same asserts on the real rendered icon: the stopped hole
/// clears even where artwork sits, and each status icon is cached.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn status_icons_render_and_cache_per_status() {
    use crate::tray::icon::tray_icon_rgba_for_status;

    let running = tray_icon_rgba_for_status(TrayVmStatus::Running, false).expect("running icon");
    assert_eq!(
        running.len(),
        (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize
    );
    assert_eq!(overlay_pixel(running, 25, 25), [0x30, 0xD1, 0x58, 255]);
    assert!(std::ptr::eq(
        running,
        tray_icon_rgba_for_status(TrayVmStatus::Running, false).expect("cached")
    ));

    let stopped = tray_icon_rgba_for_status(TrayVmStatus::Stopped, false).expect("stopped icon");
    assert_eq!(
        overlay_pixel(stopped, 25, 25)[3],
        0,
        "stopped centre transparent"
    );
    assert_ne!(running, stopped);

    for status in [TrayVmStatus::Suspended, TrayVmStatus::Busy] {
        let icon = tray_icon_rgba_for_status(status, false).expect("status icon");
        assert_eq!(icon.len(), (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize);
    }

    // The attention badge sits in the top-right corner on its own layer and
    // is cached separately per status.
    let alert = tray_icon_rgba_for_status(TrayVmStatus::Running, true).expect("alert icon");
    assert_eq!(
        overlay_pixel(alert, 25, 6),
        [0xEF, 0x44, 0x44, 255],
        "attention badge is opaque red"
    );
    assert_eq!(
        overlay_pixel(alert, 25, 25),
        [0x30, 0xD1, 0x58, 255],
        "the status dot is unchanged"
    );
    assert_ne!(running, alert);
    assert!(std::ptr::eq(
        alert,
        tray_icon_rgba_for_status(TrayVmStatus::Running, true).expect("cached alert")
    ));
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

/// The render key covers every input the menu model, tooltip and status
/// dot read: flipping any one of them must invalidate the cached render,
/// and an unchanged state must keep the key stable (otherwise the tick
/// rebuilds the menu every tick).
#[test]
fn tray_render_key_tracks_every_render_input() {
    use crate::tray::tray_render_key;

    let (_root, mut studio) = test_studio();
    let base = tray_render_key(&studio);
    assert_eq!(base, tray_render_key(&studio), "stable while unchanged");

    let check = |studio: &mut crate::Studio, label: &str| {
        assert_ne!(tray_render_key(studio), base, "{label} must change the key");
    };
    studio.vm.launched = true;
    check(&mut studio, "launched");
    studio.vm.launched = false;

    studio.suspend.info = Some(suspended_info(&studio));
    check(&mut studio, "suspended");
    studio.suspend.info = None;

    studio.suspend.busy = true;
    check(&mut studio, "suspend busy");
    studio.suspend.busy = false;

    studio.suspend.supported = true;
    check(&mut studio, "suspend supported");
    studio.suspend.supported = false;

    studio.snapshots.busy = true;
    check(&mut studio, "snapshots busy");
    studio.snapshots.busy = false;

    studio.snapshots.compacting = true;
    check(&mut studio, "snapshots compacting");
    studio.snapshots.compacting = false;

    studio.vm.deleting = true;
    check(&mut studio, "deleting");
    studio.vm.deleting = false;

    studio.preview.busy = true;
    check(&mut studio, "preview busy");
    studio.preview.busy = false;

    studio.locale.active = crate::i18n::Locale::RUSSIAN;
    check(&mut studio, "locale");
    studio.locale.active = crate::i18n::Locale::ENGLISH;

    // A pending job is one input, but its kind matters: launch/restart
    // disable the Restart item, other jobs only set the busy status.
    studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Install));
    let install = tray_render_key(&studio);
    assert_ne!(install, base, "pending job");
    studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Launch));
    let launch = tray_render_key(&studio);
    assert_ne!(launch, install, "the pending job kind is part of the key");
    studio.pending_action = None;

    assert_eq!(tray_render_key(&studio), base, "state restored");
}

/// The tray-creation retry backs off exponentially and caps, instead of
/// retrying at the tick rate forever (each retry spawns a probe on Linux).
#[test]
fn tray_retry_backoff_doubles_to_the_cap() {
    use crate::tray::tray_retry_delay;

    assert_eq!(tray_retry_delay(0), 5, "first retry: 10 s on the 2 s tick");
    assert_eq!(tray_retry_delay(1), 10);
    assert_eq!(tray_retry_delay(2), 20);
    assert_eq!(tray_retry_delay(3), 40);
    assert_eq!(tray_retry_delay(4), 80);
    assert_eq!(tray_retry_delay(5), 150, "capped at 5 minutes");
    assert_eq!(tray_retry_delay(6), 150);
    assert_eq!(tray_retry_delay(u8::MAX), 150, "no overflow at any level");
}
