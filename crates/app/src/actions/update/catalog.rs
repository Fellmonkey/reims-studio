//! Engine catalog, channel selection and release links.

use iced::{Task, clipboard};

use super::engine_update::evaluate_engine_update;
use crate::catalog::engine_is_installed;
use crate::error::AppError;
use crate::state::Job;
use crate::ui::theme::Notice;
use crate::{
    ActionKind, ActionResult, CatalogState, Message, Studio, apply_catalog, catalog, finish_action,
    open_url, provision_vm, read_vm_config, selected, vm_is_running,
};

/// Applies one downloaded engine build to the VM: reprovisions OpenCore
/// and firmware through the new bundle and records it in `engine.id`,
/// preserving the system disk and `OVMF_VARS.fd`. Refuses while the VM
/// is running or carries a suspended state sealed against the old
/// engine. Shared by the Engine page's “Use for VM” and the dashboard
/// engine-update banner so both paths guard and report identically.
///
/// # Errors
///
/// Returns the localized refusal or provisioning failure to show.
pub(super) fn apply_engine_to_vm(
    studio: &mut Studio,
    engine: &reims_core::prelude::EngineRelease,
) -> Result<(), String> {
    if vm_is_running(studio) {
        return Err(studio.locale.tr("act-stop-vm-engine"));
    }
    if studio.suspend.info.is_some() {
        return Err(studio.locale.tr("engine-update-suspended-note"));
    }
    // Compatibility gates, checked against both the catalog entry and the
    // manifest unpacked on disk (the index is only a claim about the
    // archive). A bundle whose manifest is missing is left for the
    // provisioning error below to name; a present one must pass here.
    if let Some(reason) = catalog::release_incompatibility(engine, env!("CARGO_PKG_VERSION")) {
        return Err(studio.locale.tr_error("act-engine-incompatible", reason));
    }
    let manifest_path = reims_engine_mgr::engine_dir(&studio.portable_root, &engine.engine_id)
        .join("manifest.json");
    if let Ok(manifest) =
        reims_core::prelude::load_json::<reims_core::prelude::EngineManifest>(&manifest_path)
    {
        if manifest.engine_id != engine.engine_id {
            return Err(studio.locale.tr_error(
                "act-engine-incompatible",
                format!(
                    "installed manifest engine_id {} != catalog {}",
                    manifest.engine_id, engine.engine_id
                ),
            ));
        }
        if let Some(reason) =
            catalog::manifest_incompatibility(&manifest, env!("CARGO_PKG_VERSION"))
        {
            return Err(studio.locale.tr_error("act-engine-incompatible", reason));
        }
        if manifest.abi_version != engine.abi_version {
            return Err(studio.locale.tr_error(
                "act-engine-incompatible",
                format!(
                    "installed manifest abi_version {} != catalog {}",
                    manifest.abi_version, engine.abi_version
                ),
            ));
        }
    }
    let config = read_vm_config(&studio.portable_root, &studio.vm_name).map_err(|error| {
        studio
            .locale
            .tr_error("act-no-vm-to-update", error.to_string())
    })?;
    studio.installed_engine_id = Some(engine.engine_id.clone());
    provision_vm(
        &studio.portable_root,
        &engine.engine_id,
        &config,
        studio.locale.active,
        // An engine switch reprovisions firmware/OpenCore; the disk guard
        // inside keeps the existing system disk untouched either way.
        true,
    )
    .map_err(|error| error.to_string())?;
    studio.status = Notice::success(studio.locale.tr_args(
        "act-vm-now-uses",
        &crate::i18n::make_args([("id", crate::i18n::str_arg(&engine.engine_id))]),
    ));
    studio.logs.push(studio.locale.tr_args(
        "act-vm-reprovisioned-log",
        &crate::i18n::make_args([("id", crate::i18n::str_arg(&engine.engine_id))]),
    ));
    Ok(())
}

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
                Err(error) => Err(AppError::Task(format!("catalog task failed: {error}"))),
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
            // `apply_catalog` keeps its legacy `String` boundary for direct
            // callers; the message arrives typed, so convert at this edge.
            apply_catalog(studio, result.map_err(|error| error.to_string()));
            finish_action(studio, ActionKind::Catalog, outcome);
            evaluate_engine_update(studio);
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
                    studio.push_log(studio.locale.tr_count(
                        "act-catalog-refreshed-log",
                        u64::try_from(count).unwrap_or(u64::MAX),
                    ));
                }
                Err(error) => {
                    studio.push_log(studio.locale.tr_args(
                        "act-catalog-refresh-failed-log",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                }
            }
            evaluate_engine_update(studio);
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
            let Some(engine) = selected(studio).cloned() else {
                studio.status = Notice::error(studio.locale.tr("act-select-engine-first"));
                return Task::none();
            };
            match apply_engine_to_vm(studio, &engine) {
                Ok(()) => evaluate_engine_update(studio),
                Err(error) => studio.status = Notice::error(error),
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
                    evaluate_engine_update(studio);
                    Task::none()
                }
                _ => catalog_task(studio),
            }
        }
        Message::CopyEngineUrl => match selected(studio) {
            Some(engine) => clipboard::write(engine.url.clone()).map(|_| Message::ClipboardWritten),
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
                        studio.status =
                            Notice::error(studio.locale.tr_error("act-browser-failed", error));
                    }
                },
                None => {
                    studio.status = Notice::error(studio.locale.tr("act-no-release-url"));
                }
            }
            Task::none()
        }
        Message::EngineCatalogsRefreshed(result) => {
            super::engine_update::on_engine_catalogs_refreshed(studio, result)
        }
        Message::DismissEngineUpdate => super::engine_update::on_dismiss_engine_update(studio),
        Message::ToggleEngineUpdateBanner => {
            studio.engine_update.banner_open = !studio.engine_update.banner_open;
            Task::none()
        }
        Message::ViewEngineUpdate => super::engine_update::on_view_engine_update(studio),
        Message::SetEngineUpdateChannel(channel, enabled) => {
            super::engine_update::on_set_engine_update_channel(studio, channel, enabled)
        }
        _ => Task::none(),
    }
}
