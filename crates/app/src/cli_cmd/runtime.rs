use std::path::Path;

use serde_json::{Value, json};

use super::{CmdOutcome, settings};

pub(super) fn version_outcome(root: &Path) -> CmdOutcome {
    let channel = settings(root).ok().map(|s| s.channel.to_string());
    let engine = crate::catalog::recorded_engine_id(root, reims_engine_mgr::DEFAULT_VM);
    CmdOutcome::ok(
        json!({
            "name": "Reims Studio",
            "version": env!("CARGO_PKG_VERSION"),
            "engine": engine,
            "channel": channel,
        }),
        format!(
            "Reims Studio {}\nengine: {}\nchannel: {}",
            env!("CARGO_PKG_VERSION"),
            engine.as_deref().unwrap_or("(none recorded)"),
            channel.as_deref().unwrap_or("(unknown)"),
        ),
    )
}

pub(super) fn runtime_list_outcome(root: &Path) -> CmdOutcome {
    let engines = match crate::catalog::load_all_channels(root) {
        Ok(engines) => engines,
        Err(error) => {
            return CmdOutcome::fail(format!("cannot read catalog index (index.json): {error}"));
        }
    };
    let recorded = crate::catalog::recorded_engine_id(root, reims_engine_mgr::DEFAULT_VM);
    // CLI output stays English by decision (docs/I18N.md): dates render
    // through the English translator like every other headless string.
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let mut human =
        String::from("ENGINE                                  CHANNEL     INSTALLED  AGE\n");
    let items: Vec<Value> = engines
        .iter()
        .map(|engine| {
            let installed = crate::catalog::engine_is_installed(root, engine);
            let active = recorded.as_deref() == Some(engine.engine_id.as_str());
            human.push_str(&format!(
                "{:<40}{:<12}{:<11}{}\n",
                engine.engine_id,
                engine.channel.to_string(),
                if installed { "yes" } else { "no" },
                engine
                    .built_at
                    .as_deref()
                    .map(|built| crate::catalog::human_date(built, &english))
                    .unwrap_or_else(|| String::from("undated")),
            ));
            json!({
                "engine_id": engine.engine_id,
                "channel": engine.channel.to_string(),
                "os": engine.os.to_string(),
                "abi_version": engine.abi_version,
                "archive_size": engine.archive_size,
                "supported_macos_range": engine.supported_macos_range,
                "built_at": engine.built_at,
                "installed": installed,
                "active_for_vm": active,
            })
        })
        .collect();
    CmdOutcome::ok(
        json!({ "engines": items, "recorded_engine": recorded }),
        human.trim_end().to_owned(),
    )
}

pub(super) fn runtime_check_outcome(root: &Path) -> CmdOutcome {
    match crate::cli::check(root, crate::cli::Mode::Check) {
        Ok(report) => CmdOutcome::ok(
            json!({
                "engine_id": report.engine_id,
                "abi_version": report.abi_version,
                "channel": report.channel.to_string(),
                "qemu": report.program,
                "arguments": report.argument_count,
                "working_dir": report.working_dir,
                "bridge_port": report.bridge_port,
            }),
            format!("{report}\n--check: OK"),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

/// Channel an `update check` follows: the explicit `--channel` value from
/// [`CommandOptions::update_channel`](super::CommandOptions::update_channel),
/// else the channel saved in `ui_settings.toml` (the same one the GUI uses).
pub(super) fn update_channel(
    root: &std::path::Path,
    explicit: Option<crate::update_check::UpdateChannel>,
) -> crate::update_check::UpdateChannel {
    explicit.unwrap_or_else(|| crate::ui::load_ui_prefs(root).update_channel)
}

/// Reports whether a newer launcher release exists on `channel`.
///
/// An unparseable `--channel` never reaches this function: the shared
/// [`super::CommandOptions::usage_error`] check in `dispatch`/`execute`
/// answers it before any command runs.
pub(super) fn update_check_outcome(channel: crate::update_check::UpdateChannel) -> CmdOutcome {
    match crate::update_check::fetch_candidate(
        channel,
        std::env::consts::OS,
        std::env::consts::ARCH,
        env!("CARGO_PKG_VERSION"),
        crate::update_check::running_as_appimage(),
    ) {
        Ok(Some(candidate)) => CmdOutcome::ok(
            json!({
                "update_available": true,
                "channel": channel.as_str(),
                "version": candidate.version,
                "asset": candidate.asset_name,
                "size": candidate.asset_size,
            }),
            format!(
                "Update available on the {} channel: {} (asset {}). Open the GUI to download it.",
                channel.as_str(),
                candidate.version,
                candidate.asset_name
            ),
        ),
        Ok(None) => CmdOutcome::ok(
            json!({
                "update_available": false,
                "channel": channel.as_str(),
                "version": env!("CARGO_PKG_VERSION"),
            }),
            format!(
                "Reims Studio is up to date on the {} channel.",
                channel.as_str()
            ),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

#[cfg(test)]
mod tests {
    use super::update_channel;
    use crate::ui::{UiPrefs, save_ui_prefs};
    use crate::update_check::UpdateChannel;

    #[test]
    fn update_check_follows_the_saved_channel_unless_overridden() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert_eq!(
            update_channel(directory.path(), None),
            UpdateChannel::Stable
        );
        let prefs = UiPrefs {
            update_channel: UpdateChannel::Alpha,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &prefs).expect("save prefs");
        assert_eq!(update_channel(directory.path(), None), UpdateChannel::Alpha);
        // An explicit flag always wins over the saved channel.
        assert_eq!(
            update_channel(directory.path(), Some(UpdateChannel::Dev)),
            UpdateChannel::Dev
        );
    }
}
