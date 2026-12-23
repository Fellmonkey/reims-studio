//! The frontmost-app send: gates, deadlines and the pending-send decision,
//! plus the dashboard actions that start one (send the incoming folder,
//! or pick files).

use iced::Task;

use reims_core::prelude::{ClipKind, ClipboardPolicy};

use crate::ui::theme::{Notice, Tone};
use crate::{Message, Studio, current_clipboard_policy};

use super::host_drop::kick_host_drop;

/// The Cmd+V chord for a guest paste, parsed through the VM keymap with
/// the bare `meta_l` fallback QEMU accepts (shared by the staged-paste
/// press and the frontmost-app send).
pub(crate) fn paste_chord_keys(studio: &Studio) -> Vec<String> {
    studio
        .vm_config
        .as_ref()
        .and_then(|config| crate::qmp::parse_key_chord_mods("cmd+v", &config.keymap).ok())
        .unwrap_or_else(|| vec![String::from("meta_l"), String::from("v")])
}

/// Why a frontmost-app send cannot start, in tap order: the VM must be
/// running, the guest agent must be proven connected, and the effective
/// clipboard policy must let files travel host-to-guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrontmostGate {
    /// All gates pass.
    Ok,
    /// The VM is not launched.
    NotLaunched,
    /// The guest agent has not proven itself yet.
    AgentInactive,
    /// File sync host-to-guest is off in the effective policy.
    FilesOff,
}

/// The frontmost-send gates as a pure decision (the handler turns a
/// refusal into a notice; the send never starts, and no clipboard write
/// happens, on a refusal).
pub(super) fn frontmost_gate(
    launched: bool,
    agent_active: bool,
    policy: &ClipboardPolicy,
) -> FrontmostGate {
    if !launched {
        return FrontmostGate::NotLaunched;
    }
    if !agent_active {
        return FrontmostGate::AgentInactive;
    }
    if !policy.allows_host_to_guest(ClipKind::Files) {
        return FrontmostGate::FilesOff;
    }
    FrontmostGate::Ok
}

/// Sets the refusal notice for the current gate state; `true` when the
/// send is refused and the caller must stop.
pub(super) fn frontmost_gate_refused(studio: &mut Studio) -> bool {
    match frontmost_gate(
        studio.vm.launched,
        studio.bridge.agent_active,
        &current_clipboard_policy(studio),
    ) {
        FrontmostGate::Ok => false,
        FrontmostGate::NotLaunched => {
            studio.status = Notice::warning(studio.locale.tr("act-frontmost-vm-off"));
            true
        }
        FrontmostGate::AgentInactive => {
            studio.status = Notice::warning(studio.locale.tr("act-frontmost-agent-off"));
            true
        }
        FrontmostGate::FilesOff => {
            studio.status = Notice::warning(studio.locale.tr("act-frontmost-clipboard-off"));
            true
        }
    }
}

/// Earliest press moment for a frontmost send: the capture contour needs
/// roughly a second to publish (the per-tick sequence probe on Windows,
/// the every-4-ticks cadence elsewhere), and the guest agent then needs
/// its own moment to apply the files to its pasteboard before Cmd+V.
pub(super) const FRONTMOST_PASTE_SOFT_DEADLINE: std::time::Duration =
    std::time::Duration::from_millis(1200);

/// Last moment a frontmost send waits for its files to be published
/// before giving up with an honest notice.
pub(super) const FRONTMOST_PASTE_HARD_DEADLINE: std::time::Duration =
    std::time::Duration::from_secs(3);

/// What the tick owes a pending frontmost send this round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrontmostPasteAction {
    /// Keep waiting (not yet due, already pressing, or a staged paste
    /// owns the chord right now).
    Wait,
    /// The files are published in the bridge: press Cmd+V exactly once.
    Press,
    /// The hard deadline passed without a publication: fail honestly.
    Timeout,
}

/// Apply grace after the publication is first seen: the bridge stamps
/// the fingerprint when the host post lands, but the guest agent still
/// has to longpoll it, download the files and write them to its
/// pasteboard before Cmd+V can paste them.
pub(super) const FRONTMOST_PASTE_APPLY_GRACE: std::time::Duration =
    std::time::Duration::from_millis(400);

/// The pending-send decision, driven by the posted fingerprint rather
/// than a bare timer: press only once the capture contour has stamped
/// this send's fingerprint (the bridge really published the files), the
/// soft deadline has passed, and the agent had its apply grace since
/// publication was first seen. Anything still unpublished — or not yet
/// applied — at the hard deadline times out.
pub(crate) fn frontmost_paste_action(
    elapsed: std::time::Duration,
    published_for: Option<std::time::Duration>,
    sending: bool,
    staged_paste_in_flight: bool,
) -> FrontmostPasteAction {
    if sending || staged_paste_in_flight {
        return FrontmostPasteAction::Wait;
    }
    let applied = published_for.is_some_and(|seen| seen >= FRONTMOST_PASTE_APPLY_GRACE);
    if applied && elapsed >= FRONTMOST_PASTE_SOFT_DEADLINE {
        FrontmostPasteAction::Press
    } else if elapsed >= FRONTMOST_PASTE_HARD_DEADLINE {
        FrontmostPasteAction::Timeout
    } else {
        FrontmostPasteAction::Wait
    }
}

