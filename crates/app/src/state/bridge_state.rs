//! Per-VM guest-bridge session types, split out of `ui_state.rs` for the
//! file-size ratchet.

use std::sync::Arc;

/// Identity of one guest-bridge session: a monotonic generation plus the
/// VM it serves. Stamped when the bridge starts and carried by its exit
/// message, so a delayed exit from an older session (or another VM) is
/// recognized instead of clearing the live session's state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BridgeSession {
    /// Bumped by every bridge start; unique within one launcher process.
    pub(crate) generation: u64,
    /// VM the session serves.
    pub(crate) vm: String,
}

/// One guest-bridge exit: the session it belongs to and its outcome.
#[derive(Debug, Clone)]
pub(crate) struct BridgeExit {
    /// Identity stamped when that session started.
    pub(crate) session: BridgeSession,
    /// Clean shutdown or the server error.
    pub(crate) result: Result<(), String>,
}

/// Shared stop trigger for one bridge session: the per-VM registry and the
/// active dashboard mirror both hold a clone, and stopping takes the oneshot
/// sender out exactly once.
pub(crate) type BridgeStop = Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>;

/// One running in-process bridge session for a VM, keyed by VM name in
/// [`super::BridgeUiState::vms`]. The active VM's fields on
/// [`super::BridgeUiState`] mirror its entry so the dashboard and clipboard
/// sync stay bound to one VM while other running VMs keep independent
/// bridges on their own ports.
pub(crate) struct VmBridgeSession {
    /// Session identity carried by this bridge's exit message.
    pub(crate) session: BridgeSession,
    /// Trigger that stops this VM's bridge.
    pub(crate) stop: BridgeStop,
    /// `true` while this VM's bridge answered its last loopback probe.
    pub(crate) healthy: bool,
    /// Consecutive failed health probes for this VM.
    pub(crate) health_failures: u32,
    /// One health probe in flight for this VM.
    pub(crate) health_pending: bool,
    /// Per-VM loopback port actually bound.
    pub(crate) served_port: Option<u16>,
    /// Token actually served for this VM.
    pub(crate) served_token: Option<String>,
    /// `(VM name, /bootstrap secret)` for this bridge.
    pub(crate) install_secret: Option<(String, String)>,
    /// Live drag-in relay wired to this VM's drag-in coordinator when one
    /// runs (the active VM's bridge session today).
    pub(crate) drag_in: Option<reims_guest_bridge::DragInRelay>,
    /// Live guest-tools switch handle for this VM's bridge.
    pub(crate) guest_tools_handle: Option<Arc<std::sync::RwLock<bool>>>,
    /// Live clipboard-policy handle for this VM's bridge.
    pub(crate) clipboard_policy_handle:
        Option<Arc<std::sync::RwLock<reims_core::prelude::ClipboardPolicy>>>,
    /// Live DNS-policy handle for this VM's bridge.
    pub(crate) dns_policy_handle: Option<Arc<std::sync::RwLock<reims_core::contracts::DnsConfig>>>,
    /// `/windows` v2 feed attached to this VM's bridge, for in-process
    /// consumers (`StreamEngine`, diagnostics, CLI/MCP read paths).
    pub(crate) windows_feed: Option<crate::bridge::windows::BridgeWindowsFeed>,
    /// `/menubar` v1 guest AX menu bar feed attached to this VM's bridge,
    /// for the upcoming native menu bar presentation.
    pub(crate) menubar_feed: Option<crate::bridge::menubar::BridgeMenubarFeed>,
    /// In-memory app-jobs service of this bridge session (fresh per session,
    /// so a bridge restart starts with empty queues).
    pub(crate) apps_jobs: Option<reims_guest_bridge::AppsJobService>,
}
