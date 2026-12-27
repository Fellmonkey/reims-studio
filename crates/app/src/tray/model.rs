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

/// Cheap identity of every input the tray render reads: the menu model
/// (labels, enabled flags, which primary action is shown), the status dot
/// and the tooltip.
///
/// The tick handler compares this key before rebuilding anything, so an
/// unchanged studio state costs one `Copy` comparison instead of ~7 Fluent
/// lookups and a signature `String` per tick. Every field here must be one
/// that [`tray_menu_model`], [`vm_tray_status`] or [`tray_tooltip`] reads:
/// a missing field would freeze the tray on a stale render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrayRenderKey {
    /// A VM is launched (Start/Stop/Suspend primary, enabled items).
    launched: bool,
    /// A sealed suspend record exists (Resume primary, suspended dot).
    suspended: bool,
    /// A suspend/resume migration is in flight (busy dot, disabled items).
    suspend_busy: bool,
    /// The engine can suspend (Suspend versus Stop primary).
    suspend_supported: bool,
    /// A snapshot operation holds the busy status.
    snapshots_busy: bool,
    /// A snapshot compaction holds the busy status.
    snapshots_compacting: bool,
    /// The VM is being deleted (Restart disabled).
    deleting: bool,
    /// Any pending action job (busy status).
    pending_any: bool,
    /// The pending action is a launch/restart (Restart disabled).
    pending_lifecycle: bool,
    /// A preview capture is in flight (Screenshot disabled).
    preview_busy: bool,
    /// The launch-app notification badge is showing (icon + tooltip).
    attention: bool,
    /// Active locale: every menu label and the tooltip are localized.
    locale: crate::i18n::Locale,
}

/// The current [`TrayRenderKey`]; see its field docs for what each input
/// drives.
#[must_use]
pub(crate) fn tray_render_key(studio: &Studio) -> TrayRenderKey {
    TrayRenderKey {
        launched: studio.vm.launched,
        suspended: studio.suspend.info.is_some(),
        suspend_busy: studio.suspend.busy,
        suspend_supported: studio.suspend.supported,
        snapshots_busy: studio.snapshots.busy,
        snapshots_compacting: studio.snapshots.compacting,
        deleting: studio.vm.deleting,
        pending_any: studio.pending_action.is_some(),
        pending_lifecycle: studio.pending_action.as_ref().is_some_and(|job| {
            matches!(
                job.kind,
                crate::ActionKind::Launch | crate::ActionKind::Restart
            )
        }),
        preview_busy: studio.preview.busy,
        attention: studio.launch_app.has_attention(),
        locale: studio.locale.active,
    }
}

/// The tray tooltip for `status`: `Reims Studio — {state}`, localized, with
/// the attention suffix while a launch-app notification awaits the user.
#[must_use]
pub(crate) fn tray_tooltip(studio: &Studio, status: TrayVmStatus) -> String {
    let base = format!(
        "Reims Studio — {}",
        studio.locale.tr(tray_vm_status_label_key(status))
    );
    if studio.launch_app.has_attention() {
        format!("{base} — {}", studio.locale.tr("tray-state-attention"))
    } else {
        base
    }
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
#[cfg_attr(
    not(any(windows, target_os = "linux", test)),
    expect(
        dead_code,
        reason = "the fallback backend never constructs tray events; variants stay unconditional for the shared model"
    )
)]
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
pub(crate) fn tray_render_signature(
    items: &[TrayItem],
    status: TrayVmStatus,
    attention: bool,
) -> String {
    format!(
        "{}\nstatus:{status:?}\nattention:{attention}",
        tray_menu_signature(items)
    )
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
