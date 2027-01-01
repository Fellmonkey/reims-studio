//! Guest bridge lifecycle and bidirectional clipboard sync.
//!
//! [`on_bridge`] handles the lifecycle messages itself and routes every
//! other bridge message to the group module that owns it, the same
//! routing-table shape as `actions/update/form.rs`. Each group matches
//! its own arms and ignores the rest, so an arm moves between groups in
//! one place.

use iced::Task;

use crate::{Message, Studio};

mod clipboard;
mod frontmost;
mod guest;

pub(crate) use clipboard::refresh_forbidden_skip;
pub(crate) use frontmost::{FrontmostPasteAction, frontmost_paste_action, paste_chord_keys};

/// Which group module owns a bridge message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BridgeGroup {
    /// Host clipboard capture, typed posts and the guest longpoll.
    Clipboard,
    /// Guest polls: clipboard stats, network, active window and paste.
    Guest,
    /// The frontmost-app send state machine and the dashboard actions
    /// that start one.
    Frontmost,
}

/// Routes one bridge message to its group. `None` covers the lifecycle
/// messages [`on_bridge`] handles itself and the messages of other
/// domains, which the bridge ignores.
fn group(message: &Message) -> Option<BridgeGroup> {
    Some(match message {
        Message::HostClipboardRead(_)
        | Message::HostTypedClipboard(_)
        | Message::HostClipboardSequence(_)
        | Message::TypedClipboardPosted(_)
        | Message::GuestTypedClipboard(_)
        | Message::GuestTextWritten { .. }
        | Message::ClipboardPosted(_) => BridgeGroup::Clipboard,
        Message::GuestClipboardStats(_)
        | Message::GuestNetworkRead(_)
        | Message::GuestActiveWindowRead(_)
        | Message::GuestPastePending(_)
        | Message::GuestPasteSent(_)
        | Message::ClipboardWritten
        | Message::ReinstallGuestAgent => BridgeGroup::Guest,
        Message::SendIncomingToGuest
        | Message::PickFilesForGuest
        | Message::PickedFilesCopied { .. }
        | Message::FrontmostClipboardWritten(_)
        | Message::FrontmostPastePressed(_) => BridgeGroup::Frontmost,
        _ => return None,
    })
}

/// Credentials of the in-process bridge for the current VM.
pub(super) fn bridge_credentials(studio: &Studio) -> Option<(u16, String)> {
    crate::bridge::live_bridge_credentials(studio)
}

/// Consecutive failed loopback probes before the bridge is reported down.
///
/// One probe is a bare 400 ms TCP connect. The guest agent's connection
/// storm is documented to make Windows ephemeral-port collisions lose short
/// loopback connects while the listener is up and serving
/// (`LESSONS.local.md`, 2026-12-11); clearing `healthy` on one collision
/// stops every bridge poll (both clipboard directions, paste, network)
/// until the next probe, which reads as the bridge flapping. Three
/// consecutive failures (~4 s at the fast tick) are an outage; one is not.
const HEALTH_FAILURES_BEFORE_DOWN: u32 = 3;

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

/// Guest bridge lifecycle and clipboard sync in both directions.
///
/// A tick drives one read at a time, so a value that was just pushed cannot be
/// pulled back and written to the clipboard again. This is the same loop-guard
/// the guest agent uses with its `last` value.
pub(super) fn on_bridge(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::BridgeExited(exit) => {
            // Per-VM session identity is checked in `sessions::on_exit`, so
            // an exit from any VM's bridge can be handled without tearing
            // down the active mirror or another VM's live session.
            crate::bridge::sessions::on_exit(studio, &exit);
            Task::none()
        }
        Message::BridgeHealth(healthy) => {
            studio.bridge.health_pending = false;
            if healthy {
                studio.bridge.health_failures = 0;
                studio.bridge.healthy = true;
            } else {
                studio.bridge.health_failures = studio.bridge.health_failures.saturating_add(1);
                if studio.bridge.health_failures >= HEALTH_FAILURES_BEFORE_DOWN {
                    studio.bridge.healthy = false;
                }
            }
            let name = studio.vm.name.clone();
            crate::bridge::sessions::on_health(studio, &name, healthy, HEALTH_FAILURES_BEFORE_DOWN);
            Task::none()
        }
        Message::BridgeVmHealth { vm, healthy } => {
            crate::bridge::sessions::on_health(studio, &vm, healthy, HEALTH_FAILURES_BEFORE_DOWN);
            Task::none()
        }
        message => match group(&message) {
            Some(BridgeGroup::Clipboard) => clipboard::on_clipboard(studio, message),
            Some(BridgeGroup::Guest) => guest::on_guest(studio, message),
            Some(BridgeGroup::Frontmost) => frontmost::on_frontmost(studio, message),
            None => Task::none(),
        },
    }
}