/// Starts a frontmost-app send for `files`: gates first (a refusal is a
/// notice, never a clipboard write), an empty list is the no-files
/// notice, then the host-clipboard write runs on a worker. The pending
/// state is armed by [`Message::FrontmostClipboardWritten`] once the
/// write lands. `pre_click` is the host-drop-only tablet click armed
/// into the pending (dashboard sends pass `None`). `is_drop` marks
/// the send as an engine-window host drop: the pending (and the
/// payload the capture contour then posts) carries method `drag`
/// instead of `copy`, so the guest overlay labels the batch by how
/// it arrived.
pub(super) fn start_frontmost_send(
    studio: &mut Studio,
    files: Vec<std::path::PathBuf>,
    pre_click: Option<(u32, u32)>,
    is_drop: bool,
) -> Task<Message> {
    if frontmost_gate_refused(studio) {
        return Task::none();
    }
    if studio.bridge.frontmost_paste.is_some() || studio.bridge.frontmost_write_pending {
        studio.status = Notice::key(Tone::Info, "act-frontmost-sending");
        return Task::none();
    }
    if files.is_empty() {
        studio.status = Notice::key(Tone::Warning, "act-frontmost-no-files");
        return Task::none();
    }
    studio.bridge.frontmost_write_pending = true;
    studio.bridge.frontmost_write_method = if is_drop {
        reims_guest_bridge::ClipboardMethod::Drag
    } else {
        reims_guest_bridge::ClipboardMethod::Copy
    };
    crate::frontmost_clipboard_write_task(
        files,
        pre_click,
        current_clipboard_policy(studio).limits.max_files_bytes,
    )
}

