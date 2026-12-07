//! Engine catalog, channel selection and release links.

use iced::{Task, clipboard};

use crate::catalog::engine_is_installed;
use crate::state::Job;
use crate::ui::theme::Notice;
use crate::{
    ActionKind, ActionResult, CatalogState, Message, Studio, apply_catalog, catalog, finish_action,
    open_url, provision_vm, read_vm_config, selected, vm_is_running,
};

/// Starts a catalog refresh for the studio's current channel.
fn catalog_task(studio: &mut Studio) -> Task<Message> {
    studio.pending_action = Some(Job::start(ActionKind::Catalog));
    studio.status = Notice::info(studio.locale.tr("act-catalog-downloading"));
    studio.toasts.busy(
        studio.locale.tr("act-refreshing-engines"),
        Some(studio.locale.tr("act-downloading-index")),
    );
    let root = studio.portable_root.clone();
    let channel = studio.channel;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || catalog::fetch(&root, channel)).await {
                Ok(result) => result,
                Err(error) => Err(format!("catalog task failed: {error}")),
            }
        },
        Message::CatalogFetched,
    )
}

/// Engine catalog, channel and release links.
pub(super) fn on_catalog(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::RefreshCatalog => catalog_task(studio),
        Message::CatalogFetched(result) => {
            let outcome = ActionResult::of(&result);
            apply_catalog(studio, result);
            finish_action(studio, ActionKind::Catalog, outcome);
            Task::none()
        }
        Message::CatalogBootRefreshed(result) => {
            // Silent boot refresh: swap in the fresh catalog without
            // touching status or toasts; a failure keeps the boot cache.
            match result {
                Ok(engines) => {
                    studio.selected_engine = catalog::preferred_engine_index(
                        &engines,
                        &studio.portable_root,
                        studio.channel,
                    );
                    let count = engines.len();
                    studio.engines = engines;
                    studio.catalog_state = CatalogState::Remote;
                    studio.push_log(studio.locale.tr_args(
                        "act-catalog-refreshed-log",
                        &crate::i18n::make_args([(
                            "count",
                            crate::i18n::num_arg(u64::try_from(count).unwrap_or(u64::MAX)),
                        )]),
                    ));
                }
                Err(error) => {
                    studio.push_log(studio.locale.tr_args(
                        "act-catalog-refresh-failed-log",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                    ));
                }
            }
            Task::none()
        }
        Message::SelectEngine(index) => {
            if let Some(engine) = studio.engines.get(index) {
                studio.selected_engine = Some(index);
                studio.engine_install.failed = false;
                // Re-running setup keeps the previous session's active build;
                // selecting an already unpacked one must not ask to download it.
                if engine_is_installed(&studio.portable_root, engine) {
                    studio.installed_engine_id = Some(engine.engine_id.clone());
                }
                studio.status = Notice::success(studio.locale.tr_args(
                    "act-engine-selected",
                    &crate::i18n::make_args([("id", crate::i18n::str_arg(&engine.engine_id))]),
                ));
                studio.logs.push(studio.locale.tr_args(
                    "act-engine-selected-log",
                    &crate::i18n::make_args([("id", crate::i18n::str_arg(&engine.engine_id))]),
                ));
            }
            Task::none()
        }
        Message::ApplyEngine => {
            if vm_is_running(studio) {
                studio.status = Notice::error(studio.locale.tr("act-stop-vm-engine"));
                return Task::none();
            }
            let Some(engine) = selected(studio).cloned() else {
                studio.status = Notice::error(studio.locale.tr("act-select-engine-first"));
                return Task::none();
            };
            let config = match read_vm_config(&studio.portable_root, &studio.vm_name) {
                Ok(config) => config,
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-no-vm-to-update",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                    return Task::none();
                }
            };
            studio.installed_engine_id = Some(engine.engine_id.clone());
            match provision_vm(
                &studio.portable_root,
                &engine.engine_id,
                &config,
                studio.locale.active,
            ) {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr_args(
                        "act-vm-now-uses",
                        &crate::i18n::make_args([("id", crate::i18n::str_arg(&engine.engine_id))]),
                    ));
                    studio.logs.push(studio.locale.tr_args(
                        "act-vm-reprovisioned-log",
                        &crate::i18n::make_args([("id", crate::i18n::str_arg(&engine.engine_id))]),
                    ));
                }
                Err(error) => studio.status = Notice::error(error.to_string()),
            }
            Task::none()
        }
        Message::Channel(channel) => {
            studio.channel = channel;
            // Each channel keeps its own cache file, so switching back is
            // instant and never loses the other channels' catalogs. Only a
            // channel without a cached build list goes to GitHub.
            match catalog::load_channel(&studio.portable_root, channel) {
                Ok(list) if list.iter().any(|engine| engine.channel == channel) => {
                    studio.selected_engine =
                        catalog::preferred_engine_index(&list, &studio.portable_root, channel);
                    studio.engines = list;
                    studio.catalog_state = CatalogState::Cached;
                    studio.status = Notice::info(studio.locale.tr_args(
                        "act-channel-cached",
                        &crate::i18n::make_args([(
                            "channel",
                            crate::i18n::owned_arg(channel.to_string()),
                        )]),
                    ));
                    Task::none()
                }
                _ => catalog_task(studio),
            }
        }
        Message::CopyEngineUrl => match selected(studio) {
            Some(engine) => clipboard::write(engine.url.clone()),
            None => {
                studio.status = Notice::error(studio.locale.tr("act-select-engine-url"));
                Task::none()
            }
        },
        Message::OpenRelease => {
            match selected(studio).and_then(catalog::release_url) {
                Some(url) => match open_url(&url) {
                    Ok(()) => {
                        studio.status = Notice::success(studio.locale.tr_args(
                            "act-opened-release",
                            &crate::i18n::make_args([("url", crate::i18n::owned_arg(url.clone()))]),
                        ));
                    }
                    Err(error) => {
                        studio.status = Notice::error(studio.locale.tr_args(
                            "act-browser-failed",
                            &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                        ));
                    }
                },
                None => {
                    studio.status = Notice::error(studio.locale.tr("act-no-release-url"));
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
