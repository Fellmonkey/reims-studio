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

pub(super) fn update_check_outcome() -> CmdOutcome {
    match crate::update_check::fetch_latest_candidate(
        std::env::consts::OS,
        std::env::consts::ARCH,
        env!("CARGO_PKG_VERSION"),
    ) {
        Ok(Some(candidate)) => CmdOutcome::ok(
            json!({
                "update_available": true,
                "version": candidate.version,
                "asset": candidate.asset_name,
                "size": candidate.asset_size,
            }),
            format!(
                "Update available: {} (asset {}). Open the GUI to download it.",
                candidate.version, candidate.asset_name
            ),
        ),
        Ok(None) => CmdOutcome::ok(
            json!({ "update_available": false, "version": env!("CARGO_PKG_VERSION") }),
            String::from("Reims Studio is up to date."),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}
