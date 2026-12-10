//! Engine update offers: evaluation against the recorded engine, the
//! channel subscription, and download-then-apply of the offered build.
//!
//! The offer is derived, never fetched on its own schedule in v1: every
//! catalog arrival (boot cache, boot refresh, manual refresh, channel
//! switch) re-evaluates against the merged known catalogs, and subscribed
//! channels beyond the current catalog channel are fetched silently on
//! demand. The recorded engine (`engine.id` + bundle manifest) is the
//! only "current" that matters — never the catalog selection.

use std::collections::BTreeSet;
use std::time::Instant;

use iced::Task;
use reims_core::prelude::{Channel, EngineRelease};

use super::catalog::apply_engine_to_vm;
use super::current_ui_prefs;
use crate::error::{AppError, AppResult};
use crate::state::EngineUpdateState;
use crate::ui::theme::Notice;
use crate::{Message, Stage, Studio, catalog, vm_is_running};

/// Merged catalog for evaluation: the current channel list plus fetched
/// subscription extras, deduplicated by engine id.
fn merged_engines(studio: &Studio) -> Vec<EngineRelease> {
    let mut merged: Vec<EngineRelease> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for engine in studio
        .engines
        .iter()
        .chain(studio.engine_update.catalogs.iter())
    {
        if seen.insert(engine.engine_id.clone()) {
            merged.push(engine.clone());
        }
    }
    merged
}

/// Loads cached catalogs for subscribed channels that have no fetched
/// extras yet, so a boot-time offer can be evaluated offline. A cache
/// file that only holds another channel's builds (master fallback) does
/// not count for the requested channel.
fn ensure_cached_extras(studio: &mut Studio) {
    for channel in studio.engine_update.subscribed.clone() {
        if channel == studio.channel
            || studio
                .engine_update
                .catalogs
                .iter()
                .any(|engine| engine.channel == channel)
        {
            continue;
        }
        if let Ok(list) = catalog::load_channel(&studio.portable_root, channel) {
            studio
                .engine_update
                .catalogs
                .extend(list.into_iter().filter(|engine| engine.channel == channel));
        }
    }
}

fn clear_offer(studio: &mut Studio) {
    if matches!(
        studio.engine_update.state,
        EngineUpdateState::Available { .. }
    ) {
        studio.engine_update.state = EngineUpdateState::Idle;
        studio.engine_update.banner_open = false;
        studio.engine_update.pending_apply = None;
    }
}

/// Recomputes the offer from the merged catalogs and the recorded engine.
/// Silent by design: apart from one log line on a genuinely new offer it
/// never touches status or toasts, so background refreshes stay quiet.
/// A download in flight and a ready-to-apply build are never clobbered.
pub(crate) fn evaluate_engine_update(studio: &mut Studio) {
    if studio.engine_install.installing
        || matches!(
            studio.engine_update.state,
            EngineUpdateState::ReadyToApply { .. }
        )
    {
        return;
    }
    ensure_cached_extras(studio);
    let Some(recorded_id) = catalog::recorded_engine_id(&studio.portable_root, &studio.vm_name)
    else {
        clear_offer(studio);
        return;
    };
    let merged = merged_engines(studio);
    // One log line when the newest build had to be skipped because this
    // launcher cannot use it (minimum launcher version or ABI range); the
    // next compatible build is still offered below. Deduplicated per build
    // so repeated evaluations stay quiet.
    let skipped = catalog::skipped_incompatible_engine_update(
        &merged,
        &recorded_id,
        &studio.engine_update.subscribed,
        env!("CARGO_PKG_VERSION"),
    );
    match &skipped {
        Some(skipped)
            if studio.engine_update.skipped_incompatible_id.as_deref()
                != Some(skipped.engine_id.as_str()) =>
        {
            studio.engine_update.skipped_incompatible_id = Some(skipped.engine_id.clone());
            studio.push_log(studio.locale.tr_args(
                "act-engine-update-skipped-incompatible-log",
                &crate::i18n::make_args([("id", crate::i18n::str_arg(&skipped.engine_id))]),
            ));
        }
        Some(_) => {}
        None => studio.engine_update.skipped_incompatible_id = None,
    }
    let Some(candidate) = catalog::latest_engine_update(
        &merged,
        &recorded_id,
        &studio.engine_update.subscribed,
        env!("CARGO_PKG_VERSION"),
    ) else {
        clear_offer(studio);
        return;
    };
    if studio.engine_update.is_dismissed(&candidate.engine_id) {
        clear_offer(studio);
        return;
    }
    let already_offered = matches!(
        &studio.engine_update.state,
        EngineUpdateState::Available { candidate: offered, .. }
            if offered.engine_id == candidate.engine_id
    );
    studio.engine_update.state = EngineUpdateState::Available {
        candidate: candidate.clone(),
        current_id: recorded_id.clone(),
    };
    if !already_offered {
        studio.engine_update.banner_open = true;
        studio.push_log(studio.locale.tr_args(
            "act-engine-update-available-log",
            &crate::i18n::make_args([
                ("new", crate::i18n::str_arg(&candidate.engine_id)),
                ("current", crate::i18n::str_arg(&recorded_id)),
            ]),
        ));
    }
}

