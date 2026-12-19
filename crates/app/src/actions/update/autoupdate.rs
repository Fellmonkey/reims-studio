//! Self-update: release checks, downloads and the detached installer.

use std::sync::atomic::Ordering;

use iced::Task;

use super::current_ui_prefs;
use crate::error::AppError;
use crate::ui::theme::Notice;
use crate::update_check::{self, UpdateChannel, UpdateState};
use crate::{Message, Studio};

/// One GitHub release check on a blocking thread; the result lands as
/// [`Message::UpdateCheckFinished`].
pub(super) fn update_check_task(channel: UpdateChannel) -> Task<Message> {
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                update_check::fetch_candidate(
                    channel,
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    env!("CARGO_PKG_VERSION"),
                )
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(format!("update check task failed: {error}")),
            }
        },
        move |result| Message::UpdateCheckFinished { channel, result },
    )
}

/// Applies a finished release check: offers a genuinely newer candidate
/// (collapsed, unless this exact version was dismissed), and stays quiet
/// for every other outcome so a background failure never nags. A result
/// from a channel the user already switched away from is dropped (the
/// offer would otherwise surface under the wrong channel), as is one that
/// arrives after autoupdate was switched off meanwhile. The pending flag is
/// cleared first either way, so an ignored result never leaves a check
/// looking in flight.
pub(super) fn on_update_check_finished(
    studio: &mut Studio,
    channel: UpdateChannel,
    result: Result<Option<update_check::UpdateCandidate>, String>,
) -> Task<Message> {
    studio.update.check_pending = false;
    if !studio.update.autoupdate || studio.update.channel != channel {
        return Task::none();
    }
    match result {
        Ok(Some(candidate)) => {
            if update_check::is_dismissed(&candidate, studio.update.dismissed_version.as_deref()) {
                studio.push_log(studio.locale.tr_args(
                    "act-update-dismissed-log",
                    &crate::i18n::make_args([(
                        "version",
                        crate::i18n::str_arg(&candidate.version),
                    )]),
                ));
            } else if studio.update.state.is_checkable() {
                studio.push_log(studio.locale.tr_args(
                    "act-update-available-log",
                    &crate::i18n::make_args([(
                        "version",
                        crate::i18n::str_arg(&candidate.version),
                    )]),
                ));
                studio.update.state = UpdateState::Available { candidate };
                studio.update.card_open = false;
            }
        }
        Ok(None) => studio.push_log(studio.locale.tr("act-update-check-none-log")),
        Err(error) => studio.push_log(studio.locale.tr_error("act-update-check-failed-log", error)),
    }
    Task::none()
}

/// Starts the update download on a blocking thread, streaming into the
/// cache with progress shared through the studio atomics.
pub(super) fn on_download_update(studio: &mut Studio) -> Task<Message> {
    if studio.update.state.is_downloading() {
        return Task::none();
    }
    let Some(candidate) = studio.update.state.candidate().cloned() else {
        return Task::none();
    };
    studio.update.downloaded.store(0, Ordering::Relaxed);
    studio
        .update
        .total
        .store(candidate.asset_size, Ordering::Relaxed);
    studio.update.speed.store(0, Ordering::Relaxed);
    studio.update.cancel.store(false, Ordering::Relaxed);
    studio.update.state = UpdateState::Downloading {
        candidate: candidate.clone(),
    };
    studio.update.card_open = true;
    studio.push_log(studio.locale.tr_args(
        "act-downloading-update-log",
        &crate::i18n::make_args([("version", crate::i18n::str_arg(&candidate.version))]),
    ));
    let cache_dir = update_check::cache_update_dir(&studio.portable_root);
    let downloaded = studio.update.downloaded.clone();
    let total = studio.update.total.clone();
    let speed = studio.update.speed.clone();
    let cancel = studio.update.cancel.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                update_check::download_update(
                    &candidate, &cache_dir, downloaded, total, speed, cancel,
                )
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(format!(
                    "update download task failed: {error}"
                ))),
            }
        },
        Message::UpdateDownloadFinished,
    )
}

/// Applies a finished update download: ready to install, back to offered
/// after a user cancel, or failed with the card (and retry) kept visible.
pub(super) fn on_update_download_finished(
    studio: &mut Studio,
    result: Result<std::path::PathBuf, AppError>,
) -> Task<Message> {
    studio.update.speed.store(0, Ordering::Relaxed);
    let candidate = studio.update.state.candidate().cloned();
    match result {
        Ok(path) => {
            let Some(candidate) = candidate else {
                studio.update.state = UpdateState::Failed {
                    message: studio.locale.tr("act-update-no-candidate"),
                    candidate: None,
                };
                studio.update.card_open = true;
                return Task::none();
            };
            studio.push_log(studio.locale.tr_args(
                "act-update-downloaded-log",
                &crate::i18n::make_args([
                    ("version", crate::i18n::str_arg(&candidate.version)),
                    ("path", crate::i18n::owned_arg(path.display().to_string())),
                ]),
            ));
            studio.update.state = UpdateState::Ready { candidate, path };
            studio.update.card_open = true;
            studio.status = Notice::success(studio.locale.tr("act-update-downloaded-status"));
        }
        Err(AppError::Cancelled) => {
            studio.push_log(studio.locale.tr("act-update-cancelled-log"));
            studio.update.downloaded.store(0, Ordering::Relaxed);
            studio.update.state = candidate.map_or(UpdateState::Idle, |candidate| {
                UpdateState::Available { candidate }
            });
            studio.update.card_open = true;
        }
        Err(error) => {
            let message = error.to_string();
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-update-download-failed-log", message.clone()),
            );
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-update-download-failed-status", message.clone()),
            );
            studio.update.state = UpdateState::Failed { message, candidate };
            studio.update.card_open = true;
        }
    }
    Task::none()
}

