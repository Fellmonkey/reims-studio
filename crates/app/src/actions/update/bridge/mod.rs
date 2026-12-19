//! Guest bridge lifecycle and bidirectional clipboard sync.
//!
//! [`on_bridge`] handles the lifecycle messages itself and routes every
//! other bridge message to the group module that owns it, the same
//! routing-table shape as `actions/update/form.rs`. Each group matches
//! its own arms and ignores the rest, so an arm moves between groups in
//! one place.

use iced::Task;

use crate::ui::theme::Notice;
use crate::{Message, Studio};

mod clipboard;
mod frontmost;
mod guest;
mod host_drop;

pub(crate) use frontmost::{FrontmostPasteAction, frontmost_paste_action, paste_chord_keys};
#[cfg(test)]
pub(crate) use host_drop::host_drop_pre_click;
pub(crate) use host_drop::kick_host_drop;

/// Which group module owns a bridge message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BridgeGroup {
    /// Host clipboard capture, typed posts and the guest longpoll.
    Clipboard,
    /// Guest polls: clipboard stats, network, active window, paste, setup.
    Guest,
    /// File drops onto the window, pickers and the host-drop queue.
    HostDrop,
    /// The frontmost-app send state machine.
    Frontmost,
}

/// Routes one bridge message to its group. `None` covers the lifecycle
/// messages [`on_bridge`] handles itself and the messages of other
/// domains, which the bridge ignores.
fn group(message: &Message) -> Option<BridgeGroup> {
    Some(match message {
        Message::HostClipboardRead(_)
        | Message::HostTypedClipboard(_)
        | Message::TypedClipboardPosted(_)
        | Message::GuestTypedClipboard(_)
        | Message::ClipboardPosted(_) => BridgeGroup::Clipboard,
        Message::GuestClipboardStats(_)
        | Message::GuestNetworkRead(_)
        | Message::GuestActiveWindowRead(_)
        | Message::GuestPastePending(_)
        | Message::GuestPasteSent(_)
        | Message::ClipboardWritten
        | Message::ReinstallGuestAgent
        | Message::TypeGuestSetup
        | Message::GuestSetupTyped(_) => BridgeGroup::Guest,
        Message::FileDropped(_)
        | Message::FilesDropped(_)
        | Message::SendIncomingToGuest
        | Message::PickFilesForGuest
        | Message::PickedFilesCopied { .. }
        | Message::HostDropEvents(_)
        | Message::HostDropStaged { .. } => BridgeGroup::HostDrop,
        Message::FrontmostClipboardWritten(_) | Message::FrontmostPastePressed(_) => {
            BridgeGroup::Frontmost
        }
        _ => return None,
    })
}

/// Credentials of the in-process bridge for the current VM.
pub(super) fn bridge_credentials(studio: &Studio) -> Option<(u16, String)> {
    let port = studio.form.bridge_port.trim().parse::<u16>().ok()?;
    // Must be the same file `start_bridge` reads. reims-ctl keeps its own copy
    // of the VM config under `reims-ctl/vms`, but the bridge token lives in the
    // portable VM folder; reading the wrong copy produced a 401 on every sync.
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm.name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge.token.clone());
    Some((port, token.trim().to_owned()))
}

/// One loopback health probe; a closed port means the bridge is not serving.
pub(super) fn bridge_health_task(port: u16) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                std::net::TcpStream::connect_timeout(
                    &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                    std::time::Duration::from_millis(400),
                )
                .is_ok()
            })
            .await
            .unwrap_or(false)
        },
        Message::BridgeHealth,
    )
}

/// Types the guest bootstrap command into the guest over QMP, shared by the
/// dashboard button and the opt-in automatic attempt after a start. The
/// worker first waits for the macOS desktop (never typing on the Setup
/// Assistant, login window or an authorization sheet), then opens
/// Spotlight, launches Terminal and types the curl line; see
/// [`crate::type_bootstrap_into_guest`]. The result answers through
/// [`Message::GuestSetupTyped`] either way.
pub(super) fn type_guest_setup_task(studio: &Studio) -> Task<Message> {
    let Some((port, _token)) = bridge_credentials(studio) else {
        return Task::none();
    };
    let socket = crate::vm_qmp_socket(studio);
    let dump =
        crate::bridge::setup_dump_path(&studio.portable_root.join("vms").join(&studio.vm.name));
    let command = format!(
        "curl -fsS http://{}:{port}/bootstrap | sh",
        crate::constants::bridge_host(studio.form.network_mode)
    );
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                crate::type_bootstrap_into_guest(&socket, &command, &dump)
            })
            .await
            .unwrap_or_else(|error| Err(format!("guest typing task failed: {error}")))
        },
        Message::GuestSetupTyped,
    )
}

/// Guest bridge lifecycle and clipboard sync in both directions.
///
/// A tick drives one read at a time, so a value that was just pushed cannot be
/// pulled back and written to the clipboard again. This is the same loop-guard
/// the guest agent uses with its `last` value.
pub(super) fn on_bridge(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::BridgeExited(Ok(())) => {
            studio.bridge.stop = None;
            studio.bridge.healthy = false;
            studio.bridge.network_report = None;
            studio.bridge.guest_activity = None;
            studio.bridge.auto_setup_tried = false;
            studio.bridge.agent_active = false;
            crate::reset_bridge_session(studio);
            studio.push_log(studio.locale.tr("act-bridge-stopped-log"));
            Task::none()
        }
        Message::BridgeExited(Err(error)) => {
            studio.bridge.stop = None;
            studio.bridge.healthy = false;
            studio.bridge.network_report = None;
            studio.bridge.guest_activity = None;
            studio.bridge.auto_setup_tried = false;
            studio.bridge.agent_active = false;
            crate::reset_bridge_session(studio);
            studio.status = Notice::warning(
                studio
                    .locale
                    .tr_error("act-bridge-failed-status", error.clone()),
            );
            studio.push_log(studio.locale.tr_error("act-bridge-failed-log", error));
            Task::none()
        }
        Message::BridgeHealth(healthy) => {
            studio.bridge.health_pending = false;
            studio.bridge.healthy = healthy;
            Task::none()
        }
        message => match group(&message) {
            Some(BridgeGroup::Clipboard) => clipboard::on_clipboard(studio, message),
            Some(BridgeGroup::Guest) => guest::on_guest(studio, message),
            Some(BridgeGroup::HostDrop) => host_drop::on_host_drop(studio, message),
            Some(BridgeGroup::Frontmost) => frontmost::on_frontmost(studio, message),
            None => Task::none(),
        },
    }
}

#[cfg(test)]
mod routing_tests;