/// Starts a silent fetch of every subscribed channel beyond the studio's
/// current catalog channel, unless one is already in flight. The result
/// lands in `catalogs` for evaluation only; `Studio.engines` (the Engine
/// page's current-channel list) is left alone. Failures keep the caches.
pub(crate) fn engine_catalogs_task(studio: &mut Studio) -> Task<Message> {
    let targets: Vec<Channel> = studio
        .engine_update
        .subscribed
        .iter()
        .copied()
        .filter(|channel| *channel != studio.channel)
        .collect();
    if targets.is_empty() || studio.engine_update.check_pending {
        return Task::none();
    }
    studio.engine_update.check_pending = true;
    studio.engine_update.last_check = Some(Instant::now());
    let root = studio.portable_root.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                let mut fetched: Vec<EngineRelease> = Vec::new();
                let mut failure: Option<AppError> = None;
                for channel in targets {
                    match catalog::fetch(&root, channel) {
                        Ok(list) => fetched.extend(list),
                        Err(error) => failure = Some(error),
                    }
                }
                match (fetched.is_empty(), failure) {
                    (true, Some(error)) => Err(error),
                    _ => Ok(fetched),
                }
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(format!(
                    "engine catalog task failed: {error}"
                ))),
            }
        },
        Message::EngineCatalogsRefreshed,
    )
}

/// Applies a finished extra-catalog fetch: replaces the fetched channels'
/// extras, keeps everything else, then re-evaluates. Offline failures
/// are log-only, like the boot catalog refresh.
pub(super) fn on_engine_catalogs_refreshed(
    studio: &mut Studio,
    result: AppResult<Vec<EngineRelease>>,
) -> Task<Message> {
    studio.engine_update.check_pending = false;
    match result {
        Ok(fetched) => {
            let current = studio.channel;
            let subscribed = studio.engine_update.subscribed.clone();
            studio.engine_update.catalogs.retain(|engine| {
                !(engine.channel != current && subscribed.contains(&engine.channel))
            });
            studio.engine_update.catalogs.extend(fetched);
        }
        Err(error) => {
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-engine-update-check-failed-log", error.to_string()),
            );
        }
    }
    evaluate_engine_update(studio);
    Task::none()
}

/// Hides the banner until a newer build than the dismissed one is seen.
/// A download in flight is never dismissed out from under the user.
pub(super) fn on_dismiss_engine_update(studio: &mut Studio) -> Task<Message> {
    if studio.engine_install.installing {
        return Task::none();
    }
    if let Some(candidate) = studio.engine_update.state.candidate() {
        studio.engine_update.dismissed_engine_id = Some(candidate.engine_id.clone());
    }
    studio.engine_update.state = EngineUpdateState::Idle;
    studio.engine_update.banner_open = false;
    studio.engine_update.pending_apply = None;
    Task::none()
}

/// Opens the candidate on the Engine page, switching the catalog tab to
/// the candidate's channel first when that channel's list is available.
pub(super) fn on_view_engine_update(studio: &mut Studio) -> Task<Message> {
    let Some(candidate) = studio.engine_update.state.candidate().cloned() else {
        return Task::none();
    };
    if candidate.channel != studio.channel
        && let Ok(list) = catalog::load_channel(&studio.portable_root, candidate.channel)
        && list
            .iter()
            .any(|engine| engine.channel == candidate.channel)
    {
        studio.selected_engine =
            catalog::preferred_engine_index(&list, &studio.portable_root, candidate.channel);
        studio.channel = candidate.channel;
        studio.engines = list;
        studio.catalog_state = crate::CatalogState::Cached;
    }
    if let Some(index) = studio
        .engines
        .iter()
        .position(|engine| engine.engine_id == candidate.engine_id)
    {
        studio.selected_engine = Some(index);
    }
    studio.stage = Stage::Engine;
    Task::none()
}

/// Attempts to apply one downloaded candidate to the VM. Guards (running
/// VM, suspended state) live in `apply_engine_to_vm`; any failure keeps
/// the build in `ReadyToApply` so the banner's Apply button can retry.
fn apply_candidate(studio: &mut Studio, candidate: EngineRelease) -> Task<Message> {
    match apply_engine_to_vm(studio, &candidate) {
        Ok(()) => {
            studio.engine_update.state = EngineUpdateState::Idle;
            studio.engine_update.banner_open = false;
            studio.engine_update.dismissed_engine_id = None;
            studio.engine_update.pending_apply = None;
        }
        Err(error) => {
            studio.status = Notice::error(error);
            studio.engine_update.state = EngineUpdateState::ReadyToApply { candidate };
            studio.engine_update.banner_open = true;
        }
    }
    Task::none()
}

