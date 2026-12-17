//! Log panel: filtering, tail reads, copy, resize and persisted height.

use iced::{Task, clipboard};

use super::super::current_ui_prefs;
use crate::ui::theme::Notice;
use crate::{Message, Studio};

/// Logical App lines the view may show: everything, or only up to the
/// freeze point while paused.
pub(super) fn app_view_len(studio: &Studio) -> usize {
    studio
        .logs_ui
        .frozen_len
        .map_or_else(|| studio.logs.len(), |frozen| frozen.min(studio.logs.len()))
}

/// Rebuilds the filtered-index cache for the active tab. Runs in update
/// handlers only — never in view — over logical lines (App duplicates
/// count once; their `(xN)` suffix is display-only).
pub(crate) fn recompute_log_filter(studio: &mut Studio) {
    let tab = studio.logs_ui.tab;
    let query = studio.logs_ui.query.clone();
    let errors_only = studio.logs_ui.errors_only;
    let indices = match tab.file_index() {
        Some(index) => crate::log_view::filter_indices(
            studio.logs_ui.tails[index].lines.iter().map(String::as_str),
            &query,
            errors_only,
        ),
        None => {
            let end = app_view_len(studio);
            let texts: Vec<&str> = studio
                .logs
                .entries()
                .take(end)
                .map(|(text, _)| text)
                .collect();
            crate::log_view::filter_indices(texts.into_iter(), &query, errors_only)
        }
    };
    studio.logs_ui.filtered_cache = indices;
}

/// The rendered text of one logical App entry (the `(xN)` collapse).
fn render_app_entry(text: &str, repeats: usize) -> String {
    if repeats == 1 {
        text.to_owned()
    } else {
        format!("{text} (x{repeats})")
    }
}

/// The App buffer lines the view shows right now (post-freeze).
fn app_view_entries(studio: &Studio) -> Vec<String> {
    let end = app_view_len(studio);
    studio
        .logs
        .entries()
        .take(end)
        .map(|(text, repeats)| render_app_entry(text, repeats))
        .collect()
}

/// The currently visible log text (what Copy visible copies).
pub(super) fn visible_log_text(studio: &Studio) -> String {
    crate::log_view::visible_lines(studio).join("\n")
}

/// The whole active tab's text (what Copy all copies): the full App
/// buffer (frozen view shows its frozen prefix) plus vm-launch, or the
/// full retained file tail.
pub(super) fn all_log_text(studio: &Studio) -> String {
    match studio.logs_ui.tab.file_index() {
        Some(index) => studio.logs_ui.tails[index].text(),
        None => {
            let mut text = app_view_entries(studio).join("\n");
            if !studio.logs_ui.vm_launch_text.trim().is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(studio.logs_ui.vm_launch_text.trim_end_matches(['\n', '\r']));
            }
            text
        }
    }
}

/// Copies a log text, gating oversized texts behind the confirmation
/// modal ([`crate::log_view::needs_large_copy_guard`]).
pub(super) fn copy_log_text(studio: &mut Studio, all: bool) -> Task<Message> {
    let text = if all {
        all_log_text(studio)
    } else {
        visible_log_text(studio)
    };
    if crate::log_view::needs_large_copy_guard(&text) {
        studio.logs_ui.large_copy_pending = Some(text);
        studio.form.modal = Some(crate::Modal::LargeLogCopy);
        return Task::none();
    }
    studio.status = Notice::success(studio.locale.tr("act-copied"));
    clipboard::write(text).map(|_| Message::ClipboardWritten)
}

/// Snaps the log scroll area to its newest line.
pub(super) fn snap_log_to_end() -> Task<Message> {
    iced::widget::operation::scrollable::snap_to_end(
        iced::widget::Id::new(crate::log_view::LOG_SCROLL_ID),
        iced::widget::operation::Animation::Instant,
    )
}

/// Selecting a tab: file tabs get their initial tail read on first
/// visit (a missing file is an empty tab, not an error); the App tab
/// refreshes its vm-launch section.
pub(super) fn on_log_tab_selected(
    studio: &mut Studio,
    tab: crate::log_view::LogTab,
) -> Task<Message> {
    studio.logs_ui.tab = tab;
    studio.logs_ui.match_page = 0;
    match tab.file_index() {
        Some(index) if !studio.logs_ui.tails_loaded[index] => spawn_tail_read(studio, tab, true),
        Some(_) => {
            recompute_log_filter(studio);
            Task::none()
        }
        None => {
            recompute_log_filter(studio);
            spawn_tail_read(studio, tab, true)
        }
    }
}

