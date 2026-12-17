//! File drops onto the window, the picker and the host-drop queue.

use iced::Task;

use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{Message, Studio};

use super::frontmost::{frontmost_gate_refused, start_frontmost_send};

/// The absolute-tablet click point for one engine drop report, in
/// device units (`round(norm × 32767)`, the tablet's absolute range):
/// only drops inside the display image click (to focus the app under
/// the point before the paste chord); drops outside it paste at the
/// current focus with no click. The bridge already validated the
/// normalized coordinates finite in `0.0..=1.0`; the clamp keeps this
/// pure helper total regardless.
pub(crate) fn host_drop_pre_click(event: &reims_guest_bridge::DropEvent) -> Option<(u32, u32)> {
    if !event.in_image {
        return None;
    }
    let to_units = |norm: f64| -> u32 {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to the 0..=32767 device range, so the rounded value fits u32 non-negatively"
        )]
        {
            (norm * 32_767.0).round().clamp(0.0, 32_767.0) as u32
        }
    };
    Some((to_units(event.norm_x), to_units(event.norm_y)))
}

/// Stages the next queued host drop when the frontmost-send slot is
/// free: pops one report, copies its files into
/// `share/.host-drop/<drop_id>/` on a worker (the existing dropped-file
/// copy path — the preview-free, staging-first walk with the drop
/// budget — into a per-drop directory, whose `incoming` subtree then
/// lists the staged files), and answers with
/// [`Message::HostDropStaged`]. A busy slot (a send already in flight)
/// or an empty queue is a no-op; the completion handlers (press done,
/// write failed, staged refused) kick again for the next report.
pub(crate) fn kick_host_drop(studio: &mut Studio) -> Task<Message> {
    if studio.bridge.host_drop_staging
        || studio.bridge.frontmost_write_pending
        || studio.bridge.frontmost_paste.is_some()
    {
        return Task::none();
    }
    let Some(event) = studio.bridge.host_drop_queue.pop_front() else {
        return Task::none();
    };
    studio.bridge.host_drop_staging = true;
    studio.bridge.host_drop_counter = studio.bridge.host_drop_counter.saturating_add(1);
    let drop_id = studio.bridge.host_drop_counter;
    let pre_click = host_drop_pre_click(&event);
    let stage_dir = studio
        .portable_root
        .join("share")
        .join(".host-drop")
        .join(drop_id.to_string());
    let locale = studio.locale.active;
    let paths = event.paths;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let tr = crate::i18n::Translator::new(locale);
                // Payload isolation: the stage dir name derives
                // from the in-memory drop counter, which restarts
                // at 1 on every app launch — without the wipe, the
                // first drop of a new session would re-scan the
                // previous session's staged files and re-send them
                // with this drop. Sibling stage dirs from earlier
                // completed drops go too (this kick only runs with
                // the send slot free, so no in-flight send still
                // reads them): the files this drop stages are
                // exactly the files its payload carries, never a
                // listing of leftovers.
                let _ = std::fs::remove_dir_all(&stage_dir);
                if let Some(parent) = stage_dir.parent()
                    && let Ok(entries) = std::fs::read_dir(parent)
                {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path != stage_dir
                            && path
                                .file_name()
                                .is_some_and(|name| name.to_string_lossy().parse::<u64>().is_ok())
                            && path
                                .symlink_metadata()
                                .is_ok_and(|metadata| metadata.is_dir())
                        {
                            let _ = std::fs::remove_dir_all(&path);
                        }
                    }
                }
                // Per-file staging: one failed path must neither
                // strand the rest of the batch nor vanish — the
                // outcome carries both halves back to the handler.
                let outcome = crate::bridge::stage_dropped_files(&paths, &stage_dir, &tr);
                // Proceed on any staged file; only a fully empty
                // stage with failures is an error (the first copy
                // failure, as before: the handler's error notice is
                // the whole report for a total failure, so no
                // partial-failure toast is owed there).
                if outcome.files.is_empty()
                    && let Some(first) = outcome.failures.first()
                {
                    return Err(first.error.clone());
                }
                Ok(outcome)
            })
            .await
            .unwrap_or_else(|error| Err(format!("host drop stage task failed: {error}")))
        },
        move |result| Message::HostDropStaged { pre_click, result },
    )
}

/// Host-drop messages: dropped files, the picker and the drop queue.
pub(super) fn on_host_drop(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::FileDropped(path) => {
            let share = studio.portable_root.join("share");
            let locale = studio.locale.active;
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        crate::copy_dropped_file(
                            &path,
                            &share,
                            &crate::i18n::Translator::new(locale),
                        )
                    })
                    .await
                    .unwrap_or_else(|error| Err(format!("drop task failed: {error}")))
                },
                Message::FilesDropped,
            )
        }
        Message::FilesDropped(result) => {
            match result {
                Ok(summary) => {
                    studio.status = Notice::success(summary.clone());
                    studio.push_log(summary);
                }
                Err(error) => {
                    studio.status = Notice::error(
                        studio
                            .locale
                            .tr_error("act-drop-copy-failed", error.clone()),
                    );
                    studio.push_log(studio.locale.tr_error("act-drop-copy-failed-log", error));
                }
            }
            Task::none()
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
                studio.status = Notice::info(studio.locale.tr("act-frontmost-sending"));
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
                // dialog, indistinguishable from Cancel — say so and
                // point at dropping files onto the window instead.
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
        Message::HostDropEvents(result) => {
            studio.bridge.host_drop_pending = false;
            // A failed drain is silent like the other polls: the next
            // tick re-polls (reports the bridge already handed over
            // are gone, the rest still queue there).
            if let Ok(events) = result {
                studio.bridge.host_drop_queue.extend(events);
            }
            kick_host_drop(studio)
        }
        Message::HostDropStaged { pre_click, result } => {
            studio.bridge.host_drop_staging = false;
            match result {
                Err(error) => {
                    let text = studio
                        .locale
                        .tr_error("act-drop-copy-failed", error.clone());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    kick_host_drop(studio)
                }
                Ok(outcome) if outcome.files.is_empty() => {
                    studio.status = Notice::error(studio.locale.tr("act-frontmost-no-files"));
                    kick_host_drop(studio)
                }
                Ok(outcome) => {
                    // A partial batch delivers its staged files as
                    // usual, but the failures are reported — a
                    // warning toast naming them plus one log line
                    // per failure — instead of being silently
                    // dropped from the drop.
                    if !outcome.failures.is_empty() {
                        for failure in &outcome.failures {
                            studio.push_log(
                                studio
                                    .locale
                                    .tr_error("act-drop-copy-failed-log", failure.error.clone()),
                            );
                        }
                        let names = outcome
                            .failures
                            .iter()
                            .map(|failure| failure.name.clone())
                            .collect::<Vec<_>>()
                            .join(", ");
                        studio.toasts.push(
                            studio.locale.tr_count(
                                "act-drop-stage-partial",
                                u64::try_from(outcome.failures.len()).unwrap_or(u64::MAX),
                            ),
                            Some(names),
                            ToastKind::Warning,
                        );
                    }
                    let files = outcome.files;
                    // The host-drop kick: this send's payload posts
                    // as `drag` (see `start_frontmost_send`).
                    let task = start_frontmost_send(studio, files, pre_click, true);
                    // A refused send (a gate closed between staging and
                    // here) must not stall the queue; an accepted one
                    // armed the write, and its completion kicks again.
                    if studio.bridge.frontmost_write_pending {
                        task
                    } else {
                        kick_host_drop(studio)
                    }
                }
            }
        }
        _ => Task::none(),
    }
}