/// Banner primary action: download the offered build if needed (safe
/// while the VM runs — it unpacks into a new bundle folder), then apply
/// it once the VM is stopped. A ready build is applied directly.
pub(super) fn on_install_engine_update(studio: &mut Studio) -> Task<Message> {
    if let EngineUpdateState::ReadyToApply { candidate } = &studio.engine_update.state {
        let candidate = candidate.clone();
        return apply_candidate(studio, candidate);
    }
    let EngineUpdateState::Available { candidate, .. } = &studio.engine_update.state else {
        return Task::none();
    };
    let candidate = candidate.clone();
    if studio.engine_install.installing {
        return Task::none();
    }
    if !studio.engine_update.subscribes(candidate.channel) {
        evaluate_engine_update(studio);
        return Task::none();
    }
    if let Some(index) = studio
        .engines
        .iter()
        .position(|engine| engine.engine_id == candidate.engine_id)
    {
        studio.selected_engine = Some(index);
    }
    if catalog::engine_is_installed(&studio.portable_root, &candidate) {
        if vm_is_running(studio) || studio.suspend.info.is_some() {
            studio.engine_update.state = EngineUpdateState::ReadyToApply {
                candidate: candidate.clone(),
            };
            studio.engine_update.banner_open = true;
        }
        return apply_candidate(studio, candidate);
    }
    studio.engine_update.pending_apply = Some(candidate.engine_id.clone());
    crate::installer::start_install_engine(studio, candidate)
}

/// Finishes the banner's pending apply after its download completed:
/// applies immediately on a stopped VM, otherwise parks the build in
/// `ReadyToApply` with the reason on the status line. A failed download
/// clears the pending flag and leaves the existing retry path alone.
pub(super) fn finish_pending_engine_update(
    studio: &mut Studio,
    engine_id: &str,
    installed_ok: bool,
) {
    let Some(pending) = studio.engine_update.pending_apply.take() else {
        return;
    };
    if pending != engine_id || !installed_ok {
        return;
    }
    let Some(candidate) = studio.engine_update.state.candidate().cloned() else {
        return;
    };
    if candidate.engine_id != engine_id {
        return;
    }
    let running = vm_is_running(studio);
    if running || studio.suspend.info.is_some() {
        studio.engine_update.state = EngineUpdateState::ReadyToApply { candidate };
        studio.engine_update.banner_open = true;
        studio.status = Notice::warning(studio.locale.tr(if running {
            "act-stop-vm-engine"
        } else {
            "engine-update-suspended-note"
        }));
        return;
    }
    let _ = apply_candidate(studio, candidate);
}

/// Flips one channel's engine-update subscription and persists it through
/// the same single prefs builder as every other toggle. Unsubscribing the
/// offered build's channel dismisses it (mirroring the app kill-switch);
/// subscribing re-arms the check and fetches the newly needed catalogs.
pub(super) fn on_set_engine_update_channel(
    studio: &mut Studio,
    channel: Channel,
    enabled: bool,
) -> Task<Message> {
    let mut subscribed = studio.engine_update.subscribed.clone();
    if enabled {
        if !subscribed.contains(&channel) {
            subscribed.push(channel);
        }
    } else {
        subscribed.retain(|candidate| *candidate != channel);
        if let Some(candidate) = studio.engine_update.state.candidate().cloned()
            && candidate.channel == channel
        {
            studio.engine_update.dismissed_engine_id = Some(candidate.engine_id);
            studio.engine_update.state = EngineUpdateState::Idle;
            studio.engine_update.banner_open = false;
            studio.engine_update.pending_apply = None;
        }
    }
    studio.engine_update.subscribed = crate::ui::ENGINE_UPDATE_CHANNEL_ORDER
        .iter()
        .copied()
        .filter(|candidate| subscribed.contains(candidate))
        .collect();

    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr_args(
                if enabled {
                    "act-engine-channel-subscribed"
                } else {
                    "act-engine-channel-unsubscribed"
                },
                &crate::i18n::make_args([("channel", crate::i18n::owned_arg(channel.to_string()))]),
            ));
        }
        Err(error) => {
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-engine-autoupdate-not-saved", error),
            );
        }
    }

    if enabled {
        studio.engine_update.last_check = None;
    }
    evaluate_engine_update(studio);
    if enabled {
        engine_catalogs_task(studio)
    } else {
        Task::none()
    }
}
