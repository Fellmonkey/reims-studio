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
    /// Guest polls: clipboard stats, network, active window and paste.
    Guest,
    /// Engine host drops onto the VM window and their staging queue.
    HostDrop,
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
        Message::HostDropEvents(_) | Message::HostDropStaged { .. } => BridgeGroup::HostDrop,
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

/// Consecutive failed loopback probes before the bridge is reported down.
///
/// One probe is a bare 400 ms TCP connect. The guest agent's connection
/// storm is documented to make Windows ephemeral-port collisions lose short
/// loopback connects while the listener is up and serving
/// (`LESSONS.local.md`, 2026-12-11); clearing `healthy` on one collision
/// stops every bridge poll (both clipboard directions, paste, host drop)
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
            // A delayed exit from a previous session (or another VM) must
            // not clear the live bridge's stop token, health or install
            // pair: only the session stamped in the state may do that.
            if exit.session != studio.bridge.session {
                return Task::none();
            }
            studio.bridge.stop = None;
            studio.bridge.healthy = false;
            studio.bridge.network_report = None;
            studio.bridge.guest_activity = None;
            studio.bridge.agent_active = false;
            // The install command is rendered from this pair: a bridge that
            // exited must not leave it on screen for a session that is gone.
            studio.bridge.install_secret = None;
            crate::reset_bridge_session(studio);
            match exit.result {
                Ok(()) => {
                    studio.push_log(studio.locale.tr("act-bridge-stopped-log"));
                }
                Err(error) => {
                    studio.status = Notice::warning(
                        studio
                            .locale
                            .tr_error("act-bridge-failed-status", error.clone()),
                    );
                    studio.push_log(studio.locale.tr_error("act-bridge-failed-log", error));
                }
            }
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
        studio.bridge.stop = Some(stop);
        studio.bridge.healthy = true;
        studio.bridge.install_secret = Some((studio.vm.name.clone(), String::from("secret")));
        studio.bridge.session = BridgeSession {
            generation: 7,
            vm: studio.vm.name.clone(),
        };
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
}
