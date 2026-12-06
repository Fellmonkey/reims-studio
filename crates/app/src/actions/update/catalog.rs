//! Engine catalog, channel selection and release links.

use iced::{Task, clipboard};

use crate::catalog::engine_is_installed;
use crate::state::Job;
use crate::ui::theme::Notice;
use crate::{
    ActionKind, ActionResult, Message, Studio, apply_catalog, catalog, finish_action, open_url,
    provision_vm, read_vm_config, selected, vm_is_running,
};

/// Engine catalog, channel and release links.
pub(super) fn on_catalog(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::RefreshCatalog => {
            studio.pending_action = Some(Job::start(ActionKind::Catalog));
            studio.status = Notice::info("Downloading the engine catalog from GitHub...");
            studio.toasts.busy(
                "Refreshing engines",
                Some(String::from("Downloading the release index")),
            );
            let root = studio.portable_root.clone();
            let channel = studio.channel;
            Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || catalog::fetch(&root, channel)).await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("catalog task failed: {error}")),
                    }
                },
                Message::CatalogFetched,
            )
        }
        Message::CatalogFetched(result) => {
            let outcome = ActionResult::of(&result);
            apply_catalog(studio, result);
            finish_action(studio, ActionKind::Catalog, outcome);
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
                studio.status = Notice::success(format!("Selected engine {}", engine.engine_id));
                studio
                    .logs
                    .push(format!("selected engine {}", engine.engine_id));
            }
            Task::none()
        }
        Message::ApplyEngine => {
            if vm_is_running(studio) {
                studio.status = Notice::error("Stop the VM before changing its engine build.");
                return Task::none();
            }
            let Some(engine) = selected(studio).cloned() else {
                studio.status = Notice::error("Select an engine first.");
                return Task::none();
            };
            let config = match read_vm_config(&studio.portable_root, &studio.vm_name) {
                Ok(config) => config,
                Err(error) => {
                    studio.status = Notice::error(format!("No VM to update: {error}"));
                    return Task::none();
                }
            };
            studio.installed_engine_id = Some(engine.engine_id.clone());
            match provision_vm(&studio.portable_root, &engine.engine_id, &config) {
                Ok(()) => {
                    studio.status = Notice::success(format!("VM now uses {}", engine.engine_id));
                    studio
                        .logs
                        .push(format!("VM reprovisioned with {}", engine.engine_id));
                }
                Err(error) => studio.status = Notice::error(error.to_string()),
            }
            Task::none()
        }
        Message::Channel(channel) => {
            studio.channel = channel;
            studio.selected_engine = studio
                .engines
                .iter()
                .position(|engine| engine.channel == channel);
            studio.status = Notice::info(format!("Engine channel: {channel}"));
            Task::none()
        }
        Message::CopyEngineUrl => match selected(studio) {
            Some(engine) => clipboard::write(engine.url.clone()),
            None => {
                studio.status = Notice::error("Select an engine before copying its URL.");
                Task::none()
            }
        },
        Message::OpenRelease => {
            match selected(studio).and_then(catalog::release_url) {
                Some(url) => match open_url(&url) {
                    Ok(()) => {
                        studio.status = Notice::success(format!("Opened release page: {url}"));
                    }
                    Err(error) => {
                        studio.status = Notice::error(format!("Browser could not start: {error}"));
                    }
                },
                None => {
                    studio.status = Notice::error("This engine has no release page URL.");
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