/// Frontmost-send messages: the clipboard write result, the paste press,
/// and the dashboard actions that start a send.
pub(super) fn on_frontmost(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::FrontmostClipboardWritten(result) => {
            studio.bridge.frontmost_write_pending = false;
            match result {
                Ok((files, fingerprint, pre_click)) => {
                    if fingerprint.is_empty() {
                        // Every file was over the capture caps: no
                        // publication can ever match, so say so at once
                        // instead of arming a pending that only times out.
                        studio.status =
                            Notice::error(studio.locale.tr("act-frontmost-not-syncable"));
                        kick_host_drop(studio)
                    } else if studio.bridge.frontmost_paste.is_none() {
                        studio.bridge.frontmost_paste = Some(crate::state::PendingFrontmostPaste {
                            files,
                            expected_fingerprint: fingerprint,
                            started_at: std::time::Instant::now(),
                            published_at: None,
                            sending: false,
                            pre_click,
                            method: studio.bridge.frontmost_write_method,
                        });
                        studio.status = Notice::info(studio.locale.tr("act-frontmost-sending"));
                        Task::none()
                    } else {
                        Task::none()
                    }
                }
                Err(error) => {
                    let text = studio
                        .locale
                        .tr_error("act-frontmost-clip-write-failed", error.clone());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    kick_host_drop(studio)
                }
            }
        }
        Message::FrontmostPastePressed(result) => {
            let pending = studio.bridge.frontmost_paste.take();
            match result {
                Ok(()) => {
                    if let Some(sent) = pending {
                        let count = u64::try_from(sent.files.len()).unwrap_or(u64::MAX);
                        let text = studio.locale.tr_count("act-frontmost-sent", count);
                        studio.status = Notice::success(text.clone());
                        studio.push_log(text);
                    }
                }
                Err(error) => {
                    // A pending that is already gone means the session
                    // ended under the press (VM stopped): its notice
                    // already covers this, don't overwrite it.
                    if pending.is_some() {
                        let text = studio
                            .locale
                            .tr_error("act-frontmost-paste-failed", error.clone());
                        studio.status = Notice::error(text.clone());
                        studio.push_log(text);
                    }
                }
            }
            // The send slot is free again: stage the next queued drop.
            kick_host_drop(studio)
        }
        Message::SendIncomingToGuest => {
            let incoming = studio.portable_root.join("share").join("incoming");
            let files = crate::bridge::collect_incoming_files(&incoming);
            start_frontmost_send(studio, files, None, false)
        }
        Message::PickFilesForGuest => {
            // Gates first: no dialog opens for a send that cannot start.
            if frontmost_gate_refused(studio) {
                return Task::none();
            }
            if studio.bridge.frontmost_paste.is_some() || studio.bridge.frontmost_write_pending {
                studio.status = Notice::key(Tone::Info, "act-frontmost-sending");
                return Task::none();
            }
            // The native modal blocks the UI thread until the user
            // answers (intentional, the form picker's pattern).
            let picked = rfd::FileDialog::new()
                .set_title(studio.locale.tr("dash-send-to-guest-picker"))
                .pick_files()
                .filter(|paths| !paths.is_empty());
            let Some(picked) = picked else {
                // On Linux without an xdg-desktop-portal/zenity/kdialog
                // backend, `rfd` returns None without ever showing a
                // dialog, indistinguishable from Cancel — say so.
                #[cfg(target_os = "linux")]
                {
                    let text = studio.locale.tr("act-frontmost-pick-unavailable");
                    studio.status = Notice::warning(text.clone());
                    studio.push_log(text);
                }
                return Task::none();
            };
            let share = studio.portable_root.join("share");
            let before = crate::bridge::collect_incoming_files(&share.join("incoming"));
            let locale = studio.locale.active;
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let tr = crate::i18n::Translator::new(locale);
                        let mut summary = String::new();
                        for path in &picked {
                            summary = crate::copy_dropped_file(path, &share, &tr)?;
                        }
                        Ok(summary)
                    })
                    .await
                    .unwrap_or_else(|error| Err(format!("pick copy task failed: {error}")))
                },
                move |result| Message::PickedFilesCopied {
                    before: before.clone(),
                    result,
                },
            )
        }
        Message::PickedFilesCopied { before, result } => match result {
            Err(error) => {
                let text = studio
                    .locale
                    .tr_error("act-drop-copy-failed", error.clone());
                studio.status = Notice::error(text.clone());
                studio.push_log(text);
                Task::none()
            }
            Ok(_) => {
                let incoming = studio.portable_root.join("share").join("incoming");
                let after = crate::bridge::collect_incoming_files(&incoming);
                let files = crate::bridge::new_incoming_files(&before, &after);
                start_frontmost_send(studio, files, None, false)
            }
        },
        _ => Task::none(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        FRONTMOST_PASTE_APPLY_GRACE, FRONTMOST_PASTE_HARD_DEADLINE, FRONTMOST_PASTE_SOFT_DEADLINE,
        FrontmostPasteAction, frontmost_paste_action,
    };

    #[test]
    fn frontmost_paste_presses_only_after_publication_grace_and_soft_deadline() {
        // Not yet past the soft deadline: wait even when published.
        assert_eq!(
            frontmost_paste_action(
                FRONTMOST_PASTE_SOFT_DEADLINE - Duration::from_millis(1),
                Some(FRONTMOST_PASTE_APPLY_GRACE),
                false,
                false,
            ),
            FrontmostPasteAction::Wait
        );
        // Published only just now: the guest agent still needs its grace.
        assert_eq!(
            frontmost_paste_action(
                FRONTMOST_PASTE_SOFT_DEADLINE,
                Some(FRONTMOST_PASTE_APPLY_GRACE - Duration::from_millis(1)),
                false,
                false,
            ),
            FrontmostPasteAction::Wait
        );
        // Published long enough and past the soft deadline: press once.
        assert_eq!(
            frontmost_paste_action(
                FRONTMOST_PASTE_SOFT_DEADLINE,
                Some(FRONTMOST_PASTE_APPLY_GRACE),
                false,
                false,
            ),
            FrontmostPasteAction::Press
        );
        // An in-flight press or a staged paste owns the chord: wait.
        assert_eq!(
            frontmost_paste_action(
                FRONTMOST_PASTE_SOFT_DEADLINE,
                Some(FRONTMOST_PASTE_APPLY_GRACE),
                true,
                false,
            ),
            FrontmostPasteAction::Wait
        );
        assert_eq!(
            frontmost_paste_action(
                FRONTMOST_PASTE_SOFT_DEADLINE,
                Some(FRONTMOST_PASTE_APPLY_GRACE),
                false,
                true,
            ),
            FrontmostPasteAction::Wait
        );
        // Never published: the hard deadline fails honestly.
        assert_eq!(
            frontmost_paste_action(FRONTMOST_PASTE_HARD_DEADLINE, None, false, false),
            FrontmostPasteAction::Timeout
        );
        // ...but not while a staged paste owns the chord: that wait is
        // bounded by the staged paste's own resolution, so the deadline is
        // extended instead of discarding a send that could still press.
        assert_eq!(
            frontmost_paste_action(FRONTMOST_PASTE_HARD_DEADLINE, None, false, true),
            FrontmostPasteAction::Wait
        );
    }
}