/// Stages the verified download, spawns the detached install helper and
/// quits through the normal exit message so the helper can swap the binary.
pub(super) fn on_install_update(studio: &mut Studio) -> Task<Message> {
    let UpdateState::Ready { path, .. } = &studio.update.state else {
        return Task::none();
    };
    let path = path.clone();
    let candidate = studio.update.state.candidate().cloned();
    let cache_dir = update_check::cache_update_dir(&studio.portable_root);
    match update_check::prepare_install(&path, &cache_dir) {
        Ok(script) => {
            studio.push_log(studio.locale.tr_args(
                "act-update-staged-log",
                &crate::i18n::make_args([(
                    "script",
                    crate::i18n::owned_arg(script.display().to_string()),
                )]),
            ));
            studio.update.state = UpdateState::Idle;
            Task::done(Message::Exit)
        }
        Err(error) => {
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-update-install-failed-log", error.clone()),
            );
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-update-install-failed-status", error.clone()),
            );
            studio.update.state = UpdateState::Failed {
                message: error,
                candidate,
            };
            studio.update.card_open = true;
            Task::none()
        }
    }
}

/// Hides the card until a newer version is checked. A download in flight
/// is never dismissed out from under the user.
pub(super) fn on_dismiss_update(studio: &mut Studio) -> Task<Message> {
    if studio.update.state.is_downloading() {
        return Task::none();
    }
    if let Some(version) = studio.update.state.version() {
        studio.update.dismissed_version = Some(version.to_owned());
    }
    studio.update.state = UpdateState::Idle;
    studio.update.card_open = false;
    Task::none()
}

/// Flips the autoupdate kill-switch, persists it and settles the card:
/// enabling re-arms the boot-delayed check, disabling hides an offered
/// update without forgetting the newer versions still to come.
pub(super) fn on_set_autoupdate(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.update.autoupdate = enabled;
    if enabled {
        studio.update.last_check = None;
    } else if matches!(
        studio.update.state,
        UpdateState::Available { .. } | UpdateState::Failed { .. }
    ) {
        if let Some(version) = studio.update.state.version() {
            studio.update.dismissed_version = Some(version.to_owned());
        }
        studio.update.state = UpdateState::Idle;
        studio.update.card_open = false;
    }
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr(if enabled {
                "act-autoupdate-on"
            } else {
                "act-autoupdate-off"
            }));
        }
        Err(error) => {
            studio.status =
                Notice::error(studio.locale.tr_error("act-autoupdate-not-saved", error));
        }
    }
    Task::none()
}

/// Switches the launcher release channel, persists it and re-arms the
/// check: an offer from the previous channel is hidden (the next check
/// decides what the new channel offers), and a pending download is kept
/// because its candidate is already verified.
///
/// A `Ready` download is discarded like an offer: it was fetched from the
/// previous channel, and keeping it would block the new channel's check
/// (`should_check` only runs from `Idle`) while the card showed the old
/// build under the new label. The cached file stays on disk; only the
/// offer is dropped, with a log line saying so.
pub(super) fn on_set_update_channel(studio: &mut Studio, channel: UpdateChannel) -> Task<Message> {
    if studio.update.channel == channel {
        return Task::none();
    }
    studio.update.channel = channel;
    studio.update.last_check = None;
    if !studio.update.state.is_downloading() {
        let discarded_ready = match &studio.update.state {
            UpdateState::Ready { candidate, .. } => Some(candidate.version.clone()),
            _ => None,
        };
        if matches!(
            studio.update.state,
            UpdateState::Available { .. } | UpdateState::Failed { .. } | UpdateState::Ready { .. }
        ) {
            // The offer belonged to the previous channel; it is hidden, not
            // dismissed - a check on the old channel may offer it again later.
            studio.update.state = UpdateState::Idle;
            studio.update.card_open = false;
        }
        if let Some(version) = discarded_ready {
            studio.push_log(studio.locale.tr_args(
                "act-update-ready-discarded-log",
                &crate::i18n::make_args([("version", crate::i18n::str_arg(&version))]),
            ));
        }
    }
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr_args(
                "act-update-channel",
                &crate::i18n::make_args([("channel", crate::i18n::str_arg(channel.label()))]),
            ));
        }
        Err(error) => {
            studio.status =
                Notice::error(studio.locale.tr_error("act-autoupdate-not-saved", error));
        }
    }
    Task::none()
}
