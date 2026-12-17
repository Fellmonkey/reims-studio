use super::TrayInit;
use crate::tray::model::{TrayItem, TrayVmStatus};

/// No tray on this platform: never ready, never confirmed absent —
/// indeterminate and not running, like a failed Windows init.
pub(super) fn init_status(_items: &[TrayItem], _status: TrayVmStatus, _tooltip: &str) -> TrayInit {
    TrayInit::Indeterminate { running: false }
}

/// No host probe on this platform, so the pre-answered watcher is ignored.
pub(super) fn init_status_with_watcher(
    items: &[TrayItem],
    status: TrayVmStatus,
    tooltip: &str,
    _watcher: Option<bool>,
) -> TrayInit {
    init_status(items, status, tooltip)
}

/// No tray to rebuild.
pub(super) fn rebuild(_items: &[TrayItem], _status: TrayVmStatus, _tooltip: &str) -> bool {
    false
}

/// No tray events on this platform.
pub(super) fn start_forwarding() {}
