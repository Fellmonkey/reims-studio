//! Guest polls: clipboard stats, network, active window, paste and setup.

use iced::{Task, clipboard};

use crate::ui::theme::Notice;
use crate::{Message, Studio, current_clipboard_policy};

use super::bridge_credentials;
use super::frontmost::paste_chord_keys;
use super::type_guest_setup_task;

/// Guest-poll messages: the agent's reads, the paste send and the
/// setup/reinstall answers.
pub(super) fn on_guest(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::GuestClipboardStats(result) => {
            studio.bridge.clipboard_stats_pending = false;
            if let Ok(stats) = result {
                studio.bridge.clipboard_stats = Some(stats);
            }
            Task::none()
        }
        Message::GuestNetworkRead(result) => {
            studio.bridge.network_pending = false;
            if let Ok(report) = result
                && !report.trim().is_empty()
            {
                // A live agent report proves the guest agent is up,
                // even before any clipboard traffic crosses (the
                // other `agent_active = true` sites) — without this
                // the IME bridge stayed gated off on a healthy VM.
                studio.bridge.agent_active = true;
                studio.bridge.network_report = Some(report);
            }
            Task::none()
        }
        Message::GuestActiveWindowRead(result) => {
            studio.bridge.active_window_pending = false;
            // Malformed or absent reports keep the previous activity,
            // like the network report above: no error surfacing for a
            // poll the dashboard only paints.
            if let Ok(report) = result
                && let Some(activity) = crate::bridge::parse_guest_activity(&report)
            {
                // Same liveness proof as the network report above.
                studio.bridge.agent_active = true;
                let frontmost_changed = studio
                    .bridge
                    .guest_activity
                    .as_ref()
                    .map(|previous| &previous.frontmost_app)
                    != Some(&activity.frontmost_app);
                let frontmost_app = activity.frontmost_app.clone();
                studio.bridge.guest_activity = Some(activity);
                if frontmost_changed && let Some(app) = frontmost_app {
                    studio.push_log(studio.locale.tr_args(
                        "act-guest-frontmost-log",
                        &crate::i18n::make_args([("app", crate::i18n::owned_arg(app))]),
                    ));
                }
            }
            Task::none()
        }
        Message::GuestPastePending(result) => {
            studio.bridge.paste_fetch_pending = false;
            let Ok(Some(seq)) = result else {
                return Task::none();
            };
            if seq == studio.bridge.paste_handled_seq || studio.bridge.paste_sending {
                return Task::none();
            }
            let Some((port, token)) = bridge_credentials(studio) else {
                return Task::none();
            };
            studio.bridge.paste_handled_seq = seq;
            studio.bridge.paste_sending = true;
            // Reuse the retained claim token for this sequence (minted
            // once, kept across retries); a retry whose chord already
            // went out (`pressed`) confirms without pressing again.
            let (claim_token, pressed) = match &studio.bridge.paste_claim {
                Some((held_seq, held_token, held_pressed)) if *held_seq == seq => {
                    (held_token.clone(), *held_pressed)
                }
                _ => {
                    let minted = crate::bridge::new_paste_claim_token();
                    studio.bridge.paste_claim = Some((seq, minted.clone(), false));
                    (minted, false)
                }
            };
            let keys = paste_chord_keys(studio);
            let socket = crate::vm_qmp_socket(studio);
            crate::guest_paste_send_task(keys, socket, port, token, seq, claim_token, pressed)
        }
        Message::GuestPasteSent(result) => {
            use crate::bridge::PasteSendResult;
            studio.bridge.paste_sending = false;
            match result {
                PasteSendResult::Confirmed(seq) => {
                    // Done: drop the retained claim, but keep
                    // `paste_handled_seq` so this sequence is not pressed
                    // again while the bridge clears its pending state.
                    if studio
                        .bridge
                        .paste_claim
                        .as_ref()
                        .is_some_and(|(held_seq, ..)| *held_seq == seq)
                    {
                        studio.bridge.paste_claim = None;
                    }
                }
                PasteSendResult::StoodDown(seq) => {
                    // Another presser (the CLI) owns this sequence: drop
                    // our stale retained claim and keep the handled
                    // sequence, so the tick does not re-claim in a loop
                    // while the other presser finishes.
                    if studio
                        .bridge
                        .paste_claim
                        .as_ref()
                        .is_some_and(|(held_seq, ..)| *held_seq == seq)
                    {
                        studio.bridge.paste_claim = None;
                    }
                }
                PasteSendResult::Failed {
                    seq,
                    token,
                    pressed,
                    error,
                } => {
                    // Let the next poll retry while the bridge still holds
                    // the pending paste (it expires on its own timeout),
                    // retaining the exact token/phase that failed so the
                    // retry reclaims idempotently and never re-presses a
                    // chord that already went out.
                    studio.bridge.paste_handled_seq = 0;
                    studio.bridge.paste_claim = Some((seq, token, pressed));
                    studio.push_log(studio.locale.tr_error("act-paste-failed-log", error));
                }
            }
            Task::none()
        }
        Message::ClipboardWritten => Task::none(),
        Message::ReinstallGuestAgent => {
            // Semi-automatic reinstall for an outdated/legacy guest agent:
            // refresh the embedded binaries in `share/` first (the same
            // `prepare_guest_agent` the bridge start runs, so the copy
            // below can never serve a stale install), then put the
            // bootstrap command on the host clipboard and instruct the
            // user to paste it into the guest Terminal. Deliberately no
            // auto-typing (neither the QMP Spotlight path nor the agent's
            // `/input/type` queue): both type into whatever has focus,
            // which is exactly what a reinstall must not gamble on.
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.status =
                    Notice::error(studio.locale.tr("act-guest-agent-reinstall-no-port"));
                return Task::none();
            };
            match crate::vm::prepare_guest_agent(
                &studio.portable_root,
                &token,
                &port.to_string(),
                current_clipboard_policy(studio).limits.max_text_bytes,
                studio.form.network_mode,
            ) {
                Err(error) => {
                    let text = studio
                        .locale
                        .tr_error("act-guest-agent-reinstall-failed", error.to_string());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    Task::none()
                }
                Ok(()) => {
                    let text = studio.locale.tr("act-guest-agent-reinstall-copied");
                    studio.status = Notice::info(text.clone());
                    studio.push_log(text);
                    let command = format!(
                        "curl -fsS http://{}:{port}/bootstrap | sh",
                        crate::constants::bridge_host(studio.form.network_mode)
                    );
                    clipboard::write(command).map(|_| Message::ClipboardWritten)
                }
            }
        }
        Message::TypeGuestSetup => {
            if !studio.vm.launched {
                studio.status = Notice::error(studio.locale.tr("act-start-vm-first-typing"));
                return Task::none();
            }
            studio.status = Notice::info(studio.locale.tr("act-typing-setup"));
            type_guest_setup_task(studio)
        }
        Message::GuestSetupTyped(result) => {
            match result {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr("act-setup-typed"));
                    studio.push_log(studio.locale.tr("act-bootstrap-typed-log"));
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr("act-typing-failed"));
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-bootstrap-typing-failed-log", error.clone()),
                    );
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