/// Refresh: force a resync of the active tab (file reseed, or the App
/// vm-launch section), keeping the end pinned while following.
pub(super) fn on_log_refresh(studio: &mut Studio) -> Task<Message> {
    let tab = studio.logs_ui.tab;
    let read = spawn_tail_read(studio, tab, true);
    if studio.logs_ui.follow {
        Task::batch([read, snap_log_to_end()])
    } else {
        read
    }
}

/// Spawns one off-thread tail read for `tab` (initial window reseed, or
/// a follow chunk from the tail's offset), minting a fresh generation so
/// any older in-flight read is superseded. The App tab reads its
/// vm-launch section the same way.
pub(crate) fn spawn_tail_read(
    studio: &mut Studio,
    tab: crate::log_view::LogTab,
    initial: bool,
) -> Task<Message> {
    let paths = crate::diagnostics::log_paths(&studio.portable_root, &studio.vm_name);
    let path = match tab {
        crate::log_view::LogTab::App => paths.vm_launch,
        crate::log_view::LogTab::Qemu => paths.qemu,
        crate::log_view::LogTab::Serial => paths.serial,
    };
    let offset = match tab.file_index() {
        Some(index) if !initial => studio.logs_ui.tails[index].offset,
        _ => 0,
    };
    studio.logs_ui.tail_generation = studio.logs_ui.tail_generation.wrapping_add(1);
    let generation = studio.logs_ui.tail_generation;
    studio.logs_ui.tail_in_flight = true;
    if initial {
        studio.logs_ui.last_tail_poll = Some(std::time::Instant::now());
    }
    Task::perform(
        async move {
            let read = tokio::task::spawn_blocking(move || {
                if initial {
                    crate::diagnostics::initial_tail(
                        &path,
                        crate::diagnostics::INITIAL_TAIL_WINDOW_BYTES,
                    )
                } else {
                    crate::diagnostics::tail_chunk(
                        &path,
                        offset,
                        crate::diagnostics::TAIL_CHUNK_CAP_BYTES,
                    )
                }
            })
            .await
            .unwrap_or(crate::diagnostics::TailRead {
                start: offset,
                bytes: Vec::new(),
                file_size: offset,
            });
            (generation, tab, read, initial)
        },
        |(generation, tab, read, initial)| Message::LogTailLoaded {
            generation,
            tab,
            start: read.start,
            bytes: read.bytes,
            file_size: read.file_size,
            initial,
        },
    )
}

/// Applies a finished tail read. A stale generation (a newer read was
/// minted, or the VM boot changed under it) drops the result entirely.
pub(super) fn on_log_tail_loaded(
    studio: &mut Studio,
    generation: u64,
    tab: crate::log_view::LogTab,
    start: u64,
    bytes: Vec<u8>,
    file_size: u64,
    initial: bool,
) -> Task<Message> {
    if generation != studio.logs_ui.tail_generation {
        return Task::none();
    }
    studio.logs_ui.tail_in_flight = false;
    studio.logs_ui.last_tail_poll = Some(std::time::Instant::now());
    match tab.file_index() {
        Some(index) => {
            if initial {
                let end = start.saturating_add(bytes.len() as u64);
                let mut tail = crate::log_view::FileTail::from_initial(&bytes, end);
                // A window cut drops older lines: say so in the pane.
                tail.truncated = start > 0;
                studio.logs_ui.tails[index] = tail;
                studio.logs_ui.tails_loaded[index] = true;
            } else {
                studio.logs_ui.tails[index].apply_chunk(&bytes, file_size);
            }
        }
        None => {
            studio.logs_ui.vm_launch_text = String::from_utf8_lossy(&bytes).into_owned();
        }
    }
    recompute_log_filter(studio);
    Task::none()
}

/// One resize-drag pointer move (handle-local Y). The first move after
/// the press anchors the drag; later moves resolve absolutely against
/// the anchor so the growing handle chasing the cursor cannot drift.
pub(super) fn on_log_resize_move(studio: &mut Studio, y: f32) {
    if studio.logs_ui.resize_press_y.is_none() {
        if studio.logs_ui.resize_pending {
            studio.logs_ui.resize_press_y = Some(y);
            studio.logs_ui.resize_pending = false;
        }
        return;
    }
    if let Some(press_y) = studio.logs_ui.resize_press_y {
        let grown = studio.logs_ui.height_px + (y - press_y);
        studio.logs_ui.height_px = crate::ui::clamp_log_height(grown);
    }
}

/// Persists the current log pane height through the shared prefs builder.
pub(super) fn persist_log_height(studio: &mut Studio) {
    let prefs = current_ui_prefs(studio);
    if let Err(error) = crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        studio.status = Notice::error(
            studio
                .locale
                .tr_error("appearance-not-saved", error.to_string()),
        );
    }
}
