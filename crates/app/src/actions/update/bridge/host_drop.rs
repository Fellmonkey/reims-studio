//! Engine host drops onto the VM window: the bridge event drain, staging
//! the dropped files and handing them to the frontmost-app send.
//!
//! The launcher window's own file drops are NOT part of this: that path
//! (copy into `share/incoming` on an iced `FileDropped` event) was removed
//! deliberately. Only reports the engine posts for drops onto its window
//! (`POST /host-drop`, drained over `GET /host-drop-events`) are handled.

use iced::Task;

use crate::ui::notice::{NoticeArg, NoticeText};
use crate::ui::theme::{Notice, Tone};
use crate::ui::toast::Kind as ToastKind;
use crate::{Message, Studio};

use super::frontmost::start_frontmost_send;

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

/// Stages one host-drop report's files under `stage_dir` (see
/// [`kick_host_drop`]): wipes this drop's stage dir and the sibling stage
/// dirs of earlier drops, copies every path with the drop budget, and
/// answers the tablet click the report armed plus the staged files and
/// per-path failures. Blocking.
fn stage_host_drop_event(
    event: reims_guest_bridge::DropEvent,
    stage_dir: std::path::PathBuf,
    locale: crate::i18n::Locale,
) -> (
    Option<(u32, u32)>,
    Result<crate::bridge::StagedDrop, String>,
) {
    let pre_click = host_drop_pre_click(&event);
    let tr = crate::i18n::Translator::new(locale);
    // Payload isolation: the stage dir name derives from the in-memory
    // drop counter, which restarts at 1 on every app launch - without the
    // wipe, the first drop of a new session would re-scan the previous
    // session's staged files and re-send them with this drop. Sibling
    // stage dirs from earlier completed drops go too (this kick only runs
    // with the send slot free, so no in-flight send still reads them):
    // the files this drop stages are exactly the files its payload
    // carries, never a listing of leftovers.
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
    // Per-file staging: one failed path must neither strand the rest of
    // the batch nor vanish - the outcome carries both halves back to the
    // handler.
    let outcome = crate::bridge::stage_dropped_files(&event.paths, &stage_dir, &tr);
    // Proceed on any staged file; only a fully empty stage with failures
    // is an error (the first copy failure, as before: the handler's error
    // notice is the whole report for a total failure, so no
    // partial-failure toast is owed there).
    if outcome.files.is_empty()
        && let Some(first) = outcome.failures.first()
    {
        return (pre_click, Err(first.error.clone()));
    }
    (pre_click, Ok(outcome))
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
    let stage_dir = studio
        .portable_root
        .join("share")
        .join(".host-drop")
        .join(drop_id.to_string());
    let locale = studio.locale.active;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || stage_host_drop_event(event, stage_dir, locale))
                .await
                .unwrap_or_else(|error| {
                    (None, Err(format!("host drop stage task failed: {error}")))
                })
        },
        move |(pre_click, result)| Message::HostDropStaged { pre_click, result },
    )
}

/// Host-drop messages: the bridge's buffered drop reports and their
/// staging answers.
pub(super) fn on_host_drop(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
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
                    studio.status = Notice::key_error("act-drop-copy-failed", &error);
                    studio.push_log(studio.locale.tr_error("act-drop-copy-failed-log", error));
                    kick_host_drop(studio)
                }
                Ok(outcome) if outcome.files.is_empty() => {
                    studio.status = Notice::key(Tone::Error, "act-frontmost-no-files");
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
                        studio.toasts.push_notice(
                            NoticeText::key_args(
                                "act-drop-stage-partial",
                                [(
                                    "count",
                                    NoticeArg::number(
                                        u64::try_from(outcome.failures.len()).unwrap_or(u64::MAX),
                                    ),
                                )],
                            ),
                            Some(names.into()),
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

#[cfg(test)]
impl crate::Studio {
    /// Cross-module test seam: `host_drop` is a private module, so the
    /// host-drop pipeline test in `actions::update::tests` stages through
    /// this method instead of naming [`stage_host_drop_event`].
    pub(crate) async fn stage_host_drop_event_for_test(
        &self,
        event: reims_guest_bridge::DropEvent,
        stage_dir: std::path::PathBuf,
    ) -> (
        Option<(u32, u32)>,
        Result<crate::bridge::StagedDrop, String>,
    ) {
        let locale = self.locale.active;
        tokio::task::spawn_blocking(move || stage_host_drop_event(event, stage_dir, locale))
            .await
            .unwrap_or_else(|error| (None, Err(format!("host drop stage task failed: {error}"))))
    }
}