#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod routing_tests;

#[cfg(test)]
mod exit_identity_tests {
    use super::on_bridge;
    use crate::Message;
    use crate::state::{BridgeExit, BridgeSession};
    use crate::test_support::boot_with_root;

    /// A studio whose bridge state belongs to a live session.
    fn live_studio() -> (tempfile::TempDir, crate::Studio) {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let (stop, _stopped) = tokio::sync::oneshot::channel();
        let stop = std::sync::Arc::new(std::sync::Mutex::new(Some(stop)));
        studio.bridge.stop = Some(std::sync::Arc::clone(&stop));
        studio.bridge.healthy = true;
        studio.bridge.install_secret = Some((studio.vm.name.clone(), String::from("secret")));
        studio.bridge.session = BridgeSession {
            generation: 7,
            vm: studio.vm.name.clone(),
        };
        studio.bridge.vms.insert(
            studio.vm.name.clone(),
            crate::state::VmBridgeSession {
                session: studio.bridge.session.clone(),
                stop,
                healthy: true,
                health_failures: 0,
                health_pending: false,
                served_port: Some(8080),
                served_token: Some(String::from("token")),
                install_secret: studio.bridge.install_secret.clone(),
                guest_tools_handle: None,
                clipboard_policy_handle: None,
                dns_policy_handle: None,
                windows_feed: None,
                menubar_feed: None,
                apps_jobs: None,
                drag_in: None,
            },
        );
        (directory, studio)
    }

    fn assert_live(studio: &crate::Studio) {
        assert!(studio.bridge.stop.is_some(), "the live stop token survives");
        assert!(studio.bridge.healthy, "the live health survives");
        assert!(
            studio.bridge.install_secret.is_some(),
            "the live install pair survives"
        );
    }

    /// A delayed exit from an older generation must not clear the session
    /// that replaced it.
    #[test]
    fn a_delayed_exit_from_a_previous_session_keeps_the_live_bridge_state() {
        let (_directory, mut studio) = live_studio();
        let vm = studio.bridge.session.vm.clone();
        let _ = on_bridge(
            &mut studio,
            Message::BridgeExited(BridgeExit {
                session: BridgeSession { generation: 6, vm },
                result: Ok(()),
            }),
        );
        assert_live(&studio);
    }

    /// Same generation but another VM is just as stale: the VM name is part
    /// of the identity.
    #[test]
    fn a_delayed_exit_from_another_vm_keeps_the_live_bridge_state() {
        let (_directory, mut studio) = live_studio();
        let _ = on_bridge(
            &mut studio,
            Message::BridgeExited(BridgeExit {
                session: BridgeSession {
                    generation: 7,
                    vm: String::from("other-vm"),
                },
                result: Ok(()),
            }),
        );
        assert_live(&studio);
    }

    /// The live session's own exit still clears everything.
    #[test]
    fn the_live_sessions_exit_clears_the_bridge_state() {
        let (_directory, mut studio) = live_studio();
        let session = studio.bridge.session.clone();
        let _ = on_bridge(
            &mut studio,
            Message::BridgeExited(BridgeExit {
                session,
                result: Err(String::from("bridge bind failed")),
            }),
        );
        assert!(studio.bridge.stop.is_none());
        assert!(!studio.bridge.healthy);
        assert!(studio.bridge.install_secret.is_none());
    }

    /// A non-active VM's bridge exit clears only that VM's entry; the active
    /// dashboard session keeps running (regression local/407).
    #[test]
    fn a_non_active_vms_exit_clears_only_its_own_session() {
        let (_directory, mut studio) = live_studio();
        let other_session = BridgeSession {
            generation: 9,
            vm: String::from("other-vm"),
        };
        let (stop, _stopped) = tokio::sync::oneshot::channel();
        studio.bridge.vms.insert(
            String::from("other-vm"),
            crate::state::VmBridgeSession {
                session: other_session.clone(),
                stop: std::sync::Arc::new(std::sync::Mutex::new(Some(stop))),
                healthy: true,
                health_failures: 0,
                health_pending: false,
                served_port: Some(8081),
                served_token: None,
                install_secret: None,
                guest_tools_handle: None,
                clipboard_policy_handle: None,
                dns_policy_handle: None,
                windows_feed: None,
                menubar_feed: None,
                apps_jobs: None,
                drag_in: None,
            },
        );
        let _ = on_bridge(
            &mut studio,
            Message::BridgeExited(BridgeExit {
                session: other_session,
                result: Err(String::from("bind failed")),
            }),
        );
        assert!(!studio.bridge.vms.contains_key("other-vm"));
        assert_live(&studio);
    }
}
